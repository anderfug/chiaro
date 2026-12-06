//! Menus, banner, status bar, file tree, log panel, dialogs and tabs.

use super::files_ui::TreeAction;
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
        let tree = Tree {
            active: active_path.as_deref(),
            errors: &errors,
            reveal: reveal.as_deref(),
        };
        let root = project.tree.path.clone();
        let title = ui.add(
            egui::Label::new(RichText::new(&project.tree.name).strong())
                .sense(egui::Sense::click()),
        );
        root_target(ui, &title, &root, &mut action);
        ui.separator();
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for node in project.tree.children().iter_mut() {
                    tree.node(ui, node, &mut action);
                }
                // The empty space below the tree stands for the root too.
                let rest = ui.allocate_response(ui.available_size(), egui::Sense::click());
                root_target(ui, &rest, &root, &mut action);
            });
        if let Some(action) = action {
            self.tree_action(action);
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

/// Files with errors, and the colour of the dot painted after them (and
/// after the folders containing them) in the file tree.
struct ErrorMarks {
    files: Vec<PathBuf>,
    color: egui::Color32,
}

/// Room reserved after a tree label for the error dot.
const DOT_ROOM: f32 = 10.0;

impl ErrorMarks {
    fn has(&self, path: &Path) -> bool {
        self.files.iter().any(|f| f.starts_with(path))
    }

    /// `name`, plus room for the dot if `path` (a file or folder) has errors.
    fn label<'a>(&self, path: &Path, name: String) -> egui::Atoms<'a> {
        let mut atoms = egui::Atoms::new(name);
        if self.has(path) {
            atoms.push_right(egui::AtomExt::atom_size(
                egui::Atom::default(),
                egui::vec2(DOT_ROOM, 0.0),
            ));
        }
        atoms
    }

    /// Paint the dot into the room `label` left at the right of `rect`.
    fn paint(&self, ui: &egui::Ui, path: &Path, rect: egui::Rect) {
        if self.has(path) {
            let x = rect.right() - ui.spacing().button_padding.x - DOT_ROOM / 2.0;
            ui.painter()
                .circle_filled(egui::pos2(x, rect.center().y), 3.5, self.color);
        }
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
    /// Open the folders down to this path, and scroll to it.
    reveal: Option<&'a Path>,
}

impl Tree<'_> {
    fn node(&self, ui: &mut egui::Ui, node: &mut TreeNode, action: &mut Option<TreeAction>) {
        let revealed = self.reveal == Some(node.path.as_path());
        let response = if node.is_dir {
            let mut header =
                egui::CollapsingHeader::new(self.errors.label(&node.path, node.name.clone()))
                    .id_salt(&node.path);
            if self.reveal.is_some_and(|r| r.starts_with(&node.path)) && !revealed {
                header = header.open(Some(true));
            }
            let header = header.show(ui, |ui| {
                let children = node.children();
                if children.is_empty() {
                    ui.weak("(empty)");
                }
                for child in children.iter_mut() {
                    self.node(ui, child, action);
                }
            });
            let response = header.header_response.interact(egui::Sense::drag());
            item_menu(&response, &node.path, &node.path, action);
            drop_target(ui, &response, &node.path, action);
            response
        } else {
            let is_active = self.active == Some(node.path.as_path());
            let icon = match node.path.extension().and_then(|e| e.to_str()) {
                _ if node.name == "CMakeLists.txt" => "⚙",
                Some("c" | "h" | "cpp" | "hpp" | "cc") => "📝",
                _ => "📄",
            };
            let label = self
                .errors
                .label(&node.path, format!("{icon} {}", node.name));
            let response = ui.add(
                egui::Button::selectable(is_active, label).sense(egui::Sense::click_and_drag()),
            );
            if response.clicked() {
                *action = Some(TreeAction::Open(node.path.clone()));
            }
            let dir = node.path.parent().unwrap_or(&node.path);
            item_menu(&response, &node.path, dir, action);
            response
        };
        self.errors.paint(ui, &node.path, response.rect);
        drag_source(ui, &response, &node.path, &node.name);
        if revealed {
            response.scroll_to_me(None);
        }
    }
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
        if editor::show(ui, doc, self.hl, self.theme, self.last_query) {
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
