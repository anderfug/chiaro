//! Git commands from the UI: the Git menu, the branch menu (status bar)
//! with each branch's actions, the New/Rename Branch and Delete Branch
//! dialogs, the Commit dialog, and the background job that runs git's
//! changing commands.

use super::*;
use crate::git;

/// A git command running in the background (one at a time): what it does,
/// for what to say and update when it ends.
pub(super) enum GitJob {
    Switch(String),
    NewBranch(String),
    Commit,
    Merge(String),
    Fetch,
    Pull,
    Push,
}

impl GitJob {
    /// What it's doing, for the status bar while it runs.
    fn doing(&self) -> String {
        match self {
            Self::Switch(name) => format!("switching to {name}…"),
            Self::NewBranch(name) => format!("creating {name}…"),
            Self::Commit => "committing…".into(),
            Self::Merge(name) => format!("merging {name}…"),
            Self::Fetch => "fetching…".into(),
            Self::Pull => "pulling…".into(),
            Self::Push => "pushing…".into(),
        }
    }

    /// Talks to a remote: run without login prompts (`git::run_remote`).
    fn remote(&self) -> bool {
        matches!(self, Self::Fetch | Self::Pull | Self::Push)
    }
}

/// git's words when it needed a login it wasn't allowed to ask for.
const LOGIN_ERRORS: [&str; 6] = [
    "Authentication failed",
    "Permission denied",
    "could not read Username",
    "could not read Password",
    "terminal prompts disabled",
    "Host key verification failed",
];

/// The Commit dialog, while open (its message lives in `App`, kept when
/// the dialog closes).
#[derive(Default)]
pub(super) struct CommitDialog {
    /// Why the last commit failed (hook output, nothing staged...).
    error: Option<String>,
    /// Asking whether to roll this change back.
    rollback: Option<git::Change>,
    /// Focus the message on the next frame (just opened).
    focus: bool,
}

/// What a merge job returns when it stopped on conflicts (and was
/// aborted).
const MERGE_ABORTED: &str = "merge aborted";

/// The New Branch dialog, or Rename Branch (`rename`: the old name).
#[derive(Default)]
pub(super) struct BranchDialog {
    rename: Option<String>,
    name: String,
    error: Option<String>,
}

/// The Delete Branch confirmation.
pub(super) struct DeleteBranch {
    name: String,
    /// It has commits the current branch doesn't: deleting loses them.
    unmerged: bool,
}

impl App {
    /// The project root, if it's in a git repository.
    pub(super) fn git_root(&self) -> Option<PathBuf> {
        self.project
            .as_ref()
            .filter(|p| p.git.repo)
            .map(|p| p.root.clone())
    }

    /// The status bar's branch name, a menu: local and remote branches,
    /// each with a submenu of what can be done with it, and New Branch.
    pub(super) fn branch_menu(&mut self, ui: &mut egui::Ui, branch: &str) {
        let Some(root) = self.git_root() else {
            return;
        };
        ui.menu_button(branch, |ui| {
            let idle = self.git_job.is_none();
            let detached = branch == git::DETACHED;
            // Monospace, the current one bold (Hack Bold: the UI font has no
            // bold).
            let size = ui.text_style_height(&egui::TextStyle::Body) * 0.9;
            let font = |current: bool| {
                let family = if current {
                    egui::FontFamily::Name(crate::highlight::BOLD_FAMILY.into())
                } else {
                    egui::FontFamily::Monospace
                };
                egui::FontId::new(size, family)
            };
            let locals = git::branches(&root);
            let remotes = git::remote_branches(&root);
            ui.weak("Local");
            for name in &locals {
                let current = name == branch;
                ui.menu_button(RichText::new(name).font(font(current)), |ui| {
                    if !current {
                        if ui
                            .add_enabled(idle, egui::Button::new("Checkout"))
                            .clicked()
                        {
                            self.switch_branch(name.clone(), false);
                        }
                        let merge = egui::Button::new(format!("Merge into {branch}"));
                        if ui.add_enabled(idle && !detached, merge).clicked() {
                            self.merge_branch(name.clone());
                        }
                    }
                    if ui.add_enabled(idle, egui::Button::new("Rename…")).clicked() {
                        self.branch_dialog = Some(BranchDialog {
                            rename: Some(name.clone()),
                            name: name.clone(),
                            error: None,
                        });
                    }
                    if !current && ui.add_enabled(idle, egui::Button::new("Delete…")).clicked() {
                        let merged =
                            git::run(&root, &["merge-base", "--is-ancestor", name, "HEAD"], None);
                        self.delete_branch = Some(DeleteBranch {
                            name: name.clone(),
                            unmerged: merged.is_err(),
                        });
                    }
                });
            }
            if !remotes.is_empty() {
                ui.weak("Remote");
                for name in &remotes {
                    ui.menu_button(RichText::new(name).font(font(false)), |ui| {
                        if ui
                            .add_enabled(idle, egui::Button::new("Checkout"))
                            .clicked()
                        {
                            self.checkout_remote(name, &locals);
                        }
                        // A pull that merges, when --ff-only can't.
                        let merge = egui::Button::new(format!("Merge into {branch}"));
                        if ui.add_enabled(idle && !detached, merge).clicked() {
                            self.merge_branch(name.clone());
                        }
                    });
                }
            }
            ui.separator();
            if ui
                .add_enabled(idle, egui::Button::new("New Branch…"))
                .clicked()
            {
                self.branch_dialog = Some(BranchDialog::default());
            }
        });
    }

    /// Commits to push and to pull, after the branch name: `↑2 ↓1`
    /// (monospace: the proportional font has no arrows). Nothing when in
    /// sync or without an upstream.
    pub(super) fn ahead_behind(&self, ui: &mut egui::Ui) {
        let Some(git) = self.project.as_ref().map(|p| &p.git) else {
            return;
        };
        let mut parts = Vec::new();
        if git.ahead > 0 {
            parts.push(format!("↑{}", git.ahead));
        }
        if git.behind > 0 {
            parts.push(format!("↓{}", git.behind));
        }
        if parts.is_empty() {
            return;
        }
        let commits = |n: usize| if n == 1 { "commit" } else { "commits" };
        let hover = format!(
            "{} {} to push, {} {} to pull (as of the last fetch)",
            git.ahead,
            commits(git.ahead),
            git.behind,
            commits(git.behind)
        );
        let text = RichText::new(parts.join(" ")).monospace().weak();
        ui.label(text).on_hover_text(hover);
    }

    /// The Git menu.
    pub(super) fn git_menu(&mut self, ui: &mut egui::Ui) {
        let repo = self.git_root().is_some();
        let idle = self.git_job.is_none();
        if ui
            .add_enabled(
                repo,
                egui::Button::new("Commit…").shortcut_text(ui.ctx().format_shortcut(&COMMIT)),
            )
            .clicked()
        {
            self.open_commit();
        }
        let has_remote = self
            .git_root()
            .is_some_and(|root| !git::remotes(&root).is_empty());
        let on_branch = self
            .project
            .as_ref()
            .is_some_and(|p| p.git.branch.as_ref().is_some_and(|b| b != git::DETACHED));
        let remote_ok = repo && idle && has_remote;
        if ui
            .add_enabled(remote_ok, egui::Button::new("Pull"))
            .clicked()
        {
            self.pull();
        }
        if ui
            .add_enabled(remote_ok && on_branch, egui::Button::new("Push"))
            .clicked()
        {
            self.push();
        }
        if ui
            .add_enabled(remote_ok, egui::Button::new("Fetch"))
            .clicked()
        {
            let args = vec!["fetch".into(), "--prune".into()];
            self.start_git_job(GitJob::Fetch, args, None);
        }
        ui.separator();
        if ui
            .add_enabled(repo && idle, egui::Button::new("New Branch…"))
            .clicked()
        {
            self.branch_dialog = Some(BranchDialog::default());
        }
        if ui.add_enabled(repo, egui::Button::new("Git Log")).clicked() {
            self.show_panel(LogTab::Git);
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

    /// Open the Commit dialog (in a repository).
    pub(super) fn open_commit(&mut self) {
        if self.git_root().is_some() {
            self.read_git_status();
            self.commit = Some(CommitDialog {
                focus: true,
                ..Default::default()
            });
        }
    }

    /// The Commit dialog: every changed file with a checkbox (checked:
    /// staged, so in the commit), the message, Commit.
    pub(super) fn commit_modal(&mut self, ctx: &egui::Context) {
        let Some(root) = self.git_root() else {
            self.commit = None;
            return;
        };
        let Some(mut dialog) = self.commit.take() else {
            return;
        };
        let project = self.project.as_ref().expect("in a repo");
        let status = &project.git;
        // Unstaged files the config hides or ignores (a build folder not in
        // `.gitignore`) aren't offered.
        let changes: Vec<git::Change> = status
            .changes
            .iter()
            .filter(|c| c.staged() || !project.filter.excludes(&c.path))
            .cloned()
            .collect();
        let branch = status.branch.clone().unwrap_or_default();
        let top = status.top.clone();
        let idle = self.git_job.is_none();
        // Paths are shown from the project root (or the repo's top above it).
        let show = |p: &Path| {
            p.strip_prefix(&root)
                .or_else(|_| p.strip_prefix(&top))
                .unwrap_or(p)
                .display()
                .to_string()
        };
        let (mut stage, mut unstage): (Vec<PathBuf>, Vec<PathBuf>) = Default::default();
        let mut rollback_asked = None;
        let mut commit = false;
        let mut cancel = false;
        let message = &mut self.commit_message;
        let theme = &self.theme;
        let modal = egui::Modal::new(egui::Id::unique("commit")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(format!("Commit to {branch}"));
            if changes.is_empty() {
                ui.weak("No changes.");
            } else {
                let mut all = changes.iter().all(git::Change::staged);
                // Nothing changes the index while a git command runs.
                if ui
                    .add_enabled(idle, egui::Checkbox::new(&mut all, "All files"))
                    .changed()
                {
                    let to = if all { &mut stage } else { &mut unstage };
                    let flip = changes
                        .iter()
                        .filter(|c| c.staged() != all && !c.conflict());
                    to.extend(flip.flat_map(paths_of));
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for change in &changes {
                            let row = ui.horizontal(|ui| {
                                let mut staged = change.staged();
                                let color = change
                                    .status()
                                    .map_or(ui.visuals().weak_text_color(), |s| theme.git_color(s));
                                let mut name = show(&change.path);
                                if let Some(from) = &change.from {
                                    name = format!("{name} (from {})", show(from));
                                }
                                let label = RichText::new(name).color(color);
                                let box_ = ui.add_enabled(
                                    idle && !change.conflict(),
                                    egui::Checkbox::new(&mut staged, label),
                                );
                                if box_.changed() {
                                    let to = if staged { &mut stage } else { &mut unstage };
                                    to.extend(paths_of(change));
                                }
                                ui.weak(change.describe());
                            });
                            // Right-click anywhere on the row.
                            row.response.container_context_menu(|ui| {
                                // Untracked files have nothing to go back to.
                                let can = idle && !change.conflict() && change.x != '?';
                                let item = egui::Button::new("Rollback…");
                                if ui.add_enabled(can, item).clicked() {
                                    rollback_asked = Some(change.clone());
                                }
                            });
                        }
                    });
            }
            ui.separator();
            let resp = ui.add(
                egui::TextEdit::multiline(message)
                    .hint_text("Commit message")
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(&mut dialog.focus) {
                resp.request_focus();
            }
            let ready =
                idle && !message.trim().is_empty() && changes.iter().any(git::Change::staged);
            let enter = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
            if let Some(error) = &dialog.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.horizontal(|ui| {
                commit = ui.add_enabled(ready, egui::Button::new("Commit")).clicked()
                    || (ready && enter);
                cancel = ui.button("Cancel").clicked();
                if !idle {
                    ui.spinner();
                }
            });
        });
        if rollback_asked.is_some() {
            dialog.rollback = rollback_asked;
        }
        let mut rollback = false;
        if let Some(change) = &dialog.rollback {
            let name = show(&change.path);
            let what = match &change.from {
                Some(_) if change.x == 'C' || change.y == 'C' => {
                    format!("The copy {name} is removed.")
                }
                Some(from) => format!("{name} goes back to {}, as in the last commit.", show(from)),
                None if change.x == 'A' => {
                    format!("{name} is unstaged; it stays on disk, untracked.")
                }
                None if change.deleted() => format!("{name} comes back as in the last commit."),
                None => format!("{name} goes back to the last commit; its changes are lost."),
            };
            let mut cancel = false;
            let confirm = egui::Modal::new(egui::Id::unique("rollback")).show(ctx, |ui| {
                ui.heading("Roll Back Changes");
                ui.label(what);
                ui.horizontal(|ui| {
                    rollback = ui.button("Rollback").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
            if cancel || confirm.should_close() {
                dialog.rollback = None;
            }
        }
        if rollback && let Some(change) = dialog.rollback.take() {
            self.rollback(&root, &change);
        }
        for result in [
            (!stage.is_empty()).then(|| git::stage(&root, &stage)),
            (!unstage.is_empty()).then(|| git::unstage(&root, &unstage)),
        ] {
            if let Some(Err(e)) = result {
                self.log_line(format!("git: {e}"));
                dialog.error = Some(e);
            }
        }
        if !stage.is_empty() || !unstage.is_empty() {
            self.read_git_status();
        }
        if commit {
            dialog.error = self.start_commit(&root).err();
        }
        if !(cancel || super::ui::esc_closes(&modal)) {
            self.commit = Some(dialog);
        }
    }

    /// Roll `change` back (`git::rollback`). Edited files are saved first,
    /// so the rolled-back file's tab takes the old text.
    fn rollback(&mut self, root: &Path, change: &git::Change) {
        if !self.save_before_closing_all() {
            self.set_status(format!(
                "not rolling back: unsaved {}",
                self.unsaved_names()
            ));
            return;
        }
        let name = change
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let status = match git::rollback(root, change) {
            Ok(_) => format!("rolled back {name}"),
            Err(e) => format!("git: {}", summary(&e)),
        };
        self.set_status(status);
        let status = self.status.clone();
        self.log_line(status);
        self.after_git_change();
    }

    /// Commit what's staged, with `commit_message`. The staged files are
    /// staged again first, so edits made since (autosaved) go in too: a
    /// checked file is committed as it is now.
    /// Only files still on disk: a staged deletion or a rename's old path
    /// is in neither the index nor the work tree, and one such path fails
    /// the whole `git add`. A failure stops the commit.
    fn start_commit(&mut self, root: &Path) -> Result<(), String> {
        let staged: Vec<PathBuf> = self
            .project
            .as_ref()
            .map(|p| {
                p.git
                    .changes
                    .iter()
                    .filter(|c| c.staged() && c.path.exists())
                    .map(|c| c.path.clone())
                    .collect()
            })
            .unwrap_or_default();
        git::stage(root, &staged).map_err(|e| {
            self.log_line(format!("git add: {e}"));
            e
        })?;
        let message = self.commit_message.clone();
        self.start_git_job(
            GitJob::Commit,
            vec!["commit".into(), "-q".into(), "-F".into(), "-".into()],
            Some(message),
        );
        Ok(())
    }

    /// `git init` in the project root.
    fn create_repository(&mut self) {
        let Some(root) = self.root().map(Path::to_path_buf) else {
            return;
        };
        match git::run(&root, &["init"], None) {
            Ok(out) => {
                self.log_line(out);
                self.set_status("created a git repository");
            }
            Err(e) => self.set_status(format!("git init: {e}")),
        }
        self.after_git_change();
    }

    /// Stage files Chiaro just created (New File), when in a repository.
    pub(super) fn stage_new(&mut self, paths: &[PathBuf]) {
        let Some(root) = self.git_root() else {
            return;
        };
        if let Err(e) = git::stage(&root, paths) {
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
        let Some(root) = self.git_root() else {
            return;
        };
        if let Err(e) = git::stage(&root, &[from.to_path_buf(), to.to_path_buf()]) {
            self.log_line(format!("git add: {e}"));
        }
        self.read_git_status();
    }

    /// Save every edited file, then `git pull --ff-only` (never merges:
    /// diverged branches are left to the terminal).
    pub(super) fn pull(&mut self) {
        let args = vec!["pull".into(), "--ff-only".into(), "--prune".into()];
        self.start_after_saving(GitJob::Pull, args, "pulling");
    }

    /// `git push`; a branch's first push creates it on the remote (`origin`,
    /// else the first one) and makes it the branch's upstream.
    pub(super) fn push(&mut self) {
        let (Some(root), Some(project)) = (self.git_root(), self.project.as_ref()) else {
            return;
        };
        let mut args = vec!["push".to_string()];
        if project.git.upstream.is_none() {
            let remotes = git::remotes(&root);
            let Some(remote) = remotes.iter().find(|r| *r == "origin").or(remotes.first()) else {
                self.set_status("no remote to push to (git remote add …)");
                return;
            };
            let branch = project.git.branch.clone().unwrap_or_default();
            args.extend(["-u".into(), remote.clone(), branch]);
        }
        self.start_git_job(GitJob::Push, args, None);
    }

    /// Save every edited file, then switch to the branch (`new`: make it
    /// first, from the current commit).
    fn switch_branch(&mut self, name: String, new: bool) {
        let mut args = vec!["switch".to_string()];
        if new {
            args.push("-c".into());
        }
        args.push(name.clone());
        let job = if new {
            GitJob::NewBranch(name)
        } else {
            GitJob::Switch(name)
        };
        self.start_after_saving(job, args, "switching");
    }

    /// Check out remote branch `origin/x`: switch to the local `x`, or make
    /// it, tracking `origin/x`.
    fn checkout_remote(&mut self, name: &str, locals: &[String]) {
        let local = name.split_once('/').map_or(name, |(_, b)| b).to_string();
        if locals.contains(&local) {
            self.switch_branch(local, false);
        } else {
            let args = vec!["switch".into(), "--track".into(), name.into()];
            self.start_after_saving(GitJob::Switch(local), args, "switching");
        }
    }

    /// Merge `name` into the current branch. On conflicts the merge is
    /// aborted (nothing changes): those are for the terminal.
    fn merge_branch(&mut self, name: String) {
        let args = vec!["merge".into(), "--no-edit".into(), name.clone()];
        self.start_after_saving(GitJob::Merge(name), args, "merging");
    }

    /// Save every edited file, then start a job that changes files in the
    /// working tree (`doing`: for the message when a save fails).
    fn start_after_saving(&mut self, job: GitJob, args: Vec<String>, doing: &str) {
        if !self.save_before_closing_all() {
            self.set_status(format!("not {doing}: unsaved {}", self.unsaved_names()));
            return;
        }
        self.start_git_job(job, args, None);
    }

    /// The running git job's "pushing…", for the status bar.
    pub(super) fn git_job_doing(&self) -> Option<String> {
        self.git_job.as_ref().map(|(job, _)| job.doing())
    }

    /// The New Branch / Rename Branch dialog.
    pub(super) fn branch_dialog_modal(&mut self, ctx: &egui::Context) {
        let Some(root) = self.git_root() else {
            self.branch_dialog = None;
            return;
        };
        let Some(dialog) = self.branch_dialog.as_mut() else {
            return;
        };
        let (mut ok, mut cancel) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("branch-dialog")).show(ctx, |ui| {
            match &dialog.rename {
                Some(old) => ui.heading(format!("Rename Branch {old}")),
                None => {
                    ui.heading("New Branch");
                    ui.weak("From the current commit; switches to it.")
                }
            };
            let resp = ui.add(
                egui::TextEdit::singleline(&mut dialog.name)
                    .hint_text("Branch name")
                    .desired_width(260.0),
            );
            if resp.changed() {
                dialog.error = None;
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                ok = true;
            } else {
                resp.request_focus();
            }
            if let Some(error) = &dialog.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.horizontal(|ui| {
                let label = if dialog.rename.is_some() {
                    "Rename"
                } else {
                    "Create"
                };
                ok |= ui.button(label).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if ok {
            let name = dialog.name.trim().to_string();
            dialog.error = git::branch_name_error(&root, &name);
            if dialog.error.is_none() {
                let dialog = self.branch_dialog.take().expect("open");
                match dialog.rename {
                    Some(old) => self.rename_branch(&root, &old, &name),
                    None => self.switch_branch(name, true),
                }
            }
        } else if cancel || super::ui::esc_closes(&modal) {
            self.branch_dialog = None;
        }
    }

    /// `git branch -m`. A renamed branch no longer tracks the old remote
    /// branch, so its next Push creates one under the new name.
    fn rename_branch(&mut self, root: &Path, old: &str, new: &str) {
        let upstream = format!("{old}@{{upstream}}");
        let tracked = git::run(root, &["rev-parse", "-q", "--verify", &upstream], None).is_ok();
        match git::run(root, &["branch", "-m", old, new], None) {
            Ok(_) => {
                if tracked {
                    let _ = git::run(root, &["branch", "--unset-upstream", new], None);
                }
                self.set_status(format!("renamed {old} to {new}"));
            }
            Err(e) => self.set_status(format!("git: {}", summary(&e))),
        }
        let status = self.status.clone();
        self.log_line(status);
        self.after_git_change();
    }

    /// The Delete Branch confirmation; a warning if the branch has commits
    /// the current one doesn't.
    pub(super) fn delete_branch_modal(&mut self, ctx: &egui::Context) {
        let Some(root) = self.git_root() else {
            self.delete_branch = None;
            return;
        };
        let Some(dialog) = self.delete_branch.as_ref() else {
            return;
        };
        let name = dialog.name.clone();
        let current = self
            .project
            .as_ref()
            .and_then(|p| p.git.branch.clone())
            .unwrap_or_default();
        let (mut delete, mut cancel) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("delete-branch")).show(ctx, |ui| {
            ui.heading("Delete Branch");
            if dialog.unmerged {
                let warn = ui.visuals().warn_fg_color;
                ui.colored_label(
                    warn,
                    format!(
                        "{name} has commits that aren't in {current}. \
                         Deleting it loses them, unless they were pushed."
                    ),
                );
            } else {
                ui.label(format!("Delete branch {name}?"));
            }
            ui.horizontal(|ui| {
                let label = if dialog.unmerged {
                    "Delete Anyway"
                } else {
                    "Delete"
                };
                delete = ui.button(label).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if delete {
            self.delete_branch = None;
            // -D: unmerged commits were warned about above.
            let status = match git::run(&root, &["branch", "-D", &name], None) {
                Ok(_) => format!("deleted branch {name}"),
                Err(e) => format!("git: {}", summary(&e)),
            };
            self.set_status(status);
            let status = self.status.clone();
            self.log_line(status);
            self.after_git_change();
        } else if cancel || modal.should_close() {
            self.delete_branch = None;
        }
    }

    /// Run `git args` on a background thread; [`Self::poll_git_job`] takes
    /// the result.
    fn start_git_job(&mut self, job: GitJob, args: Vec<String>, stdin: Option<String>) {
        let Some(root) = self.git_root() else {
            return;
        };
        self.log_line(format!("git {}", args.join(" ")));
        self.status.clear();
        let (tx, rx) = channel();
        let wake = self.wake();
        let remote = job.remote();
        let merge = matches!(job, GitJob::Merge(_));
        std::thread::spawn(move || {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let mut result = if remote {
                git::run_remote(&root, &args)
            } else {
                git::run(&root, &args, stdin.as_deref())
            };
            // A merge that stopped on conflicts: undo it, leave nothing
            // half-done.
            let merging = || {
                let head = ["rev-parse", "-q", "--verify", "MERGE_HEAD"];
                git::run(&root, &head, None).is_ok()
            };
            if let Err(err) = &result
                && merge
                && merging()
            {
                let abort = git::run(&root, &["merge", "--abort"], None);
                let abort = abort.err().unwrap_or_default();
                result = Err(format!("{MERGE_ABORTED}\n{err}\n{abort}"));
            }
            let _ = tx.send(result);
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
                let status = match job {
                    GitJob::Switch(name) => format!("switched to {name}"),
                    GitJob::NewBranch(name) => format!("created and switched to {name}"),
                    GitJob::Commit => {
                        self.commit = None;
                        self.commit_message.clear();
                        let root = self.git_root().unwrap_or_default();
                        let head = git::run(&root, &["log", "-1", "--format=%h %s"], None);
                        format!("committed {}", head.unwrap_or_default())
                    }
                    GitJob::Merge(name) => format!("merged {name}"),
                    GitJob::Fetch => "fetched".into(),
                    GitJob::Pull => "pulled".into(),
                    GitJob::Push => "pushed".into(),
                };
                self.set_status(status);
                let status = self.status.clone();
                self.log_line(status);
            }
            Err(err) => {
                for line in err.lines() {
                    self.log_line(line.to_string());
                }
                self.status =
                    if let (GitJob::Merge(name), true) = (&job, err.starts_with(MERGE_ABORTED)) {
                        format!("conflicts merging {name}: nothing changed; merge it in a terminal")
                    } else if LOGIN_ERRORS.iter().any(|e| err.contains(e)) {
                        "git: login needed: run the command once in a terminal \
                     (or add the key to ssh-agent)"
                            .into()
                    } else {
                        format!("git: {}", summary(&err))
                    };
                if let (GitJob::Commit, Some(dialog)) = (job, self.commit.as_mut()) {
                    dialog.error = Some(err);
                }
            }
        }
        self.after_git_change();
    }

    /// After git changed things: re-read status and HEAD, reload files.
    pub(super) fn after_git_change(&mut self) {
        self.read_git_status();
        if let Some(project) = self.project.as_mut() {
            project.read_git_log();
        }
        self.reload_changed_docs();
        self.docs.values_mut().for_each(Document::read_git_base);
    }
}

impl App {
    /// The Git Log tab: the current branch's commits, newest first
    /// (read-only).
    pub(super) fn git_log_view(&self, ui: &mut egui::Ui) {
        let log = self.project.as_ref().map_or(&[][..], |p| &p.git_log);
        if log.is_empty() {
            ui.weak("(no commits)");
            return;
        }
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, row_h, log.len(), |ui, rows| {
                for entry in &log[rows] {
                    ui.horizontal(|ui| {
                        let weak = ui.visuals().weak_text_color();
                        // Fixed width, left-aligned, cut with "…".
                        let cell = |ui: &mut egui::Ui, w: f32, text: RichText| {
                            let layout = egui::Layout::left_to_right(egui::Align::Center);
                            ui.allocate_ui_with_layout(egui::vec2(w, row_h), layout, |ui| {
                                ui.set_min_width(w);
                                ui.add(egui::Label::new(text).truncate());
                            });
                        };
                        cell(ui, 64.0, RichText::new(&entry.hash).monospace().color(weak));
                        cell(ui, 120.0, RichText::new(&entry.date).color(weak));
                        cell(ui, 140.0, RichText::new(&entry.author));
                        ui.add(egui::Label::new(&entry.subject).truncate());
                    });
                }
            });
    }
}

/// The paths staging or unstaging `change` touches (a rename: both).
fn paths_of(change: &git::Change) -> Vec<PathBuf> {
    std::iter::once(change.path.clone())
        .chain(change.from.clone())
        .collect()
}

/// The line of git's error output that says what happened: a rejected
/// push's `! [rejected] main -> main (fetch first)`, else the `fatal:` or
/// `error:` line, else the first.
fn summary(err: &str) -> &str {
    let find = |pat: &str| err.lines().find(|l| l.contains(pat));
    find("[rejected]")
        .or_else(|| find("fatal:"))
        .or_else(|| find("error:"))
        .or_else(|| err.lines().next())
        .unwrap_or("failed")
        .trim()
}

#[cfg(test)]
mod tests {
    #[test]
    fn summary_line() {
        let push = "To /r.git\n ! [rejected]        main -> main (fetch first)\n\
                    error: failed to push some refs to '/r.git'\nhint: Updates were rejected";
        assert_eq!(
            super::summary(push),
            "! [rejected]        main -> main (fetch first)"
        );
        let pull = "hint: Diverging branches can't be fast-forwarded\n\
                    fatal: Not possible to fast-forward, aborting.";
        assert_eq!(
            super::summary(pull),
            "fatal: Not possible to fast-forward, aborting."
        );
        assert_eq!(super::summary("just this"), "just this");
        assert_eq!(super::summary(""), "failed");
    }
}
