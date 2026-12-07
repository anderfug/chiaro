//! The viewer, for files outside the project (SDK headers reached by
//! Ctrl+B) and big files. The editor's `TextEdit` lays out the whole text as
//! one galley every frame; the viewer indexes the lines once and lays out
//! only the rows on screen, so a 100 MB log opens and scrolls quickly.
//! It has a caret, text and line selection, copy, the find bar and jumps;
//! no diagnostics. Highlighting is computed once at open (none for big
//! files). Big files in the project are `editable`: plain typing, Enter
//! (keeping the indent), Tab, Backspace/Delete, paste, cut, and undo/redo
//! with an edit log; the line index is updated per edit.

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
/// Undo steps kept (as in `undo.rs`).
const MAX_UNDOS: usize = 300;
/// Typing or deleting at the same place within this many seconds joins
/// one undo step.
const GROUP_GAP: f64 = 1.0;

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
    /// Editable (a big file in the project), else read-only.
    pub editable: bool,
    undo: Vec<Step>,
    redo: Vec<Step>,
}

/// One undoable edit: `removed` at `at` was replaced by `inserted`.
struct Step {
    at: usize,
    removed: String,
    inserted: String,
    /// The selection before the edit, restored by undo.
    sel_before: (usize, usize),
    time: f64,
}

impl Step {
    /// Does `next` continue this step (typing on, or deleting on, at the
    /// same place, soon after)?
    fn joins(&self, next: &Step) -> bool {
        let single = |s: &str| s.chars().count() == 1;
        if next.time - self.time >= GROUP_GAP {
            return false;
        }
        let typing = self.removed.is_empty()
            && next.removed.is_empty()
            && single(&next.inserted)
            && next.inserted != "\n"
            && next.at == self.at + self.inserted.len();
        let deleting = self.inserted.is_empty()
            && next.inserted.is_empty()
            && single(&next.removed)
            && (next.at + next.removed.len() == self.at || next.at == self.at);
        typing || deleting
    }

    fn join(&mut self, next: Step) {
        if next.removed.is_empty() {
            self.inserted.push_str(&next.inserted);
        } else if next.at < self.at {
            // Backspace: the removed char comes before.
            self.removed.insert_str(0, &next.removed);
            self.at = next.at;
        } else {
            self.removed.push_str(&next.removed);
        }
        self.time = next.time;
    }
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
            editable: false,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// Replace `range` of `text` with `insert`, keeping the line index up to
    /// date: the line starts inside `range` go, those in `insert` come in,
    /// and the later ones shift.
    pub fn edit(&mut self, text: &mut String, range: Range<usize>, insert: &str) {
        let first = self.line_of(range.start);
        let at_char = self.char_of(text, range.start);
        let removed_chars = text[range.clone()].chars().count();
        // Lines starting inside the removed text.
        let gone = self.line_bytes.partition_point(|&s| s <= range.end);
        let mut bytes = Vec::new();
        let mut chars = Vec::new();
        let mut n = 0;
        for (i, c) in insert.char_indices() {
            n += 1;
            if c == '\n' {
                bytes.push(range.start + i + 1);
                chars.push(at_char + n);
            }
        }
        let new_lines = bytes.len();
        let byte_shift = insert.len() as isize - range.len() as isize;
        let char_shift = n as isize - removed_chars as isize;
        for s in &mut self.line_bytes[gone..] {
            *s = s.wrapping_add_signed(byte_shift);
        }
        for s in &mut self.line_chars[gone..] {
            *s = s.wrapping_add_signed(char_shift);
        }
        self.line_bytes.splice(first + 1..gone, bytes);
        self.line_chars.splice(first + 1..gone, chars);
        text.replace_range(range, insert);
        self.text_len = text.len();
        // The new lines may be the widest (the width never shrinks).
        for line in first..=first + new_lines {
            let s = &text[self.line_range(text, line)];
            let tabs = s.bytes().filter(|&b| b == b'\t').count();
            let cols = s.chars().take(MAX_SHOWN + 1).count() + 3 * tabs;
            self.max_cols = self.max_cols.max(cols.min(MAX_SHOWN + 1));
        }
    }

    /// Replace `range` with `insert` as an undoable step (typing joins the
    /// last one) and put the caret after it.
    fn replace(&mut self, text: &mut String, range: Range<usize>, insert: &str, now: f64) {
        let step = Step {
            at: range.start,
            removed: text[range.clone()].to_owned(),
            inserted: insert.to_owned(),
            sel_before: self.sel,
            time: now,
        };
        let caret = range.start + insert.len();
        self.edit(text, range, insert);
        self.sel = (caret, caret);
        self.redo.clear();
        match self.undo.last_mut() {
            Some(last) if last.joins(&step) => last.join(step),
            _ => {
                self.undo.push(step);
                if self.undo.len() > MAX_UNDOS {
                    self.undo.remove(0);
                }
            }
        }
    }

    /// Undo the last step; false if there was none.
    fn undo(&mut self, text: &mut String) -> bool {
        let Some(step) = self.undo.pop() else {
            return false;
        };
        let end = step.at + step.inserted.len();
        self.edit(text, step.at..end, &step.removed);
        self.sel = step.sel_before;
        self.redo.push(step);
        true
    }

    /// Redo the last undone step; false if there was none.
    fn redo(&mut self, text: &mut String) -> bool {
        let Some(step) = self.redo.pop() else {
            return false;
        };
        let end = step.at + step.removed.len();
        self.edit(text, step.at..end, &step.inserted);
        let caret = step.at + step.inserted.len();
        self.sel = (caret, caret);
        self.undo.push(step);
        true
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
    let focused = ui.memory(|m| m.has_focus(id));
    let bar_open = doc.find.is_some();
    if focused {
        // Keep the arrows (Tab when editing, Escape while the find bar is
        // open) here; egui would move the focus on them.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    tab: view.editable,
                    escape: bar_open,
                },
            );
        });
        if bar_open && super::take_escape(ui) {
            doc.find = None;
        }
    }

    let before = view.sel;
    let edited =
        focused && view.editable && edit_keys(ui, &mut doc.text, &mut view, theme.tab_width);
    if edited {
        doc.mark_edited();
    }
    let text = &doc.text;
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
    let keys_moved = (focused && move_keys(ui, &mut view, text, page)) || edited;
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
                super::drag_autoscroll(ui, p, row_h);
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
        let bg = if view.editable {
            theme.big_bg
        } else {
            theme.read_only_bg
        };
        painter.rect_filled(clip, 0.0, bg);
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

/// Editing keys, for an editable view: typed text, paste, cut, Enter
/// (keeping the line's indent), Tab (spaces), Backspace/Delete, undo/redo.
/// Takes the events it handles out of the input. True if the text changed.
fn edit_keys(ui: &mut Ui, text: &mut String, view: &mut View, tab_width: usize) -> bool {
    let now = ui.input(|i| i.time);
    let events = ui.input_mut(|i| std::mem::take(&mut i.events));
    let mut kept = Vec::new();
    let mut changed = false;
    for event in events {
        let (a, b) = sorted(view.sel);
        let caret = view.sel.1;
        let insert = match &event {
            Event::Text(t) | Event::Paste(t) => Some((a..b, t.clone())),
            Event::Cut if a < b => {
                ui.ctx().copy_text(text[a..b].to_owned());
                Some((a..b, String::new()))
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => match key {
                Key::Enter => {
                    let start = view.line_start(view.line_of(caret));
                    let indent: String = text[start..a]
                        .chars()
                        .take_while(|c| *c == ' ' || *c == '\t')
                        .collect();
                    Some((a..b, format!("\n{indent}")))
                }
                Key::Tab if !modifiers.any() => Some((a..b, " ".repeat(tab_width))),
                Key::Backspace if a < b => Some((a..b, String::new())),
                Key::Backspace => text[..a]
                    .chars()
                    .next_back()
                    .map(|c| (a - c.len_utf8()..a, String::new())),
                Key::Delete if a < b => Some((a..b, String::new())),
                Key::Delete => text[a..]
                    .chars()
                    .next()
                    .map(|c| (a..a + c.len_utf8(), String::new())),
                Key::Z if modifiers.command && modifiers.shift => {
                    changed |= view.redo(text);
                    continue;
                }
                Key::Z if modifiers.command => {
                    changed |= view.undo(text);
                    continue;
                }
                Key::Y if modifiers.command => {
                    changed |= view.redo(text);
                    continue;
                }
                _ => {
                    kept.push(event);
                    continue;
                }
            },
            _ => {
                kept.push(event);
                continue;
            }
        };
        if let Some((range, s)) = insert
            && !(range.is_empty() && s.is_empty())
        {
            view.replace(text, range, &s, now);
            changed = true;
        }
    }
    ui.input_mut(|i| i.events = kept);
    changed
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The index after `edit` equals a fresh one of the result.
    fn check(view: &View, text: &str) {
        let fresh = View::new(text, Vec::new());
        assert_eq!(view.line_bytes, fresh.line_bytes, "{text:?}");
        assert_eq!(view.line_chars, fresh.line_chars, "{text:?}");
        assert_eq!(view.text_len, fresh.text_len);
    }

    #[test]
    fn edits_keep_the_line_index() {
        let mut text = String::from("ab\ncdé\n\nfg\nh");
        let mut view = View::new(&text, Vec::new());
        let edits: [(Range<usize>, &str); 9] = [
            (1..1, "x"),      // inside a line
            (0..0, "\n"),     // a new first line
            (4..9, ""),       // across lines
            (2..2, "ø\nå\n"), // multibyte, two new lines
            (0..8, "q"),      // most of it
            (1..1, "\n\n\n"),
            (2..4, "é"),
            (0..0, ""),
            (0..1, "end\n"),
        ];
        for (range, insert) in edits {
            let range = range.start.min(text.len())..range.end.min(text.len());
            view.edit(&mut text, range, insert);
            check(&view, &text);
        }
        let end = text.len();
        view.edit(&mut text, end..end, "\nlast");
        check(&view, &text);
        let end = text.len();
        view.edit(&mut text, 0..end, "");
        check(&view, &text);
    }

    #[test]
    fn typing_is_one_undo_step_and_redo_restores() {
        let original = "int x;\n";
        let mut text = original.to_owned();
        let mut view = View::new(&text, Vec::new());
        view.sel = (3, 3);
        for (i, c) in ["a", "b", "c"].into_iter().enumerate() {
            let at = view.sel.1;
            view.replace(&mut text, at..at, c, i as f64 * 0.1);
        }
        assert_eq!(text, "intabc x;\n");
        // Backspace twice joins one step; a newline is its own.
        for i in 0..2 {
            let at = view.sel.1;
            view.replace(&mut text, at - 1..at, "", 1.0 + i as f64 * 0.1);
        }
        assert_eq!(text, "inta x;\n");
        let at = view.sel.1;
        view.replace(&mut text, at..at, "\n", 1.5);
        check(&view, &text);

        assert!(view.undo(&mut text));
        assert_eq!(text, "inta x;\n");
        assert!(view.undo(&mut text));
        assert_eq!(text, "intabc x;\n");
        assert!(view.undo(&mut text));
        assert_eq!((text.as_str(), view.sel), (original, (3, 3)));
        assert!(!view.undo(&mut text));
        check(&view, &text);
        for _ in 0..3 {
            assert!(view.redo(&mut text));
        }
        assert_eq!(text, "inta\n x;\n");
        check(&view, &text);
        assert!(!view.redo(&mut text));
    }
}
