//! The editor's popups: diagnostics (selectable text), changes against
//! HEAD, the completion list and the parameter hint.

use super::*;

/// Rows visible in the completion list before it scrolls.
pub(super) const COMPLETION_ROWS: f32 = 8.0;
pub(super) const COMPLETION_WIDTH: f32 = 440.0;
/// Widest the parameter hint gets before wrapping.
pub(super) const SIGNATURE_WIDTH: f32 = 640.0;
/// Longest summary or parameter text shown under the parameter hint.
pub(super) const SIGNATURE_DOC_CHARS: usize = 200;

/// Pointer slack around the diagnostic popup and its target before it
/// closes (covers the gap between them).
pub(super) const DIAG_POPUP_SLACK: f32 = 6.0;

/// Hover state of the diagnostic popup (egui temp data, per document).
#[derive(Clone, Default)]
pub(super) struct DiagHover {
    /// Since when (input time) the pointer rests on which hover target.
    pub(super) resting: Option<(f64, Rect)>,
    /// Where the text was drawn when the hit boxes were taken.
    pub(super) origin: Option<Pos2>,
    pub(super) popup: Option<DiagPopup>,
}

#[derive(Clone)]
pub(super) struct DiagPopup {
    /// Top-left, fixed while open (it doesn't follow the pointer).
    pub(super) pos: Pos2,
    /// The squiggle/gutter area that opened it.
    pub(super) target: Rect,
    /// Where it was drawn last frame.
    pub(super) rect: Rect,
    /// Snapshot of the diagnostics, so the text doesn't change under a selection.
    pub(super) lines: Vec<DiagLine>,
}

#[derive(Clone)]
pub(super) struct DiagLine {
    pub(super) severity: Severity,
    pub(super) label: &'static str,
    pub(super) message: String,
}

impl DiagLine {
    pub(super) fn of(d: &Diagnostic) -> Self {
        Self {
            severity: d.severity,
            label: severity_label(d),
            message: d.message.clone(),
        }
    }
}

/// Draw the diagnostic popup with selectable text; returns its rect.
pub(super) fn diagnostic_popup(ui: &Ui, id: Id, popup: &DiagPopup, theme: &Theme) -> Rect {
    egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(popup.pos)
        .constrain(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(520.0);
                ui.style_mut().interaction.selectable_labels = true;
                for line in &popup.lines {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(line.label)
                                .color(severity_color(line.severity, theme.dark)),
                        );
                        ui.add(egui::Label::new(&line.message).selectable(true));
                    });
                }
            });
        })
        .response
        .rect
}

/// Extra room around a change mark for clicking it.
pub(super) const CHANGE_HIT: Vec2 = Vec2::new(3.0, 1.0);
/// Left margin of HEAD's lines inside the change popup.
pub(super) const CHANGE_TEXT_MARGIN: f32 = 4.0;
/// Rows of HEAD's lines shown in the change popup before it scrolls.
const CHANGE_ROWS: f32 = 15.0;

/// The open change popup (egui temp data, per document).
#[derive(Clone)]
pub(super) struct ChangePopup {
    pub(super) hunk: git::Hunk,
    /// `Document::edits` when opened: any edit closes it.
    pub(super) edits: u64,
    /// Where the text was drawn: scrolling closes it.
    pub(super) origin: Pos2,
    /// Top-left: on the row edge right below the change, for every kind.
    pub(super) pos: Pos2,
    /// Space between the buttons and HEAD's lines, adjusted from where the
    /// first line landed last frame, so the lines sit exactly on the
    /// editor's rows (it settles on the second frame).
    pub(super) pad: f32,
    /// Give this button (0: Revert) keyboard focus on the next draw.
    pub(super) focus: Option<usize>,
    /// The button that had focus when last drawn.
    pub(super) focused: Option<Id>,
    /// Opened with the shortcut: the editor's selection (anchor, cursor
    /// chars) to put back when it closes.
    pub(super) restore: Option<(usize, usize)>,
    /// Where it was drawn last frame.
    pub(super) rect: Rect,
}

pub(super) enum ChangeAction {
    Revert,
    Copy,
}

/// Keyboard for the change popup's buttons: focus the one asked for, and
/// move between them with the arrows and Tab (kept from egui's own focus
/// moves, which would leave the popup). Enter/Space click the focused one
/// (egui does that).
fn button_keys(ui: &Ui, popup: &mut ChangePopup, buttons: &[(egui::Response, ChangeAction)]) {
    if let Some(i) = popup.focus.take() {
        buttons[i.min(buttons.len() - 1)].0.request_focus();
    }
    popup.focused = None;
    let Some(current) = buttons.iter().position(|(b, _)| b.has_focus()) else {
        return;
    };
    let id = buttons[current].0.id;
    popup.focused = Some(id);
    ui.memory_mut(|m| {
        m.set_focus_lock_filter(
            id,
            egui::EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                ..Default::default()
            },
        );
    });
    let (back, next) = ui.ctx().input_mut(|i| {
        let back = i.consume_key(Modifiers::SHIFT, Key::Tab)
            | i.consume_key(Modifiers::NONE, Key::ArrowLeft)
            | i.consume_key(Modifiers::NONE, Key::ArrowUp);
        let next = i.consume_key(Modifiers::NONE, Key::Tab)
            | i.consume_key(Modifiers::NONE, Key::ArrowRight)
            | i.consume_key(Modifiers::NONE, Key::ArrowDown);
        (back, next)
    });
    let n = buttons.len();
    let to = if back {
        (current + n - 1) % n
    } else if next {
        (current + 1) % n
    } else {
        return;
    };
    buttons[to].0.request_focus();
}

/// Draw the change popup: the buttons, then HEAD's lines (selectable).
pub(super) fn change_popup_ui(
    ui: &Ui,
    id: Id,
    popup: &mut ChangePopup,
    old: &str,
    row_h: f32,
    theme: &Theme,
) -> (Rect, Option<ChangeAction>) {
    let pos = popup.pos;
    let mut action = None;
    let mut text_top = None;
    let rect = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .constrain(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(800.0);
                let buttons = ui
                    .horizontal(|ui| {
                        let mut buttons = vec![(ui.button("Revert"), ChangeAction::Revert)];
                        if !old.is_empty() {
                            buttons.push((ui.button("Copy"), ChangeAction::Copy));
                        }
                        buttons
                    })
                    .inner;
                button_keys(ui, popup, &buttons);
                for (button, act) in buttons {
                    if button.clicked() {
                        action = Some(act);
                    }
                }
                // Added lines: just the button.
                if !old.is_empty() {
                    ui.add_space(popup.pad);
                    egui::ScrollArea::both()
                        .max_height(row_h * CHANGE_ROWS)
                        .show(ui, |ui| {
                            egui::Frame::NONE
                                .fill(
                                    change_color(git::Kind::Deleted, theme.dark)
                                        .gamma_multiply(0.15),
                                )
                                .inner_margin(Margin::symmetric(CHANGE_TEXT_MARGIN as i8, 0))
                                .show(ui, |ui| {
                                    // The editor's font and row height, so each
                                    // line covers the one under it exactly.
                                    let text = old.strip_suffix('\n').unwrap_or(old);
                                    let job = highlight::layout_job(text, &[], &[], theme);
                                    let label =
                                        ui.add(egui::Label::new(job).extend().selectable(true));
                                    text_top = Some(label.rect.top());
                                });
                        });
                }
            });
        })
        .response
        .rect;
    // Move the lines down to the next row edge (measured from the top,
    // which is on one).
    if let Some(top) = text_top {
        let offset = top - rect.top();
        let aligned = (offset / row_h - 0.01).ceil() * row_h;
        if (aligned - offset).abs() > 0.5 {
            popup.pad += aligned - offset;
            ui.ctx().request_repaint();
        }
    }
    (rect, action)
}

/// The suggestion list under (or above) the cursor. Returns the index of a
/// clicked item.
pub(super) fn completion_list(
    ui: &Ui,
    popup_id: Id,
    anchor: Rect,
    session: &mut Session,
    vis: &[usize],
    theme: &Theme,
) -> (Option<usize>, Rect) {
    let pad = ui.spacing().button_padding;
    let text_h = ui.ctx().fonts_mut(|f| f.row_height(&theme.font));
    let row_h =
        (text_h + 2.0 * pad.y).max(ui.spacing().interact_size.y) + ui.spacing().item_spacing.y;
    let list_h = row_h * COMPLETION_ROWS.min(vis.len() as f32) + 12.0;
    let below = anchor.bottom() + list_h <= ui.ctx().content_rect().bottom();
    let (pos, pivot) = if below {
        (anchor.left_bottom() + Vec2::new(0.0, 2.0), Align2::LEFT_TOP)
    } else {
        (anchor.left_top() - Vec2::new(0.0, 2.0), Align2::LEFT_BOTTOM)
    };
    let scroll = std::mem::take(&mut session.scroll_to_selected);
    let mut clicked = None;
    let area = egui::Area::new(popup_id)
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .pivot(pivot)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(COMPLETION_WIDTH);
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
    (clicked, area.response.rect)
}

/// The parameter hint: `gpio_put(uint gpio, bool value) -> void` with the
/// parameter the cursor is on highlighted, plus the doc comment's summary
/// and the active parameter's `\param` text, above or below the cursor rect `anchor`.
pub(super) fn signature_popup(
    ui: &Ui,
    id: Id,
    anchor: Rect,
    below: bool,
    sig: &Signature,
    theme: &Theme,
) {
    let margin = f32::from(ui.style().spacing.menu_margin.left);
    let (pos, pivot) = if below {
        (
            anchor.left_bottom() + Vec2::new(-margin, 2.0),
            Align2::LEFT_TOP,
        )
    } else {
        (
            anchor.left_top() + Vec2::new(-margin, -2.0),
            Align2::LEFT_BOTTOM,
        )
    };
    egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .pivot(pivot)
        .interactable(false)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(SIGNATURE_WIDTH);
                let normal = egui::TextFormat {
                    font_id: theme.font.clone(),
                    color: ui.visuals().text_color(),
                    ..Default::default()
                };
                let color = theme.color(highlight::Kind::Function);
                let active = egui::TextFormat {
                    color,
                    underline: Stroke::new(1.0, color),
                    ..normal.clone()
                };
                let label = &sig.label;
                let mut job = egui::text::LayoutJob::default();
                match sig.active_range() {
                    Some(r) => {
                        job.append(&label[..r.start], 0.0, normal.clone());
                        job.append(&label[r.clone()], 0.0, active);
                        job.append(&label[r.end..], 0.0, normal);
                    }
                    None => job.append(label, 0.0, normal),
                }
                job.wrap.max_width = SIGNATURE_WIDTH;
                ui.label(job);
                let shorten = |s: &str| match s.char_indices().nth(SIGNATURE_DOC_CHARS) {
                    Some((cut, _)) => format!("{}...", &s[..cut]),
                    None => s.to_string(),
                };
                if !sig.summary.is_empty() {
                    ui.label(egui::RichText::new(shorten(&sig.summary)).weak());
                }
                if let Some((name, doc)) = sig.active_doc() {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.label(egui::RichText::new(format!("{name}: ")).color(color));
                        ui.label(egui::RichText::new(shorten(doc)).weak());
                    });
                }
            });
        });
}

/// `f gpio_put(uint gpio, bool value)  void`, coloured like the code.
pub(super) fn completion_row(
    ui: &Ui,
    item: &completion::Item,
    theme: &Theme,
) -> egui::text::LayoutJob {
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

pub(super) fn severity_label(d: &Diagnostic) -> &'static str {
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
