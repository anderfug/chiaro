//! Git commands from the UI: the branch menu (status bar), New Branch, and
//! the background job that runs git's changing commands.

use super::*;
use crate::git;

/// A git command running in the background (one at a time): what it does,
/// for what to say and update when it ends.
pub(super) enum GitJob {
    Switch(String),
    NewBranch(String),
}

/// The New Branch dialog's input.
#[derive(Default)]
pub(super) struct NewBranch {
    name: String,
    error: Option<String>,
}

impl App {
    /// The project root, if it's in a git repository.
    pub(super) fn git_root(&self) -> Option<PathBuf> {
        self.project
            .as_ref()
            .filter(|p| p.git.repo)
            .map(|p| p.root.clone())
    }

    /// The status bar's branch name, a menu: switch to another local
    /// branch, or make a new one.
    pub(super) fn branch_menu(&mut self, ui: &mut egui::Ui, branch: &str) {
        let Some(root) = self.git_root() else {
            return;
        };
        ui.menu_button(branch, |ui| {
            let idle = self.git_job.is_none();
            for name in git::branches(&root) {
                let current = name == branch;
                let button = egui::Button::selectable(current, name.as_str());
                if ui.add_enabled(idle && !current, button).clicked() {
                    self.switch_branch(GitJob::Switch(name));
                    ui.close();
                }
            }
            ui.separator();
            if ui
                .add_enabled(idle, egui::Button::new("New Branch…"))
                .clicked()
            {
                self.new_branch = Some(NewBranch::default());
                ui.close();
            }
        });
    }

    /// The Git menu.
    pub(super) fn git_menu(&mut self, ui: &mut egui::Ui) {
        let repo = self.git_root().is_some();
        let idle = self.git_job.is_none();
        if ui
            .add_enabled(repo && idle, egui::Button::new("New Branch…"))
            .clicked()
        {
            self.new_branch = Some(NewBranch::default());
        }
        ui.separator();
        if ui
            .add_enabled(
                self.project.is_some() && !repo,
                egui::Button::new("Create Repository"),
            )
            .clicked()
        {
            self.create_repository();
        }
    }

    /// `git init` in the project root.
    fn create_repository(&mut self) {
        let Some(root) = self.root().map(Path::to_path_buf) else {
            return;
        };
        match git::run(&root, &["init"], None) {
            Ok(out) => {
                self.log_line(out);
                self.status = "created a git repository".into();
            }
            Err(e) => self.status = format!("git init: {e}"),
        }
        self.after_git_change();
    }

    /// Stage files Chiaro just created (New File), when in a repository.
    pub(super) fn stage_new(&mut self, paths: &[PathBuf]) {
        let Some(root) = self.git_root() else {
            return;
        };
        let mut args = vec!["add", "--"];
        args.extend(paths.iter().filter_map(|p| p.to_str()));
        if let Err(e) = git::run(&root, &args, None) {
            self.log_line(format!("git add: {e}"));
        }
        self.read_git_status();
    }

    /// Whether git tracks `path` (a file, or files in a folder).
    pub(super) fn tracked(&self, path: &Path) -> bool {
        let (Some(root), Some(path)) = (self.git_root(), path.to_str()) else {
            return false;
        };
        git::run(&root, &["ls-files", "--", path], None).is_ok_and(|out| !out.is_empty())
    }

    /// After renaming tracked `from` to `to`: stage both sides, so git sees
    /// a rename (not a deleted and an untracked file).
    pub(super) fn stage_rename(&mut self, from: &Path, to: &Path) {
        let (Some(root), Some(from), Some(to)) = (self.git_root(), from.to_str(), to.to_str())
        else {
            return;
        };
        if let Err(e) = git::run(&root, &["add", "-A", "--", from, to], None) {
            self.log_line(format!("git add: {e}"));
        }
        self.read_git_status();
    }

    /// Save every edited file, then switch (or make and switch to) the branch.
    fn switch_branch(&mut self, job: GitJob) {
        if !self.save_before_closing_all() {
            self.status = format!("not switching: unsaved {}", self.unsaved_names());
            return;
        }
        let args = match &job {
            GitJob::Switch(name) => vec!["switch".to_string(), name.clone()],
            GitJob::NewBranch(name) => vec!["switch".into(), "-c".into(), name.clone()],
        };
        self.start_git_job(job, args, None);
    }

    pub(super) fn new_branch_modal(&mut self, ctx: &egui::Context) {
        let Some(root) = self.git_root() else {
            self.new_branch = None;
            return;
        };
        let Some(dialog) = self.new_branch.as_mut() else {
            return;
        };
        let (mut create, mut cancel) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("new-branch")).show(ctx, |ui| {
            ui.heading("New Branch");
            ui.weak("From the current commit; switches to it.");
            let resp = ui.add(
                egui::TextEdit::singleline(&mut dialog.name)
                    .hint_text("Branch name")
                    .desired_width(260.0),
            );
            if resp.changed() {
                dialog.error = None;
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                create = true;
            } else {
                resp.request_focus();
            }
            if let Some(error) = &dialog.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.horizontal(|ui| {
                create |= ui.button("Create").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if create {
            let name = dialog.name.trim().to_string();
            dialog.error = git::branch_name_error(&root, &name);
            if dialog.error.is_none() {
                self.new_branch = None;
                self.switch_branch(GitJob::NewBranch(name));
            }
        } else if cancel || modal.should_close() {
            self.new_branch = None;
        }
    }

    /// Run `git args` on a background thread; [`Self::poll_git_job`] takes
    /// the result.
    fn start_git_job(&mut self, job: GitJob, args: Vec<String>, stdin: Option<String>) {
        let Some(root) = self.git_root() else {
            return;
        };
        self.log_line(format!("git {}", args.join(" ")));
        let (tx, rx) = channel();
        let wake = self.wake();
        std::thread::spawn(move || {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let _ = tx.send(git::run(&root, &args, stdin.as_deref()));
            wake();
        });
        self.git_job = Some((job, rx));
    }

    /// A finished git job: say how it went, and show its effects (the
    /// files' new text, status colours, change marks).
    pub(super) fn poll_git_job(&mut self) {
        let Some(result) = self.git_job.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) else {
            return;
        };
        let (job, _) = self.git_job.take().expect("polled above");
        match result {
            Ok(out) => {
                for line in out.lines() {
                    self.log_line(line.to_string());
                }
                self.status = match job {
                    GitJob::Switch(name) => format!("switched to {name}"),
                    GitJob::NewBranch(name) => format!("created and switched to {name}"),
                };
            }
            Err(err) => {
                for line in err.lines() {
                    self.log_line(line.to_string());
                }
                let first = err.lines().next().unwrap_or("failed");
                self.status = format!("git: {first}");
            }
        }
        self.after_git_change();
    }

    /// After git changed things: re-read status and HEAD, reload files.
    pub(super) fn after_git_change(&mut self) {
        self.read_git_status();
        self.reload_changed_docs();
        self.docs.values_mut().for_each(Document::read_git_base);
    }
}
