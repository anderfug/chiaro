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
        match Self::default_path() {
            Some(path) => Self::load_from(path),
            None => Self::in_memory(),
        }
    }

    /// History stored in `path`; empty if it is missing or invalid.
    pub fn load_from(path: PathBuf) -> Self {
        let mut history = match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                log::warn!("ignoring invalid {}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        };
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
        let result = toml::to_string(self)
            .map_err(std::io::Error::other)
            .and_then(|text| crate::config::write_atomic(path, &text));
        if let Err(e) = result {
            log::warn!("cannot save {}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("cthrough-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("sub/history.toml")
    }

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
        let path = temp_file("roundtrip");
        let mut h = History::load_from(path.clone());
        assert!(h.recent.is_empty());
        h.add_recent(Path::new("/nonexistent/a"));
        h.add_recent(Path::new("/nonexistent/b"));
        h.save();
        let back = History::load_from(path.clone());
        assert_eq!(
            back.recent,
            [Path::new("/nonexistent/b"), Path::new("/nonexistent/a")]
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn last_project_skips_missing_folders() {
        let mut h = History::in_memory();
        let tmp = std::env::temp_dir();
        h.add_recent(&tmp);
        h.add_recent(Path::new("/nonexistent/gone"));
        assert_eq!(h.last_project(), Some(std::fs::canonicalize(&tmp).unwrap()));
        assert_eq!(History::in_memory().last_project(), None);
    }

    #[test]
    fn garbage_file_gives_empty_history_and_in_memory_never_writes() {
        let path = temp_file("garbage");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "recent = 42\n[[[").unwrap();
        assert!(History::load_from(path.clone()).recent.is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());

        let mut h = History::in_memory();
        h.add_recent(Path::new("/nonexistent/x"));
        h.save(); // no path: must not panic or write anywhere
        assert!(h.path.is_none());
    }
}
