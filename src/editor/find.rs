//! The find/replace bar on top of the editor and the viewer (Ctrl+F,
//! Ctrl+R): plain, case-sensitive matching. The current match is the one
//! ending at the cursor: an unfocused `TextEdit` collapses its selection to
//! the cursor (egui's IME handling), so the selection itself can't be used
//! while the bar has focus. Moves are `Jump`s, which both widgets apply.
//! The matches are cached per query and edit, so an open bar costs nothing
//! per frame even on a 100 MB file.

use std::ops::Range;

use egui::text::CCursor;
use egui::text_selection::CCursorRange;
use egui::widgets::text_edit::TextEditState;
use egui::{Color32, Galley, Id, Key, Pos2, Rect, Ui};

use crate::diagnostics::{LineIndex, byte_index};
use crate::document::{Document, Jump};
use crate::search;

/// At most this many matches are kept (a query like "e" in a big log).
const MAX_FIND: usize = 1_000_000;

#[derive(Default)]
pub struct FindBar {
    pub query: String,
    pub replacement: String,
    /// Show the replace row.
    pub replace: bool,
    /// Focus the query field (all selected) on the next frame.
    pub focus_query: bool,
    /// "Replaced 3" after Replace All, until the next action.
    pub message: String,
    /// Matches of `query`, sorted, for the query and edit count in `cached`.
    matches: Vec<Range<usize>>,
    cached: Option<(String, u64)>,
}

impl FindBar {
    /// The matches of the query in `text` (`edits`: the document's count).
    fn refresh(&mut self, text: &str, edits: u64) {
        if self
            .cached
            .as_ref()
            .is_some_and(|(q, e)| *q == self.query && *e == edits)
        {
            return;
        }
        self.matches = if self.query.is_empty() {
            Vec::new()
        } else {
            text.match_indices(self.query.as_str())
                .take(MAX_FIND)
                .map(|(i, m)| i..i + m.len())
                .collect()
        };
        self.cached = Some((self.query.clone(), edits));
    }

    /// This frame's matches (sorted byte ranges).
    pub fn matches(&self) -> &[Range<usize>] {
        &self.matches
    }
}

enum Action {
    /// The query changed: select the first match at or after the cursor.
    Search,
    Next,
    Prev,
    Replace,
    ReplaceAll,
    Close,
}

/// The editor's selection as sorted char indices (last frame's state).
pub fn selection(ctx: &egui::Context, edit_id: Id) -> (usize, usize) {
    TextEditState::load(ctx, edit_id)
        .and_then(|s| s.cursor.char_range())
        .map_or((0, 0), |r| {
            let [a, b] = r.sorted_cursors();
            (a.index.0, b.index.0)
        })
}

/// Open (or refocus) the bar. The query is the selection (`sel`, sorted
/// char indices) if it's within one line, else what the bar had, else the
/// last query searched for.
pub fn open(doc: &mut Document, sel: (usize, usize), replace: bool, last_query: &str) {
    let (a, b) = (doc.byte_of_char(sel.0), doc.byte_of_char(sel.1));
    let selected = &doc.text[a..b];
    let bar = doc.find.get_or_insert_with(|| FindBar {
        query: last_query.to_owned(),
        ..Default::default()
    });
    if !selected.is_empty() && !selected.contains('\n') {
        bar.query = selected.to_owned();
    }
    bar.replace = replace && doc.view.is_none();
    bar.focus_query = true;
    bar.message.clear();
}

/// Draw the bar if it's open and apply what was clicked or typed, before
/// the editor's `TextEdit` (or the viewer) runs. Returns true if the text
/// changed.
pub fn show(ui: &mut Ui, doc: &mut Document, edit_id: Id, last_query: &mut String) -> bool {
    // No Replace in the viewer (it only edits big files, by hand).
    let read_only = doc.view.is_some();
    let cursor = doc.byte_of_char(doc.cursor_char);
    let Some(bar) = doc.find.as_mut() else {
        return false;
    };
    bar.refresh(&doc.text, doc.edits);
    let current = current_match(&bar.matches, cursor);
    let count = bar.matches.len();
    // Where a new search starts: the current match, else the cursor.
    let from = current.map_or(cursor, |i| bar.matches[i].start);

    let mut action = None;
    let enter_esc = |ui: &Ui| {
        ui.input(|i| {
            (
                i.key_pressed(Key::Enter),
                i.modifiers.shift,
                i.key_pressed(Key::Escape),
            )
        })
    };
    let frame = egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .inner_margin(egui::Margin::symmetric(6, 4));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let query_id = Id::unique(("find-query", doc.id));
            let resp = ui.add(
                egui::TextEdit::singleline(&mut bar.query)
                    .id(query_id)
                    .hint_text("Find")
                    .desired_width(240.0),
            );
            if std::mem::take(&mut bar.focus_query) {
                resp.request_focus();
                let mut state = TextEditState::load(ui.ctx(), query_id).unwrap_or_default();
                let all =
                    CCursorRange::two(CCursor::new(0), CCursor::new(bar.query.chars().count()));
                state.cursor.set_char_range(Some(all));
                state.store(ui.ctx(), query_id);
            }
            if resp.changed() {
                action = Some(Action::Search);
            }
            if resp.lost_focus() {
                match enter_esc(ui) {
                    (true, shift, _) => {
                        action = Some(if shift { Action::Prev } else { Action::Next });
                        resp.request_focus();
                    }
                    (_, _, true) => action = Some(Action::Close),
                    _ => {}
                }
            }
            if ui
                .button("⏶")
                .on_hover_text("Previous match (Shift+Enter)")
                .clicked()
            {
                action = Some(Action::Prev);
            }
            if ui.button("⏷").on_hover_text("Next match (Enter)").clicked() {
                action = Some(Action::Next);
            }
            if !read_only {
                ui.checkbox(&mut bar.replace, "Replace");
            }
            let more = if count == MAX_FIND { "+" } else { "" };
            let status = match (count, current) {
                _ if !bar.message.is_empty() => bar.message.clone(),
                _ if bar.query.is_empty() => String::new(),
                (0, _) => "No results".to_owned(),
                (n, Some(i)) => format!("{} / {n}{more}", i + 1),
                (n, None) => search::count(n, "match") + more,
            };
            ui.label(status);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("✖").on_hover_text("Close (Esc)").clicked() {
                    action = Some(Action::Close);
                }
            });
        });
        if bar.replace && !read_only {
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut bar.replacement)
                        .id(Id::unique(("find-replacement", doc.id)))
                        .hint_text("Replace with")
                        .desired_width(240.0),
                );
                if resp.lost_focus() {
                    match enter_esc(ui) {
                        (true, ..) => {
                            action = Some(Action::Replace);
                            resp.request_focus();
                        }
                        (_, _, true) => action = Some(Action::Close),
                        _ => {}
                    }
                }
                if ui.button("Replace").clicked() {
                    action = Some(Action::Replace);
                }
                if ui.button("Replace All").clicked() {
                    action = Some(Action::ReplaceAll);
                }
            });
        }
    });

    let Some(action) = action else {
        return false;
    };
    if !bar.query.is_empty() {
        last_query.clone_from(&bar.query);
    }
    bar.message.clear();
    let replacement = bar.replacement.clone();
    let query = bar.query.clone();
    // First match starting at or after `from`, wrapping around.
    let at_or_after = |matches: &[Range<usize>], from: usize| {
        matches
            .iter()
            .find(|m| m.start >= from)
            .or(matches.first())
            .cloned()
    };
    // The query may have changed: so may the matches.
    bar.refresh(&doc.text, doc.edits);
    let matches = &bar.matches;
    let target = match action {
        Action::Search => at_or_after(matches, from),
        Action::Next if current.is_none() => at_or_after(matches, from),
        Action::Next => search::next_match(matches, from, false).map(|i| matches[i].clone()),
        Action::Prev => search::next_match(matches, from, true).map(|i| matches[i].clone()),
        Action::Replace => {
            let Some(i) = current else {
                let target = at_or_after(matches, from);
                select(doc, target, false);
                return false;
            };
            let m = matches[i].clone();
            doc.text.replace_range(m.clone(), &replacement);
            let after = search::find_all(&doc.text, &query);
            let target = at_or_after(&after, m.start + replacement.len());
            match target {
                Some(t) => select(doc, Some(t), false),
                None => place_cursor(doc, m.start + replacement.len()),
            }
            return true;
        }
        Action::ReplaceAll => {
            let (text, n) = search::replace_all(&doc.text, &query, &replacement);
            if let Some(bar) = doc.find.as_mut() {
                bar.message = format!("Replaced {n}");
            }
            if n == 0 {
                return false;
            }
            doc.text = text;
            place_cursor(doc, from.min(doc.text.len()));
            return true;
        }
        Action::Close => {
            // Back to the editor, with the current match selected.
            let m = current.map(|i| matches[i].clone());
            doc.find = None;
            if m.is_some() {
                select(doc, m, true);
            } else {
                ui.memory_mut(|m| m.request_focus(edit_id));
            }
            return false;
        }
    };
    select(doc, target, false);
    false
}

/// The match ending at the editor's cursor (byte), if any.
pub fn current_match(matches: &[Range<usize>], cursor: usize) -> Option<usize> {
    // Sorted and non-overlapping, so the ends are sorted too.
    matches.binary_search_by_key(&cursor, |m| m.end).ok()
}

/// Select `m` in the editor (next frame), scrolling just enough to show
/// it; `focus` moves the focus from the bar to the editor.
fn select(doc: &mut Document, m: Option<Range<usize>>, focus: bool) {
    if let Some(m) = m {
        doc.jump = Some(Jump {
            cursor: doc.char_of_byte(m.end),
            anchor: Some(doc.char_of_byte(m.start)),
            scroll: None,
            focus,
        });
    }
}

fn place_cursor(doc: &mut Document, byte: usize) {
    let mut at = byte.min(doc.text.len());
    while !doc.text.is_char_boundary(at) {
        at -= 1;
    }
    doc.jump = Some(Jump {
        cursor: doc.char_of_byte(at),
        anchor: None,
        scroll: None,
        focus: false,
    });
}

/// Tints for matches: (all, the current one).
pub fn match_colors(dark: bool) -> (Color32, Color32) {
    if dark {
        (
            Color32::from_rgba_unmultiplied(0xff, 0xb0, 0x00, 0x50),
            Color32::from_rgba_unmultiplied(0xff, 0x80, 0x00, 0x90),
        )
    } else {
        (
            Color32::from_rgba_unmultiplied(0xff, 0xd0, 0x00, 0x60),
            Color32::from_rgba_unmultiplied(0xff, 0x90, 0x00, 0x90),
        )
    }
}

/// Tint the matches on screen (in the editor); the current one stronger.
/// Searched afresh: the text may have changed earlier in this frame.
pub fn paint_matches(
    painter: &egui::Painter,
    doc: &Document,
    index: &LineIndex,
    galley: &Galley,
    origin: Pos2,
    char_w: f32,
    dark: bool,
) {
    let Some(bar) = &doc.find else {
        return;
    };
    let text = &doc.text;
    // Only the lines on screen (one galley row per line: no wrapping).
    let clip = painter.clip_rect();
    let rows: Vec<usize> = galley
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| clip.intersects(r.rect().translate(origin.to_vec2())))
        .map(|(i, _)| i)
        .collect();
    let (Some(&first), Some(&last)) = (rows.first(), rows.last()) else {
        return;
    };
    let shown = index.line_range(text, first).start..index.line_range(text, last).end;
    let cursor = byte_index(text, doc.cursor_char);
    let (all, current) = match_colors(dark);
    for m in search::find_all(text, &bar.query) {
        if m.end < shown.start || m.start > shown.end {
            continue;
        }
        let color = if m.end == cursor { current } else { all };
        for rect in super::range_rects(text, index, galley, m.start, m.end, char_w) {
            let rect: Rect = rect.translate(origin.to_vec2());
            painter.rect_filled(rect, 2.0, color);
        }
    }
}
