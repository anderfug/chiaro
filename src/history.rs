//! Recently opened projects, written by the app to `history.toml` in the
//! data dir (`~/.local/share/cthrough/history.toml` on Linux). The newest
//! one reopens when cthrough starts without a project argument.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Most projects kept in File → Open Recent.
pub const RECENT_MAX: usize = 8;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    /// Project folders, most recent first.
    pub recent: Vec<PathBuf>,
    /// Where `save` writes; `None` never writes (tests).
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl History {
    pub fn default_path() -> Option<PathBuf> {
        directories::ProjectDirs::from("no", "cthrough", "cthrough")
            .map(|d| d.data_dir().join("history.toml"))
    }

    /// The user's history (empty if there is none yet).
    pub fn load() -> Self {
        Self::default_path().map_or_else(Self::in_memory, Self::load_from)
    }

    /// History stored in `path`; empty if it is missing or invalid.
    pub fn load_from(path: PathBuf) -> Self {
        let mut history: Self = crate::config::load_toml(&path);
        history.recent.truncate(RECENT_MAX);
        history.path = Some(path);
        history
    }

    /// History that is never written to disk.
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Put `dir` first in the recent list.
    pub fn add_recent(&mut self, dir: &Path) {
        let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        self.recent.retain(|d| *d != dir);
        self.recent.insert(0, dir);
        self.recent.truncate(RECENT_MAX);
    }

    /// The newest recent project that still exists.
    pub fn last_project(&self) -> Option<PathBuf> {
        self.recent.iter().find(|d| d.is_dir()).cloned()
    }

    /// Write the history. Failures are only logged.
    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = toml::to_string(self).unwrap_or_default();
        if let Err(e) = std::fs::write(path, text) {
            log::warn!("cannot save {}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn recent_list_is_deduplicated_newest_first_and_capped() {
        let mut h = History::in_memory();
        for i in 0..10 {
            h.add_recent(Path::new(&format!("/nonexistent/p{i}")));
        }
        h.add_recent(Path::new("/nonexistent/p5"));
        assert_eq!(h.recent.len(), RECENT_MAX);
        assert_eq!(h.recent[0], Path::new("/nonexistent/p5"));
        assert_eq!(h.recent[1], Path::new("/nonexistent/p9"));
        assert_eq!(h.recent.iter().filter(|p| p.ends_with("p5")).count(), 1);
    }

    #[test]
    fn saves_and_loads_back() {
        let dir = TempDir::new("history-roundtrip");
        let path = dir.join("sub/history.toml");
        let mut h = History::load_from(path.clone());
        assert!(h.recent.is_empty());
        h.add_recent(Path::new("/nonexistent/a"));
        h.add_recent(Path::new("/nonexistent/b"));
        h.save();
        let back = History::load_from(path);
        assert_eq!(
            back.recent,
            [Path::new("/nonexistent/b"), Path::new("/nonexistent/a")]
        );
    }

    #[test]
    fn last_project_skips_missing_folders() {
        let dir = TempDir::new("history-last");
        let mut h = History::in_memory();
        h.add_recent(&dir);
        h.add_recent(Path::new("/nonexistent/gone"));
        assert_eq!(
            h.last_project(),
            Some(std::fs::canonicalize(&*dir).unwrap())
        );
        assert_eq!(History::in_memory().last_project(), None);
    }

    #[test]
    fn garbage_file_gives_empty_history_and_in_memory_never_writes() {
        let dir = TempDir::new("history-garbage");
        let path = dir.write("history.toml", "recent = 42\n[[[");
        assert!(History::load_from(path).recent.is_empty());

        let mut h = History::in_memory();
        h.add_recent(Path::new("/nonexistent/x"));
        h.save(); // no path: must not panic or write anywhere
        assert!(h.path.is_none());
    }
}
