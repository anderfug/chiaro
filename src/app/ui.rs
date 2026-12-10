//! Menus, banner, status bar, file tree, log panel, dialogs and tabs.

use super::files_ui::TreeAction;
use super::icons::{self, Icon};
use super::*;
use crate::git;

impl App {
    pub(super) fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui
                    .add(
                        egui::Button::new("Open Folder…")
                            .shortcut_text(ui.ctx().format_shortcut(&OPEN)),
                    )
                    .clicked()
                {
                    self.pick_folder();
                }
                if ui.button("Open Folder in New Window…").clicked() {
                    self.open_folder_in_new_window();
                }
                ui.menu_button("Open Recent", |ui| self.recent_menu(ui));
                ui.separator();
                let has_project = self.project.is_some();
                if ui
                    .add_enabled(has_project, egui::Button::new("New File…"))
                    .clicked()
                {
                    self.new_in_active_folder(false);
                }
                if ui
                    .add_enabled(has_project, egui::Button::new("New Folder…"))
                    .clicked()
                {
                    self.new_in_active_folder(true);
                }
                ui.separator();
                if ui
                    .add(egui::Button::new("Save").shortcut_text(ui.ctx().format_shortcut(&SAVE)))
                    .clicked()
                    && let Some(id) = self.active_doc()
                {
                    self.save_doc(id);
                }
                if ui
                    .add(
                        egui::Button::new("Close Tab")
                            .shortcut_text(ui.ctx().format_shortcut(&CLOSE)),
                    )
                    .clicked()
                    && let Some(id) = self.active_doc()
                {
                    self.request_close(id);
                }
                ui.separator();
                if ui.button("Quit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                if ui
                    .add_enabled(
                        !self.docs.is_empty(),
                        egui::Button::new("Reindent selection / file")
                            .shortcut_text(ui.ctx().format_shortcut(&REINDENT)),
                    )
                    .clicked()
                {
                    self.request_reindent();
                }
                if ui
                    .add_enabled(
                        !self.docs.is_empty(),
                        egui::Button::new("Toggle comment")
                            .shortcut_text(ui.ctx().format_shortcut(&TOGGLE_COMMENT)),
                    )
                    .clicked()
                {
                    self.request_toggle_comment();
                }
                if ui
                    .add_enabled(
                        !self.docs.is_empty(),
                        egui::Button::new("Show change")
                            .shortcut_text(ui.ctx().format_shortcut(&SHOW_CHANGE)),
                    )
                    .clicked()
                {
                    self.request_show_change();
                }
                ui.separator();
                let has_doc = !self.docs.is_empty();
                let has_project = self.project.is_some();
                for (label, shortcut, enabled, replace, project) in [
                    ("Find…", &FIND, has_doc, false, false),
                    ("Replace…", &REPLACE, has_doc, true, false),
                    (
                        "Find in Project…",
                        &FIND_IN_PROJECT,
                        has_project,
                        false,
                        true,
                    ),
                    (
                        "Replace in Project…",
                        &REPLACE_IN_PROJECT,
                        has_project,
                        true,
                        true,
                    ),
                ] {
                    let button =
                        egui::Button::new(label).shortcut_text(ui.ctx().format_shortcut(shortcut));
                    if ui.add_enabled(enabled, button).clicked() {
                        if project {
                            self.open_project_search(replace);
                        } else {
                            self.request_find(replace);
                        }
                    }
                }
            });
            ui.menu_button("Navigate", |ui| {
                if ui
                    .add_enabled(
                        !self.docs.is_empty(),
                        egui::Button::new("Go to Definition")
                            .shortcut_text(ui.ctx().format_shortcut(&GOTO_DEFINITION)),
                    )
                    .clicked()
                {
                    self.request_goto_definition();
                }
                if ui
                    .add_enabled(
                        !self.docs.is_empty(),
                        egui::Button::new("Go to Line…")
                            .shortcut_text(ui.ctx().format_shortcut(&GO_TO_LINE)),
                    )
                    .clicked()
                {
                    self.request_go_to_line();
                }
                if ui
                    .add_enabled(
                        self.project.is_some(),
                        egui::Button::new("File Tree")
                            .shortcut_text(ui.ctx().format_shortcut(&FOCUS_TREE)),
                    )
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.toggle_tree_focus(&ctx);
                }
                let ctx = ui.ctx().clone();
                let shortcut = |key: &KeyboardShortcut| ctx.format_shortcut(key);
                if ui
                    .add_enabled(
                        self.nav.can_go_back(),
                        egui::Button::new("Back").shortcut_text(shortcut(&BACK)),
                    )
                    .clicked()
                {
                    self.navigate(false);
                }
                if ui
                    .add_enabled(
                        self.nav.can_go_forward(),
                        egui::Button::new("Forward").shortcut_text(shortcut(&FORWARD)),
                    )
                    .clicked()
                {
                    self.navigate(true);
                }
            });
            ui.menu_button("Project", |ui| {
                let has_project = self.project.is_some();
                if ui
                    .add_enabled(
                        has_project
                            && self.job.is_none()
                            && self.build_system() != BuildSystem::None,
                        egui::Button::new(self.build_system().configure_label()),
                    )
                    .clicked()
                {
                    self.run_configure();
                }
                if ui
                    .add_enabled(has_project, egui::Button::new("Restart clangd"))
                    .clicked()
                {
                    self.restart_lsp();
                }
                if ui
                    .add_enabled(has_project, egui::Button::new("Reload file tree"))
                    .clicked()
                    && let Some(p) = self.project.as_mut()
                {
                    p.refresh();
                }
            });
            ui.menu_button("Git", |ui| self.git_menu(ui));
            ui.menu_button("View", |ui| {
                if ui.button("Output Log").clicked() {
                    self.show_panel(LogTab::Output);
                }
                if ui.button("Git Log").clicked() {
                    self.show_panel(LogTab::Git);
                }
                if ui
                    .add_enabled(self.show_log, egui::Button::new("Hide Bottom Panel"))
                    .clicked()
                {
                    self.show_log = false;
                }
            });
            ui.menu_button("Settings", |ui| {
                if ui
                    .add(
                        egui::Button::new("Settings…")
                            .shortcut_text(ui.ctx().format_shortcut(&SETTINGS)),
                    )
                    .clicked()
                {
                    self.open_settings();
                }
                ui.separator();
                ui.label("Theme");
                let mut pref = ui.ctx().options(|o| o.theme_preference);
                let before = pref;
                ui.radio_value(&mut pref, egui::ThemePreference::System, "Follow system");
                ui.radio_value(&mut pref, egui::ThemePreference::Dark, "Dark mode");
                ui.radio_value(&mut pref, egui::ThemePreference::Light, "Light mode");
                if pref != before {
                    ui.ctx().set_theme(pref);
                    self.cfg.theme = pref.into();
                    if let Err(e) = self.global.save_theme(pref.into()) {
                        self.set_status(format!("cannot save theme: {e}"));
                    }
                }
            });
        });
    }

    /// File → Open Recent: the last projects, newest first.
    pub(super) fn recent_menu(&mut self, ui: &mut egui::Ui) {
        if self.history.recent.is_empty() {
            ui.add_enabled(false, egui::Button::new("No recent projects"));
            return;
        }
        let mut open = None;
        for dir in &self.history.recent {
            if ui.button(dir.display().to_string()).clicked() {
                open = Some(dir.clone());
            }
        }
        ui.separator();
        if ui.button("Clear Recent").clicked() {
            self.history.recent.clear();
            self.history.save();
        }
        if let Some(dir) = open {
            self.request_open_project(dir);
        }
    }

    pub(super) fn banner(&mut self, ui: &mut egui::Ui) {
        let warn = editor::severity_color(crate::diagnostics::Severity::Warning, self.theme.dark);
        if self.build_system() != BuildSystem::None && !self.has_compile_db() {
            ui.horizontal(|ui| {
                ui.colored_label(
                    warn,
                    "⚠ No compile_commands.json — include paths are unknown.",
                );
                if self.job.is_some() {
                    ui.spinner();
                    ui.label("configuring…");
                } else if ui.button(self.build_system().configure_label()).clicked() {
                    self.run_configure();
                }
            });
        }
    }

    /// Clear the status message `STATUS_TIMEOUT` after it was set.
    fn expire_status(&mut self, ctx: &egui::Context) {
        if self.status.is_empty() {
            return;
        }
        let age = self.status_since.elapsed();
        if age >= STATUS_TIMEOUT {
            self.status.clear();
        } else {
            ctx.request_repaint_after(STATUS_TIMEOUT - age);
        }
    }

    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            match self.root() {
                Some(root) => ui.label(root.display().to_string()),
                None => ui.weak("no project"),
            };
            if let Some(branch) = self.project.as_ref().and_then(|p| p.git.branch.clone()) {
                ui.separator();
                self.branch_menu(ui, &branch);
                self.ahead_behind(ui);
            }
            ui.separator();
            ui.label(&self.lsp_status);
            if let Some(doing) = self.git_job_doing() {
                ui.separator();
                ui.spinner();
                ui.label(doing);
            }
            self.expire_status(ui.ctx());
            if !self.status.is_empty() {
                ui.separator();
                ui.label(&self.status);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let active = active_tab(&mut self.dock);
                if let Some(doc) = active.and_then(|id| self.docs.get(&id)) {
                    if doc.read_only() {
                        ui.weak("read-only");
                    }
                    if let Some((l, c)) = doc.cursor {
                        ui.label(format!("Ln {l}, Col {c}"));
                    }
                    let (e, w) = doc.counts();
                    ui.colored_label(
                        editor::severity_color(
                            crate::diagnostics::Severity::Warning,
                            self.theme.dark,
                        ),
                        format!("⚠ {w}"),
                    );
                    ui.colored_label(
                        editor::severity_color(
                            crate::diagnostics::Severity::Error,
                            self.theme.dark,
                        ),
                        format!("✖ {e}"),
                    );
                }
            });
        });
    }

    pub(super) fn file_tree(&mut self, ui: &mut egui::Ui) {
        let focused = ui.memory(|m| m.has_focus(tree_id()));
        let mut open_file = None;
        if focused {
            // Keep egui from moving focus to other widgets on arrow keys.
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    tree_id(),
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
            open_file = self.tree_keys(ui);
        }
        let Some(project) = self.project.as_mut() else {
            ui.vertical_centered(|ui| {
                ui.add_space(20.0);
                if ui.button("Open Folder…").clicked() {
                    self.pick_folder();
                }
            });
            return;
        };
        let active_path = active_tab(&mut self.dock)
            .and_then(|id| self.docs.get(&id))
            .map(|d| d.path.clone());
        // Open files with errors (clangd only reports on open files).
        let errors = ErrorMarks {
            files: self
                .docs
                .values()
                .filter(|d| d.counts().0 > 0)
                .map(|d| d.canonical.clone())
                .collect(),
            color: editor::severity_color(Severity::Error, self.theme.dark),
        };
        let mut action: Option<TreeAction> = None;
        let reveal = self.reveal.take();
        let cursor = self.tree_cursor.clone().filter(|_| focused);
        let mut tree = Tree {
            active: active_path.as_deref(),
            errors: &errors,
            filter: &project.filter,
            ignored: self.theme.ignored,
            git: &project.git.files,
            theme: &self.theme,
            reveal: reveal.as_deref(),
            cursor: cursor.as_deref(),
            scroll_to_cursor: std::mem::take(&mut self.tree_scroll),
            rows: Vec::new(),
            clicked: None,
        };
        let root = project.tree.path.clone();
        let title = project_title(ui, &project.tree.name);
        root_target(ui, &title, &root, &mut action);
        ui.add_space(4.0);
        let scrolled = egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for node in project.tree.children(&project.filter).iter_mut() {
                    tree.node(ui, node, 0, &mut action);
                }
                // The empty space below the tree stands for the root too.
                let rest = ui.allocate_response(ui.available_size(), egui::Sense::click());
                root_target(ui, &rest, &root, &mut action);
            });
        // One focus target for the whole tree; the rows themselves aren't.
        ui.interact(
            scrolled.inner_rect,
            tree_id(),
            egui::Sense::focusable_noninteractive(),
        );
        self.tree_rows = tree.rows;
        if let Some(path) = tree.clicked {
            self.tree_cursor = Some(path);
            ui.memory_mut(|m| m.request_focus(tree_id()));
        }
        if let Some(action) = action {
            self.tree_action(action);
        }
        // Enter on a file opens it; Right also moves focus into it.
        if let Some((path, focus)) = open_file
            && let Some(id) = self.open_file(&path)
            && focus
        {
            focus_editor(ui.ctx(), id);
        }
    }

    /// Arrow keys and Enter while the file tree has focus, on last frame's
    /// rows. Returns the file to open, and whether to focus its editor
    /// (Enter on a file: no; Right: yes).
    fn tree_keys(&mut self, ui: &egui::Ui) -> Option<(PathBuf, bool)> {
        let key = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        let (down, up) = (key(egui::Key::ArrowDown), key(egui::Key::ArrowUp));
        let (right, left) = (key(egui::Key::ArrowRight), key(egui::Key::ArrowLeft));
        let enter = key(egui::Key::Enter);
        let rows = &self.tree_rows;
        let index = self
            .tree_cursor
            .as_ref()
            .and_then(|c| rows.iter().position(|(p, _)| p == c));
        if down || up {
            let next = match index {
                Some(i) if down => (i + 1).min(rows.len().saturating_sub(1)),
                Some(i) => i.saturating_sub(1),
                None => 0,
            };
            if let Some((path, _)) = rows.get(next) {
                self.tree_cursor = Some(path.clone());
                self.tree_scroll = true;
            }
            return None;
        }
        let (path, is_dir) = rows.get(index?)?.clone();
        if !is_dir {
            return (enter || right).then_some((path, right));
        }
        let open = is_open(ui.ctx(), &path);
        if enter || (right && !open) || (left && open) {
            set_open(ui.ctx(), &path, !open);
        }
        None
    }

    /// Alt+1 / ⌘1: from the editor into the file tree, with the cursor on the
    /// active file (its folders opened), or from the tree back to the editor.
    pub(super) fn toggle_tree_focus(&mut self, ctx: &egui::Context) {
        let active = self.active_doc();
        if ctx.memory(|m| m.has_focus(tree_id())) {
            if let Some(id) = active {
                focus_editor(ctx, id);
            }
            return;
        }
        let path = active
            .and_then(|id| self.docs.get(&id))
            .map(|d| d.path.clone());
        if path.is_some() {
            self.reveal.clone_from(&path);
            self.tree_scroll = true;
        }
        self.tree_cursor = path.or_else(|| self.tree_rows.first().map(|(p, _)| p.clone()));
        ctx.memory_mut(|m| m.request_focus(tree_id()));
    }

    /// Open the bottom panel on `tab`.
    pub(super) fn show_panel(&mut self, tab: LogTab) {
        self.show_log = true;
        self.log_tab = tab;
    }

    /// The bottom panel: the Output log or the Git Log, as tabs.
    pub(super) fn log_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.log_tab, LogTab::Output, "Output");
            ui.selectable_value(&mut self.log_tab, LogTab::Git, "Git Log");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("✖").on_hover_text("Hide").clicked() {
                    self.show_log = false;
                }
                if self.log_tab == LogTab::Output && ui.small_button("Clear").clicked() {
                    self.log.clear();
                }
            });
        });
        if self.log_tab == LogTab::Git {
            self.git_log_view(ui);
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.log {
                    ui.label(RichText::new(line).monospace().size(12.0));
                }
            });
    }

    pub(super) fn dialogs(&mut self, ctx: &egui::Context) {
        self.go_to_line_modal(ctx);
        self.disk_conflict_modal(ctx);
        if let Some(id) = self.confirm_close {
            let name = self
                .docs
                .get(&id)
                .map(Document::file_name)
                .unwrap_or_default();
            let message = format!("Save changes to {name} before closing?");
            let choice = unsaved_modal(ctx, "confirm-close", &message, "Save", "Don't save");
            if let Some(choice) = choice {
                self.confirm_close = None;
                match choice {
                    Choice::Save if !self.save_doc(id) => {}
                    Choice::Save | Choice::Discard => self.close_doc(id),
                    Choice::Cancel => {}
                }
            }
        }
        if let Some(dir) = self.confirm_switch.clone() {
            let message = format!(
                "Unsaved changes in {}. Opening {} closes all tabs.",
                self.unsaved_names(),
                folder_name(&dir)
            );
            let choice = unsaved_modal(
                ctx,
                "confirm-switch",
                &message,
                "Save all and open",
                "Open without saving",
            );
            if let Some(choice) = choice {
                self.confirm_switch = None;
                match choice {
                    Choice::Save if !self.save_all() => {}
                    Choice::Save | Choice::Discard => self.open_project(dir, true),
                    Choice::Cancel => {}
                }
            }
        }
        if self.confirm_quit {
            let message = format!("Unsaved changes in {}.", self.unsaved_names());
            let choice = unsaved_modal(
                ctx,
                "confirm-quit",
                &message,
                "Save all and quit",
                "Quit without saving",
            );
            if let Some(choice) = choice {
                self.confirm_quit = false;
                match choice {
                    Choice::Save if !self.save_all() => {}
                    Choice::Save | Choice::Discard => {
                        self.allow_quit = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    Choice::Cancel => {}
                }
            }
        }
    }

    /// The Go to Line dialog: a line number, Enter jumps, Esc cancels.
    fn go_to_line_modal(&mut self, ctx: &egui::Context) {
        let lines = self
            .active_doc()
            .and_then(|id| self.docs.get(&id))
            .map_or(1, Document::line_count);
        let Some(input) = self.goto_line.as_mut() else {
            return;
        };
        let mut go = None;
        let modal = egui::Modal::new(egui::Id::unique("go-to-line")).show(ctx, |ui| {
            ui.heading("Go to Line");
            let resp = ui.add(
                egui::TextEdit::singleline(input)
                    .hint_text(format!("Line (1–{lines})"))
                    .desired_width(200.0),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                go = Some(input.trim().parse::<usize>().ok());
            } else {
                resp.request_focus();
            }
        });
        match go {
            Some(line) => {
                self.goto_line = None;
                if let Some(line) = line {
                    self.go_to_line(line);
                }
            }
            None if esc_closes(&modal) => self.goto_line = None,
            None => {}
        }
    }

    /// Before every tab closes (quit, project switch): save the edited
    /// files autosave would. True if nothing unsaved is left; edited big
    /// files are left for the user to decide.
    pub(super) fn save_before_closing_all(&mut self) -> bool {
        let dirty: Vec<DocId> = self
            .docs
            .values()
            .filter(|d| d.dirty && !d.big)
            .map(|d| d.id)
            .collect();
        for id in dirty {
            self.save_doc(id);
        }
        !self.docs.values().any(|d| d.dirty)
    }

    /// The names of the files with unsaved changes.
    pub(super) fn unsaved_names(&self) -> String {
        let mut names: Vec<String> = self
            .docs
            .values()
            .filter(|d| d.dirty)
            .map(Document::file_name)
            .collect();
        names.sort();
        names.join(", ")
    }

    /// Save every file with unsaved changes; false if one failed (the
    /// status bar says why).
    pub(super) fn save_all(&mut self) -> bool {
        let dirty: Vec<DocId> = self
            .docs
            .values()
            .filter(|d| d.dirty)
            .map(|d| d.id)
            .collect();
        let saved: Vec<bool> = dirty.into_iter().map(|id| self.save_doc(id)).collect();
        saved.into_iter().all(|ok| ok)
    }

    pub(super) fn maybe_screenshot(&mut self, ctx: &egui::Context) {
        let Some((_, started, delay)) = &self.screenshot else {
            return;
        };
        if started.elapsed() < *delay {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let (path, ..) = self.screenshot.take().expect("checked above");
        let ctx2 = ctx.clone();
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
            egui::ScreenshotCallback::new(move |image| {
                let [w, h] = image.resolution();
                let mut data = format!("P6\n{w} {h}\n255\n").into_bytes();
                for px in image.pixels() {
                    data.extend_from_slice(&[px.r(), px.g(), px.b()]);
                }
                if let Err(e) = std::fs::write(&path, data) {
                    log::error!("screenshot failed: {e}");
                }
                ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx2.request_repaint();
            }),
        ));
    }
}

/// A button of an "Unsaved changes" dialog.
#[derive(Clone, Copy)]
enum Choice {
    Save,
    Discard,
    Cancel,
}

impl App {
    /// A file changed on disk (git, another program) while it had unsaved
    /// edits: load the disk's version, or keep the buffer's (and save it).
    fn disk_conflict_modal(&mut self, ctx: &egui::Context) {
        let Some(doc) = self.docs.values().find(|d| d.disk_conflict) else {
            return;
        };
        let (id, name) = (doc.id, doc.file_name());
        let what = if doc.path.exists() {
            "changed on disk"
        } else {
            "was deleted on disk"
        };
        let (mut load, mut keep) = (false, false);
        egui::Modal::new(egui::Id::unique("disk-conflict")).show(ctx, |ui| {
            ui.heading("Changed on disk");
            ui.label(format!(
                "{name} {what} (by git or another program) while it had unsaved edits."
            ));
            ui.horizontal(|ui| {
                load = ui.button("Load from disk").clicked();
                keep = ui.button("Keep my version").clicked();
            });
        });
        if load && let Some(doc) = self.docs.get_mut(&id) {
            if doc.path.exists() {
                // The disk's text, or the viewer for a now big or binary file.
                doc.discard_edits();
                self.reload_doc(id);
            } else {
                self.close_doc(id);
            }
        } else if keep && let Some(doc) = self.docs.get_mut(&id) {
            doc.keep_mine();
            self.save_doc(id);
        }
    }
}

/// The "Unsaved changes" modal; returns the button clicked this frame.
fn unsaved_modal(
    ctx: &egui::Context,
    id: &str,
    message: &str,
    save: &str,
    discard: &str,
) -> Option<Choice> {
    let mut choice = None;
    egui::Modal::new(egui::Id::unique(id)).show(ctx, |ui| {
        ui.heading("Unsaved changes");
        ui.label(message);
        ui.horizontal(|ui| {
            for (label, c) in [
                (save, Choice::Save),
                (discard, Choice::Discard),
                ("Cancel", Choice::Cancel),
            ] {
                if ui.button(label).clicked() {
                    choice = Some(c);
                }
            }
        });
    });
    choice
}

/// A folder's own name (`pico2-blink`), or the whole path for `/`.
/// Should a modal one types in close? Esc (or `ui.close()`), not a click
/// outside it: a stray click mustn't lose what was typed. The click took
/// the focus from the field, so it gets it back.
pub(super) fn esc_closes<T>(modal: &egui::ModalResponse<T>) -> bool {
    let ctx = &modal.response.ctx;
    let key = modal.response.id.with("last-focus");
    if modal.backdrop_response.clicked() {
        if let Some(id) = ctx.data(|d| d.get_temp::<egui::Id>(key)) {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        return false;
    }
    if let Some(id) = ctx.memory(|m| m.focused()) {
        ctx.data_mut(|d| d.insert_temp(key, id));
    }
    modal.should_close()
}

pub(super) fn folder_name(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Files with errors, and the colour of the dot painted after them (and
/// after the folders containing them) in the file tree.
struct ErrorMarks {
    files: Vec<PathBuf>,
    color: egui::Color32,
}

/// Room after a tree item's name for the error dot.
const DOT_ROOM: f32 = 14.0;

impl ErrorMarks {
    fn has(&self, path: &Path) -> bool {
        self.files.iter().any(|f| f.starts_with(path))
    }
}

/// The project root's own context menu and drop target (its name above the
/// tree, and the empty space below it).
fn root_target(
    ui: &egui::Ui,
    response: &egui::Response,
    root: &Path,
    action: &mut Option<TreeAction>,
) {
    response.context_menu(|ui| new_items(ui, root, action));
    drop_target(ui, response, root, action);
}

/// The project name above the tree, in a row shaped like the tab bar next
/// to it (same height, text centred, same one-pixel line below), so the two
/// line up. The files panel has no top margin for this.
fn project_title(ui: &mut egui::Ui, name: &str) -> egui::Response {
    let bar = egui_dock::Style::from_egui(ui.style()).tab_bar;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), bar.height),
        egui::Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Label, true, name));
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(
        name.to_owned(),
        egui::TextStyle::Body.resolve(ui.style()),
        ui.visuals().strong_text_color(),
    );
    let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    painter.galley(pos, galley, ui.visuals().strong_text_color());
    let px = ui.ctx().pixels_per_point().recip();
    painter.hline(
        ui.clip_rect().x_range(),
        rect.bottom() - px,
        (px, bar.hline_color),
    );
    response
}

/// "New File…" and "New Folder…" in `dir`.
fn new_items(ui: &mut egui::Ui, dir: &Path, action: &mut Option<TreeAction>) {
    if ui.button("New File…").clicked() {
        *action = Some(TreeAction::NewFile(dir.to_path_buf()));
    }
    if ui.button("New Folder…").clicked() {
        *action = Some(TreeAction::NewFolder(dir.to_path_buf()));
    }
}

/// A tree item's context menu; `dir` is where new items go.
fn item_menu(response: &egui::Response, path: &Path, dir: &Path, action: &mut Option<TreeAction>) {
    response.context_menu(|ui| {
        new_items(ui, dir, action);
        ui.separator();
        if ui.button("Rename…").clicked() {
            *action = Some(TreeAction::Rename(path.to_path_buf()));
        }
        if ui.button("Delete…").clicked() {
            *action = Some(TreeAction::Delete(path.to_path_buf()));
        }
    });
}

/// Let `response` (a tree item) be dragged, showing its name at the pointer.
fn drag_source(ui: &egui::Ui, response: &egui::Response, path: &Path, name: &str) {
    response.dnd_set_drag_payload(path.to_path_buf());
    if response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        if let Some(pos) = ui.ctx().pointer_interact_pos() {
            let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("tree-drag"));
            ui.ctx().layer_painter(layer).text(
                pos + egui::vec2(12.0, 0.0),
                egui::Align2::LEFT_CENTER,
                name,
                egui::TextStyle::Body.resolve(ui.style()),
                ui.visuals().strong_text_color(),
            );
        }
    }
}

/// Dropping a dragged tree item on `response` moves it into `dir`.
fn drop_target(
    ui: &egui::Ui,
    response: &egui::Response,
    dir: &Path,
    action: &mut Option<TreeAction>,
) {
    if response.dnd_hover_payload::<PathBuf>().is_some() {
        ui.painter().rect_stroke(
            response.rect,
            2.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    if let Some(from) = response.dnd_release_payload::<PathBuf>() {
        *action = Some(TreeAction::Move {
            from: from.as_ref().clone(),
            to_dir: dir.to_path_buf(),
        });
    }
}

/// What the file tree needs to draw its items for one frame.
struct Tree<'a> {
    /// The active tab's file.
    active: Option<&'a Path>,
    errors: &'a ErrorMarks,
    filter: &'a Filter,
    /// Name colour of ignored items.
    ignored: egui::Color32,
    /// Files by `git status`, named in `Theme::git_color` (before the
    /// ignored and the selected colour, except untracked ignored ones).
    git: &'a HashMap<PathBuf, git::FileStatus>,
    theme: &'a Theme,
    /// Open the folders down to this path, and scroll to it.
    reveal: Option<&'a Path>,
    /// The keyboard cursor's row, while the tree has focus.
    cursor: Option<&'a Path>,
    scroll_to_cursor: bool,
    /// Out: the visible rows in order, and whether each is a folder.
    rows: Vec<(PathBuf, bool)>,
    /// Out: the row clicked this frame.
    clicked: Option<PathBuf>,
}

/// The file tree's keyboard focus target.
fn tree_id() -> egui::Id {
    egui::Id::unique("file-tree")
}

/// Give keyboard focus to the editor of `doc` (drawn later this frame).
/// A file not edited yet starts at the top (egui would put it at the end).
fn focus_editor(ctx: &egui::Context, doc: DocId) {
    use egui::widgets::text_edit::TextEditState;
    let id = editor::edit_id(doc);
    if TextEditState::load(ctx, id).is_none_or(|s| s.cursor.char_range().is_none()) {
        let mut state = TextEditState::default();
        let start = egui::text::CCursor::new(0);
        state
            .cursor
            .set_char_range(Some(egui::text_selection::CCursorRange::one(start)));
        state.store(ctx, id);
    }
    ctx.memory_mut(|m| m.request_focus(id));
}

/// Folder open state, kept in egui's temp data by path.
fn open_id(path: &Path) -> egui::Id {
    egui::Id::unique(("tree-open", path))
}

fn is_open(ctx: &egui::Context, path: &Path) -> bool {
    ctx.data(|d| d.get_temp(open_id(path)).unwrap_or(false))
}

fn set_open(ctx: &egui::Context, path: &Path, open: bool) {
    ctx.data_mut(|d| d.insert_temp(open_id(path), open));
}

/// Tree row layout: left padding, indent per depth, the arrow column and
/// the gap after it, the icon column, and the gap before the name.
const TREE_PAD: f32 = 4.0;
const TREE_INDENT: f32 = 14.0;
const ARROW_W: f32 = 12.0;
const ARROW_GAP: f32 = 6.0;
const ICON_W: f32 = icons::ICON_SIZE;
const NAME_GAP: f32 = 5.0;

impl Tree<'_> {
    /// One row per item, painted by hand so that at each depth the arrows,
    /// icons and names line up in columns. Call with `item_spacing.y == 0`.
    fn node(
        &mut self,
        ui: &mut egui::Ui,
        node: &mut TreeNode,
        depth: usize,
        action: &mut Option<TreeAction>,
    ) {
        let revealed = self.reveal == Some(node.path.as_path());
        let mut open = node.is_dir && is_open(ui.ctx(), &node.path);
        if node.is_dir && self.reveal.is_some_and(|r| r.starts_with(&node.path)) && !revealed {
            open = true;
        }
        let selected = self.active == Some(node.path.as_path());
        let response = self.row(ui, node, depth, open, selected);
        self.rows.push((node.path.clone(), node.is_dir));

        if response.clicked() {
            self.clicked = Some(node.path.clone());
            if node.is_dir {
                open = !open;
            } else {
                *action = Some(TreeAction::Open(node.path.clone()));
            }
        }
        if node.is_dir {
            set_open(ui.ctx(), &node.path, open);
            item_menu(&response, &node.path, &node.path, action);
            drop_target(ui, &response, &node.path, action);
        } else {
            let dir = node.path.parent().unwrap_or(&node.path);
            item_menu(&response, &node.path, dir, action);
        }
        drag_source(ui, &response, &node.path, &node.name);
        let at_cursor = self.cursor == Some(node.path.as_path());
        if revealed || (at_cursor && self.scroll_to_cursor) {
            response.scroll_to_me(None);
        }

        if open {
            let children = node.children(self.filter);
            if children.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(name_x(depth + 1));
                    ui.weak("(empty)");
                });
            }
            for child in children.iter_mut() {
                self.node(ui, child, depth + 1, action);
            }
        }
    }

    /// Allocate and paint one row: highlight, arrow, icon, name, error dot.
    fn row(
        &self,
        ui: &mut egui::Ui,
        node: &TreeNode,
        depth: usize,
        open: bool,
        selected: bool,
    ) -> egui::Response {
        let visuals = ui.visuals().clone();
        let font = egui::TextStyle::Body.resolve(ui.style());
        // Files only. Untracked build output (in an ignored place) stays in
        // the ignored colour.
        let git = (!node.is_dir)
            .then(|| self.git.get(&node.path))
            .flatten()
            .filter(|s| !(node.ignored && **s == git::FileStatus::Untracked));
        let text_color = if let Some(&status) = git {
            self.theme.git_color(status)
        } else if node.ignored {
            self.ignored
        } else if selected {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        let galley = ui
            .painter()
            .layout_no_wrap(node.name.clone(), font, text_color);
        let height = ui.spacing().interact_size.y.max(galley.size().y) + 4.0;
        let x_name = name_x(depth);
        let width = ui
            .available_width()
            .max(x_name + galley.size().x + DOT_ROOM + TREE_PAD);
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::accesskit::Role::TreeItem, true, selected, &node.name)
        });
        if !ui.is_rect_visible(rect) {
            return response;
        }

        let painter = ui.painter();
        if selected {
            // Gray, not egui's blue selection, which the git colours are
            // hard to read on; a step past the hover gray (64 / 220).
            let gray = if visuals.dark_mode { 78 } else { 208 };
            painter.rect_filled(rect, 3.0, egui::Color32::from_gray(gray));
        } else if response.hovered() {
            painter.rect_filled(rect, 3.0, visuals.widgets.hovered.weak_bg_fill);
        }
        if self.cursor == Some(node.path.as_path()) {
            painter.rect_stroke(
                rect,
                3.0,
                visuals.selection.stroke,
                egui::StrokeKind::Inside,
            );
        }
        let column = |x: f32, w: f32| {
            egui::Rect::from_min_size(
                egui::pos2(rect.left() + x, rect.top()),
                egui::vec2(w, height),
            )
        };
        let x_arrow = x_name - NAME_GAP - ICON_W - ARROW_GAP - ARROW_W;
        if node.is_dir {
            icons::paint_arrow(
                painter,
                column(x_arrow, ARROW_W),
                open,
                visuals.text_color().gamma_multiply(0.55),
            );
        }
        let icon_rect = column(x_arrow + ARROW_W + ARROW_GAP, ICON_W)
            .shrink2(egui::vec2(0.0, (height - ICON_W) / 2.0));
        let icon_color = node.ignored.then_some(self.ignored);
        Icon::of(&node.path, node.is_dir).paint(painter, icon_rect, visuals.dark_mode, icon_color);
        let name_pos = egui::pos2(
            rect.left() + x_name,
            rect.center().y - galley.size().y / 2.0,
        );
        let name_end = name_pos.x + galley.size().x;
        painter.galley(name_pos, galley, text_color);
        if self.errors.has(&node.path) {
            painter.circle_filled(
                egui::pos2(name_end + DOT_ROOM / 2.0, rect.center().y),
                3.5,
                self.errors.color,
            );
        }
        response
    }
}

/// Where names start at `depth`, from the row's left edge.
fn name_x(depth: usize) -> f32 {
    TREE_PAD + depth as f32 * TREE_INDENT + ARROW_W + ARROW_GAP + ICON_W + NAME_GAP
}

/// Renders tabs; borrows what it needs from the app for one frame.
pub(super) struct Viewer<'a> {
    pub(super) docs: &'a mut HashMap<DocId, Document>,
    pub(super) hl: &'a mut Highlighter,
    pub(super) theme: &'a Theme,
    pub(super) closed: Vec<DocId>,
    /// Dirty tabs whose close button was clicked: `App` saves, then closes.
    pub(super) close_requests: Vec<DocId>,
    pub(super) last_query: &'a mut String,
    /// Files by `git status`, for the tab names' colours.
    pub(super) git: Option<&'a HashMap<PathBuf, git::FileStatus>>,
}

impl TabViewer for Viewer<'_> {
    type Tab = DocId;

    fn id(&mut self, tab: &mut DocId) -> egui::Id {
        egui::Id::unique(("tab", *tab))
    }

    fn title(&mut self, tab: &mut DocId) -> egui::WidgetText {
        match self.docs.get(tab) {
            Some(doc) => {
                let mut title = doc.file_name();
                if doc.big {
                    title.push_str(" (big)");
                }
                if doc.dirty {
                    title.push_str(" •");
                }
                // The tree's git colour.
                let text = RichText::new(title);
                match self.git.and_then(|g| g.get(&doc.canonical)) {
                    Some(&status) => text.color(self.theme.git_color(status)).into(),
                    None => text.into(),
                }
            }
            None => "?".into(),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut DocId) {
        let Some(doc) = self.docs.get_mut(tab) else {
            return;
        };
        if doc.view.is_some() {
            editor::view::show(ui, doc, self.theme, self.last_query);
        } else if editor::show(ui, doc, self.hl, self.theme, self.last_query) {
            doc.mark_edited();
        }
    }

    fn on_tab_button(&mut self, tab: &mut DocId, response: &egui::Response) {
        if let Some(doc) = self.docs.get(tab) {
            response
                .clone()
                .on_hover_text(doc.path.display().to_string());
        }
    }

    fn on_close(&mut self, tab: &mut DocId) -> OnCloseResponse {
        if self.docs.get(tab).is_some_and(|d| d.dirty) {
            self.close_requests.push(*tab);
            OnCloseResponse::Ignore
        } else {
            self.closed.push(*tab);
            OnCloseResponse::Close
        }
    }

    /// Viewer tabs get its tint: yellow when read-only, blue for big files
    /// it edits.
    fn tab_style_override(
        &self,
        tab: &DocId,
        global: &egui_dock::TabStyle,
    ) -> Option<egui_dock::TabStyle> {
        let doc = self.docs.get(tab)?;
        doc.view.as_ref()?;
        let mut style = global.clone();
        let fill = if doc.read_only() {
            self.theme.read_only_bg
        } else {
            self.theme.big_bg
        };
        for state in [
            &mut style.active,
            &mut style.inactive,
            &mut style.focused,
            &mut style.hovered,
            &mut style.inactive_with_kb_focus,
            &mut style.active_with_kb_focus,
            &mut style.focused_with_kb_focus,
        ] {
            state.bg_fill = fill;
        }
        Some(style)
    }

    fn scroll_bars(&self, _tab: &DocId) -> [bool; 2] {
        [false, false] // the editor has its own scroll area
    }
}
