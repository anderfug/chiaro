//! Find/replace in the whole project (Ctrl+Shift+F / Ctrl+Shift+R): a
//! modal in the middle of the window listing every hit. Searches run on a
//! background thread (see `search.rs`: no index, a fresh walk each time).

use super::icons::Icon;
use super::*;
use crate::search::{self, Hit};

#[derive(Default)]
pub(super) struct ProjectSearch {
    query: String,
    replacement: String,
    replace: bool,
    pub(super) hits: Vec<Hit>,
    truncated: bool,
    selected: usize,
    /// The running search; a new one replaces (and so drops) the old one.
    pending: Option<Receiver<(Vec<Hit>, bool)>>,
    focus_query: bool,
    scroll_to_selected: bool,
    /// Replace All asked "are you sure?": the files and the match count.
    confirm_all: Option<(Vec<PathBuf>, usize)>,
}

enum Action {
    Search,
    Open(usize),
    Replace(usize),
    AskReplaceAll,
    ReplaceAll,
    Close,
}

/// The nearest char boundary at or below `byte` (the file may have changed
/// since the search).
fn floor_boundary(text: &str, byte: usize) -> usize {
    let mut at = byte.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

impl App {
    /// Open the modal (`replace`: with the replace row), searching for the
    /// active editor's one-line selection or the last query.
    pub(super) fn open_project_search(&mut self, replace: bool) {
        if self.project.is_none() {
            return;
        }
        let mut query = self.last_query.clone();
        if let Some(id) = self.active_doc()
            && let Some(doc) = self.docs.get(&id)
        {
            let (a, b) = editor::find::selection(&self.ctx, egui::Id::unique(("editor", id)));
            let selected = &doc.text[byte_index(&doc.text, a)..byte_index(&doc.text, b)];
            if !selected.is_empty() && !selected.contains('\n') {
                query = selected.to_owned();
            }
        }
        let search = self
            .project_search
            .get_or_insert_with(ProjectSearch::default);
        search.query = query;
        search.replace = replace;
        search.focus_query = true;
        search.confirm_all = None;
        self.start_project_search();
    }

    /// Search again for the current query (open documents: their buffers).
    fn start_project_search(&mut self) {
        let Some(filter) = self.project.as_ref().map(|p| p.filter.clone()) else {
            return;
        };
        let open: HashMap<PathBuf, String> = self
            .docs
            .values()
            // Big files are never searched (and cloning them is costly).
            .filter(|d| !d.big)
            .map(|d| (d.canonical.clone(), d.text.clone()))
            .collect();
        let wake = self.wake();
        let Some(search) = self.project_search.as_mut() else {
            return;
        };
        let query = search.query.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(search::search_project(
                &filter,
                &query,
                &open,
                search::MAX_HITS,
            ));
            wake();
        });
        search.pending = Some(rx);
    }

    pub(super) fn poll_project_search(&mut self) {
        let Some(search) = self.project_search.as_mut() else {
            return;
        };
        if let Some((hits, truncated)) = search.pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            search.hits = hits;
            search.truncated = truncated;
            search.selected = search.selected.min(search.hits.len().saturating_sub(1));
            search.pending = None;
        }
    }

    pub(super) fn project_search_modal(&mut self, ctx: &egui::Context) {
        let Some((root, filter)) = self
            .project
            .as_ref()
            .map(|p| (p.root.clone(), p.filter.clone()))
        else {
            self.project_search = None;
            return;
        };
        let Some(search) = self.project_search.as_mut() else {
            return;
        };
        let mut action = None;
        let dark = self.theme.dark;
        let font = FontId::monospace(self.theme.font.size.min(13.0));
        let size = ctx.content_rect().size() * egui::vec2(0.7, 0.7);

        // ↑/↓ pick a hit, even while the query field has focus.
        let (down, up) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
            )
        });
        if !search.hits.is_empty() && (down || up) {
            let last = search.hits.len() - 1;
            search.selected = if down {
                (search.selected + 1).min(last)
            } else {
                search.selected.saturating_sub(1)
            };
            search.scroll_to_selected = true;
        }

        let modal = egui::Modal::new(egui::Id::unique("project-search")).show(ctx, |ui| {
            ui.set_width(size.x);
            ui.set_height(size.y);
            ui.horizontal(|ui| {
                ui.strong("Find in Project");
                ui.checkbox(&mut search.replace, "Replace");
            });
            let query_id = egui::Id::unique("project-search-query");
            let resp = ui.add(
                egui::TextEdit::singleline(&mut search.query)
                    .id(query_id)
                    .hint_text("Text to find (case-sensitive)")
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(&mut search.focus_query) {
                resp.request_focus();
                let mut state = egui::widgets::text_edit::TextEditState::load(ctx, query_id)
                    .unwrap_or_default();
                let all = egui::text_selection::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(search.query.chars().count()),
                );
                state.cursor.set_char_range(Some(all));
                state.store(ctx, query_id);
            }
            if resp.changed() {
                action = Some(Action::Search);
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                if !search.hits.is_empty() {
                    action = Some(Action::Open(search.selected));
                }
                resp.request_focus();
            }
            if search.replace {
                ui.horizontal(|ui| {
                    let all_w = 110.0;
                    ui.add(
                        egui::TextEdit::singleline(&mut search.replacement)
                            .hint_text("Replace with")
                            .desired_width(ui.available_width() - all_w),
                    );
                    if ui
                        .add_enabled(!search.hits.is_empty(), egui::Button::new("Replace All…"))
                        .clicked()
                    {
                        action = Some(Action::AskReplaceAll);
                    }
                });
            }

            ui.horizontal(|ui| {
                if search.pending.is_some() {
                    ui.spinner();
                }
                let n = search.hits.len();
                let status = match n {
                    _ if search.query.is_empty() => String::new(),
                    0 if search.pending.is_none() => "No results".to_owned(),
                    0 => String::new(),
                    _ => format!(
                        "{} in {}{}",
                        search::count(n, "match"),
                        search::count(search::file_count(&search.hits), "file"),
                        if search.truncated {
                            " (showing the first ones)"
                        } else {
                            ""
                        }
                    ),
                };
                ui.weak(status);
            });
            if let Some((files, count)) = &search.confirm_all {
                let (files, count) = (files.len(), *count);
                ui.horizontal(|ui| {
                    ui.colored_label(
                        editor::severity_color(Severity::Warning, dark),
                        format!(
                            "{} in {}. Files that aren't open are written at once.",
                            search::count(count, "match"),
                            search::count(files, "file")
                        ),
                    );
                    if ui.button(format!("Replace {count}")).clicked() {
                        action = Some(Action::ReplaceAll);
                    }
                    if ui.button("Cancel").clicked() {
                        search.confirm_all = None;
                    }
                });
            }
            ui.separator();

            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut prev: Option<&Path> = None;
                    for (i, hit) in search.hits.iter().enumerate() {
                        if prev != Some(hit.path.as_path()) {
                            let rel = hit.path.strip_prefix(&root).unwrap_or(&hit.path);
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                Icon::of(&hit.path, false).show(ui, dark);
                                ui.strong(rel.display().to_string());
                            });
                            prev = Some(&hit.path);
                        }
                        ui.horizontal(|ui| {
                            let job = hit_job(ui, hit, &font, dark);
                            let row = ui.add(egui::Button::selectable(i == search.selected, job));
                            if row.clicked() {
                                action = Some(Action::Open(i));
                            }
                            if i == search.selected && search.scroll_to_selected {
                                row.scroll_to_me(None);
                            }
                            if search.replace && ui.small_button("Replace").clicked() {
                                action = Some(Action::Replace(i));
                            }
                        });
                    }
                    search.scroll_to_selected = false;
                });
        });
        if modal.should_close() {
            action = Some(Action::Close);
        }

        let Some(action) = action else {
            return;
        };
        if !search.query.is_empty() {
            self.last_query.clone_from(&search.query);
        }
        match action {
            Action::Search => {
                search.confirm_all = None;
                search.selected = 0;
                self.start_project_search();
            }
            Action::Open(i) => {
                let hit = search.hits[i].clone();
                self.project_search = None;
                let from = self.current_pos();
                let target = |text: &str| Jump {
                    cursor: char_index(text, floor_boundary(text, hit.range.end)),
                    anchor: Some(char_index(text, floor_boundary(text, hit.range.start))),
                    scroll: None,
                    focus: true,
                };
                if self.go_to(&hit.path, target)
                    && let Some(from) = from
                {
                    self.nav.jumped(from);
                }
            }
            Action::Replace(i) => {
                let hit = search.hits[i].clone();
                let (query, with) = (search.query.clone(), search.replacement.clone());
                match self.docs.values_mut().find(|d| d.canonical == hit.path) {
                    Some(doc) if doc.text.get(hit.range.clone()) == Some(query.as_str()) => {
                        doc.text.replace_range(hit.range.clone(), &with);
                        doc.mark_edited();
                    }
                    Some(_) => self.status = "the file changed since the search".to_owned(),
                    None => {
                        if let Err(e) =
                            search::replace_in_file(&hit.path, &hit.range, &query, &with)
                        {
                            self.status = format!("replace failed: {e}");
                        }
                    }
                }
                self.start_project_search();
            }
            Action::AskReplaceAll => {
                // Count everything, not just the hits shown.
                let open = self
                    .docs
                    .values()
                    // Big files are never searched (and cloning them is costly).
                    .filter(|d| !d.big)
                    .map(|d| (d.canonical.clone(), d.text.clone()))
                    .collect();
                let (all, _) = search::search_project(&filter, &search.query, &open, usize::MAX);
                let mut files: Vec<PathBuf> = all.iter().map(|h| h.path.clone()).collect();
                files.dedup();
                search.confirm_all = Some((files, all.len()));
            }
            Action::ReplaceAll => {
                let Some((files, _)) = search.confirm_all.take() else {
                    return;
                };
                let (query, with) = (search.query.clone(), search.replacement.clone());
                let (mut count, mut changed) = (0, 0);
                for path in files {
                    let result = match self.docs.values_mut().find(|d| d.canonical == path) {
                        Some(doc) => {
                            let (text, n) = search::replace_all(&doc.text, &query, &with);
                            if n > 0 {
                                doc.text = text;
                                doc.mark_edited();
                            }
                            Ok(n)
                        }
                        None => search::replace_all_in_file(&path, &query, &with),
                    };
                    match result {
                        Ok(n) => {
                            count += n;
                            changed += usize::from(n > 0);
                        }
                        Err(e) => self.log_line(format!("replace in {}: {e}", path.display())),
                    }
                }
                self.status = format!(
                    "replaced {} in {}",
                    search::count(count, "match"),
                    search::count(changed, "file")
                );
                self.scan_symbols();
                self.start_project_search();
            }
            Action::Close => self.project_search = None,
        }
    }
}

/// A hit row: "12: the line" with the match highlighted.
fn hit_job(ui: &egui::Ui, hit: &Hit, font: &FontId, dark: bool) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let format = |color, background| egui::TextFormat {
        font_id: font.clone(),
        color,
        background,
        ..Default::default()
    };
    let text_color = ui.visuals().text_color();
    let none = egui::Color32::TRANSPARENT;
    let mark = if dark {
        egui::Color32::from_rgba_unmultiplied(0xff, 0xb0, 0x00, 0x60)
    } else {
        egui::Color32::from_rgba_unmultiplied(0xff, 0xd0, 0x00, 0x90)
    };
    let line = &hit.line_text;
    job.append(
        &format!("{:>5}  ", hit.line + 1),
        0.0,
        format(ui.visuals().weak_text_color(), none),
    );
    job.append(&line[..hit.col.start], 0.0, format(text_color, none));
    job.append(&line[hit.col.clone()], 0.0, format(text_color, mark));
    job.append(&line[hit.col.end..], 0.0, format(text_color, none));
    job
}
