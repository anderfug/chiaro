//! The read-only viewer, for files outside the project (SDK headers reached
//! by Ctrl+B) and big files. The editor's `TextEdit` lays out the whole text
//! as one galley every frame; the viewer indexes the lines once and lays
//! out only the rows on screen, so a 100 MB log opens and scrolls quickly.
//! It has a caret, text and line selection, copy, the find bar and jumps;
//! no editing and no diagnostics. Highlighting is computed once at open
//! (none for big files).

use std::ops::Range;

use egui::text::{CCursor, LayoutJob, TextFormat};
use egui::{Event, Key, Pos2, Rect, Sense, Stroke, Ui, Vec2};

use super::{edit_id, find, paint_line_number};
use crate::document::Document;
use crate::highlight::{self, Span, Theme};

/// Longer lines are cut, with "…", when shown.
const MAX_SHOWN: usize = 10_000;
/// Space above the first row (as in the editor).
const TOP: f32 = 4.0;

/// The viewer's state for one document: a line index, highlighting, the
/// selection and an ongoing mouse drag.
pub struct View {
    /// Byte offset of each line start.
    line_bytes: Vec<usize>,
    /// Char index of each line start.
    line_chars: Vec<usize>,
    text_len: usize,
    /// The widest line in columns (tabs count 4), capped: the scroll width.
    max_cols: usize,
    /// Sorted, non-overlapping highlight spans (empty: plain text).
    spans: Vec<Span>,
    /// Selection as (anchor, caret) byte offsets.
    pub sel: (usize, usize),
    drag: Option<Drag>,
}

#[derive(Clone, Copy)]
enum Drag {
    Text,
    /// Whole lines, from this one (a drag that began in the gutter).
    Lines(usize),
}

impl View {
    pub fn new(text: &str, spans: Vec<Span>) -> Self {
        let mut line_bytes = vec![0];
        let mut line_chars = vec![0];
        let (mut chars, mut max_cols) = (0, 0);
        for line in text.split_inclusive('\n') {
            let n = line.chars().count();
            let tabs = line.bytes().filter(|&b| b == b'\t').count();
            max_cols = max_cols.max(n + 3 * tabs);
            chars += n;
            if line.ends_with('\n') {
                line_bytes.push(line_bytes.last().unwrap() + line.len());
                line_chars.push(chars);
            }
        }
        Self {
            line_bytes,
            line_chars,
            text_len: text.len(),
            max_cols: max_cols.min(MAX_SHOWN + 1),
            spans,
            sel: (0, 0),
            drag: None,
        }
    }

    pub fn line_count(&self) -> usize {
        self.line_bytes.len()
    }

    /// The line containing byte `byte`.
    pub fn line_of(&self, byte: usize) -> usize {
        self.line_bytes.partition_point(|&s| s <= byte) - 1
    }

    /// Byte where `line` starts (the text's end past the last line).
    pub fn line_start(&self, line: usize) -> usize {
        self.line_bytes.get(line).copied().unwrap_or(self.text_len)
    }

    /// Bytes of `line` without its line break.
    pub fn line_range(&self, text: &str, line: usize) -> Range<usize> {
        let start = self.line_start(line);
        let mut end = self.line_start(line + 1);
        while end > start && matches!(text.as_bytes()[end - 1], b'\n' | b'\r') {
            end -= 1;
        }
        start..end
    }

    /// Char index -> byte offset.
    pub fn byte_of(&self, text: &str, chars: usize) -> usize {
        let line = self.line_chars.partition_point(|&s| s <= chars) - 1;
        let (start, end) = (self.line_start(line), self.line_start(line + 1));
        text[start..end]
            .char_indices()
            .nth(chars - self.line_chars[line])
            .map_or(end, |(i, _)| start + i)
    }

    /// Byte offset -> char index.
    pub fn char_of(&self, text: &str, byte: usize) -> usize {
        let byte = byte.min(self.text_len);
        let line = self.line_of(byte);
        self.line_chars[line] + text[self.line_start(line)..byte].chars().count()
    }

    /// The part of `line` shown (cut at [`MAX_SHOWN`] chars), and whether it
    /// was cut.
    fn shown(&self, text: &str, line: usize) -> (Range<usize>, bool) {
        let r = self.line_range(text, line);
        match text[r.clone()].char_indices().nth(MAX_SHOWN) {
            Some((i, _)) => (r.start..r.start + i, true),
            None => (r, false),
        }
    }

    /// The layout of what's shown of `line`, highlighted.
    fn line_job(&self, text: &str, line: usize, theme: &Theme, weak: egui::Color32) -> LayoutJob {
        let (r, cut) = self.shown(text, line);
        let first = self.spans.partition_point(|(s, _)| s.end <= r.start);
        let spans: Vec<Span> = self.spans[first..]
            .iter()
            .take_while(|(s, _)| s.start < r.end)
            .map(|(s, k)| {
                (
                    s.start.max(r.start) - r.start..s.end.min(r.end) - r.start,
                    *k,
                )
            })
            .collect();
        let mut job = highlight::layout_job(&text[r], &spans, &[], theme);
        if cut {
            let format = TextFormat {
                font_id: theme.font.clone(),
                line_height: Some(theme.line_height),
                color: weak,
                ..Default::default()
            };
            job.append(" …", 0.0, format);
        }
        job
    }
}

/// Show `doc` (which has a view) with its find bar on top, if open.
pub fn show(ui: &mut Ui, doc: &mut Document, theme: &Theme, last_query: &mut String) {
    let id = edit_id(doc.id);
    // Editing commands don't apply here.
    doc.pending_reindent = false;
    doc.pending_comment = false;
    if let Some(text) = &doc.placeholder {
        let text = format!("({text})");
        placeholder(ui, doc, &text, theme);
        return;
    }
    if let Some(replace) = doc.pending_find.take() {
        let sel = doc.selection(ui.ctx());
        find::open(doc, sel, replace, last_query);
    }
    find::show(ui, doc, id, last_query);

    let mut view = doc.view.take().expect("a viewer doc");
    let text = &doc.text;
    let focused = ui.memory(|m| m.has_focus(id));
    let bar_open = doc.find.is_some();
    if focused {
        // Keep the arrows (and Escape, while the find bar is open) here;
        // egui would move the focus on them.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: bar_open,
                    ..Default::default()
                },
            );
        });
        if bar_open && super::take_escape(ui) {
            doc.find = None;
        }
    }

    let before = view.sel;
    // A jump (Go to Definition, Back, find, Go to line) sets the selection.
    let jump = doc.jump.take();
    if let Some(j) = jump {
        let caret = view.byte_of(text, j.cursor);
        view.sel = (j.anchor.map_or(caret, |a| view.byte_of(text, a)), caret);
        if j.focus {
            ui.memory_mut(|m| m.request_focus(id));
        }
    }
    let row_h = theme.line_height;
    let char_w = ui.ctx().fonts_mut(|f| f.glyph_width(&theme.font, '0'));
    let digits = view.line_count().to_string().len().max(3);
    let gutter_w = digits as f32 * char_w + 22.0;
    let weak = ui.visuals().weak_text_color();
    let layout = |ui: &Ui, view: &View, line: usize| {
        ui.ctx()
            .fonts_mut(|f| f.layout_job(view.line_job(text, line, theme, weak)))
    };
    let page = (ui.available_height() / row_h).max(1.0) as usize;
    let keys_moved = focused && move_keys(ui, &mut view, text, page);
    let mut scroll_area = egui::ScrollArea::both()
        .id_salt(("editor-scroll", doc.id))
        .auto_shrink([false, false]);
    if let Some(offset) = jump.and_then(|j| j.scroll) {
        scroll_area = scroll_area.scroll_offset(offset);
    }
    let matches: &[Range<usize>] = doc.find.as_ref().map_or(&[], |b| b.matches());
    let scrolled = scroll_area.show_viewport(ui, |ui, viewport| {
        let lines = view.line_count();
        let size = Vec2::new(
            gutter_w + view.max_cols as f32 * char_w + 24.0,
            TOP * 2.0 + lines as f32 * row_h,
        )
        .max(ui.available_size());
        let rect = Rect::from_min_size(ui.max_rect().min, size);
        ui.allocate_rect(rect, Sense::hover());
        let response = ui.interact(rect, id, Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::accesskit::Role::Document,
                true,
                format!("Viewer: {}", doc.file_name()),
            )
        });
        let origin = rect.min;
        let text_x = origin.x + gutter_w;
        // Rows are placed relative to the top of the view, in f64: with
        // millions of rows, `origin.y + line * row_h` adds two huge f32s
        // and the rows come out unevenly spaced.
        let (view_top, scrolled) = (ui.clip_rect().top(), f64::from(viewport.min.y));
        let row_top = |line: usize| {
            let y = f64::from(TOP) + line as f64 * f64::from(row_h) - scrolled;
            view_top + y as f32
        };
        let row_at = |y: f32| {
            let content_y = f64::from(y - view_top) + scrolled - f64::from(TOP);
            ((content_y / f64::from(row_h)).floor().max(0.0) as usize).min(lines - 1)
        };
        // The byte under the pointer.
        let byte_at = |ui: &Ui, view: &View, p: Pos2| {
            let line = row_at(p.y);
            let (r, _) = view.shown(text, line);
            let galley = layout(ui, view, line);
            let c = galley
                .cursor_from_pos(Vec2::new(p.x - text_x, row_h / 2.0))
                .index
                .0;
            text[r.clone()]
                .char_indices()
                .nth(c)
                .map_or(r.end, |(i, _)| r.start + i)
        };

        // --- mouse ------------------------------------------------------
        let (pressed, shift, pointer) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.modifiers.shift,
                i.pointer.interact_pos(),
            )
        });
        if let Some(p) = pointer {
            let in_gutter = p.x < text_x - 6.0;
            if pressed && response.contains_pointer() {
                ui.memory_mut(|m| m.request_focus(id));
                if in_gutter {
                    let line = row_at(p.y);
                    view.drag = Some(Drag::Lines(line));
                    view.sel = (view.line_start(line), view.line_start(line + 1));
                } else {
                    let b = byte_at(ui, &view, p);
                    view.drag = Some(Drag::Text);
                    view.sel = if shift { (view.sel.0, b) } else { (b, b) };
                }
            } else if response.dragged() {
                match view.drag {
                    Some(Drag::Text) => view.sel.1 = byte_at(ui, &view, p),
                    Some(Drag::Lines(from)) => {
                        let to = row_at(p.y);
                        view.sel = if to >= from {
                            (view.line_start(from), view.line_start(to + 1))
                        } else {
                            (view.line_start(from + 1), view.line_start(to))
                        };
                    }
                    None => {}
                }
                // Past the top or bottom: scroll along.
                let clip = ui.clip_rect();
                if p.y < clip.top() || p.y > clip.bottom() {
                    ui.scroll_to_rect_animation(
                        Rect::from_center_size(p, Vec2::new(1.0, row_h)),
                        None,
                        egui::style::ScrollAnimation::none(),
                    );
                    ui.ctx().request_repaint();
                }
            }
            if response.double_clicked() && !in_gutter {
                view.sel = word_at(text, byte_at(ui, &view, p));
            }
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            view.drag = None;
        }
        if focused && copy_pressed(ui) {
            let (a, b) = sorted(view.sel);
            if a < b {
                ui.ctx().copy_text(text[a..b].to_owned());
            }
        }

        // --- paint the visible rows -------------------------------------
        let painter = ui.painter();
        let clip = ui.clip_rect();
        painter.rect_filled(clip, 0.0, theme.read_only_bg);
        let gutter = Rect::from_x_y_ranges(origin.x..=text_x - 6.0, clip.y_range());
        painter.rect_filled(gutter, 0.0, ui.visuals().faint_bg_color);
        let first = row_at(view_top);
        let last = row_at(view_top + viewport.height());
        let (sa, sb) = sorted(view.sel);
        let caret_line = view.line_of(view.sel.1);
        let select = ui.visuals().selection.bg_fill;
        let (all, current) = find::match_colors(theme.dark);
        let current_match = find::current_match(matches, view.sel.1);
        for line in first..=last {
            let top = row_top(line);
            let galley = layout(ui, &view, line);
            let (r, _) = view.shown(text, line);
            // x of byte `b` (within this line) on screen.
            let x_of = |b: usize| {
                let c = text[r.start..b.clamp(r.start, r.end)].chars().count();
                text_x + galley.pos_from_cursor(CCursor::new(c)).left()
            };
            let band = |a: f32, b: f32| Rect::from_x_y_ranges(a..=b, top..=top + row_h);
            // Selection: to the end of the row if it goes on past it.
            let next = view.line_start(line + 1);
            if sa < next && sb > r.start {
                let right = if sb > r.end {
                    x_of(r.end) + char_w
                } else {
                    x_of(sb)
                };
                painter.rect_filled(band(x_of(sa), right), 0.0, select);
            }
            // Find matches on this row.
            let from = matches.partition_point(|m| m.end <= r.start);
            for (i, m) in matches.iter().enumerate().skip(from) {
                if m.start > r.end {
                    break;
                }
                let color = if Some(i) == current_match {
                    current
                } else {
                    all
                };
                let right = x_of(m.end).max(x_of(m.start) + char_w * 0.5);
                painter.rect_filled(band(x_of(m.start), right), 2.0, color);
            }
            painter.galley(Pos2::new(text_x, top), galley, theme.plain);
            let number_color = if line == caret_line {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            paint_line_number(
                painter,
                text_x - 12.0,
                top + row_h / 2.0,
                line,
                theme,
                number_color,
            );
        }
        // The caret, and keeping it in view after a jump or a key.
        let galley = layout(ui, &view, caret_line);
        let (r, _) = view.shown(text, caret_line);
        let c = text[r.start..view.sel.1.clamp(r.start, r.end)]
            .chars()
            .count();
        let caret = galley
            .pos_from_cursor(CCursor::new(c))
            .translate(Vec2::new(text_x, row_top(caret_line)));
        if focused {
            painter.line_segment(
                [caret.left_top(), caret.left_bottom()],
                Stroke::new(2.0, ui.visuals().text_cursor.stroke.color),
            );
        }
        let jumped = jump.is_some_and(|j| j.scroll.is_none());
        if jumped || keys_moved {
            let centre = jump.is_some_and(|j| j.focus);
            ui.scroll_to_rect_animation(
                caret.expand2(Vec2::new(char_w * 2.0, 0.0)),
                centre.then_some(egui::Align::Center),
                egui::style::ScrollAnimation::none(),
            );
        }
        // egui keeps a just-closed modal's layer for a frame and drops
        // focus behind it: apply a focusing jump again next frame.
        if let Some(j) = jump.filter(|j| j.focus)
            && ui.ctx().memory(|m| m.top_modal_layer().is_some())
        {
            Some(j)
        } else {
            None
        }
    });
    doc.scroll = scrolled.state.clamped_offset();
    if let Some(again) = scrolled.inner {
        doc.jump = Some(again);
    }
    if view.sel != before || doc.cursor.is_none() {
        doc.cursor_char = view.char_of(&doc.text, view.sel.1);
        let line = view.line_of(view.sel.1);
        let col = doc.text[view.line_start(line)..view.sel.1].chars().count();
        doc.cursor = Some((line + 1, col + 1));
    }
    doc.view = Some(view);
}

/// A file whose text isn't shown: `text` (e.g. "(binary)") where the text
/// would be, nothing else.
fn placeholder(ui: &mut Ui, doc: &mut Document, text: &str, theme: &Theme) {
    doc.pending_find = None;
    doc.jump = None;
    let rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(rect, 0.0, theme.read_only_bg);
    let response = ui.allocate_rect(rect, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Document, true, text));
    ui.painter().text(
        rect.min + Vec2::new(12.0, TOP),
        egui::Align2::LEFT_TOP,
        text,
        theme.font.clone(),
        ui.visuals().weak_text_color(),
    );
}

fn sorted((a, b): (usize, usize)) -> (usize, usize) {
    (a.min(b), a.max(b))
}

/// ⌘/Ctrl+C (egui sends it as `Event::Copy`; Cut copies too).
fn copy_pressed(ui: &Ui) -> bool {
    ui.input(|i| {
        i.events
            .iter()
            .any(|e| matches!(e, Event::Copy | Event::Cut))
    })
}

/// The word (identifier) around byte `at`, or the character there.
fn word_at(text: &str, at: usize) -> (usize, usize) {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map_or(at, |(i, _)| i);
    let end = text[at..]
        .char_indices()
        .find(|(_, c)| !is_word(*c))
        .map_or(text.len(), |(i, _)| at + i);
    if start == end {
        return (
            at,
            text[at..].chars().next().map_or(at, |c| at + c.len_utf8()),
        );
    }
    (start, end)
}

/// Caret keys: arrows, Home/End, PageUp/PageDown (Shift extends), ⌘/Ctrl+A,
/// ⌘/Ctrl+Home/End. True if the caret moved.
fn move_keys(ui: &Ui, view: &mut View, text: &str, page: usize) -> bool {
    let mut moved = false;
    let keys: Vec<(Key, egui::Modifiers)> = ui.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => Some((*key, *modifiers)),
                _ => None,
            })
            .collect()
    });
    for (key, mods) in keys {
        let caret = view.sel.1;
        let line = view.line_of(caret);
        let col = text[view.line_start(line)..caret].chars().count();
        let at = |view: &View, line: usize| {
            let r = view.line_range(text, line);
            text[r.clone()]
                .char_indices()
                .nth(col)
                .map_or(r.end, |(i, _)| r.start + i)
        };
        let last = view.line_count() - 1;
        let to = match key {
            Key::A if mods.command => {
                view.sel = (0, text.len());
                moved = true;
                continue;
            }
            Key::ArrowUp => at(view, line.saturating_sub(1)),
            Key::ArrowDown => at(view, (line + 1).min(last)),
            Key::PageUp => at(view, line.saturating_sub(page)),
            Key::PageDown => at(view, (line + page).min(last)),
            Key::ArrowLeft if !mods.alt && !mods.command => text[..caret]
                .chars()
                .next_back()
                .map_or(caret, |c| caret - c.len_utf8()),
            Key::ArrowRight if !mods.alt && !mods.command => text[caret..]
                .chars()
                .next()
                .map_or(caret, |c| caret + c.len_utf8()),
            Key::Home if mods.command => 0,
            Key::End if mods.command => text.len(),
            Key::Home => view.line_start(line),
            Key::End => view.line_range(text, line).end,
            _ => continue,
        };
        view.sel = if mods.shift {
            (view.sel.0, to)
        } else {
            (to, to)
        };
        moved = true;
    }
    moved
}
