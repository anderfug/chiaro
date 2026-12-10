//! An open file: text, dirty state, LSP sync state and cached highlighting.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::LayoutJob;

use crate::diagnostics::{Diagnostic, LineIndex, Severity, byte_index, char_index};
use crate::editor::view::View;
use crate::highlight::{self, Highlighter, Theme};
use crate::lang::Lang;
use crate::lsp::path_to_uri;

pub type DocId = u64;

pub struct Document {
    pub id: DocId,
    pub path: PathBuf,
    /// Canonical path, used to match server URIs back to this document.
    pub canonical: PathBuf,
    pub uri: String,
    /// C or C++ (highlighting, clangd); `None` for other files.
    pub lang: Option<Lang>,
    pub text: String,
    /// Bumped on every edit (keys caches of the text, like the find bar's).
    pub edits: u64,
    saved_hash: u64,
    /// The file's size and modification time when last read or written:
    /// a different stamp means something else changed it (git, a tool).
    disk: Option<DiskStamp>,
    /// It changed on disk while this buffer had unsaved edits: not saved
    /// until the user picks a version (`App::disk_conflict_modal`).
    pub disk_conflict: bool,
    pub dirty: bool,
    /// LSP document version; bumped on every didChange.
    pub version: i32,
    /// Text changed since the last didChange was sent.
    pub lsp_pending: bool,
    pub last_edit: Instant,
    /// Diagnostics on screen (gutter, squiggles, counts).
    pub diagnostics: Vec<Diagnostic>,
    /// Newest set from clangd; differs from `diagnostics` while new ones are held.
    latest_diagnostics: Vec<Diagnostic>,
    diag_gen: u64,
    layout_cache: Option<(u64, u64, Arc<LayoutJob>)>,
    /// 1-based (line, column) for the status bar.
    pub cursor: Option<(usize, usize)>,
    /// Cursor as a char index (what egui and completion use).
    pub cursor_char: usize,
    /// Reindent requested (shortcut/menu); applied by the editor next frame.
    pub pending_reindent: bool,
    /// Toggle comment requested (Ctrl+/ or menu); applied like `pending_reindent`.
    pub pending_comment: bool,
    /// Open the find bar next frame (`true`: with the replace row).
    pub pending_find: Option<bool>,
    /// Undo/redo steps (not egui's: see `undo.rs`).
    pub undo: crate::undo::UndoHistory,
    /// The find bar, while open.
    pub find: Option<crate::editor::find::FindBar>,
    /// Open completion list (or one waiting for clangd's first reply).
    pub completion: Option<crate::completion::Session>,
    /// Completion request wanted by the editor; sent by `App`.
    pub completion_wanted: Option<crate::completion::Trigger>,
    /// Signature help popup for the call the cursor is in.
    pub signature: Option<crate::signature::Signature>,
    /// Signature help request wanted by the editor; sent by `App`.
    pub signature_wanted: Option<crate::signature::Trigger>,
    /// clangd has published diagnostics since the file was (re)opened, i.e.
    /// it has parsed it with its headers.
    pub built: bool,
    /// Names declared in `text`, keyed by its hash (for completion ranking).
    names_cache: Option<(u64, Arc<HashSet<String>>)>,
    /// Read-only documents (outside the project, or big) are shown in the
    /// viewer, which keeps its state here; `None` for the editor.
    pub view: Option<View>,
    /// Bigger than `big_file_mb`: read-only, plain text, never sent to clangd.
    pub big: bool,
    /// Why the text isn't shown: binary (a NUL in its first 8 KB) or over
    /// `MAX_FILE_SIZE`. Read-only with empty `text`; the viewer shows this
    /// in parentheses instead.
    pub placeholder: Option<String>,
    /// Go to definition at the cursor wanted (Ctrl+B); sent by `App`.
    pub definition_wanted: bool,
    /// A cursor move for the editor to apply on its next frame.
    pub jump: Option<Jump>,
    /// The editor's scroll offset, as of the last frame.
    pub scroll: egui::Vec2,
    /// The file's text in git's HEAD (`None`: untracked or not in a repo).
    pub git_base: Option<String>,
    /// Changes against `git_base`, for the `edits` they were computed at.
    git_hunks: Option<(u64, Vec<crate::git::Hunk>)>,
    /// Revert this change (from the change popup); applied by the editor
    /// next frame, like `pending_reindent`.
    pub pending_revert: Option<crate::git::Hunk>,
    /// Open the change popup of the cursor's line (shortcut or menu); for
    /// the editor's next frame.
    pub pending_change: bool,
}

/// Where the editor should put the cursor (a navigation target).
#[derive(Clone, Copy, Debug)]
pub struct Jump {
    /// Char index.
    pub cursor: usize,
    /// Selection start (char index), if the jump selects `anchor..cursor`.
    pub anchor: Option<usize>,
    /// Scroll offset to restore (Back/Forward); `None` centres the cursor,
    /// or, without `focus`, scrolls just enough to show it.
    pub scroll: Option<egui::Vec2>,
    /// Focus the editor (not for find bar moves: the bar keeps focus).
    pub focus: bool,
}

/// Identity of a diagnostic across edits (its position shifts as you type).
fn diag_key(d: &Diagnostic) -> (Severity, &str, Option<&str>) {
    (d.severity, d.message.as_str(), d.code.as_deref())
}

fn hash_str(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Bigger files aren't opened at all: the viewer needs their size in RAM,
/// reading them freezes the window, and egui's f32 coordinates get coarse
/// past a few million rows.
pub const MAX_FILE_SIZE: u64 = 128 << 20;

/// `size` in bytes, whole KB or MB, or GB with one decimal.
fn size_text(size: u64) -> String {
    match size {
        0..1024 => format!("{size} bytes"),
        1024..0x10_0000 => format!("{} KB", size >> 10),
        0x10_0000..0x4000_0000 => format!("{} MB", size >> 20),
        _ => format!("{:.1} GB", (size >> 20) as f64 / 1024.0),
    }
}

/// A NUL byte in the first 8 KB: what git and grep call binary.
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8192)].contains(&0)
}

/// What [`Document::reload_from_disk`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Reload {
    Unchanged,
    Reloaded,
    /// The file no longer exists (e.g. not on the new branch).
    Gone,
    /// It needs opening afresh: a viewer document, or the file is now
    /// binary or big (the viewer's).
    Reopen,
    /// It changed on disk, but this buffer has unsaved edits
    /// (`disk_conflict` is set).
    Conflict,
}

/// A file's size and modification time.
type DiskStamp = (u64, std::time::SystemTime);

fn disk_stamp(path: &Path) -> Option<DiskStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

impl Document {
    /// Open `path`; `cpp_project` decides the language of `.h` files, and
    /// files over `big_limit` bytes are big.
    pub fn open(
        id: DocId,
        path: &Path,
        cpp_project: bool,
        big_limit: u64,
    ) -> std::io::Result<Self> {
        // A file over the limit isn't read: the viewer needs it in RAM, and
        // reading it would freeze the window.
        let size = std::fs::metadata(path)?.len();
        let (mut bytes, mut placeholder) = if size > MAX_FILE_SIZE {
            let message = format!(
                "file size {} is above limit of {}",
                size_text(size),
                size_text(MAX_FILE_SIZE)
            );
            (Vec::new(), Some(message))
        } else {
            (std::fs::read(path)?, None)
        };
        // A binary file opens with no text: editing it as lossy UTF-8 and
        // autosaving would corrupt it.
        if looks_binary(&bytes) {
            bytes.clear();
            placeholder = Some(format!("binary, {}", size_text(size)));
        }
        let big = bytes.len() as u64 > big_limit;
        // No copy for valid UTF-8 (a 100 MB log would briefly need twice that).
        let text = String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        Ok(Self {
            id,
            path: path.to_path_buf(),
            uri: path_to_uri(&canonical),
            lang: Lang::of(path, cpp_project),
            canonical,
            saved_hash: hash_str(&text),
            disk: disk_stamp(path),
            disk_conflict: false,
            big,
            placeholder,
            text,
            edits: 0,
            dirty: false,
            version: 1,
            lsp_pending: false,
            last_edit: Instant::now(),
            diagnostics: Vec::new(),
            latest_diagnostics: Vec::new(),
            diag_gen: 0,
            layout_cache: None,
            cursor: None,
            cursor_char: 0,
            pending_reindent: false,
            pending_comment: false,
            pending_find: None,
            find: None,
            undo: Default::default(),
            completion: None,
            completion_wanted: None,
            signature: None,
            signature_wanted: None,
            names_cache: None,
            built: false,
            view: None,
            definition_wanted: false,
            jump: None,
            scroll: egui::Vec2::ZERO,
            git_base: None,
            git_hunks: None,
            pending_revert: None,
            pending_change: false,
        })
    }

    /// The file was renamed or moved to `path`.
    pub fn set_path(&mut self, path: PathBuf, cpp_project: bool) {
        self.canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        self.uri = path_to_uri(&self.canonical);
        self.lang = Lang::of(&path, cpp_project);
        self.path = path;
    }

    /// Re-read the file's text in HEAD (editor documents only).
    pub fn read_git_base(&mut self) {
        if self.view.is_none() {
            self.git_base = crate::git::head_text(&self.path);
            self.git_hunks = None;
        }
    }

    /// Changes against HEAD, recomputed after edits.
    pub fn git_hunks(&mut self) -> &[crate::git::Hunk] {
        let Some(base) = &self.git_base else {
            return &[];
        };
        if self
            .git_hunks
            .as_ref()
            .is_none_or(|(at, _)| *at != self.edits)
        {
            self.git_hunks = Some((self.edits, crate::git::hunks(base, &self.text)));
        }
        &self.git_hunks.as_ref().unwrap().1
    }

    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// The language clangd sees this file as; `None`: it never sees it
    /// (not C/C++, or big).
    pub fn lsp_lang(&self) -> Option<Lang> {
        self.lang
            .filter(|_| !self.big && self.placeholder.is_none())
    }

    /// Is this a file clangd should see?
    pub fn is_c_like(&self) -> bool {
        self.lsp_lang().is_some()
    }

    /// Not editable: shown in the viewer, unless it's a big file in the
    /// project (which the viewer edits).
    pub fn read_only(&self) -> bool {
        self.view.as_ref().is_some_and(|v| !v.editable)
    }

    /// Number of lines.
    pub fn line_count(&self) -> usize {
        match &self.view {
            Some(view) => view.line_count(),
            None => self.text.matches('\n').count() + 1,
        }
    }

    /// Char index where 0-based `line` starts (clamped to the last line).
    pub fn line_start_char(&self, line: usize) -> usize {
        let line = line.min(self.line_count() - 1);
        match &self.view {
            Some(view) => view.char_of(&self.text, view.line_start(line)),
            None => {
                let index = LineIndex::new(&self.text);
                char_index(&self.text, index.line_range(&self.text, line).start)
            }
        }
    }

    /// The selection as sorted char indices: the viewer's, else what the
    /// editor's `TextEdit` stored last frame.
    pub fn selection(&self, ctx: &egui::Context) -> (usize, usize) {
        match &self.view {
            Some(view) => {
                let (a, b) = view.sel;
                (self.char_of_byte(a.min(b)), self.char_of_byte(a.max(b)))
            }
            None => crate::editor::find::selection(ctx, crate::editor::edit_id(self.id)),
        }
    }

    /// Char index -> byte offset (fast in the viewer, which indexes lines).
    pub fn byte_of_char(&self, chars: usize) -> usize {
        match &self.view {
            Some(view) => view.byte_of(&self.text, chars),
            None => byte_index(&self.text, chars),
        }
    }

    /// Byte offset -> char index.
    pub fn char_of_byte(&self, byte: usize) -> usize {
        match &self.view {
            Some(view) => view.char_of(&self.text, byte),
            None => char_index(&self.text, byte),
        }
    }

    /// Names declared in the current (possibly unsaved) text.
    pub fn declared_names(&mut self) -> Arc<HashSet<String>> {
        let hash = hash_str(&self.text);
        match &self.names_cache {
            Some((h, names)) if *h == hash => names.clone(),
            _ => {
                let lang = self.lang.unwrap_or(Lang::C);
                let names = Arc::new(crate::symbols::declared_names(&self.text, lang));
                self.names_cache = Some((hash, names.clone()));
                names
            }
        }
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        if self.read_only() {
            return Err(std::io::Error::other("read-only file"));
        }
        std::fs::write(&self.path, self.text.as_bytes())?;
        self.disk = disk_stamp(&self.path);
        self.disk_conflict = false;
        // Big files are always dirty after an edit (hashing them per key is slow).
        self.saved_hash = if self.big { 0 } else { hash_str(&self.text) };
        self.dirty = false;
        Ok(())
    }

    /// Whether the file on disk is no longer what this buffer last read or
    /// wrote. Only the stamp for the viewer's documents (they can be
    /// huge); others compare the text, so a touched but equal file counts
    /// as unchanged.
    pub fn changed_on_disk(&mut self) -> bool {
        let stamp = disk_stamp(&self.path);
        if stamp == self.disk {
            return false;
        }
        if self.view.is_none()
            && let Ok(bytes) = std::fs::read(&self.path)
            && hash_str(&String::from_utf8_lossy(&bytes)) == self.saved_hash
        {
            self.disk = stamp;
            return false;
        }
        true
    }

    /// Drop the unsaved edits: the next `reload_from_disk` takes the disk's
    /// text whatever it is.
    pub fn discard_edits(&mut self) {
        self.dirty = false;
        self.disk_conflict = false;
        self.disk = None;
        self.saved_hash = 0;
    }

    /// Accept the file on disk as it is now (to write this buffer over it).
    pub fn keep_mine(&mut self) {
        self.disk = disk_stamp(&self.path);
        self.disk_conflict = false;
    }

    /// Take the file's text from disk if it changed there (a branch switch,
    /// a pull, `git restore`...). With unsaved edits it's a conflict for the
    /// user to settle; viewer documents, and files that are now binary or
    /// over `big_limit`, need reopening. The undo history starts over: an
    /// undo must not bring the old text back (autosave would write it).
    pub fn reload_from_disk(&mut self, big_limit: u64) -> Reload {
        if !self.changed_on_disk() {
            return Reload::Unchanged;
        }
        if self.dirty {
            self.disk_conflict = true;
            return Reload::Conflict;
        }
        let Some((len, _)) = disk_stamp(&self.path) else {
            return Reload::Gone;
        };
        if self.view.is_some() || len > big_limit {
            return Reload::Reopen;
        }
        let Ok(bytes) = std::fs::read(&self.path) else {
            return Reload::Unchanged;
        };
        if looks_binary(&bytes) {
            return Reload::Reopen;
        }
        self.text = String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        self.saved_hash = hash_str(&self.text);
        self.disk = disk_stamp(&self.path);
        self.mark_edited();
        self.undo = Default::default();
        self.read_git_base();
        Reload::Reloaded
    }

    /// Call after the editor changed `text`.
    pub fn mark_edited(&mut self) {
        self.edits += 1;
        self.dirty = self.big || hash_str(&self.text) != self.saved_hash;
        self.lsp_pending = true;
        self.last_edit = Instant::now();
    }

    /// New diagnostics from clangd. While the user is typing (unsaved edit
    /// less than `hold` ago) only diagnostics already on screen are kept, with
    /// their new positions; fixed ones disappear at once, new ones wait for
    /// [`Self::release_held`]. After opening or saving everything shows at once.
    pub fn set_diagnostics(&mut self, mut diags: Vec<Diagnostic>, hold: Duration) {
        diags.sort_by_key(|d| (d.start.line, d.start.character));
        if self.dirty && self.last_edit.elapsed() < hold {
            let mut shown: Vec<_> = self.diagnostics.iter().map(diag_key).collect();
            self.diagnostics = diags
                .iter()
                .filter(|d| {
                    let key = diag_key(d);
                    shown
                        .iter()
                        .position(|k| *k == key)
                        .map(|i| shown.swap_remove(i))
                        .is_some()
                })
                .cloned()
                .collect();
        } else {
            self.diagnostics = diags.clone();
        }
        self.latest_diagnostics = diags;
        self.diag_gen += 1;
    }

    /// Show held diagnostics once the text has been quiet for `hold`.
    /// Returns how long until that happens, if some are still held.
    pub fn release_held(&mut self, hold: Duration) -> Option<Duration> {
        if self.diagnostics.len() == self.latest_diagnostics.len() {
            return None;
        }
        let elapsed = self.last_edit.elapsed();
        if elapsed >= hold || !self.dirty {
            self.diagnostics = self.latest_diagnostics.clone();
            self.diag_gen += 1;
            None
        } else {
            Some(hold - elapsed)
        }
    }

    pub fn counts(&self) -> (usize, usize) {
        let errors = self
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();
        let warnings = self
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .count();
        (errors, warnings)
    }

    /// Highlighted layout for `text` (which may be newer than `self.text`
    /// while the editor is mid-update). Cached by text hash + diagnostics.
    pub fn layout_job(
        &mut self,
        text: &str,
        hl: &mut Highlighter,
        theme: &Theme,
    ) -> Arc<LayoutJob> {
        // The palette is part of the key so a dark/light switch re-highlights.
        // So is the language (`.h` files switch when the build changes), and
        // the font size and row height (Settings).
        let key = hash_str(text)
            ^ u64::from(theme.dark)
            ^ (u64::from(self.lang == Some(Lang::Cpp)) << 1)
            ^ (u64::from(theme.font.size.to_bits()) << 2)
            ^ (u64::from(theme.line_height.to_bits()) << 32);
        if let Some((k, g, job)) = &self.layout_cache
            && *k == key
            && *g == self.diag_gen
        {
            return job.clone();
        }
        let spans = self.lang.map_or_else(Vec::new, |lang| hl.spans(text, lang));
        let index = LineIndex::new(text);
        let mut tinted: Vec<std::ops::Range<usize>> = self
            .diagnostics
            .iter()
            .filter(|d| d.is_include_error())
            .map(|d| {
                let r = index.line_range(text, d.start.line as usize);
                // Extend over the newline so the tint spans the full row.
                r.start..(r.end + 1).min(text.len())
            })
            .collect();
        tinted.sort_by_key(|r| r.start);
        tinted.dedup();
        let job = Arc::new(highlight::layout_job(text, &spans, &tinted, theme));
        self.layout_cache = Some((key, self.diag_gen, job.clone()));
        job
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_in_mb_then_gb() {
        assert_eq!(size_text(5), "5 bytes");
        assert_eq!(size_text(12 << 10), "12 KB");
        assert_eq!(size_text(300 << 20), "300 MB");
        assert_eq!(size_text((3 << 30) + (512 << 20)), "3.5 GB");
    }
    use crate::diagnostics::LspPos;

    fn diag(line: u32, message: &str) -> Diagnostic {
        let pos = LspPos { line, character: 0 };
        Diagnostic {
            start: pos,
            end: pos,
            severity: Severity::Error,
            message: message.into(),
            code: None,
        }
    }

    fn shown(doc: &Document) -> Vec<(u32, &str)> {
        doc.diagnostics
            .iter()
            .map(|d| (d.start.line, d.message.as_str()))
            .collect()
    }

    #[test]
    fn new_diagnostics_wait_fixed_ones_go_at_once() {
        let dir = crate::testutil::TempDir::new("doc");
        let path = dir.write("a.c", "int x;\n");
        let mut doc = Document::open(1, &path, false, u64::MAX).unwrap();
        let hold = Duration::from_secs(60);

        // Freshly opened (not dirty): shown immediately.
        doc.set_diagnostics(vec![diag(0, "a")], hold);
        assert_eq!(shown(&doc), [(0, "a")]);

        // While typing: the known one stays (at its new line), the new one waits.
        doc.text.insert(0, '\n');
        doc.mark_edited();
        doc.set_diagnostics(vec![diag(1, "a"), diag(2, "b")], hold);
        assert_eq!(shown(&doc), [(1, "a")]);
        assert!(doc.release_held(hold).is_some());

        // Fixing "a" removes it right away; "b" is still held.
        doc.set_diagnostics(vec![diag(2, "b")], hold);
        assert_eq!(shown(&doc), []);

        // After the quiet time "b" appears.
        assert_eq!(doc.release_held(Duration::ZERO), None);
        assert_eq!(shown(&doc), [(2, "b")]);

        // Saving shows everything at once.
        doc.set_diagnostics(vec![diag(2, "b"), diag(3, "c")], hold);
        assert_eq!(shown(&doc), [(2, "b")]);
        doc.save().unwrap();
        assert_eq!(doc.release_held(hold), None);
        assert_eq!(shown(&doc).len(), 2);
    }
}
