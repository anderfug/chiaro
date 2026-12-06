//! Creating, renaming, moving and deleting files and folders from the file
//! tree: its context menu, drag and drop, and the small dialogs they open.
//! Open tabs follow renames and moves; deleting closes them.

use super::*;
use crate::project;

/// What the user asked for in the file tree this frame.
pub(super) enum TreeAction {
    Open(PathBuf),
    /// New file / folder in this folder.
    NewFile(PathBuf),
    NewFolder(PathBuf),
    Rename(PathBuf),
    Delete(PathBuf),
    /// Dragged `from` onto the folder `to_dir`.
    Move {
        from: PathBuf,
        to_dir: PathBuf,
    },
}

enum Kind {
    NewFile { dir: PathBuf },
    NewFolder { dir: PathBuf },
    Rename { path: PathBuf },
    Delete { path: PathBuf },
}

/// An open file dialog: what it's for, the name typed so far and the
/// problem with it, if any.
pub(super) struct FileDialog {
    kind: Kind,
    input: String,
    error: String,
    /// Focus the name field and select this char range (first frame only).
    select: Option<(usize, usize)>,
}

impl FileDialog {
    fn new(kind: Kind, input: String, select: (usize, usize)) -> Self {
        Self {
            kind,
            input,
            error: String::new(),
            select: Some(select),
        }
    }
}

/// `path` relative to `root`, as shown and typed in the dialogs.
fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// The prompt for a new name in `dir`.
fn in_dir(root: &Path, dir: &Path) -> String {
    match rel(root, dir) {
        r if r.is_empty() => "Name, in the project root".to_owned(),
        r => format!("Name, in {r}/"),
    }
}

/// The char range of the file stem in `rel` (`src/led.c` → `led`).
fn stem_range(rel: &str) -> (usize, usize) {
    let start = rel.rfind('/').map_or(0, |i| i + 1);
    let name = &rel[start..];
    let end = match name.rfind('.') {
        Some(dot) if dot > 0 => start + dot,
        _ => rel.len(),
    };
    (rel[..start].chars().count(), rel[..end].chars().count())
}

impl App {
    pub(super) fn tree_action(&mut self, action: TreeAction) {
        let Some(root) = self.root().map(Path::to_path_buf) else {
            return;
        };
        match action {
            TreeAction::Open(path) => {
                self.open_file(&path);
            }
            TreeAction::NewFile(dir) => {
                self.file_dialog = Some(FileDialog::new(
                    Kind::NewFile { dir },
                    String::new(),
                    (0, 0),
                ));
            }
            TreeAction::NewFolder(dir) => {
                self.file_dialog = Some(FileDialog::new(
                    Kind::NewFolder { dir },
                    String::new(),
                    (0, 0),
                ));
            }
            TreeAction::Rename(path) => {
                let input = rel(&root, &path);
                let select = stem_range(&input);
                self.file_dialog = Some(FileDialog::new(Kind::Rename { path }, input, select));
            }
            TreeAction::Delete(path) => {
                self.file_dialog = Some(FileDialog::new(
                    Kind::Delete { path },
                    String::new(),
                    (0, 0),
                ));
            }
            TreeAction::Move { from, to_dir } => {
                let Some(name) = from.file_name() else {
                    return;
                };
                if to_dir.starts_with(&from) || from.parent() == Some(to_dir.as_path()) {
                    return;
                }
                let to = to_dir.join(name);
                if to.exists() {
                    self.status = format!("{} already exists", rel(&root, &to));
                } else if let Err(e) = self.move_path(&from, &to) {
                    self.status = format!("move failed: {e}");
                }
            }
        }
    }

    /// "New File…" / "New Folder…" from the File menu: next to the active
    /// file, or in the project root.
    pub(super) fn new_in_active_folder(&mut self, folder: bool) {
        let Some(root) = self.root().map(Path::to_path_buf) else {
            return;
        };
        let dir = self
            .active_doc()
            .and_then(|id| self.docs.get(&id))
            .and_then(|d| d.canonical.parent())
            .filter(|dir| dir.starts_with(&root))
            .map_or(root, Path::to_path_buf);
        self.tree_action(if folder {
            TreeAction::NewFolder(dir)
        } else {
            TreeAction::NewFile(dir)
        });
    }

    /// The tree changed on disk: show it now (the watcher comes later),
    /// open the folders down to `reveal`, rescan the project's names.
    fn files_changed(&mut self, reveal: Option<&Path>) {
        if let Some(project) = self.project.as_mut() {
            project.tree.refresh();
        }
        self.reveal = reveal.map(Path::to_path_buf);
        self.scan_symbols();
    }

    fn create(&mut self, path: &Path, folder: bool) -> std::io::Result<()> {
        if folder {
            std::fs::create_dir_all(path)?;
        } else {
            project::create_file(path)?;
        }
        self.files_changed(Some(path));
        if !folder {
            self.open_file(path);
        }
        Ok(())
    }

    /// Rename or move a file or folder; open documents inside follow it.
    pub(super) fn move_path(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        let from_c = std::fs::canonicalize(from).unwrap_or_else(|_| from.to_path_buf());
        let ids: Vec<DocId> = self
            .docs
            .values()
            .filter(|d| d.canonical.starts_with(&from_c))
            .map(|d| d.id)
            .collect();
        // Unsaved edits go to the old place first, so they move along.
        for &id in &ids {
            if self.docs[&id].dirty && !self.write_doc(id, false) {
                return Err(format!("cannot save {}", self.docs[&id].file_name()));
            }
        }
        project::rename(from, to).map_err(|e| e.to_string())?;
        let to_c = std::fs::canonicalize(to).unwrap_or_else(|_| to.to_path_buf());
        for id in ids {
            let doc = self.docs.get_mut(&id).expect("listed above");
            let Some(new) = project::moved(&doc.canonical, &from_c, &to_c) else {
                continue;
            };
            if doc.is_c_like()
                && let Some(lsp) = self.lsp.as_mut()
            {
                lsp.did_close(&doc.uri);
            }
            doc.set_path(new);
            doc.set_diagnostics(Vec::new(), Duration::ZERO);
            doc.built = false;
            if doc.is_c_like()
                && let Some(lsp) = self.lsp.as_mut()
            {
                doc.version += 1;
                doc.lsp_pending = false;
                lsp.did_open(&doc.uri, doc.version, &doc.text);
            }
        }
        self.files_changed(Some(to));
        Ok(())
    }

    /// Delete a file or folder for good; its open documents close unsaved.
    fn delete_path(&mut self, path: &Path) -> std::io::Result<()> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        project::delete(path)?;
        let ids: Vec<DocId> = self
            .docs
            .values()
            .filter(|d| d.canonical.starts_with(&canonical))
            .map(|d| d.id)
            .collect();
        for id in ids {
            self.close_doc(id);
        }
        self.files_changed(None);
        Ok(())
    }

    pub(super) fn file_dialog_modal(&mut self, ctx: &egui::Context) {
        let Some(root) = self.root().map(Path::to_path_buf) else {
            self.file_dialog = None;
            return;
        };
        let Some(mut dialog) = self.file_dialog.take() else {
            return;
        };
        let (mut confirm, mut cancel) = (false, false);
        let error_color = editor::severity_color(Severity::Error, self.theme.dark);
        let modal = egui::Modal::new(egui::Id::unique("file-dialog")).show(ctx, |ui| {
            ui.set_width(420.0);
            let (heading, prompt, ok) = match &dialog.kind {
                Kind::NewFile { dir } => ("New File", in_dir(&root, dir), "Create"),
                Kind::NewFolder { dir } => ("New Folder", in_dir(&root, dir), "Create"),
                Kind::Rename { .. } => (
                    "Rename",
                    "New path in the project (change the folder to move it)".to_owned(),
                    "Rename",
                ),
                Kind::Delete { path } => {
                    let what = if path.is_dir() {
                        format!(
                            "Delete the folder {} and everything in it?",
                            rel(&root, path)
                        )
                    } else {
                        format!("Delete {}?", rel(&root, path))
                    };
                    ("Delete", what, "Delete")
                }
            };
            ui.heading(heading);
            ui.label(prompt);
            if matches!(dialog.kind, Kind::Delete { .. }) {
                ui.weak("This can't be undone.");
            } else {
                let id = egui::Id::unique("file-dialog-name");
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut dialog.input)
                        .id(id)
                        .desired_width(f32::INFINITY),
                );
                if let Some((a, b)) = dialog.select.take() {
                    resp.request_focus();
                    let mut state =
                        egui::widgets::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
                    state
                        .cursor
                        .set_char_range(Some(egui::text_selection::CCursorRange::two(
                            egui::text::CCursor::new(a),
                            egui::text::CCursor::new(b),
                        )));
                    state.store(ctx, id);
                }
                if resp.changed() {
                    dialog.error.clear();
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    confirm = true;
                    resp.request_focus();
                }
                if !dialog.error.is_empty() {
                    ui.colored_label(error_color, &dialog.error);
                }
            }
            ui.horizontal(|ui| {
                confirm |= ui.button(ok).clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        if cancel || modal.should_close() {
            return;
        }
        if !confirm {
            self.file_dialog = Some(dialog);
            return;
        }
        let input = dialog.input.clone();
        let result = match &dialog.kind {
            Kind::NewFile { dir } => project::target(&root, dir, &input)
                .and_then(|p| self.create(&p, false).map_err(|e| e.to_string())),
            Kind::NewFolder { dir } => project::target(&root, dir, &input)
                .and_then(|p| self.create(&p, true).map_err(|e| e.to_string())),
            Kind::Rename { path } if input.trim() == rel(&root, path) => Ok(()),
            Kind::Rename { path } => {
                project::target(&root, &root, &input).and_then(|to| self.move_path(path, &to))
            }
            Kind::Delete { path } => self.delete_path(path).map_err(|e| e.to_string()),
        };
        if let Err(e) = result {
            if matches!(dialog.kind, Kind::Delete { .. }) {
                self.status = format!("delete failed: {e}");
            } else {
                dialog.error = e;
                self.file_dialog = Some(dialog);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stem_range_selects_the_name_without_extension() {
        assert_eq!(stem_range("src/led.c"), (4, 7));
        assert_eq!(stem_range("Makefile"), (0, 8));
        assert_eq!(stem_range("src/.clangd"), (4, 11));
        assert_eq!(stem_range("lib"), (0, 3));
    }
}
