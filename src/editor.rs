//! The code editor widget: egui `TextEdit` with a highlighting layouter, a
//! line-number/diagnostic gutter painted into its left margin, squiggles
//! under diagnostic ranges and hover tooltips. Indentation keys (Enter,
//! Tab, Shift+Tab, `}`) and the reindent command are handled here before
//! `TextEdit` sees them (see `indent.rs`). Completion (ghost text + list,
//! see `completion.rs`) also lives here; `App` sends the clangd requests.

use std::sync::Arc;

use egui::text::CCursor;
use egui::text_selection::CCursorRange;
use egui::widgets::text_edit::TextEditState;
use egui::{
    Align2, Color32, Event, Galley, Id, Key, Margin, Pos2, Rect, Shape, Stroke, TextBuffer, Ui,
    Vec2,
};

use crate::completion::{self, Session, Trigger};
use crate::diagnostics::{Diagnostic, LineIndex, Severity, byte_index, char_index};
use crate::document::Document;
use crate::highlight::{self, Highlighter, Theme};
use crate::indent;

/// Rows visible in the completion list before it scrolls.
const COMPLETION_ROWS: f32 = 8.0;

pub fn severity_color(s: Severity, dark: bool) -> Color32 {
    match (s, dark) {
        (Severity::Error, true) => Color32::from_rgb(0xf1, 0x4c, 0x4c),
        (Severity::Error, false) => Color32::from_rgb(0xcd, 0x31, 0x31),
        (Severity::Warning, true) => Color32::from_rgb(0xcc, 0xa7, 0x00),
        (Severity::Warning, false) => Color32::from_rgb(0xa0, 0x6e, 0x00),
        (Severity::Information, true) => Color32::from_rgb(0x37, 0x94, 0xff),
        (Severity::Information, false) => Color32::from_rgb(0x1a, 0x6f, 0xd8),
        (Severity::Hint, _) => Color32::from_gray(0x90),
    }
}

/// Show the editor for `doc`. Returns true if the text changed.
pub fn show(ui: &mut Ui, doc: &mut Document, hl: &mut Highlighter, theme: &Theme) -> bool {
    let line_count = doc.text.matches('\n').count() + 1;
    let digits = line_count.to_string().len().max(3);
    let char_w = ui.ctx().fonts_mut(|f| f.glyph_width(&theme.font, '0'));
    let gutter_w = digits as f32 * char_w + 22.0;

    let mut changed = false;
    egui::ScrollArea::both()
        .id_salt(("editor-scroll", doc.id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Take the text out so the layouter can borrow the document
            // (for its highlight cache) while TextEdit edits the string.
            let mut text = std::mem::take(&mut doc.text);
            let edit_id = Id::unique(("editor", doc.id));
            let popup_id = Id::unique(("completion", doc.id));
            let focused = ui.memory(|m| m.has_focus(edit_id));
            if !focused {
                doc.completion = None;
                doc.completion_wanted = None;
            }
            let typed: String = ui.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        Event::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect()
            });
            let popup_open = focused && visible_items(&text, cursor_of(ui, edit_id), doc).is_some();
            let completed = focused
                && handle_completion_keys(
                    ui,
                    edit_id,
                    &mut text,
                    &mut doc.completion,
                    &mut doc.completion_wanted,
                );
            let reindent = std::mem::take(&mut doc.pending_reindent);
            let indented = handle_indent_keys(ui, edit_id, &mut text, reindent, theme.tab_width);

            // Clicking the completion list must not take focus from the editor.
            let pointer_on_popup = popup_open
                && ui
                    .ctx()
                    .pointer_interact_pos()
                    .and_then(|p| ui.ctx().layer_id_at(p))
                    == Some(egui::LayerId::new(egui::Order::Foreground, popup_id));
            let surrender = ui.ctx().options(|o| o.input_options.surrender_focus_on);
            if pointer_on_popup {
                ui.ctx().options_mut(|o| {
                    o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Never;
                });
            }
            let output = {
                let mut layouter = |ui: &Ui, buf: &dyn TextBuffer, _wrap: f32| -> Arc<Galley> {
                    let job = doc.layout_job(buf.as_str(), hl, theme);
                    ui.ctx().fonts_mut(|f| f.layout_job((*job).clone()))
                };
                let edit = egui::TextEdit::multiline(&mut text)
                    .id(edit_id)
                    .code_editor()
                    .lock_focus(true);
                // While the list is open, Escape closes it instead of
                // unfocusing the editor.
                let filter = egui::EventFilter {
                    escape: popup_open,
                    ..edit.get_event_filter()
                };
                edit.event_filter(filter)
                    .desired_width(f32::INFINITY)
                    .min_size(ui.available_size())
                    .frame(
                        egui::Frame::NONE
                            .fill(ui.visuals().extreme_bg_color)
                            .inner_margin(Margin {
                                left: gutter_w as i8,
                                right: 8,
                                top: 4,
                                bottom: 4,
                            }),
                    )
                    .layouter(&mut layouter)
                    .show(ui)
            };
            ui.ctx()
                .options_mut(|o| o.input_options.surrender_focus_on = surrender);
            doc.text = text;
            changed = completed || indented || output.response.changed();
            let _ = output
                .response
                .response
                .clone()
                .accessible_name(format!("Editor: {}", doc.file_name()));

            if let Some(range) = &output.cursor_range {
                doc.cursor_char = range.primary.index.0;
                let byte = byte_index(&doc.text, range.primary.index.0);
                let index = LineIndex::new(&doc.text);
                let line = index.line_of(byte);
                let col = doc.text[index.line_range(&doc.text, line).start..byte]
                    .chars()
                    .count();
                doc.cursor = Some((line + 1, col + 1));
            }

            let galley = &output.galley;
            let origin = output.galley_pos;
            let resp_rect = output.response.rect;

            // --- completion: keep the session in step, ask for suggestions,
            // draw ghost text + list ------------------------------------------
            if output.response.response.has_focus() && !completed {
                let text_changed = indented || output.response.changed();
                update_completion(doc, &typed, text_changed);
            }
            let cursor = doc.cursor_char;
            let cursor_rect = galley
                .pos_from_cursor(CCursor::new(cursor))
                .translate(origin.to_vec2());
            // Hidden (not closed) while the cursor is scrolled out of view.
            let cursor_in_view = output
                .text_clip_rect
                .intersect(ui.clip_rect())
                .contains(cursor_rect.center());
            if output.response.response.has_focus()
                && cursor_in_view
                && let Some((prefix, vis)) = visible_items(&doc.text, cursor, doc)
            {
                let session = doc.completion.as_mut().expect("visible implies a session");
                session.selected = session.selected.min(vis.len() - 1);
                let item = &session.items[vis[session.selected]];

                // Ghost text only at the end of a line, where it can't cover code.
                let byte = byte_index(&doc.text, cursor);
                let at_eol = doc.text[byte..].starts_with(['\n', '\r']) || byte == doc.text.len();
                if at_eol && let Some(ghost) = completion::ghost(&doc.text, cursor, &prefix, item) {
                    ui.painter_at(output.text_clip_rect.intersect(ui.clip_rect()))
                        .text(
                            cursor_rect.left_top(),
                            Align2::LEFT_TOP,
                            ghost,
                            theme.font.clone(),
                            ui.visuals().weak_text_color(),
                        );
                }

                // Line the list's labels up under the start of the word.
                let word_x = galley
                    .pos_from_cursor(CCursor::new(session.start))
                    .translate(origin.to_vec2())
                    .left();
                let anchor = Rect::from_x_y_ranges(word_x..=word_x, cursor_rect.y_range());
                if let Some(clicked) =
                    completion_list(ui, popup_id, anchor, session, &vis, theme, char_w)
                {
                    let edit = completion::accept(
                        &doc.text,
                        session.start,
                        cursor,
                        &session.items[clicked],
                    );
                    doc.text = edit.text;
                    set_cursor(ui, edit_id, edit.cursor);
                    ui.memory_mut(|m| m.request_focus(edit_id));
                    doc.completion = None;
                    doc.completion_wanted = None;
                    changed = true;
                }
            }

            let index = LineIndex::new(&doc.text);

            // --- gutter: line numbers + diagnostic markers -----------------
            let gutter_rect = Rect::from_min_max(
                resp_rect.min,
                Pos2::new(resp_rect.min.x + gutter_w - 6.0, resp_rect.max.y),
            );
            let painter = ui.painter_at(gutter_rect.intersect(ui.clip_rect()));
            painter.rect_filled(gutter_rect, 0.0, ui.visuals().faint_bg_color);
            let mut worst: Vec<Option<Severity>> = vec![None; index.line_count()];
            for d in &doc.diagnostics {
                if let Some(slot) = worst.get_mut(d.start.line as usize) {
                    *slot = Some(slot.map_or(d.severity, |s| s.min(d.severity)));
                }
            }
            let cursor_line = doc.cursor.map(|(l, _)| l - 1);
            let visible = ui.clip_rect();
            for (i, row) in galley.rows.iter().enumerate() {
                let row_rect = row.rect().translate(origin.to_vec2());
                if row_rect.bottom() < visible.top() || row_rect.top() > visible.bottom() {
                    continue;
                }
                let color = if Some(i) == cursor_line {
                    ui.visuals().strong_text_color()
                } else {
                    ui.visuals().weak_text_color()
                };
                painter.text(
                    Pos2::new(gutter_rect.right() - 6.0, row_rect.top()),
                    Align2::RIGHT_TOP,
                    (i + 1).to_string(),
                    theme.font.clone(),
                    color,
                );
                if let Some(Some(sev)) = worst.get(i) {
                    painter.circle_filled(
                        Pos2::new(gutter_rect.left() + 7.0, row_rect.center().y),
                        3.5,
                        severity_color(*sev, theme.dark),
                    );
                }
            }

            // --- squiggles under diagnostic ranges ---------------------------
            let text_painter = ui.painter_at(output.text_clip_rect.intersect(ui.clip_rect()));
            let mut hit_boxes: Vec<(Rect, usize)> = Vec::new();
            for (di, d) in doc.diagnostics.iter().enumerate() {
                for rect in diagnostic_rects(&doc.text, &index, galley, d, char_w) {
                    let rect = rect.translate(origin.to_vec2());
                    squiggle(&text_painter, rect, severity_color(d.severity, theme.dark));
                    hit_boxes.push((rect, di));
                }
                // Whole gutter row as a hover target too.
                if let Some(row) = galley.rows.get(d.start.line as usize) {
                    let r = row.rect().translate(origin.to_vec2());
                    hit_boxes.push((
                        Rect::from_x_y_ranges(gutter_rect.x_range(), r.y_range()),
                        di,
                    ));
                }
            }

            // --- hover tooltip ------------------------------------------------
            let hover = output.response.response.clone();
            if let Some(pos) = hover.hover_pos() {
                let hits: Vec<&Diagnostic> = hit_boxes
                    .iter()
                    .filter(|(r, _)| r.expand2(Vec2::new(0.0, 2.0)).contains(pos))
                    .map(|(_, i)| &doc.diagnostics[*i])
                    .collect();
                if !hits.is_empty() {
                    hover.on_hover_ui_at_pointer(|ui| {
                        ui.set_max_width(520.0);
                        for d in hits {
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(
                                    severity_color(d.severity, theme.dark),
                                    severity_label(d),
                                );
                                ui.label(&d.message);
                                let origin = match (&d.source, &d.code) {
                                    (Some(s), Some(c)) => format!("{s}({c})"),
                                    (Some(s), None) => s.clone(),
                                    (None, Some(c)) => c.clone(),
                                    (None, None) => String::new(),
                                };
                                if !origin.is_empty() {
                                    ui.weak(origin);
                                }
                            });
                        }
                    });
                }
            }
        });
    changed
}

enum IndentAction {
    Newline,
    Tab,
    ShiftTab,
    CloseBrace,
}

/// Apply smart-indent keys (and a pending reindent) to `text` before the
/// `TextEdit` runs. Handled events are removed from the input so `TextEdit`
/// does not also act on them. Returns true if the text changed.
fn handle_indent_keys(
    ui: &mut Ui,
    edit_id: Id,
    text: &mut String,
    reindent: bool,
    tab_width: usize,
) -> bool {
    let focused = ui.memory(|m| m.has_focus(edit_id));
    if !focused && !reindent {
        return false;
    }
    let mut actions = Vec::new();
    if focused {
        ui.input_mut(|input| {
            input.events.retain(|event| {
                let action = match event {
                    Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.is_none() => Some(IndentAction::Newline),
                    Event::Key {
                        key: Key::Tab,
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.command && !modifiers.ctrl && !modifiers.alt => {
                        Some(if modifiers.shift {
                            IndentAction::ShiftTab
                        } else {
                            IndentAction::Tab
                        })
                    }
                    Event::Text(t) if t == "}" => Some(IndentAction::CloseBrace),
                    _ => None,
                };
                match action {
                    Some(a) => {
                        actions.push(a);
                        false
                    }
                    None => true,
                }
            });
        });
    }
    if actions.is_empty() && !reindent {
        return false;
    }

    let state = TextEditState::load(ui.ctx(), edit_id).unwrap_or_default();
    let mut sel = state
        .cursor
        .char_range()
        .map(|r| {
            let [a, b] = r.sorted_cursors();
            (a.index.0, b.index.0)
        })
        .unwrap_or((0, 0));
    let apply = |edit: indent::Edit, text: &mut String, sel: &mut (usize, usize)| {
        *text = edit.text;
        *sel = edit.cursor;
    };
    for action in actions {
        let edit = match action {
            IndentAction::Newline => indent::newline(text, sel, tab_width),
            IndentAction::Tab => indent::tab(text, sel, tab_width),
            IndentAction::ShiftTab => indent::shift_tab(text, sel, tab_width),
            IndentAction::CloseBrace => indent::close_brace(text, sel),
        };
        apply(edit, text, &mut sel);
    }
    if reindent {
        let edit = indent::reindent(text, sel, tab_width);
        apply(edit, text, &mut sel);
        ui.memory_mut(|m| m.request_focus(edit_id));
    }
    set_cursor(ui, edit_id, sel);
    true
}

/// The editor's cursor (char index) as egui stored it last frame.
fn cursor_of(ui: &Ui, edit_id: Id) -> usize {
    TextEditState::load(ui.ctx(), edit_id)
        .and_then(|s| s.cursor.char_range())
        .map_or(0, |r| r.primary.index.0)
}

/// Write the editor's cursor/selection (char indices).
fn set_cursor(ui: &Ui, edit_id: Id, sel: (usize, usize)) {
    let mut state = TextEditState::load(ui.ctx(), edit_id).unwrap_or_default();
    let range = if sel.0 == sel.1 {
        CCursorRange::one(CCursor::new(sel.0))
    } else {
        CCursorRange::two(CCursor::new(sel.0), CCursor::new(sel.1))
    };
    state.cursor.set_char_range(Some(range));
    state.store(ui.ctx(), edit_id);
}

/// The typed prefix and the indices of the suggestions to show, if the
/// document has a session with matching suggestions at `cursor`.
fn visible_items(text: &str, cursor: usize, doc: &Document) -> Option<(String, Vec<usize>)> {
    let session = doc.completion.as_ref()?;
    if !completion::prefix_ok(text, session.start, cursor) {
        return None;
    }
    let prefix = text[byte_index(text, session.start)..byte_index(text, cursor)].to_string();
    let vis = completion::visible(&session.items, &prefix);
    (!vis.is_empty()).then_some((prefix, vis))
}

/// Completion keys, handled before `TextEdit` (and before the indent keys,
/// so Tab accepts a suggestion instead of indenting). Ctrl+Space always asks
/// for suggestions; Tab, ↑/↓ and Escape act only while the list shows.
/// Returns true if a suggestion was inserted.
fn handle_completion_keys(
    ui: &mut Ui,
    edit_id: Id,
    text: &mut String,
    session: &mut Option<Session>,
    wanted: &mut Option<Trigger>,
) -> bool {
    let cursor = cursor_of(ui, edit_id);
    let vis = session.as_ref().and_then(|s| {
        if !completion::prefix_ok(text, s.start, cursor) {
            return None;
        }
        let prefix = &text[byte_index(text, s.start)..byte_index(text, cursor)];
        let vis = completion::visible(&s.items, prefix);
        (!vis.is_empty()).then_some(vis)
    });
    let (mut manual, mut accept, mut close) = (false, false, false);
    let (mut down, mut up) = (0usize, 0usize);
    ui.input_mut(|input| {
        let manual_pressed = input.events.iter().any(|e| {
            matches!(e, Event::Key { key: Key::Space, pressed: true, modifiers, .. }
                if modifiers.ctrl && !modifiers.alt && !modifiers.shift)
        });
        input.events.retain(|e| {
            let Event::Key {
                key,
                pressed,
                modifiers,
                ..
            } = e
            else {
                // The space that may come along with Ctrl+Space.
                return !(manual_pressed && matches!(e, Event::Text(t) if t == " "));
            };
            if *key == Key::Space && modifiers.ctrl && !modifiers.alt && !modifiers.shift {
                manual |= *pressed;
                return false;
            }
            if vis.is_none() || !modifiers.is_none() {
                return true;
            }
            match key {
                Key::Tab => accept |= *pressed,
                Key::ArrowDown => down += usize::from(*pressed),
                Key::ArrowUp => up += usize::from(*pressed),
                Key::Escape => close |= *pressed,
                _ => return true,
            }
            false
        });
    });

    if manual {
        if session.is_none() {
            *session = Some(Session::waiting(completion::ident_start(text, cursor)));
        }
        *wanted = Some(Trigger {
            cursor,
            character: None,
        });
    }
    let (Some(vis), Some(s)) = (vis, session.as_mut()) else {
        return false;
    };
    if close {
        *session = None;
        *wanted = None;
        return false;
    }
    if down != up {
        let len = vis.len();
        s.selected = (s.selected.min(len - 1) + down + len * up - up % len) % len;
        s.scroll_to_selected = true;
    }
    if accept {
        let item = &s.items[vis[s.selected.min(vis.len() - 1)]];
        let edit = completion::accept(text, s.start, cursor, item);
        *text = edit.text;
        set_cursor(ui, edit_id, edit.cursor);
        *session = None;
        *wanted = None;
        return true;
    }
    false
}

/// After `TextEdit` ran: open, refresh or close the completion session for
/// what was typed, and record a request for `App` to send.
fn update_completion(doc: &mut Document, typed: &str, text_changed: bool) {
    let text = &doc.text;
    let cursor = doc.cursor_char;
    let byte = byte_index(text, cursor);
    let session_ok = doc
        .completion
        .as_ref()
        .is_some_and(|s| completion::prefix_ok(text, s.start, cursor));
    if !text_changed {
        // Only the cursor moved: close if it left the word.
        if !session_ok {
            doc.completion = None;
            doc.completion_wanted = None;
        }
        return;
    }
    let before = |n: usize| text[..byte].chars().rev().nth(n);
    enum Step {
        /// Keep the session, ask again for the longer/shorter prefix.
        Refresh(Option<char>),
        /// Start a new session at `start`.
        Open(usize, Option<char>),
        Close,
    }
    let step = match typed.chars().last() {
        Some(c) if completion::is_ident_char(c) => {
            let start = completion::ident_start(text, cursor);
            let digit = text[byte_index(text, start)..].starts_with(|c: char| c.is_ascii_digit());
            if session_ok {
                Step::Refresh(None)
            } else if cursor - start >= completion::MIN_PREFIX && !digit {
                Step::Open(start, None)
            } else {
                Step::Close
            }
        }
        // Member access (not a float literal like `1.`) and `->`.
        Some('.') if !before(1).is_some_and(|c| c.is_ascii_digit()) => {
            Step::Open(cursor, Some('.'))
        }
        Some('>') if before(1) == Some('-') => Step::Open(cursor, Some('>')),
        Some('/') if session_ok && completion::is_include_line(text, byte) => {
            Step::Refresh(Some('/'))
        }
        Some(c @ ('"' | '<' | '/')) if completion::is_include_line(text, byte) => {
            Step::Open(cursor, Some(c))
        }
        // Backspace/delete/paste inside the word: refresh.
        None if session_ok => Step::Refresh(None),
        _ => Step::Close,
    };
    let character = match step {
        Step::Close => {
            doc.completion = None;
            doc.completion_wanted = None;
            return;
        }
        Step::Open(start, character) => {
            doc.completion = Some(Session::waiting(start));
            character
        }
        Step::Refresh(character) => {
            if let Some(s) = doc.completion.as_mut() {
                s.selected = 0;
            }
            character
        }
    };
    doc.completion_wanted = Some(Trigger { cursor, character });
}

/// The suggestion list under (or above) the cursor. Returns the index of a
/// clicked item.
fn completion_list(
    ui: &Ui,
    popup_id: Id,
    anchor: Rect,
    session: &mut Session,
    vis: &[usize],
    theme: &Theme,
    char_w: f32,
) -> Option<usize> {
    let pad = ui.spacing().button_padding;
    let margin = ui.style().spacing.menu_margin;
    let text_h = ui.ctx().fonts_mut(|f| f.row_height(&theme.font));
    let row_h =
        (text_h + 2.0 * pad.y).max(ui.spacing().interact_size.y) + ui.spacing().item_spacing.y;
    let list_h = row_h * COMPLETION_ROWS.min(vis.len() as f32) + 12.0;
    // Wide enough for the longest row (kind letter, label, detail), within limits.
    let chars = vis
        .iter()
        .map(|&i| {
            let it = &session.items[i];
            1 + it.label.chars().count() + it.detail.chars().count()
        })
        .max()
        .unwrap_or(0);
    let width = (chars as f32 * char_w + 24.0 + 2.0 * pad.x + 16.0).clamp(240.0, 720.0);
    // Shift left so the labels (after the kind letter) start at the word.
    let text_offset = f32::from(margin.left) + pad.x + char_w + 8.0;
    let below = anchor.bottom() + list_h <= ui.ctx().content_rect().bottom();
    let (pos, pivot) = if below {
        (
            anchor.left_bottom() + Vec2::new(-text_offset, 2.0),
            Align2::LEFT_TOP,
        )
    } else {
        (
            anchor.left_top() + Vec2::new(-text_offset, -2.0),
            Align2::LEFT_BOTTOM,
        )
    };
    let scroll = std::mem::take(&mut session.scroll_to_selected);
    let mut clicked = None;
    egui::Area::new(popup_id)
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .pivot(pivot)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(width);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                egui::ScrollArea::vertical()
                    .max_height(row_h * COMPLETION_ROWS)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (n, &i) in vis.iter().enumerate() {
                            let item = &session.items[i];
                            let row = completion_row(ui, item, theme);
                            let response = ui.add(
                                egui::Button::selectable(n == session.selected, row)
                                    .min_size(Vec2::new(ui.available_width(), 0.0)),
                            );
                            if n == session.selected && scroll {
                                response.scroll_to_me(None);
                            }
                            if response.clicked() {
                                clicked = Some(i);
                            }
                        }
                    });
            });
        });
    clicked
}

/// `f gpio_put(uint gpio, bool value)  void`, coloured like the code.
fn completion_row(ui: &Ui, item: &completion::Item, theme: &Theme) -> egui::text::LayoutJob {
    use completion::Kind as K;
    let kind_color = theme.color(match item.kind {
        K::Function => highlight::Kind::Function,
        K::Type => highlight::Kind::Type,
        K::Variable | K::Field => highlight::Kind::Property,
        K::Constant => highlight::Kind::Constant,
        K::Keyword => highlight::Kind::Keyword,
        K::File | K::Folder => highlight::Kind::String,
        K::Other => highlight::Kind::Preproc,
    });
    let fmt = |color: Color32| egui::TextFormat {
        font_id: theme.font.clone(),
        color,
        ..Default::default()
    };
    let mut job = egui::text::LayoutJob::default();
    job.append(item.kind.letter(), 0.0, fmt(kind_color));
    job.append(&item.label, 8.0, fmt(ui.visuals().text_color()));
    if !item.detail.is_empty() {
        job.append(&item.detail, 16.0, fmt(ui.visuals().weak_text_color()));
    }
    job
}

fn severity_label(d: &Diagnostic) -> &'static str {
    if d.is_include_error() {
        return "include error:";
    }
    match d.severity {
        Severity::Error => "error:",
        Severity::Warning => "warning:",
        Severity::Information => "info:",
        Severity::Hint => "hint:",
    }
}

/// Galley-relative rectangles (one per line) covering a diagnostic's range.
fn diagnostic_rects(
    text: &str,
    index: &LineIndex,
    galley: &Galley,
    d: &Diagnostic,
    char_w: f32,
) -> Vec<Rect> {
    let mut start = index.byte_of(text, d.start);
    let mut end = index.byte_of(text, d.end).max(start);
    if start == end {
        // Zero-width range: underline the identifier/character at the position.
        let rest = &text[start..];
        let word = rest
            .char_indices()
            .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
            .map_or(rest.len(), |(i, _)| i);
        end = start + word.max(rest.chars().next().map_or(0, char::len_utf8));
        if end == start && start > 0 {
            // At end of line: mark the previous character.
            start = text[..start].char_indices().last().map_or(0, |(i, _)| i);
        }
    }
    let first = index.line_of(start);
    let last = index.line_of(end.saturating_sub(1).max(start));
    let mut rects = Vec::new();
    for line in first..=last {
        let lr = index.line_range(text, line);
        let a = start.max(lr.start);
        let b = end.min(lr.end);
        let ra = galley.pos_from_cursor(CCursor::new(char_index(text, a)));
        let rb = galley.pos_from_cursor(CCursor::new(char_index(text, b)));
        let right = if rb.left() > ra.left() {
            rb.left()
        } else {
            ra.left() + char_w
        };
        rects.push(Rect::from_min_max(
            Pos2::new(ra.left(), ra.top()),
            Pos2::new(right, ra.bottom()),
        ));
    }
    rects
}

fn squiggle(painter: &egui::Painter, rect: Rect, color: Color32) {
    let y = rect.bottom() - 1.5;
    let step = 2.5;
    let amp = 1.5;
    let mut points = Vec::new();
    let mut x = rect.left();
    let mut up = true;
    while x <= rect.right() {
        points.push(Pos2::new(x, if up { y - amp } else { y + amp }));
        x += step;
        up = !up;
    }
    if points.len() >= 2 {
        painter.add(Shape::line(points, Stroke::new(1.2, color)));
    }
}
