//! Top-level application state and layout. The rest of `App` lives in the
//! submodules: clangd glue, the configure step, and the UI panels/dialogs.

mod clangd;
mod configure;
mod files_ui;
mod git_ui;
mod icons;
mod search_ui;
mod settings_ui;
#[cfg(test)]
mod tests;
mod ui;

use clangd::{SignatureReq, send_pending_change};
use configure::BuildSystem;
use ui::Viewer;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use egui::{FontId, Key, KeyboardShortcut, Modifiers, RichText};
use egui_dock::tab_viewer::OnCloseResponse;
use egui_dock::{DockArea, DockState, TabViewer};
use std::sync::mpsc::{Receiver, channel};

use crate::completion;
use crate::config::Config;
use crate::diagnostics::{LineIndex, LspPos, Severity, byte_index, char_index};
use crate::document::{DocId, Document, Jump, Reload};
use crate::editor;
use crate::highlight::{self, Highlighter, Theme};
use crate::history::{self, History};
use crate::lang::Lang;
use crate::lsp::client::RequestId;
use crate::lsp::{LspClient, LspEvent, uri_to_path};
use crate::navigation::{self, NavPos};
use crate::project::{Filter, Project, TreeNode};
use crate::signature;
use crate::symbols::{self, ProjectSymbols};
use crate::toolchain::Toolchain;

const LOG_LIMIT: usize = 2000;
/// Files are saved this long after the last edit.
const AUTOSAVE: Duration = Duration::from_millis(1000);
/// How long a status bar message stays (it's in the Output log too, when
/// it matters).
const STATUS_TIMEOUT: Duration = Duration::from_secs(10);
/// Open files are reloaded after git activity once `.git` has been quiet
/// this long: git takes `index.lock` before it rewrites the work tree, and
/// a file caught mid-checkout would look deleted or cut off.
const GIT_SETTLE: Duration = Duration::from_millis(300);

const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
const CLOSE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::W);
const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
/// Reindent selection (or whole file). Ctrl+Shift+L works too: egui matches
/// shortcuts ignoring an extra Shift.
const REINDENT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::L);
const TOGGLE_COMMENT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Slash);
const FIND: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);
const REPLACE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::R);
const FIND_IN_PROJECT: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::F);
const REPLACE_IN_PROJECT: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::R);
/// Open the change popup of the cursor's line (D for diff).
const SHOW_CHANGE: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::D);
/// The Commit dialog (as in IntelliJ).
const COMMIT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::K);
const SETTINGS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma);
const GOTO_DEFINITION: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::B);
/// Ctrl+G on macOS too (⌘G is Find Next there), as in VS Code.
const GO_TO_LINE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::CTRL, Key::G);
/// Into the file tree and back to the editor, IntelliJ style. On macOS ⌥1
/// types a character, so it's ⌘1 there.
#[cfg(not(target_os = "macos"))]
const FOCUS_TREE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::ALT, Key::Num1);
#[cfg(target_os = "macos")]
const FOCUS_TREE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::MAC_CMD, Key::Num1);
/// Back/Forward: Alt+arrows, as in browsers (GNOME takes Ctrl+Alt+arrows).
/// On macOS ⌥+arrows move by word, so it's ⌃⌘+arrows there. The mouse's
/// back/forward buttons work too.
#[cfg(not(target_os = "macos"))]
const NAV_MODIFIERS: Modifiers = Modifiers::ALT;
#[cfg(target_os = "macos")]
const NAV_MODIFIERS: Modifiers = Modifiers::MAC_CMD.plus(Modifiers::CTRL);
const BACK: KeyboardShortcut = KeyboardShortcut::new(NAV_MODIFIERS, Key::ArrowLeft);
const FORWARD: KeyboardShortcut = KeyboardShortcut::new(NAV_MODIFIERS, Key::ArrowRight);

pub struct App {
    ctx: egui::Context,
    /// The global settings (`config.toml`); the Settings window saves them.
    global: Config,
    /// The settings in effect: `global` with the project's own file over it.
    cfg: Config,
    tc: Toolchain,
    theme: Theme,
    hl: Highlighter,
    project: Option<Project>,
    docs: HashMap<DocId, Document>,
    dock: DockState<DocId>,
    next_id: DocId,
    lsp: Option<LspClient>,
    /// The completion request in flight (at most one) and its document.
    completion_req: Option<(RequestId, DocId)>,
    /// The signature help request in flight (at most one): its document,
    /// and the cursor and LSP version it was asked for (to spot stale replies).
    signature_req: Option<SignatureReq>,
    /// The go-to-definition request in flight and where it was asked from.
    definition_req: Option<(RequestId, NavPos)>,
    /// Jump history for Back/Forward.
    nav: navigation::History,
    /// Names declared in the project's files (completion ranks them first).
    symbols: ProjectSymbols,
    /// A background project scan for `symbols` (a newer one replaces it).
    symbols_scan: Option<Receiver<HashMap<PathBuf, HashSet<String>>>>,
    lsp_status: String,
    /// The running configure step: its log lines and whether it succeeded.
    job: Option<Receiver<(Vec<String>, bool)>>,
    log: Vec<String>,
    show_log: bool,
    /// What the bottom panel shows.
    log_tab: LogTab,
    confirm_close: Option<DocId>,
    /// When to reload open files after git activity (`GIT_SETTLE`).
    git_settle: Option<std::time::Instant>,
    confirm_quit: bool,
    /// The last text searched for (find bars and project search).
    last_query: String,
    /// The Find in Project modal, while open.
    project_search: Option<search_ui::ProjectSearch>,
    /// Project to open once the user decided about unsaved changes.
    confirm_switch: Option<PathBuf>,
    /// The New File / New Folder / Rename / Delete dialog, while open.
    file_dialog: Option<files_ui::FileDialog>,
    /// The Go to Line dialog's input, while open.
    goto_line: Option<String>,
    /// The Settings window, while open.
    settings: Option<settings_ui::SettingsDialog>,
    /// The git command running in the background, and its result.
    git_job: Option<(git_ui::GitJob, Receiver<Result<String, String>>)>,
    /// The New Branch dialog, while open.
    branch_dialog: Option<git_ui::BranchDialog>,
    delete_branch: Option<git_ui::DeleteBranch>,
    /// The Commit dialog, while open, and its message (kept while closed).
    commit: Option<git_ui::CommitDialog>,
    commit_message: String,
    /// Expand the file tree down to this path next frame (a new or moved item).
    reveal: Option<PathBuf>,
    /// The file tree's keyboard cursor (shown while the tree has focus).
    tree_cursor: Option<PathBuf>,
    /// The tree's visible rows last frame, in order, and whether each is a
    /// folder: what the arrow keys move through.
    tree_rows: Vec<(PathBuf, bool)>,
    /// Scroll the cursor row into view on the next frame.
    tree_scroll: bool,
    /// The pointer left the window during a drag; its `PointerGone` is held
    /// back until the release (`hold_pointer_gone`).
    pointer_left: bool,
    allow_quit: bool,
    /// The build compiles the project's own C++ sources: `.h` files are C++.
    cpp_project: bool,
    /// Recently opened projects (`history.toml`).
    history: History,
    /// The status bar's message, cleared `STATUS_TIMEOUT` after it was set.
    status: String,
    /// When `status` was last set (`set_status`).
    status_since: std::time::Instant,
    /// Dev aid: `CHIARO_SCREENSHOT=out.ppm` saves a screenshot after
    /// `CHIARO_SCREENSHOT_DELAY_MS` (default 3000) and quits.
    screenshot: Option<(PathBuf, std::time::Instant, Duration)>,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        cfg: Config,
        history: History,
        root: Option<PathBuf>,
        files: Vec<PathBuf>,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        // Dark/light from config.toml (the Settings menu writes it; default: the OS).
        ctx.set_theme(egui::ThemePreference::from(cfg.theme));
        // Crisper, blacker text in light mode. egui draws dark-on-light glyphs
        // with raw coverage, which looks thin and gray, and its UI text is gray.
        ctx.style_mut_of(egui::Theme::Light, |style| {
            let v = &mut style.visuals;
            // alpha = coverage^0.6: darker glyph edges, without looking bold.
            v.text_options.color_transfer_function =
                egui::epaint::FontColorTransferFunction::Gamma(0.6);
            v.widgets.noninteractive.fg_stroke.color = egui::Color32::from_gray(20);
            v.widgets.inactive.fg_stroke.color = egui::Color32::from_gray(20);
            // Panels (tree, menu and status bars) closer to the white editor (was 248).
            v.panel_fill = egui::Color32::from_gray(252);
            // Dialogs, menus and popups darker, so their white text fields stand out.
            v.window_fill = egui::Color32::from_gray(240);
        });
        // Hack Bold for keywords in light mode (egui ships only Hack Regular).
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "Hack-Bold".into(),
            std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
                "../../fonts/Hack-Bold.ttf"
            ))),
        );
        let mut bold = vec!["Hack-Bold".to_owned()];
        bold.extend(
            fonts.families[&egui::FontFamily::Monospace][1..]
                .iter()
                .cloned(),
        );
        fonts
            .families
            .insert(egui::FontFamily::Name(highlight::BOLD_FAMILY.into()), bold);
        ctx.set_fonts(fonts);
        // Without a project argument, reopen the last project (if it still exists).
        let root = root.or_else(|| history.last_project());
        let tc = Toolchain::discover(&cfg);
        let theme = editor_theme(&cfg, ctx.theme() == egui::Theme::Dark);
        let mut app = Self {
            ctx,
            global: cfg.clone(),
            cfg,
            tc,
            theme,
            hl: Highlighter::new(),
            project: None,
            docs: HashMap::new(),
            dock: DockState::new(Vec::new()),
            next_id: 1,
            lsp: None,
            completion_req: None,
            definition_req: None,
            nav: navigation::History::default(),
            signature_req: None,
            symbols: ProjectSymbols::default(),
            symbols_scan: None,
            lsp_status: "no project".into(),
            job: None,
            log: Vec::new(),
            show_log: false,
            log_tab: LogTab::Output,
            confirm_close: None,
            git_settle: None,
            confirm_quit: false,
            last_query: String::new(),
            project_search: None,
            confirm_switch: None,
            file_dialog: None,
            goto_line: None,
            settings: None,
            git_job: None,
            branch_dialog: None,
            delete_branch: None,
            commit: None,
            commit_message: String::new(),
            reveal: None,
            tree_cursor: None,
            tree_rows: Vec::new(),
            tree_scroll: false,
            pointer_left: false,
            cpp_project: false,
            allow_quit: false,
            history,
            status: String::new(),
            status_since: std::time::Instant::now(),
            screenshot: std::env::var_os("CHIARO_SCREENSHOT").map(|p| {
                let delay = std::env::var("CHIARO_SCREENSHOT_DELAY_MS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(3000);
                (
                    PathBuf::from(p),
                    std::time::Instant::now(),
                    Duration::from_millis(delay),
                )
            }),
        };
        if let Some(root) = root {
            // Files on the command line replace the remembered tabs.
            app.open_project(root.clone(), files.is_empty());
            for file in files {
                let path = if file.is_absolute() {
                    file
                } else {
                    root.join(file)
                };
                app.open_file(&path);
            }
            // Dev aid for scripted testing: run the configure step at startup.
            if std::env::var_os("CHIARO_AUTOCONFIGURE").is_some()
                && app.build_system() != BuildSystem::None
                && !app.has_compile_db()
            {
                app.run_configure();
            }
        }
        app
    }

    fn wake(&self) -> impl Fn() + Send + Sync + 'static {
        let ctx = self.ctx.clone();
        move || ctx.request_repaint()
    }

    fn log_line(&mut self, line: impl Into<String>) {
        self.log.push(line.into());
        if self.log.len() > LOG_LIMIT {
            self.log.drain(..self.log.len() - LOG_LIMIT);
        }
    }

    // ---------------------------------------------------------------- project

    /// Open `root`; `restore` reopens its tabs as they were last left.
    fn open_project(&mut self, root: PathBuf, restore: bool) {
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        if !root.is_dir() {
            self.set_status(format!("not a directory: {}", root.display()));
            return;
        }
        self.save_session();
        if let Some(lsp) = self.lsp.take() {
            lsp.shutdown();
        }
        // The previous project's configure job must not restart clangd here.
        self.job = None;
        self.docs.clear();
        self.dock = DockState::new(Vec::new());
        self.nav = navigation::History::default();
        self.definition_req = None;
        self.file_dialog = None;
        self.log_line(format!("opened project {}", root.display()));
        self.history.add_recent(&root);
        self.history.save();
        self.cfg = self.global.with_project(&root).0;
        self.tc.set_query_driver(&self.cfg);
        self.theme = editor_theme(&self.cfg, self.theme.dark);
        let filter = Filter::new(&root, &self.cfg);
        self.project = Some(Project::open(root, filter, self.wake()));
        self.update_cpp_project();
        self.symbols = ProjectSymbols::default();
        self.scan_symbols();
        self.start_lsp();
        if restore {
            self.restore_session();
        }
    }

    /// Remember the open tabs, their cursors and scroll offsets, and the
    /// active tab of the current project in `history.toml`.
    fn save_session(&mut self) {
        let Some(root) = self.root().map(Path::to_path_buf) else {
            return;
        };
        let active = self.active_doc();
        let ids: Vec<DocId> = self.dock.iter_all_tabs().map(|(_, id)| *id).collect();
        let tabs = ids
            .iter()
            .filter_map(|id| self.docs.get(id))
            .map(|doc| history::Tab {
                // Canonical: `path` may be relative to where Chiaro started.
                path: doc.canonical.clone(),
                cursor: doc.cursor_char,
                scroll: [doc.scroll.x, doc.scroll.y],
            })
            .collect();
        let session = history::Session {
            root,
            active: active.and_then(|a| ids.iter().position(|id| *id == a)),
            tabs,
        };
        self.history.set_session(session);
        self.history.save();
    }

    /// Reopen the current project's remembered tabs, each at its cursor and
    /// scroll offset; the active one gets focus. Files gone since are skipped.
    fn restore_session(&mut self) {
        let Some(session) = self.root().and_then(|r| self.history.session(r)).cloned() else {
            return;
        };
        for (i, tab) in session.tabs.iter().enumerate() {
            let focus = session.active == Some(i);
            self.go_to(&tab.path, |text| Jump {
                cursor: tab.cursor.min(text.chars().count()),
                anchor: None,
                scroll: Some(egui::vec2(tab.scroll[0], tab.scroll[1])),
                focus,
            });
        }
        if let Some(tab) = session.active.and_then(|i| session.tabs.get(i)) {
            self.open_file(&tab.path); // makes it the active tab again
        }
    }

    /// Does the compile database build the project's own C++ sources? Then
    /// `.h` files are C++. Open documents follow a change (clangd hears of
    /// it when it restarts, which follows every configure).
    fn update_cpp_project(&mut self) {
        let cpp = match (self.root(), self.compile_db_dir(), self.build_dir()) {
            (Some(root), Some(db), Some(build)) => {
                crate::makedb::cpp_in_db(&db.join("compile_commands.json"), root, &build)
            }
            _ => false,
        };
        if cpp != self.cpp_project {
            self.cpp_project = cpp;
            for doc in self.docs.values_mut() {
                doc.lang = Lang::of(&doc.path, cpp);
            }
            self.scan_symbols();
        }
    }

    /// (Re)scan the project's declared names on a background thread.
    fn scan_symbols(&mut self) {
        let Some(filter) = self.project.as_ref().map(|p| p.filter.clone()) else {
            return;
        };
        let (tx, rx) = channel();
        let wake = self.wake();
        let cpp = self.cpp_project;
        std::thread::spawn(move || {
            let _ = tx.send(symbols::scan(&filter, cpp));
            wake();
        });
        self.symbols_scan = Some(rx);
    }

    fn poll_symbols(&mut self) {
        if let Some(files) = self.symbols_scan.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.symbols = ProjectSymbols::new(files);
            self.symbols_scan = None;
        }
    }

    fn root(&self) -> Option<&Path> {
        self.project.as_ref().map(|p| p.root.as_path())
    }

    fn build_dir(&self) -> Option<PathBuf> {
        self.root().map(|r| r.join(&self.cfg.build_dir))
    }

    fn pick_folder(&mut self) {
        if let Some(dir) = self.folder_dialog() {
            self.request_open_project(dir);
        }
    }

    fn folder_dialog(&self) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new().set_title("Open project folder");
        if let Some(root) = self.root() {
            dialog = dialog.set_directory(root.parent().unwrap_or(root));
        }
        dialog.pick_folder()
    }

    /// Another window is simply another Chiaro process.
    fn open_folder_in_new_window(&mut self) {
        let Some(dir) = self.folder_dialog() else {
            return;
        };
        let spawned = std::env::current_exe().and_then(|exe| Command::new(exe).arg(&dir).spawn());
        if let Err(e) = spawned {
            self.set_status(format!("cannot start a new window: {e}"));
        }
    }

    /// Open another project, saving first (opening a project closes all
    /// tabs); asks if a save fails or a big file was edited.
    fn request_open_project(&mut self, dir: PathBuf) {
        if !self.save_before_closing_all() {
            self.confirm_switch = Some(dir);
        } else {
            self.open_project(dir, true);
        }
    }

    // ------------------------------------------------------------- documents

    /// Open `path` in a tab (or activate its tab); its id unless it failed.
    fn open_file(&mut self, path: &Path) -> Option<DocId> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(id) = self
            .docs
            .values()
            .find(|d| d.canonical == canonical)
            .map(|d| d.id)
        {
            if let Some(tab) = self.dock.find_tab(&id) {
                let _ = self.dock.set_active_tab(tab);
                self.dock.set_focused_node_and_surface(tab.node_path());
            }
            return Some(id);
        }
        let in_project = self.root().is_some_and(|r| canonical.starts_with(r));
        let big_limit = self.cfg.big_limit();
        match Document::open(self.next_id, path, self.cpp_project, big_limit) {
            Ok(mut doc) => {
                // Big, outside the project, binary or huge: the viewer, with
                // highlighting worked out once (none for big files). It edits
                // big files in the project; the others are read-only.
                if doc.big || doc.placeholder.is_some() || !in_project {
                    let spans = match doc.lsp_lang() {
                        Some(lang) => self.hl.spans(&doc.text, lang),
                        None => Vec::new(),
                    };
                    let mut view = editor::view::View::new(&doc.text, spans);
                    view.editable = doc.big && in_project && doc.placeholder.is_none();
                    doc.view = Some(view);
                }
                doc.read_git_base();
                let id = doc.id;
                self.next_id += 1;
                if let Some(lang) = doc.lsp_lang()
                    && let Some(lsp) = self.lsp.as_mut()
                {
                    lsp.did_open(&doc.uri, lang, doc.version, &doc.text);
                }
                self.docs.insert(id, doc);
                self.dock.push_to_focused_leaf(id);
                if let Some(tab) = self.dock.find_tab(&id) {
                    let _ = self.dock.set_active_tab(tab);
                    self.dock.set_focused_node_and_surface(tab.node_path());
                }
                Some(id)
            }
            Err(e) => {
                self.set_status(format!("cannot open {}: {e}", path.display()));
                None
            }
        }
    }

    // ------------------------------------------------------------ navigation

    /// Where the cursor is now, for the jump history.
    fn current_pos(&mut self) -> Option<NavPos> {
        let id = self.active_doc()?;
        let doc = self.docs.get(&id)?;
        Some(NavPos {
            path: doc.canonical.clone(),
            cursor: doc.cursor_char,
            scroll: doc.scroll,
        })
    }

    /// Open `path` and move its cursor to `jump` (which may need the text).
    fn go_to(&mut self, path: &Path, jump: impl FnOnce(&str) -> Jump) -> bool {
        let Some(id) = self.open_file(path) else {
            return false;
        };
        let doc = self.docs.get_mut(&id).expect("just opened");
        doc.jump = Some(jump(&doc.text));
        true
    }

    /// Jump to a definition clangd found, remembering `from` for Back.
    fn go_to_definition(&mut self, from: NavPos, path: &Path, pos: LspPos) {
        let target = |text: &str| Jump {
            cursor: char_index(text, LineIndex::new(text).byte_of(text, pos)),
            anchor: None,
            scroll: None,
            focus: true,
        };
        if self.go_to(path, target) {
            self.nav.jumped(from);
        }
    }

    /// Back (`forward == false`) or Forward in the jump history.
    fn navigate(&mut self, forward: bool) {
        let Some(current) = self.current_pos() else {
            return;
        };
        let to = if forward {
            self.nav.forward(current)
        } else {
            self.nav.back(current)
        };
        if let Some(to) = to {
            self.go_to(&to.path, |text| Jump {
                cursor: to.cursor.min(text.chars().count()),
                anchor: None,
                scroll: Some(to.scroll),
                focus: true,
            });
        }
    }

    fn active_doc(&mut self) -> Option<DocId> {
        active_tab(&mut self.dock)
    }

    /// Re-run `git status` for the tree and tabs. The watcher reports only
    /// created, removed and renamed files, so writes call this themselves.
    fn read_git_status(&mut self) {
        if let Some(project) = self.project.as_mut() {
            project.read_git_status();
        }
    }

    fn save_doc(&mut self, id: DocId) -> bool {
        self.write_doc(id, true)
    }

    /// Save `id`; `announce` puts "saved …" in the status bar (not for autosave).
    fn write_doc(&mut self, id: DocId, announce: bool) -> bool {
        let root = self.root().map(Path::to_path_buf);
        let Some(doc) = self.docs.get_mut(&id) else {
            return false;
        };
        // Never over a file that changed on disk since it was read: the
        // user picks a version first.
        if doc.changed_on_disk() {
            doc.disk_conflict = true;
            let name = doc.file_name();
            self.set_status(format!("{name} changed on disk; not saved"));
            return false;
        }
        match doc.save() {
            Ok(()) => {
                let saved = format!("saved {}", doc.path.display());
                if doc.is_c_like()
                    && let Some(lsp) = self.lsp.as_mut()
                {
                    send_pending_change(lsp, doc);
                    lsp.did_save(&doc.uri);
                }
                if doc.is_c_like() && root.as_ref().is_some_and(|r| doc.canonical.starts_with(r)) {
                    let names = doc.declared_names().as_ref().clone();
                    self.symbols.set_file(doc.canonical.clone(), names);
                }
                // Saving the project's Makefile refreshes the compile database.
                let root_makefile = crate::makedb::is_makefile(&doc.path)
                    && doc.canonical.parent() == root.as_deref();
                if root_makefile && self.build_system() == BuildSystem::Make {
                    self.log_line("Makefile saved; regenerating compile_commands.json");
                    self.run_configure();
                }
                if announce {
                    self.set_status(saved);
                }
                self.read_git_status();
                true
            }
            Err(e) => {
                self.set_status(format!("save failed: {e}"));
                false
            }
        }
    }

    /// Forget a document whose tab is already gone.
    fn forget_doc(&mut self, id: DocId) {
        if let Some(doc) = self.docs.remove(&id)
            && doc.is_c_like()
            && let Some(lsp) = self.lsp.as_mut()
        {
            lsp.did_close(&doc.uri);
        }
    }

    /// After git activity: open files that changed on disk show the new
    /// text, and tabs of files that are gone close. Edited ones ask
    /// (`disk_conflict_modal`).
    fn reload_changed_docs(&mut self) {
        let ids: Vec<DocId> = self.docs.keys().copied().collect();
        for id in ids {
            self.reload_doc(id);
        }
    }

    /// Take `id`'s file from disk if it changed there (see
    /// `Document::reload_from_disk`).
    fn reload_doc(&mut self, id: DocId) {
        let big_limit = self.cfg.big_limit();
        let Some(doc) = self.docs.get_mut(&id) else {
            return;
        };
        match doc.reload_from_disk(big_limit) {
            Reload::Reloaded => {
                let line = format!("reloaded {}", doc.path.display());
                self.log_line(line);
            }
            Reload::Gone => self.close_doc(id),
            Reload::Reopen => self.reopen_doc(id),
            Reload::Unchanged | Reload::Conflict => {}
        }
    }

    /// Close `id` and open its file again (the viewer or the editor, as
    /// for any open), keeping which tab is active.
    fn reopen_doc(&mut self, id: DocId) {
        let Some(path) = self.docs.get(&id).map(|d| d.path.clone()) else {
            return;
        };
        let active = self.active_doc();
        self.close_doc(id);
        let new = self.open_file(&path);
        if active != Some(id)
            && let Some(tab) = active.and_then(|a| self.dock.find_tab(&a))
        {
            let _ = self.dock.set_active_tab(tab);
        }
        self.log_line(format!("reopened {}", path.display()));
        if new.is_none() {
            self.log_line(format!("cannot reopen {}", path.display()));
        }
    }

    /// Reload open files `GIT_SETTLE` after the last git activity, unless
    /// Chiaro's own git command is still running (its end reloads them).
    fn settle_git(&mut self) {
        let Some(at) = self.git_settle else {
            return;
        };
        let now = std::time::Instant::now();
        if self.git_job.is_some() {
            return; // its end wakes us
        }
        if now < at {
            self.ctx.request_repaint_after(at - now);
            return;
        }
        self.git_settle = None;
        self.reload_changed_docs();
        self.docs.values_mut().for_each(Document::read_git_base);
    }

    /// Show `text` in the status bar for `STATUS_TIMEOUT`.
    fn set_status(&mut self, text: impl Into<String>) {
        self.status = text.into();
        self.status_since = std::time::Instant::now();
    }

    /// Remove the tab and the document.
    fn close_doc(&mut self, id: DocId) {
        if let Some(tab) = self.dock.find_tab(&id) {
            self.dock.remove_tab(tab);
        }
        self.forget_doc(id);
    }

    /// Save files `AUTOSAVE` after their last edit. A failed save retries
    /// after another `AUTOSAVE`.
    fn autosave(&mut self) {
        let mut due = Vec::new();
        let mut wait: Option<Duration> = None;
        // Big files are saved by hand (Ctrl+S): writing them takes a moment.
        for doc in self
            .docs
            .values()
            .filter(|d| d.dirty && !d.read_only() && !d.big && !d.disk_conflict)
        {
            match AUTOSAVE.checked_sub(doc.last_edit.elapsed()) {
                Some(left) if !left.is_zero() => wait = Some(wait.map_or(left, |w| w.min(left))),
                _ => due.push(doc.id),
            }
        }
        for id in due {
            if !self.write_doc(id, false)
                && let Some(doc) = self.docs.get_mut(&id)
            {
                doc.last_edit = std::time::Instant::now();
                wait = Some(AUTOSAVE);
            }
        }
        if let Some(wait) = wait {
            self.ctx.request_repaint_after(wait);
        }
    }

    /// Close a tab, saving it first; asks if the save fails, and always for
    /// an edited big file (they're saved by hand).
    fn request_close(&mut self, id: DocId) {
        let (dirty, big) = self
            .docs
            .get(&id)
            .map_or((false, false), |d| (d.dirty, d.big));
        if dirty && (big || !self.save_doc(id)) {
            self.confirm_close = Some(id);
        } else {
            self.close_doc(id);
        }
    }

    // -------------------------------------------------------------------- ui

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_shortcut(&SAVE))
            && let Some(id) = self.active_doc()
        {
            self.save_doc(id);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&CLOSE))
            && let Some(id) = self.active_doc()
        {
            self.request_close(id);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&OPEN)) {
            self.pick_folder();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&REINDENT)) {
            self.request_reindent();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&TOGGLE_COMMENT)) {
            self.request_toggle_comment();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SHOW_CHANGE)) {
            self.request_show_change();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&COMMIT)) {
            self.open_commit();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SETTINGS)) {
            self.open_settings();
        }
        // The Shift variants first: `consume_shortcut` allows extra Shift.
        if ctx.input_mut(|i| i.consume_shortcut(&FIND_IN_PROJECT)) {
            self.open_project_search(false);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&REPLACE_IN_PROJECT)) {
            self.open_project_search(true);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&FIND)) {
            self.request_find(false);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&REPLACE)) {
            self.request_find(true);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&GOTO_DEFINITION)) {
            self.request_goto_definition();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&GO_TO_LINE)) {
            self.request_go_to_line();
        }
        if self.left_out_of_editor(ctx) {
            self.toggle_tree_focus(ctx);
        }
        if ctx.input_mut(|i| {
            let hit = i.consume_shortcut(&FOCUS_TREE);
            if hit {
                // Alt+1 may also arrive as the text "1"; don't type it.
                i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
            }
            hit
        }) {
            self.toggle_tree_focus(ctx);
        }
        let pressed = |key: &KeyboardShortcut, button| {
            ctx.input_mut(|i| i.consume_shortcut(key) || i.pointer.button_pressed(button))
        };
        if pressed(&BACK, egui::PointerButton::Extra1) {
            self.navigate(false);
        }
        if pressed(&FORWARD, egui::PointerButton::Extra2) {
            self.navigate(true);
        }
    }

    /// A fresh ← (not a key repeat, so holding ← to reach the start stops
    /// there) with the editor's cursor already at the very start of the file
    /// and nothing selected: consumed, to move focus to the file tree.
    fn left_out_of_editor(&mut self, ctx: &egui::Context) -> bool {
        let Some(id) = self.active_doc() else {
            return false;
        };
        let at_start = self
            .docs
            .get(&id)
            .is_some_and(|d| d.selection(ctx) == (0, 0));
        if !ctx.memory(|m| m.has_focus(editor::edit_id(id))) || !at_start {
            return false;
        }
        ctx.input_mut(|i| {
            let fresh_left = |e: &egui::Event| {
                matches!(e, egui::Event::Key { key: Key::ArrowLeft, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none())
            };
            let hit = i.events.iter().any(fresh_left);
            i.events.retain(|e| !fresh_left(e));
            hit
        })
    }

    /// Open the Go to Line dialog for the active tab.
    fn request_go_to_line(&mut self) {
        if self.active_doc().is_some() {
            self.goto_line = Some(String::new());
        }
    }

    /// Put the active tab's cursor at the start of 1-based `line` (clamped),
    /// remembering where it was for Back.
    fn go_to_line(&mut self, line: usize) {
        let Some(id) = self.active_doc() else {
            return;
        };
        let from = self.current_pos();
        let doc = &self.docs[&id];
        let (path, cursor) = (
            doc.path.clone(),
            doc.line_start_char(line.saturating_sub(1)),
        );
        let target = move |_: &str| Jump {
            cursor,
            anchor: None,
            scroll: None,
            focus: true,
        };
        if self.go_to(&path, target)
            && let Some(from) = from
        {
            self.nav.jumped(from);
        }
    }

    /// Ask for the definition of the name at the active editor's cursor.
    fn request_goto_definition(&mut self) {
        if let Some(id) = self.active_doc()
            && let Some(doc) = self.docs.get_mut(&id)
        {
            doc.definition_wanted = true;
        }
    }

    fn request_reindent(&mut self) {
        if let Some(id) = self.active_doc()
            && let Some(doc) = self.docs.get_mut(&id)
        {
            doc.pending_reindent = true;
        }
    }

    /// Open the active editor's find bar (`replace`: with the replace row).
    fn request_find(&mut self, replace: bool) {
        if let Some(id) = self.active_doc()
            && let Some(doc) = self.docs.get_mut(&id)
        {
            doc.pending_find = Some(replace);
        }
    }

    fn request_toggle_comment(&mut self) {
        if let Some(id) = self.active_doc()
            && let Some(doc) = self.docs.get_mut(&id)
        {
            doc.pending_comment = true;
        }
    }

    fn request_show_change(&mut self) {
        if let Some(id) = self.active_doc()
            && let Some(doc) = self.docs.get_mut(&id)
        {
            doc.pending_change = true;
        }
    }
}

/// The bottom panel's tabs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LogTab {
    /// Configure output, git's messages...
    Output,
    /// The current branch's commits.
    Git,
}

/// The tab in the focused leaf, or else the active tab of the first leaf
/// (no leaf is "focused" until the user clicks into the dock area).
fn active_tab(dock: &mut DockState<DocId>) -> Option<DocId> {
    if let Some((_, id)) = dock.find_active_focused() {
        return Some(*id);
    }
    dock.main_surface_mut().find_active().map(|(_, id)| *id)
}

/// egui forgets the pointer when it leaves the window (winit's CursorLeft
/// becomes `PointerGone`), even mid-drag: a selection drag then stops
/// extending and auto-scrolling. While a button is `down`, hold
/// `PointerGone` back, so egui keeps the last position (at the window edge,
/// past the editor's); send it after the release unless the pointer came
/// back. `left` remembers a held one across frames.
fn hold_pointer_gone(events: &mut Vec<egui::Event>, mut down: bool, left: &mut bool) {
    use egui::Event;
    let mut out = Vec::with_capacity(events.len());
    for e in events.drain(..) {
        match &e {
            Event::PointerGone if down => {
                *left = true;
                continue;
            }
            Event::PointerMoved(_) => *left = false,
            Event::PointerButton { pressed, .. } => down = *pressed,
            _ => {}
        }
        let released = matches!(e, Event::PointerButton { pressed: false, .. });
        out.push(e);
        if released && std::mem::take(left) {
            out.push(Event::PointerGone);
        }
    }
    *events = out;
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let down = ctx.input(|i| i.pointer.any_down());
        hold_pointer_gone(&mut raw_input.events, down, &mut self.pointer_left);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Follow the active dark/light visuals (OS theme or Settings menu).
        let dark = ui.visuals().dark_mode;
        if dark != self.theme.dark {
            self.theme = editor_theme(&self.cfg, dark);
        }

        // Background work first, so this frame shows the latest state.
        self.poll_lsp();
        self.poll_job();
        self.poll_git_job();
        self.poll_symbols();
        self.poll_project_search();
        let changes = self
            .project
            .as_mut()
            .map(Project::poll_changes)
            .unwrap_or_default();
        if changes.scanned {
            self.scan_symbols();
        }
        if changes.git {
            self.git_settle = Some(std::time::Instant::now() + GIT_SETTLE);
            if let Some(project) = self.project.as_mut() {
                project.read_git_log();
            }
        }
        self.settle_git();
        // New, renamed or deleted files (not build output), and commits,
        // `git add`, checkouts... (saves: `write_doc`)
        if changes.scanned || changes.git {
            self.read_git_status();
        }
        self.flush_changes();
        self.release_held_diagnostics();
        self.shortcuts(&ctx);
        self.autosave();

        // Quitting saves everything; asks if a save fails or a big file
        // was edited.
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_quit
            && !self.save_before_closing_all()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }

        egui::Panel::top("menu").show(ui, |ui| {
            self.menu_bar(ui);
            self.banner(ui);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        if self.show_log {
            egui::Panel::bottom("log")
                .resizable(true)
                .default_size(180.0)
                .show(ui, |ui| self.log_panel(ui));
        }
        // No top margin: the project name lines up with the tab bar.
        let files_frame = egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin {
            top: 0,
            ..egui::Margin::symmetric(8, 2)
        });
        egui::Panel::left("files")
            .frame(files_frame)
            .resizable(true)
            .default_size(230.0)
            .show(ui, |ui| self.file_tree(ui));

        // No margin around the tabs, but the theme's background: without a
        // fill, eframe's (dark) clear colour shows when no file is open.
        let fill = ui.visuals().panel_fill;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(fill))
            .show(ui, |ui| {
                if self.docs.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.weak(if self.project.is_some() {
                            "Select a file in the project tree"
                        } else {
                            "Open a project folder (File > Open Folder…)"
                        });
                    });
                    return;
                }
                let mut viewer = Viewer {
                    docs: &mut self.docs,
                    hl: &mut self.hl,
                    theme: &self.theme,
                    closed: Vec::new(),
                    close_requests: Vec::new(),
                    last_query: &mut self.last_query,
                    git: self.project.as_ref().map(|p| &p.git.files),
                };
                // The editor fills the tab body: no margin, border or rounding.
                let mut style = egui_dock::Style::from_egui(ui.style());
                style.tab.tab_body.inner_margin = egui::Margin::ZERO;
                style.tab.tab_body.stroke = egui::Stroke::NONE;
                style.tab.tab_body.corner_radius = egui::CornerRadius::ZERO;
                DockArea::new(&mut self.dock)
                    .style(style)
                    .show_close_buttons(true)
                    .show_add_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    // Only the tabs' own ✖ (the leaf's one closes all its tabs).
                    .show_leaf_close_all_buttons(false)
                    .show_inside(ui, &mut viewer);
                let closed = std::mem::take(&mut viewer.closed);
                let close_requests = std::mem::take(&mut viewer.close_requests);
                for id in closed {
                    self.forget_doc(id);
                }
                for id in close_requests {
                    self.request_close(id);
                }
            });

        self.request_completion();
        self.request_definition();
        self.request_signature();
        self.project_search_modal(&ctx);
        self.file_dialog_modal(&ctx);
        self.branch_dialog_modal(&ctx);
        self.delete_branch_modal(&ctx);
        self.commit_modal(&ctx);
        self.settings_modal(&ctx);
        self.dialogs(&ctx);
        self.maybe_screenshot(&ctx);
    }

    fn on_exit(&mut self) {
        self.save_session();
        if let Some(lsp) = self.lsp.take() {
            lsp.shutdown();
        }
    }
}

/// The editor's font, row height and tab width from `cfg`.
fn editor_theme(cfg: &Config, dark: bool) -> Theme {
    Theme::new(
        FontId::monospace(cfg.font_size as f32),
        (cfg.font_size * cfg.line_height) as f32,
        cfg.tab_width.clamp(1, 16),
        dark,
    )
}
