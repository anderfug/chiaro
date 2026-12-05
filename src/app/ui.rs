//! Menus, banner, status bar, file tree, log panel, dialogs and tabs.

use super::*;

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
                ui.menu_button("Open Recent", |ui| self.recent_menu(ui));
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
                // The last binding is the one that works everywhere (Alt+arrow
                // on Linux, ⌘[ / ⌘] on macOS).
                let ctx = ui.ctx().clone();
                let shortcut = |keys: &[KeyboardShortcut]| {
                    keys.last()
                        .map_or(String::new(), |k| ctx.format_shortcut(k))
                };
                if ui
                    .add_enabled(
                        self.nav.can_go_back(),
                        egui::Button::new("Back").shortcut_text(shortcut(BACK)),
                    )
                    .clicked()
                {
                    self.navigate(false);
                }
                if ui
                    .add_enabled(
                        self.nav.can_go_forward(),
                        egui::Button::new("Forward").shortcut_text(shortcut(FORWARD)),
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
                    p.tree.refresh();
                }
            });
            ui.menu_button("View", |ui| {
                ui.checkbox(&mut self.show_log, "Output log");
            });
            ui.menu_button("Settings", |ui| {
                ui.label("Theme");
                let mut pref = ui.ctx().options(|o| o.theme_preference);
                let before = pref;
                ui.radio_value(&mut pref, egui::ThemePreference::System, "Follow system");
                ui.radio_value(&mut pref, egui::ThemePreference::Dark, "Dark mode");
                ui.radio_value(&mut pref, egui::ThemePreference::Light, "Light mode");
                if pref != before {
                    ui.ctx().set_theme(pref);
                    if let Err(e) = self.cfg.save_theme(pref.into()) {
                        self.status = format!("cannot save theme: {e}");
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

    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            match self.root() {
                Some(root) => ui.label(root.display().to_string()),
                None => ui.weak("no project"),
            };
            ui.separator();
            ui.label(&self.lsp_status);
            if !self.status.is_empty() {
                ui.separator();
                ui.label(&self.status);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let active = active_tab(&mut self.dock);
                if let Some(doc) = active.and_then(|id| self.docs.get(&id)) {
                    if doc.read_only {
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
        let mut clicked: Option<PathBuf> = None;
        ui.strong(&project.tree.name);
        ui.separator();
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for node in project.tree.children().iter_mut() {
                    tree_node(ui, node, active_path.as_deref(), &mut clicked);
                }
            });
        if let Some(path) = clicked {
            self.open_file(&path);
        }
    }

    pub(super) fn log_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.strong("Output");
            if ui.small_button("Clear").clicked() {
                self.log.clear();
            }
        });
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
                "Some files have unsaved changes. Opening {} closes all tabs.",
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
                    Choice::Save | Choice::Discard => self.open_project(dir),
                    Choice::Cancel => {}
                }
            }
        }
        if self.confirm_quit {
            let choice = unsaved_modal(
                ctx,
                "confirm-quit",
                "Some files have unsaved changes.",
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

    /// Save every file with unsaved changes; false if one failed (the
    /// status bar says why).
    pub(super) fn save_all(&mut self) -> bool {
        let dirty: Vec<DocId> = self
            .docs
            .values()
            .filter(|d| d.dirty)
            .map(|d| d.id)
            .collect();
        dirty.into_iter().all(|id| self.save_doc(id))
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
pub(super) fn folder_name(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn tree_node(
    ui: &mut egui::Ui,
    node: &mut TreeNode,
    active: Option<&Path>,
    clicked: &mut Option<PathBuf>,
) {
    if node.is_dir {
        egui::CollapsingHeader::new(&node.name)
            .id_salt(&node.path)
            .show(ui, |ui| {
                let children = node.children();
                if children.is_empty() {
                    ui.weak("(empty)");
                }
                for child in children.iter_mut() {
                    tree_node(ui, child, active, clicked);
                }
            });
    } else {
        let is_active = active == Some(node.path.as_path());
        let icon = match node.path.extension().and_then(|e| e.to_str()) {
            _ if node.name == "CMakeLists.txt" => "⚙",
            Some("c" | "h" | "cpp" | "hpp" | "cc") => "📝",
            _ => "📄",
        };
        if ui
            .selectable_label(is_active, format!("{icon} {}", node.name))
            .clicked()
        {
            *clicked = Some(node.path.clone());
        }
    }
}

/// Renders tabs; borrows what it needs from the app for one frame.
pub(super) struct Viewer<'a> {
    pub(super) docs: &'a mut HashMap<DocId, Document>,
    pub(super) hl: &'a mut Highlighter,
    pub(super) theme: &'a Theme,
    pub(super) closed: Vec<DocId>,
    pub(super) confirm_close: &'a mut Option<DocId>,
}

impl TabViewer for Viewer<'_> {
    type Tab = DocId;

    fn id(&mut self, tab: &mut DocId) -> egui::Id {
        egui::Id::unique(("tab", *tab))
    }

    fn title(&mut self, tab: &mut DocId) -> egui::WidgetText {
        match self.docs.get(tab) {
            Some(doc) => {
                let (errors, _) = doc.counts();
                let mut title = doc.file_name();
                if doc.dirty {
                    title.push_str(" •");
                }
                let text = RichText::new(title);
                if errors > 0 {
                    text.color(editor::severity_color(
                        crate::diagnostics::Severity::Error,
                        self.theme.dark,
                    ))
                    .into()
                } else {
                    text.into()
                }
            }
            None => "?".into(),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut DocId) {
        let Some(doc) = self.docs.get_mut(tab) else {
            return;
        };
        if editor::show(ui, doc, self.hl, self.theme) {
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
            *self.confirm_close = Some(*tab);
            OnCloseResponse::Ignore
        } else {
            self.closed.push(*tab);
            OnCloseResponse::Close
        }
    }

    /// Read-only files get the yellow tint on their tab too.
    fn tab_style_override(
        &self,
        tab: &DocId,
        global: &egui_dock::TabStyle,
    ) -> Option<egui_dock::TabStyle> {
        if !self.docs.get(tab)?.read_only {
            return None;
        }
        let mut style = global.clone();
        let fill = self.theme.read_only_bg;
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
