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

/// What New File creates.
#[derive(Clone, Copy, PartialEq)]
enum FileType {
    /// `led.h` with an include guard, and `led.c` including it (C++:
    /// `led.hpp` and `led.cpp`).
    Pair(Lang),
    Header(Lang),
    Source(Lang),
    /// Exactly the name typed, empty.
    Other,
}

/// Extensions a typed name may carry; the C types drop them.
const C_EXTS: &[&str] = &["c", "h", "cpp", "hpp", "cc", "cxx", "hh", "hxx"];

impl FileType {
    const ALL: [Self; 7] = [
        Self::Pair(Lang::C),
        Self::Pair(Lang::Cpp),
        Self::Header(Lang::C),
        Self::Header(Lang::Cpp),
        Self::Source(Lang::C),
        Self::Source(Lang::Cpp),
        Self::Other,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Pair(Lang::C) => "C file + header",
            Self::Pair(Lang::Cpp) => "C++ file + header",
            Self::Header(Lang::C) => "C header",
            Self::Header(Lang::Cpp) => "C++ header",
            Self::Source(Lang::C) => "C file",
            Self::Source(Lang::Cpp) => "C++ file",
            Self::Other => "Other file",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Other => "notes.txt",
            _ => "led, or drivers/led",
        }
    }

    /// The files to create for `input` (relative names and contents),
    /// header first. Empty if there's no name. A typed `.c`/`.h`/`.cpp`/…
    /// is dropped for the C types.
    fn files(self, input: &str) -> Vec<(String, String)> {
        let input = input.trim();
        let lang = match self {
            Self::Other => return vec![(input.to_owned(), String::new())],
            Self::Pair(l) | Self::Header(l) | Self::Source(l) => l,
        };
        let base = match input.rsplit_once('.') {
            Some((base, ext)) if C_EXTS.contains(&ext) => base,
            _ => input,
        };
        if base.is_empty() || base.ends_with('/') {
            return Vec::new();
        }
        let (src_ext, hdr_ext) = match lang {
            Lang::C => ("c", "h"),
            Lang::Cpp => ("cpp", "hpp"),
        };
        let (h, c) = (format!("{base}.{hdr_ext}"), format!("{base}.{src_ext}"));
        let h_name = h.rsplit('/').next().unwrap_or(&h).to_owned();
        let header = project::header_text(&h_name);
        match self {
            Self::Pair(_) => vec![(h, header), (c, project::source_text(Some(&h_name)))],
            Self::Header(_) => vec![(h, header)],
            _ => vec![(c, project::source_text(None))],
        }
    }
}

enum Kind {
    NewFile { dir: PathBuf, ty: FileType },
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
                    Kind::NewFile {
                        dir,
                        // The project's own language first.
                        ty: FileType::Pair(if self.cpp_project { Lang::Cpp } else { Lang::C }),
                    },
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
                    self.set_status(format!("{} already exists", rel(&root, &to)));
                } else if let Err(e) = self.move_path(&from, &to) {
                    self.set_status(format!("move failed: {e}"));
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
            project.refresh();
        }
        self.reveal = reveal.map(Path::to_path_buf);
        self.scan_symbols();
    }

    fn create_folder(&mut self, path: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(path)?;
        self.files_changed(Some(path));
        Ok(())
    }

    /// Create `files` (from [`FileType::files`]) in `dir` and open them;
    /// the first one ends up active. Nothing is created if any exists.
    fn create_files(
        &mut self,
        root: &Path,
        dir: &Path,
        files: Vec<(String, String)>,
    ) -> Result<(), String> {
        if files.is_empty() {
            return Err("enter a name".into());
        }
        let paths = files
            .iter()
            .map(|(name, _)| project::target(root, dir, name))
            .collect::<Result<Vec<_>, _>>()?;
        for (path, (_, text)) in paths.iter().zip(&files) {
            project::create_file(path, text).map_err(|e| e.to_string())?;
        }
        self.stage_new(&paths);
        self.files_changed(paths.first().map(PathBuf::as_path));
        let mut first = None;
        for path in paths.iter().rev() {
            first = self.open_file(path);
        }
        // A new header: the cursor goes between its include guard lines.
        if let Some(doc) = first.and_then(|id| self.docs.get_mut(&id))
            && doc.text.starts_with("#ifndef")
            && let Some((at, _)) = doc.text.match_indices('\n').nth(2)
        {
            doc.jump = Some(Jump {
                cursor: char_index(&doc.text, at + 1),
                anchor: None,
                scroll: None,
                focus: true,
            });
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
        let tracked = self.tracked(from);
        project::rename(from, to).map_err(|e| e.to_string())?;
        if tracked {
            self.stage_rename(from, to);
        }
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
            doc.set_path(new, self.cpp_project);
            doc.read_git_base();
            doc.set_diagnostics(Vec::new(), Duration::ZERO);
            doc.built = false;
            if let Some(lang) = doc.lsp_lang()
                && let Some(lsp) = self.lsp.as_mut()
            {
                doc.version += 1;
                doc.lsp_pending = false;
                lsp.did_open(&doc.uri, lang, doc.version, &doc.text);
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
                Kind::NewFile { dir, .. } => ("New File", in_dir(&root, dir), "Create"),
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
            if let Kind::NewFile { ty, .. } = &mut dialog.kind {
                let before = *ty;
                egui::ComboBox::from_id_salt("file-type")
                    .selected_text(ty.label())
                    .show_ui(ui, |ui| {
                        for t in FileType::ALL {
                            ui.selectable_value(ty, t, t.label());
                        }
                    });
                if *ty != before {
                    // Back to the name field, cursor at the end.
                    let end = dialog.input.chars().count();
                    dialog.select = Some((end, end));
                }
            }
            ui.label(prompt);
            if matches!(dialog.kind, Kind::Delete { .. }) {
                ui.weak("This can't be undone.");
            } else {
                let id = egui::Id::unique("file-dialog-name");
                let hint = match dialog.kind {
                    Kind::NewFile { ty, .. } => ty.hint(),
                    _ => "",
                };
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut dialog.input)
                        .id(id)
                        .hint_text(hint)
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
                if let Kind::NewFile { dir, ty } = &dialog.kind
                    && !dialog.input.trim().is_empty()
                {
                    let names: Vec<String> = ty
                        .files(&dialog.input)
                        .iter()
                        .map(|(name, _)| rel(&root, &dir.join(name)))
                        .collect();
                    if !names.is_empty() {
                        ui.weak(format!("Creates {}", names.join(" and ")));
                    }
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
        if cancel || super::ui::esc_closes(&modal) {
            return;
        }
        if !confirm {
            self.file_dialog = Some(dialog);
            return;
        }
        let input = dialog.input.clone();
        let result = match &dialog.kind {
            Kind::NewFile { dir, ty } => self.create_files(&root, dir, ty.files(&input)),
            Kind::NewFolder { dir } => project::target(&root, dir, &input)
                .and_then(|p| self.create_folder(&p).map_err(|e| e.to_string())),
            Kind::Rename { path } if input.trim() == rel(&root, path) => Ok(()),
            Kind::Rename { path } => {
                project::target(&root, &root, &input).and_then(|to| self.move_path(path, &to))
            }
            Kind::Delete { path } => self.delete_path(path).map_err(|e| e.to_string()),
        };
        if let Err(e) = result {
            if matches!(dialog.kind, Kind::Delete { .. }) {
                self.set_status(format!("delete failed: {e}"));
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
    fn file_types_name_their_files() {
        let names = |ty: FileType, input| -> Vec<String> {
            ty.files(input).into_iter().map(|(n, _)| n).collect()
        };
        let (c, cpp) = (Lang::C, Lang::Cpp);
        assert_eq!(names(FileType::Pair(c), "led"), ["led.h", "led.c"]);
        assert_eq!(names(FileType::Pair(c), " led.c "), ["led.h", "led.c"]);
        assert_eq!(
            names(FileType::Header(c), "drivers/led.h"),
            ["drivers/led.h"]
        );
        assert_eq!(names(FileType::Source(c), "led"), ["led.c"]);
        assert_eq!(
            names(FileType::Pair(cpp), "led.cpp"),
            ["led.hpp", "led.cpp"]
        );
        assert_eq!(names(FileType::Header(cpp), "led"), ["led.hpp"]);
        assert_eq!(names(FileType::Source(cpp), "led.h"), ["led.cpp"]);
        assert_eq!(names(FileType::Other, "notes.txt"), ["notes.txt"]);
        assert_eq!(
            names(FileType::Source(c), "v1.2"),
            ["v1.2.c"],
            "not a C extension"
        );
        assert!(names(FileType::Pair(c), ".c").is_empty());
        assert!(names(FileType::Pair(c), "drivers/").is_empty());
        // The include uses the header's own name, not its folder.
        let pair = FileType::Pair(c).files("drivers/led");
        assert!(pair[0].1.starts_with("#ifndef LED_H"));
        assert_eq!(pair[1].1, "#include \"led.h\"\n\n");
        let pair = FileType::Pair(cpp).files("led");
        assert!(pair[0].1.starts_with("#ifndef LED_HPP\n#define LED_HPP\n"));
        assert_eq!(pair[1].1, "#include \"led.hpp\"\n\n");
    }

    #[test]
    fn stem_range_selects_the_name_without_extension() {
        assert_eq!(stem_range("src/led.c"), (4, 7));
        assert_eq!(stem_range("Makefile"), (0, 8));
        assert_eq!(stem_range("src/.clangd"), (4, 11));
        assert_eq!(stem_range("lib"), (0, 3));
    }
}
