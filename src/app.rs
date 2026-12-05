//! Top-level application state and layout.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use egui::{FontId, Key, KeyboardShortcut, Modifiers, RichText};
use egui_dock::tab_viewer::OnCloseResponse;
use egui_dock::{DockArea, DockState, TabViewer};

use crate::completion;
use crate::config::Config;
use crate::diagnostics::{LineIndex, byte_index};
use crate::document::{DocId, Document};
use crate::editor;
use crate::highlight::{Highlighter, Theme};
use crate::lsp::client::RequestId;
use crate::lsp::{LspClient, LspEvent, uri_to_path};
use crate::project::{Project, TreeNode};
use crate::toolchain::Toolchain;

/// Quiet time after the last keystroke before the text is sent to clangd.
const DID_CHANGE_DEBOUNCE: Duration = Duration::from_millis(300);
/// New diagnostics are only shown after this much quiet time; fixed ones
/// disappear as soon as clangd reports them gone.
const DIAGNOSTICS_HOLD: Duration = Duration::from_millis(2000);
const LOG_LIMIT: usize = 2000;

const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
const CLOSE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::W);
const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
/// Reindent selection (or whole file). Both bindings work; the Shift variant
/// is checked first because egui matches shortcuts ignoring extra Shift.
const REINDENT_ALT: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::L);
const REINDENT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::L);

/// How the open project is built; decides what "Configure" does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuildSystem {
    CMake,
    Make,
    None,
}

impl BuildSystem {
    fn configure_label(self) -> &'static str {
        match self {
            BuildSystem::CMake => "Configure (CMake)",
            BuildSystem::Make => "Generate from Makefile",
            BuildSystem::None => "Configure",
        }
    }
}

enum JobMsg {
    Line(String),
    Done(bool),
}

pub struct App {
    ctx: egui::Context,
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
    lsp_status: String,
    lsp_server: String,
    job: Option<Receiver<JobMsg>>,
    log: Vec<String>,
    show_log: bool,
    confirm_close: Option<DocId>,
    confirm_quit: bool,
    allow_quit: bool,
    status: String,
    /// Dev aid: `CTHROUGH_SCREENSHOT=out.ppm` saves a screenshot after
    /// `CTHROUGH_SCREENSHOT_DELAY_MS` (default 3000) and quits.
    screenshot: Option<(PathBuf, std::time::Instant, Duration)>,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        cfg: Config,
        root: Option<PathBuf>,
        files: Vec<PathBuf>,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        // Dark/light follows the OS until changed in the Settings menu (not saved).
        ctx.set_theme(egui::ThemePreference::System);
        let tc = Toolchain::discover(&cfg);
        let theme = Theme::new(
            FontId::monospace(cfg.font_size),
            cfg.tab_width.clamp(1, 16),
            ctx.theme() == egui::Theme::Dark,
        );
        let mut app = Self {
            ctx,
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
            lsp_status: "no project".into(),
            lsp_server: String::new(),
            job: None,
            log: Vec::new(),
            show_log: false,
            confirm_close: None,
            confirm_quit: false,
            allow_quit: false,
            status: String::new(),
            screenshot: std::env::var_os("CTHROUGH_SCREENSHOT").map(|p| {
                let delay = std::env::var("CTHROUGH_SCREENSHOT_DELAY_MS")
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
            app.open_project(root.clone());
            for file in files {
                let path = if file.is_absolute() {
                    file
                } else {
                    root.join(file)
                };
                app.open_file(&path);
            }
            // Dev aid for scripted testing: run the configure step at startup.
            if std::env::var_os("CTHROUGH_AUTOCONFIGURE").is_some()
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

    fn open_project(&mut self, root: PathBuf) {
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        if !root.is_dir() {
            self.status = format!("not a directory: {}", root.display());
            return;
        }
        if let Some(lsp) = self.lsp.take() {
            lsp.shutdown();
        }
        self.docs.clear();
        self.dock = DockState::new(Vec::new());
        self.log_line(format!("opened project {}", root.display()));
        let show = |p: &Option<PathBuf>| {
            p.as_ref()
                .map_or("not found".to_string(), |p| p.display().to_string())
        };
        let lines = [
            format!("clangd: {}", show(&self.tc.clangd)),
            format!("cmake: {}", show(&self.tc.cmake)),
            format!("make: {}", show(&self.tc.make)),
            format!("arm-none-eabi-gcc: {}", show(&self.tc.arm_gcc)),
            format!(
                "PICO_SDK_PATH: {}",
                std::env::var("PICO_SDK_PATH").unwrap_or_else(|_| "not set".into())
            ),
        ];
        for line in lines {
            self.log_line(line);
        }
        self.project = Some(Project::open(root, self.wake()));
        self.start_lsp();
    }

    fn root(&self) -> Option<&Path> {
        self.project.as_ref().map(|p| p.root.as_path())
    }

    fn build_dir(&self) -> Option<PathBuf> {
        self.root().map(|r| r.join(&self.cfg.build_dir))
    }

    fn has_compile_db(&self) -> bool {
        match (self.root(), self.build_dir()) {
            (Some(root), Some(build)) => {
                build.join("compile_commands.json").is_file()
                    || root.join("compile_commands.json").is_file()
            }
            _ => false,
        }
    }

    /// Directory holding the compile database clangd should use: the
    /// project root if it has one (Makefile projects, symlinks), else the
    /// CMake build dir.
    fn compile_db_dir(&self) -> Option<PathBuf> {
        let root = self.root()?;
        if root.join("compile_commands.json").is_file() {
            Some(root.to_path_buf())
        } else {
            self.build_dir()
        }
    }

    fn build_system(&self) -> BuildSystem {
        match self.root() {
            Some(r) if r.join("CMakeLists.txt").is_file() => BuildSystem::CMake,
            Some(r) if crate::makedb::find_makefile(r).is_some() => BuildSystem::Make,
            _ => BuildSystem::None,
        }
    }

    fn pick_folder(&mut self) {
        let mut dialog = rfd::FileDialog::new().set_title("Open project folder");
        if let Some(root) = self.root() {
            dialog = dialog.set_directory(root.parent().unwrap_or(root));
        }
        if let Some(dir) = dialog.pick_folder() {
            self.open_project(dir);
        }
    }

    // -------------------------------------------------------------------- lsp

    fn start_lsp(&mut self) {
        let (Some(root), Some(db_dir)) =
            (self.root().map(Path::to_path_buf), self.compile_db_dir())
        else {
            return;
        };
        let Some(clangd) = self.tc.clangd.clone() else {
            self.lsp_status = "clangd not found".into();
            self.log_line("clangd not found: install it (apt install clangd / brew install llvm) or set `clangd` in the config file");
            return;
        };
        self.completion_req = None;
        let args = self.tc.clangd_args(&db_dir);
        self.log_line(format!("starting {} {}", clangd.display(), args.join(" ")));
        match LspClient::start(&clangd, &args, &root, self.wake()) {
            Ok(mut client) => {
                for doc in self.docs.values_mut().filter(|d| d.is_c_like()) {
                    doc.version += 1;
                    doc.lsp_pending = false;
                    client.did_open(&doc.uri, doc.version, &doc.text);
                }
                self.lsp = Some(client);
                self.lsp_status = "clangd starting…".into();
            }
            Err(e) => {
                self.lsp_status = "clangd failed to start".into();
                self.log_line(format!("failed to start clangd: {e}"));
            }
        }
    }

    fn restart_lsp(&mut self) {
        if let Some(lsp) = self.lsp.take() {
            lsp.shutdown();
        }
        for doc in self.docs.values_mut() {
            doc.set_diagnostics(Vec::new(), Duration::ZERO);
        }
        self.start_lsp();
    }

    fn poll_lsp(&mut self) {
        let Some(lsp) = self.lsp.as_mut() else { return };
        let events = lsp.poll();
        for event in events {
            match event {
                LspEvent::Ready { server } => {
                    self.lsp_status = format!("{server} ready");
                    self.log_line(format!("{server} initialized"));
                    self.lsp_server = server;
                }
                LspEvent::Diagnostics { uri, diagnostics } => {
                    let Some(path) = uri_to_path(&uri) else {
                        continue;
                    };
                    let canonical = std::fs::canonicalize(&path).unwrap_or(path);
                    if let Some(doc) = self.docs.values_mut().find(|d| d.canonical == canonical) {
                        doc.set_diagnostics(diagnostics, DIAGNOSTICS_HOLD);
                    }
                }
                LspEvent::Status(s) => {
                    self.log_line(format!("clangd: {s}"));
                    self.lsp_status = format!("clangd: {s}");
                }
                LspEvent::Progress(Some(p)) => self.lsp_status = format!("clangd: {p}"),
                LspEvent::Progress(None) => {
                    self.log_line("clangd: background indexing done");
                    self.lsp_status = format!("{} ready", self.lsp_server);
                }
                LspEvent::Response { id, method, result } => {
                    if method == "textDocument/completion"
                        && let Some((req, doc_id)) = self.completion_req
                        && req == id
                    {
                        self.completion_req = None;
                        match result {
                            Ok(value) => self.apply_completion(doc_id, &value),
                            Err(e) => log::debug!("completion failed: {e}"),
                        }
                    } else {
                        log::debug!("unhandled response to {method}: {result:?}");
                    }
                }
                LspEvent::Exited => {
                    self.completion_req = None;
                    self.lsp_status = "clangd exited".into();
                    self.log_line("clangd exited");
                    self.lsp = None;
                    break;
                }
            }
        }
    }

    /// Send the completion request an editor asked for. One request is in
    /// flight at a time; typing meanwhile just updates the wanted request,
    /// which goes out when the reply arrives.
    fn request_completion(&mut self) {
        let Some(lsp) = self.lsp.as_mut() else {
            for doc in self.docs.values_mut() {
                doc.completion_wanted = None;
            }
            return;
        };
        // Still starting: keep the wanted request until clangd is ready.
        if !lsp.is_ready() || self.completion_req.is_some() {
            return;
        }
        let Some(doc) = self
            .docs
            .values_mut()
            .find(|d| d.completion_wanted.is_some())
        else {
            return;
        };
        let Some(trigger) = doc.completion_wanted.take() else {
            return;
        };
        if !doc.is_c_like() {
            doc.completion = None;
            return;
        }
        // clangd must complete on the current text, not the debounced one.
        if doc.lsp_pending {
            doc.version += 1;
            doc.lsp_pending = false;
            lsp.did_change(&doc.uri, doc.version, &doc.text);
        }
        let pos =
            LineIndex::new(&doc.text).lsp_of(&doc.text, byte_index(&doc.text, trigger.cursor));
        let id = lsp.request(
            "textDocument/completion",
            serde_json::json!({
                "textDocument": {"uri": doc.uri},
                "position": {"line": pos.line, "character": pos.character},
                "context": trigger.context(),
            }),
        );
        self.completion_req = Some((id, doc.id));
    }

    /// A completion reply: fill the document's session (if still open).
    fn apply_completion(&mut self, doc_id: DocId, value: &serde_json::Value) {
        let Some(doc) = self.docs.get_mut(&doc_id) else {
            return;
        };
        let (start, items) = completion::parse(value, &doc.text, doc.cursor_char);
        let Some(session) = doc.completion.as_mut() else {
            return;
        };
        if completion::prefix_ok(&doc.text, start, doc.cursor_char) {
            session.start = start;
        }
        session.items = items;
        session.selected = 0;
        self.ctx.request_repaint();
    }

    /// Send debounced didChange notifications.
    fn flush_changes(&mut self) {
        let Some(lsp) = self.lsp.as_mut() else { return };
        let mut next_wake: Option<Duration> = None;
        for doc in self
            .docs
            .values_mut()
            .filter(|d| d.lsp_pending && d.is_c_like())
        {
            let elapsed = doc.last_edit.elapsed();
            if elapsed >= DID_CHANGE_DEBOUNCE {
                doc.version += 1;
                doc.lsp_pending = false;
                lsp.did_change(&doc.uri, doc.version, &doc.text);
            } else {
                let wait = DID_CHANGE_DEBOUNCE - elapsed;
                next_wake = Some(next_wake.map_or(wait, |w| w.min(wait)));
            }
        }
        if let Some(wait) = next_wake {
            self.ctx.request_repaint_after(wait);
        }
    }

    /// Show diagnostics that were held back while typing.
    fn release_held_diagnostics(&mut self) {
        let wake = self
            .docs
            .values_mut()
            .filter_map(|d| d.release_held(DIAGNOSTICS_HOLD))
            .min();
        if let Some(wait) = wake {
            self.ctx.request_repaint_after(wait);
        }
    }

    // ------------------------------------------------------------------ cmake

    /// Produce a compile database for the project's build system.
    fn run_configure(&mut self) {
        if self.job.is_some() {
            return;
        }
        match self.build_system() {
            BuildSystem::CMake => self.run_cmake_configure(),
            BuildSystem::Make => self.run_make_generate(),
            BuildSystem::None => {
                self.log_line(
                    "no CMakeLists.txt or Makefile in the project root; nothing to configure",
                );
            }
        }
    }

    /// Makefile projects: parse a `make -n` dry run into
    /// `<root>/compile_commands.json` on a background thread.
    fn run_make_generate(&mut self) {
        let Some(root) = self.root().map(Path::to_path_buf) else {
            return;
        };
        let Some(make) = self.tc.make.clone() else {
            self.log_line("make not found: install it (apt install make / xcode-select --install)");
            self.show_log = true;
            return;
        };
        let args = self.cfg.make_args.clone();
        self.log_line(format!(
            "$ {} -n -B -k -w {}   (dry run, nothing is built)",
            make.display(),
            args.join(" ")
        ));
        self.show_log = true;
        let (tx, rx) = unbounded();
        let wake = self.wake();
        std::thread::spawn(move || {
            let ok = match crate::makedb::generate(&make, &root, &args) {
                Ok(summary) => {
                    for line in summary.messages {
                        let _ = tx.send(JobMsg::Line(line));
                    }
                    if summary.entries > 0 {
                        let _ = tx.send(JobMsg::Line(format!(
                            "wrote {} with {} entries",
                            root.join("compile_commands.json").display(),
                            summary.entries
                        )));
                    } else {
                        let _ = tx.send(JobMsg::Line(
                            "hint: set `make_args` in the config if the default target builds nothing".into(),
                        ));
                    }
                    if !summary.make_ok {
                        let _ = tx.send(JobMsg::Line(
                            "note: make reported errors (output above); entries found so far were kept".into(),
                        ));
                    }
                    summary.entries > 0
                }
                Err(e) => {
                    let _ = tx.send(JobMsg::Line(format!("failed to run make: {e}")));
                    false
                }
            };
            let _ = tx.send(JobMsg::Done(ok));
            wake();
        });
        self.job = Some(rx);
    }

    fn run_cmake_configure(&mut self) {
        let (Some(root), Some(build)) = (self.root().map(Path::to_path_buf), self.build_dir())
        else {
            return;
        };
        let Some(cmake) = self.tc.cmake.clone() else {
            self.log_line("cmake not found: install it (apt install cmake / brew install cmake)");
            self.show_log = true;
            return;
        };
        if std::env::var_os("PICO_SDK_PATH").is_none()
            && std::fs::read_to_string(root.join("CMakeLists.txt"))
                .is_ok_and(|s| s.contains("PICO_SDK_PATH") || s.contains("pico_sdk"))
        {
            self.log_line(
                "warning: PICO_SDK_PATH is not set; the pico-sdk configure step will fail",
            );
        }
        let mut cmd = Command::new(&cmake);
        cmd.arg("-S")
            .arg(&root)
            .arg("-B")
            .arg(&build)
            .arg("-DCMAKE_EXPORT_COMPILE_COMMANDS=ON")
            .args(&self.cfg.cmake_args)
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        self.log_line(format!(
            "$ {} -S {} -B {} -DCMAKE_EXPORT_COMPILE_COMMANDS=ON",
            cmake.display(),
            root.display(),
            build.display()
        ));
        self.show_log = true;
        let (tx, rx) = unbounded();
        let wake = self.wake();
        match cmd.spawn() {
            Ok(mut child) => {
                let out = child.stdout.take();
                let err = child.stderr.take();
                let (tx2, wake2) = (tx.clone(), self.wake());
                std::thread::spawn(move || {
                    if let Some(err) = err {
                        for line in BufReader::new(err).lines().map_while(Result::ok) {
                            let _ = tx2.send(JobMsg::Line(line));
                            wake2();
                        }
                    }
                });
                std::thread::spawn(move || {
                    if let Some(out) = out {
                        for line in BufReader::new(out).lines().map_while(Result::ok) {
                            let _ = tx.send(JobMsg::Line(line));
                            wake();
                        }
                    }
                    let ok = child.wait().is_ok_and(|s| s.success());
                    let _ = tx.send(JobMsg::Done(ok));
                    wake();
                });
                self.job = Some(rx);
            }
            Err(e) => self.log_line(format!("failed to run cmake: {e}")),
        }
    }

    fn poll_job(&mut self) {
        let Some(rx) = self.job.as_ref() else { return };
        let mut msgs = Vec::new();
        while let Ok(m) = rx.try_recv() {
            msgs.push(m);
        }
        for m in msgs {
            match m {
                JobMsg::Line(l) => self.log_line(l),
                JobMsg::Done(ok) => {
                    self.job = None;
                    if ok {
                        self.log_line("configure finished; restarting clangd");
                        self.restart_lsp();
                    } else {
                        self.log_line("configure FAILED (see output above)");
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------- documents

    fn open_file(&mut self, path: &Path) {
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
            return;
        }
        match Document::open(self.next_id, path) {
            Ok(doc) => {
                let id = doc.id;
                self.next_id += 1;
                if doc.is_c_like()
                    && let Some(lsp) = self.lsp.as_mut()
                {
                    lsp.did_open(&doc.uri, doc.version, &doc.text);
                }
                self.docs.insert(id, doc);
                self.dock.push_to_focused_leaf(id);
                if let Some(tab) = self.dock.find_tab(&id) {
                    let _ = self.dock.set_active_tab(tab);
                    self.dock.set_focused_node_and_surface(tab.node_path());
                }
            }
            Err(e) => self.status = format!("cannot open {}: {e}", path.display()),
        }
    }

    fn active_doc(&mut self) -> Option<DocId> {
        active_tab(&mut self.dock)
    }

    fn save_doc(&mut self, id: DocId) -> bool {
        let root = self.root().map(Path::to_path_buf);
        let Some(doc) = self.docs.get_mut(&id) else {
            return false;
        };
        match doc.save() {
            Ok(()) => {
                self.status = format!("saved {}", doc.path.display());
                if doc.is_c_like()
                    && let Some(lsp) = self.lsp.as_mut()
                {
                    if doc.lsp_pending {
                        doc.version += 1;
                        doc.lsp_pending = false;
                        lsp.did_change(&doc.uri, doc.version, &doc.text);
                    }
                    lsp.did_save(&doc.uri);
                }
                // Saving the project's Makefile refreshes the compile database.
                let root_makefile = crate::makedb::is_makefile(&doc.path)
                    && doc.canonical.parent() == root.as_deref();
                if root_makefile && self.build_system() == BuildSystem::Make {
                    self.log_line("Makefile saved; regenerating compile_commands.json");
                    self.run_configure();
                }
                true
            }
            Err(e) => {
                self.status = format!("save failed: {e}");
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

    /// Remove the tab and the document.
    fn close_doc(&mut self, id: DocId) {
        if let Some(tab) = self.dock.find_tab(&id) {
            self.dock.remove_tab(tab);
        }
        self.forget_doc(id);
    }

    fn request_close(&mut self, id: DocId) {
        if self.docs.get(&id).is_some_and(|d| d.dirty) {
            self.confirm_close = Some(id);
        } else {
            self.close_doc(id);
        }
    }

    fn any_dirty(&self) -> bool {
        self.docs.values().any(|d| d.dirty)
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
        if ctx.input_mut(|i| i.consume_shortcut(&REINDENT_ALT) || i.consume_shortcut(&REINDENT)) {
            self.request_reindent();
        }
    }

    fn request_reindent(&mut self) {
        if let Some(id) = self.active_doc()
            && let Some(doc) = self.docs.get_mut(&id)
        {
            doc.pending_reindent = true;
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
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
                    p.reload();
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
                }
            });
        });
    }

    fn banner(&mut self, ui: &mut egui::Ui) {
        let warn = editor::severity_color(crate::diagnostics::Severity::Warning, self.theme.dark);
        if self.project.is_some() && self.tc.clangd.is_none() {
            ui.horizontal(|ui| {
                ui.colored_label(warn, "⚠ clangd not found — no diagnostics.");
                ui.label(if cfg!(target_os = "macos") {
                    "Install with: brew install llvm"
                } else {
                    "Install with: sudo apt install clangd"
                });
            });
        }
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

    fn status_bar(&mut self, ui: &mut egui::Ui) {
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

    fn file_tree(&mut self, ui: &mut egui::Ui) {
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

    fn log_panel(&mut self, ui: &mut egui::Ui) {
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

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.confirm_close {
            let name = self
                .docs
                .get(&id)
                .map(Document::file_name)
                .unwrap_or_default();
            let mut choice = None;
            egui::Modal::new(egui::Id::unique("confirm-close")).show(ctx, |ui| {
                ui.heading("Unsaved changes");
                ui.label(format!("Save changes to {name} before closing?"));
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Don't save").clicked() {
                        choice = Some(2);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(0);
                    }
                });
            });
            match choice {
                Some(1) => {
                    if self.save_doc(id) {
                        self.close_doc(id);
                    }
                    self.confirm_close = None;
                }
                Some(2) => {
                    self.close_doc(id);
                    self.confirm_close = None;
                }
                Some(_) => self.confirm_close = None,
                None => {}
            }
        }
        if self.confirm_quit {
            let mut choice = None;
            egui::Modal::new(egui::Id::unique("confirm-quit")).show(ctx, |ui| {
                ui.heading("Unsaved changes");
                ui.label("Some files have unsaved changes.");
                ui.horizontal(|ui| {
                    if ui.button("Save all and quit").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Quit without saving").clicked() {
                        choice = Some(2);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(0);
                    }
                });
            });
            match choice {
                Some(1) => {
                    let dirty: Vec<DocId> = self
                        .docs
                        .values()
                        .filter(|d| d.dirty)
                        .map(|d| d.id)
                        .collect();
                    let all_saved = dirty.into_iter().all(|id| self.save_doc(id));
                    self.confirm_quit = false;
                    if all_saved {
                        self.allow_quit = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Some(2) => {
                    self.confirm_quit = false;
                    self.allow_quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Some(_) => self.confirm_quit = false,
                None => {}
            }
        }
    }
}

/// The tab in the focused leaf, or else the active tab of the first leaf
/// (no leaf is "focused" until the user clicks into the dock area).
fn active_tab(dock: &mut DockState<DocId>) -> Option<DocId> {
    if let Some((_, id)) = dock.find_active_focused() {
        return Some(*id);
    }
    dock.main_surface_mut().find_active().map(|(_, id)| *id)
}

impl App {
    fn maybe_screenshot(&mut self, ctx: &egui::Context) {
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
struct Viewer<'a> {
    docs: &'a mut HashMap<DocId, Document>,
    hl: &'a mut Highlighter,
    theme: &'a Theme,
    closed: Vec<DocId>,
    confirm_close: &'a mut Option<DocId>,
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

    fn scroll_bars(&self, _tab: &DocId) -> [bool; 2] {
        [false, false] // the editor has its own scroll area
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Follow the active dark/light visuals (OS theme or Settings menu).
        let dark = ui.visuals().dark_mode;
        if dark != self.theme.dark {
            self.theme = Theme::new(self.theme.font.clone(), self.theme.tab_width, dark);
        }

        // Background work first, so this frame shows the latest state.
        self.poll_lsp();
        self.poll_job();
        if let Some(p) = self.project.as_mut() {
            p.poll_changes();
        }
        self.flush_changes();
        self.release_held_diagnostics();
        self.shortcuts(&ctx);

        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_quit && self.any_dirty() {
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
        egui::Panel::left("files")
            .resizable(true)
            .default_size(230.0)
            .show(ui, |ui| self.file_tree(ui));

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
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
                    confirm_close: &mut self.confirm_close,
                };
                DockArea::new(&mut self.dock)
                    .show_close_buttons(true)
                    .show_add_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    .show_inside(ui, &mut viewer);
                let closed = std::mem::take(&mut viewer.closed);
                for id in closed {
                    self.forget_doc(id);
                }
            });

        self.request_completion();
        self.dialogs(&ctx);
        self.maybe_screenshot(&ctx);
    }

    fn on_exit(&mut self) {
        if let Some(lsp) = self.lsp.take() {
            lsp.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use std::time::Instant;

    /// Copy the host-c11 fixture to a temp dir so the test can edit files.
    fn temp_project(name: &str) -> PathBuf {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/host-c11");
        let dst = std::env::temp_dir().join(format!("cthrough-ui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dst);
        std::fs::create_dir_all(dst.join("src")).unwrap();
        for f in ["CMakeLists.txt", "src/main.c", "src/util.c", "src/util.h"] {
            std::fs::copy(src.join(f), dst.join(f)).unwrap();
        }
        dst
    }

    fn step_until(
        harness: &mut Harness<'_, App>,
        secs: u64,
        mut done: impl FnMut(&App) -> bool,
    ) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            harness.step();
            if done(harness.state()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn open_edit_save_and_diagnose() {
        let root = temp_project("edit");
        let root_for_app = root.clone();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .build_eframe(move |cc| {
                App::new(cc, Config::default(), Some(root_for_app), Vec::new())
            });
        harness.run_steps(3);

        // Open src/main.c through the file tree.
        harness.get_by_label_contains("src").click();
        harness.run_steps(3);
        harness.get_by_label_contains("main.c").click();
        harness.run_steps(3);
        assert_eq!(
            harness.state().docs.len(),
            1,
            "main.c should be open in a tab"
        );

        // Type into the editor: the tab gets the dirty marker.
        let editor = harness.get_by_role(Role::MultilineTextInput);
        editor.focus();
        harness.run_steps(2);
        harness
            .get_by_role(Role::MultilineTextInput)
            .type_text("/* edited */");
        harness.run_steps(3);
        let doc = harness.state().docs.values().next().unwrap();
        assert!(
            doc.text.contains("/* edited */"),
            "typed text reaches the buffer"
        );
        assert!(doc.dirty);
        assert!(
            harness.query_by_label_contains("main.c •").is_some(),
            "dirty marker in tab title"
        );

        // Cmd/Ctrl+S saves to disk and clears the marker.
        harness.key_press_modifiers(Modifiers::COMMAND, Key::S);
        harness.run_steps(3);
        let on_disk = std::fs::read_to_string(root.join("src/main.c")).unwrap();
        assert!(on_disk.contains("/* edited */"));
        assert!(!harness.state().docs.values().next().unwrap().dirty);
        assert!(harness.query_by_label_contains("main.c •").is_none());

        // With clangd available: the missing header is diagnosed, and
        // removing it (debounced didChange) clears the include error.
        if harness.state().tc.clangd.is_some() {
            let has_include_error = |app: &App| {
                app.docs
                    .values()
                    .any(|d| d.diagnostics.iter().any(|x| x.is_include_error()))
            };
            assert!(
                step_until(&mut harness, 20, has_include_error),
                "include error expected"
            );
            {
                let doc = harness.state_mut().docs.values_mut().next().unwrap();
                doc.text = doc.text.replace("#include \"nope.h\"", "");
                doc.mark_edited();
            }
            assert!(
                step_until(&mut harness, 20, |app| !has_include_error(app)),
                "include error should clear after didChange"
            );
        } else {
            eprintln!("clangd not found; skipping diagnostics part");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_menu_switches_theme_and_menus_show_shortcuts() {
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1000.0, 700.0))
            .build_eframe(|cc| App::new(cc, Config::default(), None, vec![]));
        harness.run_steps(2);
        // (egui_kittest forces its own theme, so the OS default isn't testable here.)
        let pref = |h: &Harness<'_, App>| h.ctx.options(|o| o.theme_preference);

        for (label, want_pref, want_dark) in [
            ("Light mode", egui::ThemePreference::Light, false),
            ("Dark mode", egui::ThemePreference::Dark, true),
        ] {
            harness.get_by_label("Settings").click();
            harness.run_steps(2);
            harness.get_by_label(label).click();
            harness.run_steps(3);
            assert_eq!(pref(&harness), want_pref);
            assert_eq!(harness.state().theme.dark, want_dark, "{label}");
            harness.key_press(Key::Escape);
            harness.run_steps(2);
        }

        harness.get_by_label("File").click();
        harness.run_steps(2);
        for label in ["Open Folder… Ctrl+O", "Save Ctrl+S", "Close Tab Ctrl+W"] {
            harness.get_by_label(label);
        }
    }

    #[test]
    fn completion_suggests_and_tab_accepts() {
        let root = temp_project("complete");
        std::fs::write(
            root.join("src/demo.c"),
            "#include \"util.h\"\n\nint main(void) {\n  ",
        )
        .unwrap();
        let root_for_app = root.clone();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .build_eframe(move |cc| {
                App::new(
                    cc,
                    Config::default(),
                    Some(root_for_app.clone()),
                    vec!["src/demo.c".into()],
                )
            });
        harness.run_steps(3);
        if harness.state().tc.clangd.is_none() {
            let _ = std::fs::remove_dir_all(&root);
            return; // needs a real clangd
        }
        let doc = |h: &Harness<'_, App>| {
            let d = h.state().docs.values().next().unwrap();
            (d.text.clone(), d.cursor_char, d.dirty)
        };
        let has_item = |app: &App, name: &str| {
            app.docs
                .values()
                .next()
                .unwrap()
                .completion
                .as_ref()
                .is_some_and(|s| s.items.iter().any(|i| i.insert == name))
        };

        harness.get_by_role(Role::MultilineTextInput).focus();
        harness.run_steps(2);
        harness
            .get_by_role(Role::MultilineTextInput)
            .type_text("clamp_");
        assert!(
            step_until(&mut harness, 20, |app| has_item(app, "clamp_i32")),
            "clangd suggests clamp_i32 for `clamp_`"
        );
        harness.run_steps(2);
        assert!(
            harness
                .query_by_label_contains("clamp_i32(int32_t v")
                .is_some(),
            "the list shows the signature"
        );

        // Tab accepts: `clamp_i32(|)`.
        harness.key_press(Key::Tab);
        harness.run_steps(2);
        let (text, cursor, dirty) = doc(&harness);
        assert!(text.ends_with("  clamp_i32()"), "{text:?}");
        assert_eq!(
            cursor,
            text.chars().count() - 1,
            "cursor between the parens"
        );
        assert!(dirty);
        assert!(
            harness
                .state()
                .docs
                .values()
                .next()
                .unwrap()
                .completion
                .is_none()
        );

        // Escape closes an open list and keeps the editor focused; Tab then indents.
        harness.key_press(Key::End);
        harness.get_by_role(Role::MultilineTextInput).type_text(";");
        harness.key_press(Key::Enter);
        harness
            .get_by_role(Role::MultilineTextInput)
            .type_text("clamp");
        assert!(step_until(&mut harness, 20, |app| has_item(
            app,
            "clamp_i32"
        )));
        harness.run_steps(2);
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert!(
            harness
                .state()
                .docs
                .values()
                .next()
                .unwrap()
                .completion
                .is_none()
        );
        harness.key_press(Key::Tab);
        harness.run_steps(2);
        let (text, _, _) = doc(&harness);
        // Column 7 -> next 2-space tab stop is one space away.
        assert!(text.ends_with("  clamp_i32();\n  clamp "), "{text:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn completion_members_and_include_paths() {
        let root = temp_project("complete2");
        std::fs::write(
            root.join("src/demo.c"),
            "#include \"util.h\"\nstruct pt { int x; int y; };\nint main(void) {\n  struct pt p;\n  p",
        )
        .unwrap();
        let root_for_app = root.clone();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .build_eframe(move |cc| {
                App::new(
                    cc,
                    Config::default(),
                    Some(root_for_app.clone()),
                    vec!["src/demo.c".into()],
                )
            });
        harness.run_steps(3);
        if harness.state().tc.clangd.is_none() {
            let _ = std::fs::remove_dir_all(&root);
            return; // needs a real clangd
        }
        let has_item = |app: &App, name: &str| {
            app.docs
                .values()
                .next()
                .unwrap()
                .completion
                .as_ref()
                .is_some_and(|s| s.items.iter().any(|i| i.insert == name))
        };
        let text = |h: &Harness<'_, App>| h.state().docs.values().next().unwrap().text.clone();
        harness.get_by_role(Role::MultilineTextInput).focus();
        harness.run_steps(2);

        // `.` lists the struct's fields; fields get no parens.
        harness.get_by_role(Role::MultilineTextInput).type_text(".");
        assert!(
            step_until(&mut harness, 20, |app| has_item(app, "x")
                && has_item(app, "y")),
            "fields after `.`"
        );
        harness.run_steps(2);
        harness.key_press(Key::Tab);
        harness.run_steps(2);
        assert!(text(&harness).ends_with("  p.x"), "{:?}", text(&harness));

        // `#include "ut` offers util.h; accepting closes the quote.
        harness.get_by_role(Role::MultilineTextInput).type_text(";");
        harness.key_press(Key::Enter);
        harness
            .get_by_role(Role::MultilineTextInput)
            .type_text("#include \"ut");
        assert!(
            step_until(&mut harness, 20, |app| has_item(app, "util.h\"")),
            "include path completion"
        );
        harness.run_steps(2);
        harness.key_press(Key::Tab);
        harness.run_steps(2);
        assert!(
            text(&harness).ends_with("#include \"util.h\""),
            "{:?}",
            text(&harness)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn closing_dirty_tab_asks_first() {
        let root = temp_project("close");
        let root_for_app = root.clone();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .build_eframe(move |cc| {
                App::new(
                    cc,
                    Config::default(),
                    Some(root_for_app.clone()),
                    vec!["src/util.c".into()],
                )
            });
        harness.run_steps(3);
        assert_eq!(harness.state().docs.len(), 1);

        harness.get_by_role(Role::MultilineTextInput).focus();
        harness.run_steps(2);
        harness.get_by_role(Role::MultilineTextInput).type_text("x");
        harness.run_steps(2);

        // Cmd/Ctrl+W on a dirty tab opens the confirmation instead of closing.
        harness.key_press_modifiers(Modifiers::COMMAND, Key::W);
        harness.run_steps(3);
        assert_eq!(harness.state().docs.len(), 1);
        assert!(
            harness
                .query_by_label_contains("Save changes to util.c")
                .is_some()
        );

        harness.get_by_label("Don't save").click();
        harness.run_steps(3);
        assert!(
            harness.state().docs.is_empty(),
            "tab closed after choosing Don't save"
        );
        let on_disk = std::fs::read_to_string(root.join("src/util.c")).unwrap();
        assert!(
            !on_disk.starts_with('x'),
            "discarded edit must not be written"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn makefile_project_generates_compile_db() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/make-c99");
        let root = std::env::temp_dir().join(format!("cthrough-ui-make-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        crate::makedb::tests::copy_dir(&fixture, &root);
        let root_for_app = root.clone();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .build_eframe(move |cc| {
                App::new(
                    cc,
                    Config::default(),
                    Some(root_for_app.clone()),
                    Vec::new(),
                )
            });
        harness.run_steps(3);
        if harness.state().tc.make.is_none() {
            eprintln!("make not found; skipping");
            return;
        }
        assert_eq!(harness.state().build_system(), BuildSystem::Make);

        // The banner offers the Makefile action; clicking it writes the DB in the root.
        harness.get_by_label("Generate from Makefile").click();
        assert!(
            step_until(&mut harness, 20, |app| app.job.is_none()
                && app.has_compile_db()),
            "compile_commands.json should be generated"
        );
        assert!(root.join("compile_commands.json").is_file());
        assert_eq!(
            harness.state().compile_db_dir().as_deref(),
            Some(root.canonicalize().unwrap().as_path())
        );
        assert!(
            harness.query_by_label("Generate from Makefile").is_none(),
            "banner gone"
        );

        // With clangd: -Isrc from the Makefile makes "util/strutil.h" resolve,
        // while main.c's deliberately missing header is still reported.
        if harness.state().tc.clangd.is_some() {
            harness
                .state_mut()
                .open_file(&root.join("src/core/thing.c"));
            harness.state_mut().open_file(&root.join("src/main.c"));
            let diags_for = |app: &App, name: &str| -> Option<Vec<String>> {
                let doc = app.docs.values().find(|d| d.path.ends_with(name))?;
                Some(
                    doc.diagnostics
                        .iter()
                        .filter(|d| d.is_include_error())
                        .map(|d| d.message.clone())
                        .collect(),
                )
            };
            assert!(
                step_until(&mut harness, 20, |app| diags_for(app, "main.c")
                    .is_some_and(|d| !d.is_empty())),
                "main.c include error expected"
            );
            // Give thing.c a moment too; it must stay free of include errors.
            step_until(&mut harness, 3, |_| false);
            assert_eq!(diags_for(harness.state(), "thing.c"), Some(Vec::new()));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn smart_indent_and_reindent() {
        let root = temp_project("indent");
        std::fs::write(root.join("src/demo.c"), "").unwrap();
        let root_for_app = root.clone();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .build_eframe(move |cc| {
                App::new(
                    cc,
                    Config::default(),
                    Some(root_for_app.clone()),
                    vec!["src/demo.c".into()],
                )
            });
        harness.run_steps(3);
        let text = |h: &Harness<'_, App>| h.state().docs.values().next().unwrap().text.clone();

        harness.get_by_role(Role::MultilineTextInput).focus();
        harness.run_steps(2);
        harness
            .get_by_role(Role::MultilineTextInput)
            .type_text("int main(void) {");
        harness.run_steps(1);
        harness.key_press(Key::Enter);
        harness.run_steps(1);
        assert_eq!(
            text(&harness),
            "int main(void) {\n  \n}",
            "Enter after {{ indents and adds the closing brace"
        );

        harness
            .get_by_role(Role::MultilineTextInput)
            .type_text("return 0;");
        harness.run_steps(1);
        harness.key_press(Key::Enter);
        harness.run_steps(1);
        harness.get_by_role(Role::MultilineTextInput).type_text("}");
        harness.run_steps(1);
        assert_eq!(
            text(&harness),
            "int main(void) {\n  return 0;\n}",
            "typing }} steps over the auto-inserted one"
        );

        harness.key_press(Key::Enter);
        harness.run_steps(1);
        harness.key_press(Key::Tab);
        harness.run_steps(1);
        assert!(
            text(&harness).ends_with("}\n  "),
            "Tab inserts 2 spaces: {:?}",
            text(&harness)
        );
        assert!(harness.state().docs.values().next().unwrap().dirty);

        // Reindent the whole file with either shortcut.
        let messy = "void f(void) {\nif (x) {\n y();\n      }\n}\n";
        let want = "void f(void) {\n  if (x) {\n    y();\n  }\n}\n";
        for shortcut in [
            Modifiers::COMMAND.plus(Modifiers::SHIFT),
            Modifiers::COMMAND,
        ] {
            {
                let doc = harness.state_mut().docs.values_mut().next().unwrap();
                doc.text = messy.to_string();
                doc.mark_edited();
            }
            harness.run_steps(1);
            harness.key_press_modifiers(shortcut, Key::L);
            harness.run_steps(2);
            assert_eq!(text(&harness), want, "reindent with {shortcut:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
