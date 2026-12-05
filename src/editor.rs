//! The code editor widget: egui `TextEdit` with a highlighting layouter, a
//! line-number/diagnostic gutter painted into its left margin, squiggles
//! under diagnostic ranges and hover tooltips. Indentation keys (Enter,
//! Tab, Shift+Tab, `}`) and the reindent command are handled here before
//! `TextEdit` sees them (see `indent.rs`).

use std::sync::Arc;

use egui::text::CCursor;
use egui::text_selection::CCursorRange;
use egui::widgets::text_edit::TextEditState;
use egui::{
    Align2, Color32, Event, Galley, Id, Key, Margin, Pos2, Rect, Shape, Stroke, TextBuffer, Ui,
    Vec2,
};

use crate::diagnostics::{Diagnostic, LineIndex, Severity, byte_index, char_index};
use crate::document::Document;
use crate::highlight::{Highlighter, Theme};
use crate::indent;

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
            let reindent = std::mem::take(&mut doc.pending_reindent);
            let indented = handle_indent_keys(ui, edit_id, &mut text, reindent, theme.tab_width);
            let output = {
                let mut layouter = |ui: &Ui, buf: &dyn TextBuffer, _wrap: f32| -> Arc<Galley> {
                    let job = doc.layout_job(buf.as_str(), hl, theme);
                    ui.ctx().fonts_mut(|f| f.layout_job((*job).clone()))
                };
                egui::TextEdit::multiline(&mut text)
                    .id(edit_id)
                    .code_editor()
                    .lock_focus(true)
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
            doc.text = text;
            changed = indented || output.response.changed();
            let _ = output
                .response
                .response
                .clone()
                .accessible_name(format!("Editor: {}", doc.file_name()));

            if let Some(range) = &output.cursor_range {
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

    let mut state = TextEditState::load(ui.ctx(), edit_id).unwrap_or_default();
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
    let range = if sel.0 == sel.1 {
        CCursorRange::one(CCursor::new(sel.0))
    } else {
        CCursorRange::two(CCursor::new(sel.0), CCursor::new(sel.1))
    };
    state.cursor.set_char_range(Some(range));
    state.store(ui.ctx(), edit_id);
    true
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
