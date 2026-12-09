//! The code editor widget: egui `TextEdit` with a highlighting layouter, a
//! line-number/diagnostic gutter painted into its left margin, squiggles
//! under diagnostic ranges and a diagnostic popup with selectable text. Indentation keys (Enter,
//! Tab, Shift+Tab, `}`) and the reindent command are handled here before
//! `TextEdit` sees them (see `indent.rs`). Completion (ghost text + list,
//! see `completion.rs`) also lives here; `App` sends the clangd requests.
//! The popups (diagnostics, completion list, parameter hint) are in `popups`.
//! Read-only documents use the viewer (`view`) instead.

pub mod find;
mod popups;
pub mod view;

use std::sync::Arc;

use egui::text::CCursor;
use egui::text_selection::CCursorRange;
use egui::widgets::text_edit::TextEditState;
use egui::{
    Align2, Color32, Event, Galley, Id, Key, Margin, Modifiers, Pos2, Rect, Shape, Stroke,
    TextBuffer, Ui, Vec2,
};

use crate::completion::{self, Session, Trigger};
use crate::diagnostics::{Diagnostic, LineIndex, Severity, byte_index, char_index};
use crate::document::{DocId, Document};
use crate::git;
use crate::highlight::{self, Highlighter, Theme};
use crate::indent;
use crate::signature::{self, Signature};
use crate::undo::Snapshot;

use popups::*;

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

/// Gutter colour of a change against HEAD (VS Code's).
pub fn change_color(kind: git::Kind, dark: bool) -> Color32 {
    let rgb = |c: u32| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
    match (kind, dark) {
        (git::Kind::Added, true) => rgb(0x487e02),
        (git::Kind::Added, false) => rgb(0x48985d),
        (git::Kind::Modified, true) => rgb(0x1b81a8),
        (git::Kind::Modified, false) => rgb(0x2090d3),
        (git::Kind::Deleted, true) => rgb(0xf14c4c),
        (git::Kind::Deleted, false) => rgb(0xe51400),
    }
}

/// The editor widget's id for `doc` (to give it keyboard focus).
pub fn edit_id(doc: DocId) -> Id {
    Id::unique(("editor", doc))
}

/// Show the editor for `doc` (with its find bar on top, if open). Returns
/// true if the text changed. `last_query` is shared by all find bars.
pub fn show(
    ui: &mut Ui,
    doc: &mut Document,
    hl: &mut Highlighter,
    theme: &Theme,
    last_query: &mut String,
) -> bool {
    let line_count = doc.text.matches('\n').count() + 1;
    let digits = line_count.to_string().len().max(3);
    let char_w = ui.ctx().fonts_mut(|f| f.glyph_width(&theme.font, '0'));
    let gutter_w = digits as f32 * char_w + 22.0;

    let edit_id = edit_id(doc.id);
    if let Some(replace) = doc.pending_find.take() {
        let sel = doc.selection(ui.ctx());
        find::open(doc, sel, replace, last_query);
    }
    let mut changed = find::show(ui, doc, edit_id, last_query);
    let mut scroll_area = egui::ScrollArea::both()
        .id_salt(("editor-scroll", doc.id))
        .auto_shrink([false, false]);
    // Back/Forward restore the exact view.
    if let Some(offset) = doc.jump.and_then(|j| j.scroll) {
        scroll_area = scroll_area.scroll_offset(offset);
    }
    let scrolled = scroll_area
        .show(ui, |ui| {
            // Take the text out so the layouter can borrow the document
            // (for its highlight cache) while TextEdit edits the string.
            let mut text = std::mem::take(&mut doc.text);
            // A navigation target: move the cursor there before TextEdit runs.
            let jump = doc.jump.take();
            if let Some(jump) = jump {
                set_cursor(ui, edit_id, (jump.anchor.unwrap_or(jump.cursor), jump.cursor));
                // Also while unfocused (the find bar), when TextEdit reports no cursor.
                doc.cursor_char = jump.cursor;
                if jump.focus {
                    ui.memory_mut(|m| m.request_focus(edit_id));
                }
            }
            let popup_id = Id::unique(("completion", doc.id));
            let diag_popup_id = Id::unique(("diagnostic-popup", doc.id));
            let change_popup_id = Id::unique(("change-popup", doc.id));
            let change_marks_id = Id::unique(("change-marks", doc.id));
            let mut change_popup: Option<ChangePopup> =
                ui.data(|d| d.get_temp(change_popup_id)).flatten();
            let change_before = change_popup.clone();
            let focused = ui.memory(|m| m.has_focus(edit_id));
            if !focused {
                doc.completion = None;
                doc.completion_wanted = None;
                doc.signature = None;
                doc.signature_wanted = None;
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
            // Undo/redo: ours, not TextEdit's (see `undo.rs`).
            let mut undone = false;
            if focused && let Some(redo) = take_undo_key(ui)
            {
                let current = Snapshot {
                    text: text.clone(),
                    cursor: find::selection(ui.ctx(), edit_id),
                };
                let to = if redo {
                    doc.undo.redo(current)
                } else {
                    doc.undo.undo(current)
                };
                if let Some(to) = to {
                    text = to.text;
                    set_cursor(ui, edit_id, to.cursor);
                    doc.completion = None;
                    doc.completion_wanted = None;
                    undone = true;
                }
            }
            let accepted = if focused {
                handle_completion_keys(
                    ui,
                    edit_id,
                    &mut text,
                    &mut doc.completion,
                    &mut doc.completion_wanted,
                )
            } else {
                None
            };
            let completed = accepted.is_some();
            // Escape with no list open closes the parameter hint.
            let signature_open = focused && doc.signature.is_some();
            if signature_open && !popup_open && take_escape(ui) {
                doc.signature = None;
                doc.signature_wanted = None;
            }
            // Then the change popup, then the find bar.
            let change_open = change_popup.is_some();
            if change_open && !popup_open && !signature_open && take_escape(ui) {
                change_popup = None;
            }
            let bar_open = focused && doc.find.is_some();
            if bar_open && !popup_open && !signature_open && !change_open && take_escape(ui) {
                doc.find = None;
            }
            let reindent = std::mem::take(&mut doc.pending_reindent);
            let comment = std::mem::take(&mut doc.pending_comment);
            let indented =
                handle_indent_keys(ui, edit_id, &mut text, reindent, comment, theme.tab_width);
            // Revert asked from the change popup last frame.
            let reverted = match (doc.pending_revert.take(), &doc.git_base) {
                (Some(hunk), Some(base)) => {
                    let edit = git::revert(&text, base, &hunk);
                    text = edit.text;
                    set_cursor(ui, edit_id, edit.cursor);
                    ui.memory_mut(|m| m.request_focus(edit_id));
                    true
                }
                _ => false,
            };

            // Clicking the completion list, the diagnostic or change popup,
            // or a change mark (last frame's hit boxes) must not take focus
            // from the editor.
            let pointer = ui.ctx().pointer_interact_pos();
            let layer_under_pointer = pointer.and_then(|p| ui.ctx().layer_id_at(p));
            let pointer_on_mark = pointer.is_some_and(|p| {
                ui.data(|d| d.get_temp::<Vec<Rect>>(change_marks_id))
                    .is_some_and(|marks| marks.iter().any(|r| r.contains(p)))
            });
            let foreground = |id| Some(egui::LayerId::new(egui::Order::Foreground, id));
            let pointer_on_popup = (popup_open && layer_under_pointer == foreground(popup_id))
                || layer_under_pointer == foreground(diag_popup_id)
                || layer_under_pointer == foreground(change_popup_id)
                || pointer_on_mark;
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
                // While the list or the parameter hint is open, Escape
                // closes it instead of unfocusing the editor.
                let filter = egui::EventFilter {
                    escape: popup_open || signature_open || bar_open || change_open,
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
            // TextEdit extends the selection to the pointer every frame of a
            // drag, so scrolling is enough for it to follow.
            if ui.ctx().is_being_dragged(edit_id)
                && let Some(p) = ui.input(|i| i.pointer.interact_pos())
            {
                drag_autoscroll(ui, p, theme.line_height);
            }
            doc.text = text;
            changed |= undone || completed || indented || reverted || output.response.changed();
            // Names the text area for screen readers (egui_kittest requires it).
            let _ = output
                .response
                .response
                .clone()
                .accessible_name(format!("Editor: {}", doc.file_name()));

            let prev_cursor = doc.cursor_char;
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
            if output.response.response.has_focus() {
                let text_changed = indented || output.response.changed();
                if !completed {
                    update_completion(doc, &typed, text_changed);
                }
                let accepted_fn = accepted == Some(completion::Kind::Function);
                let moved = doc.cursor_char != prev_cursor;
                update_signature(doc, &typed, text_changed, moved, accepted_fn);
            }
            let cursor = doc.cursor_char;
            let cursor_rect = galley
                .pos_from_cursor(CCursor::new(cursor))
                .translate(origin.to_vec2());
            // A jump to a new place (not Back/Forward) centres the cursor,
            // instantly (egui animates `scroll_to_rect` by default). Find
            // bar moves (no focus) scroll just enough to show it.
            if let Some(j) = jump.filter(|j| j.scroll.is_none()) {
                ui.scroll_to_rect_animation(
                    cursor_rect,
                    j.focus.then_some(egui::Align::Center),
                    egui::style::ScrollAnimation::none(),
                );
            }
            // egui keeps the modal layer of the last frame for this one, and
            // drops focus behind it: a jump from a just-closed modal (project
            // search) is applied again next frame.
            if let Some(j) = jump.filter(|j| j.focus)
                && ui.ctx().memory(|m| m.top_modal_layer().is_some())
            {
                doc.jump = Some(j);
            }
            // Matching brackets: a faint box and the bracket again in bold over
            // the text (Hack Bold has the same advance), so the layout cache
            // is untouched.
            if output.response.response.has_focus()
                && output.cursor_range.is_some_and(|r| r.is_empty())
                && let Some((a, b)) = indent::matching_bracket(&doc.text, byte_index(&doc.text, cursor))
            {
                let painter = ui.painter_at(output.text_clip_rect.intersect(ui.clip_rect()));
                let bold = egui::FontId::new(
                    theme.font.size,
                    egui::FontFamily::Name(highlight::BOLD_FAMILY.into()),
                );
                let box_color = if theme.dark {
                    Color32::from_white_alpha(0x28)
                } else {
                    Color32::from_black_alpha(0x18)
                };
                for at in [a, b] {
                    let pos = |byte| {
                        galley
                            .pos_from_cursor(CCursor::new(char_index(&doc.text, byte)))
                            .translate(origin.to_vec2())
                    };
                    let rect = pos(at);
                    let right = pos(at + 1).left();
                    painter.rect_filled(rect.with_max_x(right).shrink2(Vec2::new(0.0, 1.0)), 2.0, box_color);
                    painter.text(
                        rect.left_center(),
                        Align2::LEFT_CENTER,
                        &doc.text[at..=at],
                        bold.clone(),
                        theme.color(highlight::Kind::Delimiter),
                    );
                }
            }
            let cursor_in_view = output
                .text_clip_rect
                .intersect(ui.clip_rect())
                .contains(cursor_rect.center());
            let mut list_above = false;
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
                            cursor_rect.left_center(),
                            Align2::LEFT_CENTER,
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
                let (clicked, rect) =
                    completion_list(ui, popup_id, anchor, session, &vis, theme);
                list_above = rect.bottom() <= cursor_rect.top();
                if let Some(clicked) = clicked {
                    let item = &session.items[clicked];
                    let is_fn = item.kind == completion::Kind::Function;
                    let edit = completion::accept(&doc.text, session.start, cursor, item);
                    doc.text = edit.text;
                    set_cursor(ui, edit_id, edit.cursor);
                    ui.memory_mut(|m| m.request_focus(edit_id));
                    doc.completion = None;
                    doc.completion_wanted = None;
                    if is_fn {
                        doc.cursor_char = edit.cursor.1;
                        update_signature(doc, "", true, true, true);
                    }
                    changed = true;
                }
            }

            // --- parameter hint above the cursor (below if the list is above)
            if output.response.response.has_focus()
                && cursor_in_view
                && let Some(sig) = &doc.signature
            {
                signature_popup(
                    ui,
                    Id::unique(("signature", doc.id)),
                    cursor_rect,
                    list_above,
                    sig,
                    theme,
                );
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
                let right = gutter_rect.right() - 6.0;
                paint_line_number(&painter, right, row_rect.center().y, i, theme, color);
                if let Some(Some(sev)) = worst.get(i) {
                    painter.circle_filled(
                        Pos2::new(gutter_rect.left() + 7.0, row_rect.center().y),
                        3.5,
                        severity_color(*sev, theme.dark),
                    );
                }
            }

            // --- changes against HEAD: a bar at the gutter's right edge, a
            // wedge where lines were deleted -------------------------------
            let hunks = doc.git_hunks().to_vec();
            let change_rects = paint_changes(
                &painter,
                galley,
                origin,
                gutter_rect,
                &hunks,
                theme.dark,
                // Grey, like the file tree's arrows.
                ui.visuals().text_color().gamma_multiply(0.55),
            );

            // --- squiggles under diagnostic ranges ---------------------------
            let text_painter = ui.painter_at(output.text_clip_rect.intersect(ui.clip_rect()));
            find::paint_matches(&text_painter, doc, &index, galley, origin, char_w, theme.dark);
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
                        // Short of the change marks, which are clicked.
                        Rect::from_x_y_ranges(
                            gutter_rect.left()..=gutter_rect.right() - 8.0,
                            r.y_range(),
                        ),
                        di,
                    ));
                }
            }

            // --- diagnostic popup: opens after resting on a squiggle or gutter
            // dot, stays put and open while the pointer is over it, so its
            // text can be selected and copied --------------------------------
            let mut state: DiagHover = ui.data(|d| d.get_temp(diag_popup_id)).unwrap_or_default();
            // Typing, or scrolling (the targets are screen rects), starts over.
            if changed || state.origin.is_some_and(|o| o != origin) {
                state = DiagHover::default();
            }
            state.origin = Some(origin);
            let (pointer, now, dragging_from) = ui.input(|i| {
                (
                    i.pointer.hover_pos(),
                    i.time,
                    i.pointer.primary_down().then(|| i.pointer.press_origin()).flatten(),
                )
            });
            if let Some(popup) = &state.popup {
                let near = |r: Rect| r.expand(DIAG_POPUP_SLACK);
                let keep = pointer.is_some_and(|p| near(popup.rect).contains(p) || near(popup.target).contains(p))
                    // Keep it while a text selection drag that began inside goes on.
                    || dragging_from.is_some_and(|p| popup.rect.contains(p));
                if !keep {
                    state.popup = None;
                }
            }
            let over_popup = state
                .popup
                .as_ref()
                .zip(pointer)
                .is_some_and(|(popup, p)| popup.rect.contains(p));
            let hits: Vec<(Rect, usize)> = match pointer {
                Some(pos) if !over_popup && output.response.response.contains_pointer() => hit_boxes
                    .iter()
                    .filter(|(r, _)| r.expand2(Vec2::new(0.0, 2.0)).contains(pos))
                    .copied()
                    .collect(),
                _ => Vec::new(),
            };
            if let (Some(pos), false) = (pointer, hits.is_empty()) {
                let target = hits.iter().map(|(r, _)| *r).reduce(|a, b| a.union(b)).expect("non-empty");
                let open_here = state.popup.as_ref().is_some_and(|p| p.target == target);
                if !open_here {
                    match state.resting {
                        Some((since, t)) if t == target => {
                            let delay = f64::from(ui.style().interaction.tooltip_delay);
                            if now - since >= delay {
                                let mut indices: Vec<usize> = hits.iter().map(|(_, i)| *i).collect();
                                indices.sort_unstable();
                                indices.dedup();
                                state.popup = Some(DiagPopup {
                                    pos: Pos2::new(pos.x - 8.0, target.bottom() + 2.0),
                                    target,
                                    rect: Rect::NOTHING,
                                    lines: indices.iter().map(|&i| DiagLine::of(&doc.diagnostics[i])).collect(),
                                });
                                state.resting = None;
                            } else {
                                ui.ctx().request_repaint_after_secs((delay - (now - since)) as f32);
                            }
                        }
                        _ => {
                            state.resting = Some((now, target));
                            ui.ctx().request_repaint();
                        }
                    }
                }
            } else {
                state.resting = None;
            }
            if let Some(popup) = state.popup.as_mut() {
                popup.rect = diagnostic_popup(ui, diag_popup_id, popup, theme);
            }
            ui.data_mut(|d| d.insert_temp(diag_popup_id, state));

            // --- change popup: a click on a change mark shows HEAD's lines,
            // with Revert and Copy -----------------------------------------
            // Typing or scrolling closes it, and so does a click elsewhere.
            if change_popup
                .as_ref()
                .is_some_and(|p| p.edits != doc.edits || p.origin != origin)
            {
                change_popup = None;
            }
            let pressed_at =
                ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
            let mark_hits: Vec<Rect> = change_rects.iter().map(|r| r.expand2(CHANGE_HIT)).collect();
            let on_mark = |p: Pos2| mark_hits.iter().any(|r| r.contains(p));
            if let (Some(popup), Some(p)) = (&change_popup, pressed_at)
                && !popup.rect.contains(p)
                && !on_mark(p)
            {
                change_popup = None;
            }
            // A click on a mark, or the shortcut on a changed line (for a
            // deletion: the line below or above where it was), toggles it.
            let mut toggle = None;
            let by_key = std::mem::take(&mut doc.pending_change);
            if by_key
                && let Some((line, _)) = doc.cursor
            {
                let line = line - 1;
                toggle = hunks
                    .iter()
                    .position(|h| h.new.contains(&line))
                    .or_else(|| {
                        hunks.iter().position(|h| {
                            h.kind() == git::Kind::Deleted
                                && (h.new.start == line || h.new.start == line + 1)
                        })
                    });
            }
            for (i, (hunk, rect)) in hunks.iter().zip(&mark_hits).enumerate() {
                // Also drag: egui's hit test picks the top click and the top
                // drag widget separately, and the TextEdit under the mark
                // (click and drag) would move the cursor on the press.
                let id = Id::unique(("change", doc.id, i));
                let response = ui
                    .interact(*rect, id, egui::Sense::click_and_drag())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                let _ = response
                    .clone()
                    .accessible_name(format!("Change at line {}", hunk.new.start + 1));
                if response.clicked() {
                    toggle = Some(i);
                }
            }
            if let Some(i) = toggle {
                let (hunk, rect) = (&hunks[i], change_rects[i]);
                let same = change_popup.as_ref().is_some_and(|p| p.hunk == *hunk);
                // From the shortcut: the selection to go back to (kept from
                // a popup it replaces, since the editor lost it meanwhile).
                let restore = by_key.then(|| {
                    change_popup
                        .as_ref()
                        .and_then(|p| p.restore)
                        .unwrap_or_else(|| selection_of(ui, edit_id))
                });
                change_popup = (!same).then(|| ChangePopup {
                    hunk: hunk.clone(),
                    edits: doc.edits,
                    origin,
                    // Over the lines below the change (a deletion's
                    // boundary), its text in line with the editor's.
                    pos: Pos2::new(
                        origin.x
                            - ui.style().spacing.menu_margin.leftf()
                            - ui.visuals().window_stroke.width
                            - CHANGE_TEXT_MARGIN,
                        if hunk.kind() == git::Kind::Deleted {
                            rect.center().y
                        } else {
                            rect.bottom()
                        },
                    ),
                    pad: 0.0,
                    // From the shortcut: focus the first button, so Enter
                    // clicks it. A click leaves the editor focused.
                    focus: by_key.then_some(0),
                    focused: None,
                    restore,
                    rect: Rect::NOTHING,
                });
            }
            if let Some(popup) = change_popup.as_mut()
                && let Some(base) = &doc.git_base
            {
                let old = git::old_text(base, &popup.hunk);
                let row_h = galley.rows.first().map_or(theme.line_height, |r| r.rect().height());
                let (rect, action) = change_popup_ui(ui, change_popup_id, popup, old, row_h, theme);
                popup.rect = rect;
                match action {
                    Some(ChangeAction::Revert) => {
                        doc.pending_revert = Some(popup.hunk.clone());
                        ui.ctx().request_repaint();
                        change_popup = None;
                    }
                    Some(ChangeAction::Copy) => ui.ctx().copy_text(old.to_string()),
                    None => {}
                }
            }
            // Closed while one of its buttons had focus (Esc, the shortcut,
            // Revert): back to the editor, unless something else took it,
            // with the selection it had (egui dropped it while unfocused;
            // Revert sets its own cursor next frame).
            if let Some(before) = &change_before
                && let Some(button) = before.focused
                && change_popup.is_none()
                && ui.memory(|m| m.focused().is_none_or(|f| f == button))
            {
                if let Some(sel) = before.restore
                    && doc.pending_revert.is_none()
                {
                    set_cursor(ui, edit_id, sel);
                }
                ui.memory_mut(|m| m.request_focus(edit_id));
            }
            ui.data_mut(|d| {
                d.insert_temp(change_popup_id, change_popup);
                d.insert_temp(change_marks_id, mark_hits);
            });
        });
    doc.scroll = scrolled.state.clamped_offset();
    let now = ui.input(|i| i.time);
    doc.undo
        .record(&doc.text, find::selection(ui.ctx(), edit_id), now);
    changed
}

/// While a selection drag holds the pointer within a row of the top or
/// bottom of the scroll area (`ui` is its content), or past it, scroll that
/// way, faster further out, and keep frames coming while the pointer rests.
fn drag_autoscroll(ui: &Ui, pointer: Pos2, row_h: f32) {
    let (clip, content) = (ui.clip_rect(), ui.min_rect());
    let up = clip.top() + row_h - pointer.y;
    let down = pointer.y - (clip.bottom() - row_h);
    // Never past the ends: egui doesn't clamp scroll deltas at once, so
    // asking for more piles up, and turning back stalls until it's used up.
    let (dist, room, sign) = if up > 0.0 {
        (up, clip.top() - content.top(), 1.0)
    } else if down > 0.0 {
        (down, content.bottom() - clip.bottom(), -1.0)
    } else {
        return;
    };
    let dt = ui.input(|i| i.stable_dt).min(0.1);
    let delta = ((dist + row_h) * 10.0 * dt).min(room);
    if delta <= 0.0 {
        return;
    }
    ui.scroll_with_delta_animation(
        Vec2::new(0.0, sign * delta),
        egui::style::ScrollAnimation::none(),
    );
    ui.ctx().request_repaint();
}

/// Paint the change marks of `hunks` in the gutter; the screen rect of each
/// (the bar, or around the wedge).
fn paint_changes(
    painter: &egui::Painter,
    galley: &Galley,
    origin: Pos2,
    gutter: Rect,
    hunks: &[git::Hunk],
    dark: bool,
    deleted: Color32,
) -> Vec<Rect> {
    let row_rect = |i: usize| {
        galley
            .rows
            .get(i)
            .or(galley.rows.last())
            .map(|r| r.rect().translate(origin.to_vec2()))
    };
    let visible = painter.clip_rect();
    let mut rects = Vec::new();
    for hunk in hunks {
        let x = gutter.right() - 3.0..=gutter.right();
        let rect = if hunk.kind() == git::Kind::Deleted {
            // Half a row, centred on the boundary above the line after the
            // deleted ones (below the last row when they were at the end).
            let Some(r) = row_rect(hunk.new.start) else {
                continue;
            };
            let y = if hunk.new.start < galley.rows.len() {
                r.top()
            } else {
                r.bottom()
            };
            let h = r.height() / 4.0;
            let rect = Rect::from_x_y_ranges(x, y - h..=y + h);
            if rect.intersects(visible) {
                painter.rect_filled(rect, 0.0, deleted);
            }
            rect
        } else {
            let (Some(top), Some(bottom)) = (row_rect(hunk.new.start), row_rect(hunk.new.end - 1))
            else {
                continue;
            };
            let rect = Rect::from_x_y_ranges(x, top.top()..=bottom.bottom());
            if rect.intersects(visible) {
                painter.rect_filled(rect, 0.0, change_color(hunk.kind(), dark));
            }
            rect
        };
        rects.push(rect);
    }
    rects
}

/// Line `line`'s number (0-based in, 1-based shown) in the gutter, right
/// edge at `right`, centred on `y` (the editor's and the viewer's).
fn paint_line_number(
    painter: &egui::Painter,
    right: f32,
    y: f32,
    line: usize,
    theme: &Theme,
    color: Color32,
) {
    painter.text(
        Pos2::new(right, y),
        Align2::RIGHT_CENTER,
        (line + 1).to_string(),
        theme.font.clone(),
        color,
    );
}

/// Remove undo/redo key presses (⌘/Ctrl+Z, ⌘/Ctrl+Shift+Z, ⌘/Ctrl+Y) from
/// the input, so `TextEdit`'s own undoer never runs. `Some(true)`: redo.
fn take_undo_key(ui: &mut Ui) -> Option<bool> {
    let mut found = None;
    ui.input_mut(|i| {
        i.events.retain(|e| {
            let Event::Key {
                key,
                pressed,
                modifiers,
                ..
            } = e
            else {
                return true;
            };
            let redo = match key {
                Key::Z if modifiers.matches_logically(Modifiers::COMMAND) => modifiers.shift,
                Key::Y if modifiers.matches_logically(Modifiers::COMMAND) => true,
                _ => return true,
            };
            if *pressed {
                found = Some(redo);
            }
            false
        });
    });
    found
}

enum IndentAction {
    Newline,
    Tab,
    ShiftTab,
    CloseBrace,
    Backspace,
}

/// Apply smart-indent keys (and a pending reindent or comment toggle) to `text` before the
/// `TextEdit` runs. Handled events are removed from the input so `TextEdit`
/// does not also act on them. Returns true if the text changed.
fn handle_indent_keys(
    ui: &mut Ui,
    edit_id: Id,
    text: &mut String,
    reindent: bool,
    comment: bool,
    tab_width: usize,
) -> bool {
    let focused = ui.memory(|m| m.has_focus(edit_id));
    if !focused && !reindent && !comment {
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
    let mut actions = Vec::new();
    if focused {
        // Backspace is decided on this frame's starting text, so it's only
        // taken when no other input came before it in the frame.
        let mut other_input = false;
        ui.input_mut(|input| {
            input.events.retain(|event| {
                let action = match event {
                    Event::Key {
                        key: Key::Backspace,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.is_none()
                        && !other_input
                        && actions.is_empty()
                        && indent::backspace(text, sel, tab_width).is_some() =>
                    {
                        Some(IndentAction::Backspace)
                    }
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
                if matches!(
                    event,
                    Event::Text(_) | Event::Paste(_) | Event::Key { pressed: true, .. }
                ) {
                    other_input = true;
                }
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
    if actions.is_empty() && !reindent && !comment {
        return false;
    }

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
            IndentAction::Backspace => match indent::backspace(text, sel, tab_width) {
                Some(edit) => edit,
                None => continue,
            },
        };
        apply(edit, text, &mut sel);
    }
    if reindent {
        let edit = indent::reindent(text, sel, tab_width);
        apply(edit, text, &mut sel);
    }
    if comment {
        apply(indent::toggle_comment(text, sel), text, &mut sel);
    }
    if reindent || comment {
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

/// The editor's selection as (anchor, cursor) char indices.
fn selection_of(ui: &Ui, edit_id: Id) -> (usize, usize) {
    TextEditState::load(ui.ctx(), edit_id)
        .and_then(|s| s.cursor.char_range())
        .map_or((0, 0), |r| (r.secondary.index.0, r.primary.index.0))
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
/// Returns the kind of the suggestion inserted, if one was.
fn handle_completion_keys(
    ui: &mut Ui,
    edit_id: Id,
    text: &mut String,
    session: &mut Option<Session>,
    wanted: &mut Option<Trigger>,
) -> Option<completion::Kind> {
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
                Key::Tab | Key::Enter => accept |= *pressed,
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
        return None;
    };
    if close {
        *session = None;
        *wanted = None;
        return None;
    }
    if down != up {
        let len = vis.len();
        s.selected = (s.selected.min(len - 1) + down + len * up - up % len) % len;
        s.scroll_to_selected = true;
    }
    if accept {
        let item = &s.items[vis[s.selected.min(vis.len() - 1)]];
        let kind = item.kind;
        let edit = completion::accept(text, s.start, cursor, item);
        *text = edit.text;
        set_cursor(ui, edit_id, edit.cursor);
        *session = None;
        *wanted = None;
        return Some(kind);
    }
    None
}

/// Remove pressed Escape keys from the input; true if there was one.
fn take_escape(ui: &mut Ui) -> bool {
    let mut found = false;
    ui.input_mut(|i| {
        i.events.retain(|e| {
            let esc =
                matches!(e, Event::Key { key: Key::Escape, modifiers, .. } if modifiers.is_none());
            if esc && matches!(e, Event::Key { pressed: true, .. }) {
                found = true;
            }
            !esc
        });
    });
    found
}

/// After `TextEdit` ran: ask for signature help when `(` or `,` was typed or
/// a function was just accepted (cursor right after its `(`), and keep
/// asking while the hint shows and the cursor or text changes. clangd
/// answers `null` once the cursor is outside the call, which closes it.
fn update_signature(
    doc: &mut Document,
    typed: &str,
    text_changed: bool,
    cursor_moved: bool,
    accepted_fn: bool,
) {
    let cursor = doc.cursor_char;
    let after_paren = doc.text[..byte_index(&doc.text, cursor)].ends_with('(');
    let retrigger = doc.signature.is_some();
    let character = match typed.chars().last() {
        Some(c @ ('(' | ',')) if text_changed => Some(c),
        _ => None,
    };
    let fresh = character.is_some() || (accepted_fn && after_paren);
    if fresh || (retrigger && (text_changed || cursor_moved)) {
        doc.signature_wanted = Some(signature::Trigger {
            cursor,
            character,
            retrigger,
        });
    }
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
    range_rects(text, index, galley, start, end, char_w)
}

/// Galley-relative rectangles (one per line) covering bytes `start..end`.
fn range_rects(
    text: &str,
    index: &LineIndex,
    galley: &Galley,
    start: usize,
    end: usize,
    char_w: f32,
) -> Vec<Rect> {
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
