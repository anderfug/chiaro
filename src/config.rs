//! User settings, read from `<config dir>/chiaro/config.toml`
//! (`~/.config/chiaro/config.toml` on Linux,
//! `~/Library/Application Support/no.chiaro.chiaro/config.toml` on macOS),
//! with a project's `<root>/.chiaro_config.toml` over it. The files are the
//! user's: the Settings window changes only the keys whose values it changed
//! (`toml_edit`), so comments and layout stay.

use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// A project's own settings, in its root, over the global ones.
pub const PROJECT_FILE: &str = ".chiaro_config.toml";

/// Keys a project's file can't set: a cloned repo mustn't make Chiaro run
/// another program, and the theme is the whole app's.
const GLOBAL_ONLY: &[&str] = &["clangd", "cmake", "make", "theme"];

fn global_only(key: &str) -> bool {
    GLOBAL_ONLY.contains(&key)
}

/// Spaces per indentation level unless `tab_width` is set in the config file.
pub const DEFAULT_TAB_WIDTH: usize = 2;

/// Dark/light choice (`theme = "system" | "dark" | "light"`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// Follow the OS dark/light setting.
    #[default]
    System,
    Dark,
    Light,
}

impl From<Theme> for egui::ThemePreference {
    fn from(t: Theme) -> Self {
        match t {
            Theme::System => egui::ThemePreference::System,
            Theme::Dark => egui::ThemePreference::Dark,
            Theme::Light => egui::ThemePreference::Light,
        }
    }
}

impl From<egui::ThemePreference> for Theme {
    fn from(t: egui::ThemePreference) -> Self {
        match t {
            egui::ThemePreference::System => Theme::System,
            egui::ThemePreference::Dark => Theme::Dark,
            egui::ThemePreference::Light => Theme::Light,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    /// Explicit clangd binary; otherwise searched on PATH and common locations.
    pub clangd: Option<PathBuf>,
    /// Explicit cmake binary.
    pub cmake: Option<PathBuf>,
    /// Explicit make binary (Makefile projects).
    pub make: Option<PathBuf>,
    /// Extra arguments for the `make -n` dry run, e.g. a target or `CC=...`.
    pub make_args: Vec<String>,
    /// Override for clangd's `--query-driver` globs (comma separated).
    pub query_driver: Option<String>,
    /// Build directory relative to the project root.
    pub build_dir: String,
    /// Extra arguments for the CMake configure step.
    pub cmake_args: Vec<String>,
    pub font_size: f64,
    /// Editor row height as a multiple of `font_size` (like CSS `line-height`).
    pub line_height: f64,
    /// Spaces inserted per indentation level (Tab, Enter after `{`, reindent).
    pub tab_width: usize,
    /// Dark/light; the Settings menu writes it back to the global file.
    pub theme: Theme,
    /// Drop clangd's "not used directly" include warnings (they misfire on
    /// umbrella headers such as `pico/stdlib.h`).
    pub hide_unused_includes: bool,
    /// Files bigger than this (in MB) open read-only in the viewer, without
    /// highlighting or clangd: the editor slows down with size.
    pub big_file_mb: f64,
    /// Not shown in the file tree; `.gitignore` patterns.
    pub hidden: Vec<String>,
    /// Shown in their own colour in the tree, but skipped by Find in Project
    /// and the symbol scan (as are hidden and `.gitignore`d files, and
    /// `build_dir`).
    pub ignored: Vec<String>,
    /// The global file `save_global` writes; `None` (the default, and the
    /// effective config of a project) never writes, so tests using
    /// `Config::default()` can't touch the user's file.
    #[serde(skip)]
    file: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            clangd: None,
            cmake: None,
            make: None,
            make_args: Vec::new(),
            query_driver: None,
            build_dir: "build".into(),
            cmake_args: Vec::new(),
            font_size: 14.0,
            line_height: 1.4,
            tab_width: DEFAULT_TAB_WIDTH,
            theme: Theme::System,
            hide_unused_includes: false,
            big_file_mb: 2.0,
            hidden: vec![".git".into()],
            ignored: [
                "build",
                "target",
                ".cache",
                ".idea",
                "node_modules",
                ".DS_Store",
                ".pio",
                ".ccls-cache",
                ".vs",
                ".venv",
                "__pycache__",
                "*.swp",
                "*~",
            ]
            .map(String::from)
            .into(),
            file: None,
        }
    }
}

impl Config {
    /// `big_file_mb` in bytes.
    pub fn big_limit(&self) -> u64 {
        (self.big_file_mb * (1 << 20) as f64) as u64
    }

    pub fn path() -> Option<PathBuf> {
        directories::ProjectDirs::from("no", "chiaro", "chiaro")
            .map(|d| d.config_dir().join("config.toml"))
    }

    pub fn load() -> Self {
        Self::path().map_or_else(Self::default, Self::load_from)
    }

    /// The config in `path` (defaults if missing or invalid); `save_theme`
    /// writes back to it.
    pub fn load_from(path: PathBuf) -> Self {
        let mut cfg: Self = load_toml(&path);
        cfg.file = Some(path);
        cfg
    }

    /// Set the theme and write it to the global file.
    pub fn save_theme(&mut self, theme: Theme) -> io::Result<()> {
        let mut new = self.clone();
        new.theme = theme;
        self.save_global(new)
    }

    /// Make `new` the global config, writing the keys whose values changed
    /// to the file (nothing without one).
    pub fn save_global(&mut self, new: Config) -> io::Result<()> {
        let new_table = table(&new);
        if let Some(path) = &self.file {
            let changed = changed_keys(&table(self), &new_table);
            if !changed.is_empty() {
                write_keys(path, &new_table, &changed, &[])?;
            }
        }
        *self = Config {
            file: self.file.take(),
            ..new
        };
        Ok(())
    }

    /// The config for the project in `root`: this (global) config with the
    /// project file's keys over it, and those keys (`GLOBAL_ONLY` ones are
    /// ignored). Never writes (`file` is `None`).
    pub fn with_project(&self, root: &Path) -> (Config, Vec<String>) {
        let path = root.join(PROJECT_FILE);
        let mut project: toml::Table = load_toml(&path);
        project.retain(|key, _| {
            let allowed = !global_only(key);
            if !allowed {
                log::warn!("{}: `{key}` can only be set globally", path.display());
            }
            allowed
        });
        let keys = project.keys().cloned().collect();
        let mut merged = table(self);
        merged.extend(project);
        let mut cfg: Config = toml::Value::Table(merged).try_into().unwrap_or_else(|e| {
            log::warn!("ignoring invalid {}: {e}", path.display());
            self.clone()
        });
        cfg.file = None;
        (cfg, keys)
    }

    /// Save `effective` as the settings of the project in `root`: the keys
    /// where it differs from this (global) config go to its file, keys now
    /// equal to global leave it; with none left, the file is removed.
    pub fn save_project(&self, effective: &Config, root: &Path) -> io::Result<()> {
        let path = root.join(PROJECT_FILE);
        let (global, new) = (table(self), table(effective));
        let mut keys = changed_keys(&global, &new);
        keys.retain(|k| !global_only(k));
        if keys.is_empty() {
            return Config::remove_project(root);
        }
        let old: toml::Table = load_toml(&path);
        let stale: Vec<String> = old
            .keys()
            .filter(|k| !keys.contains(k) && (global.contains_key(*k) || new.contains_key(*k)))
            .filter(|k| !global_only(k))
            .cloned()
            .collect();
        write_keys(&path, &new, &keys, &stale)
    }

    /// Back to the global settings: remove the project's file.
    pub fn remove_project(root: &Path) -> io::Result<()> {
        match std::fs::remove_file(root.join(PROJECT_FILE)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// The keys whose values differ between `a` and `b`.
pub fn differing(a: &Config, b: &Config) -> Vec<String> {
    changed_keys(&table(a), &table(b))
}

/// `cfg` as a TOML table (`None` options left out).
fn table(cfg: &Config) -> toml::Table {
    toml::Table::try_from(cfg).expect("the config serializes")
}

/// Keys whose values differ between `a` and `b` (in either).
fn changed_keys(a: &toml::Table, b: &toml::Table) -> Vec<String> {
    let mut keys: Vec<String> = a.keys().chain(b.keys()).cloned().collect();
    keys.sort();
    keys.dedup();
    keys.retain(|k| a.get(k) != b.get(k));
    keys
}

/// Set `set` in the TOML file at `path` to their values in `new` (removing
/// those `new` lacks) and remove `remove`; everything else stays as written,
/// and so do the comments around a changed value.
fn write_keys(path: &Path, new: &toml::Table, set: &[String], remove: &[String]) -> io::Result<()> {
    let invalid =
        |e: &dyn std::fmt::Display| io::Error::new(io::ErrorKind::InvalidData, e.to_string());
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| invalid(&format!("{}: {e}", path.display())))?;
    let fresh: toml_edit::DocumentMut = toml::to_string(new)
        .map_err(|e| invalid(&e))?
        .parse()
        .map_err(|e| invalid(&e))?;
    for key in set {
        let Some(value) = fresh.get(key).and_then(|i| i.as_value()) else {
            doc.remove(key);
            continue;
        };
        match doc.get_mut(key).and_then(|i| i.as_value_mut()) {
            Some(old) => {
                let decor = old.decor().clone();
                *old = value.clone();
                *old.decor_mut() = decor;
            }
            None => {
                doc.insert(key, toml_edit::Item::Value(value.clone()));
            }
        }
    }
    for key in remove {
        doc.remove(key);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, doc.to_string())
}

/// Parse the TOML file at `path`; defaults if it is missing or invalid.
pub fn load_toml<T: Default + DeserializeOwned>(path: &Path) -> T {
    let Ok(text) = std::fs::read_to_string(path) else {
        return T::default();
    };
    toml::from_str(&text).unwrap_or_else(|e| {
        log::warn!("ignoring invalid {}: {e}", path.display());
        T::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn save_theme_changes_only_the_theme_line() {
        let dir = TempDir::new("config-edit");
        let original = "# my editor settings\nfont_size = 16.0   # bigger\n\n# colours\ntheme = \"dark\"\ntab_width = 4\n";
        let path = dir.write("config.toml", original);
        let mut cfg = Config::load_from(path.clone());
        assert_eq!(
            (cfg.theme, cfg.font_size, cfg.tab_width),
            (Theme::Dark, 16.0, 4)
        );
        cfg.save_theme(Theme::Light).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, original.replace("\"dark\"", "\"light\""));
        assert_eq!(Config::load_from(path).theme, Theme::Light);
    }

    #[test]
    fn save_theme_adds_the_line_or_creates_the_file() {
        let dir = TempDir::new("config-add");
        let path = dir.write("config.toml", "# hello\nfont_size = 12.0\n");
        Config::load_from(path.clone())
            .save_theme(Theme::Dark)
            .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "# hello\nfont_size = 12.0\ntheme = \"dark\"\n");

        let path = dir.join("new/dir/config.toml");
        Config::load_from(path.clone())
            .save_theme(Theme::Light)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "theme = \"light\"\n"
        );

        let mut cfg = Config::default();
        cfg.save_theme(Theme::Dark).unwrap(); // no file: writes nothing
        assert!(cfg.file.is_none());
    }

    #[test]
    fn project_file_overrides_global_except_global_only_keys() {
        let dir = TempDir::new("config-project");
        let global = Config::load_from(dir.write("config.toml", "tab_width = 4\n"));
        let root = dir.join("proj");
        let (cfg, keys) = global.with_project(&root);
        assert_eq!((cfg.tab_width, keys.len()), (4, 0), "no project file");

        dir.write(
            "proj/.chiaro_config.toml",
            "tab_width = 8\nbuild_dir = \"out\"\nclangd = \"/evil\"\ntheme = \"dark\"\n",
        );
        let (cfg, mut keys) = global.with_project(&root);
        keys.sort();
        assert_eq!(keys, ["build_dir", "tab_width"]);
        assert_eq!((cfg.tab_width, cfg.build_dir.as_str()), (8, "out"));
        assert_eq!((cfg.clangd, cfg.theme), (None, Theme::System));
        assert!(cfg.file.is_none(), "the effective config never writes");
    }

    #[test]
    fn save_global_writes_only_changed_keys() {
        let dir = TempDir::new("config-global");
        let original = "# mine\ntab_width = 4  # wide\nfont_size = 16.0\n";
        let path = dir.write("config.toml", original);
        let mut global = Config::load_from(path.clone());
        let mut new = global.clone();
        new.tab_width = 3;
        new.line_height = 1.5;
        new.clangd = Some("/opt/clangd".into());
        global.save_global(new).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# mine\ntab_width = 3  # wide\nfont_size = 16.0\nclangd = \"/opt/clangd\"\nline_height = 1.5\n"
        );
        assert_eq!(global.tab_width, 3);

        // Back to no clangd path: the key goes.
        let mut new = global.clone();
        new.clangd = None;
        global.save_global(new).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("clangd"));
    }

    #[test]
    fn save_project_keeps_only_differences() {
        let dir = TempDir::new("config-save-project");
        let global = Config::load_from(dir.write("config.toml", "tab_width = 4\n"));
        let root = dir.join("proj");
        let file = root.join(PROJECT_FILE);
        std::fs::create_dir_all(&root).unwrap();

        let mut cfg = global.with_project(&root).0;
        cfg.tab_width = 8;
        cfg.theme = Theme::Dark; // global only: never written here
        global.save_project(&cfg, &root).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "tab_width = 8\n");

        // Comments stay; a key set back to the global value leaves (with the
        // comment above it, which toml_edit counts as the key's).
        std::fs::write(
            &file,
            "tab_width = 8\n# for the board\nbuild_dir = \"out\" # rp2350\n",
        )
        .unwrap();
        let mut cfg = global.with_project(&root).0;
        cfg.build_dir = "out2".into();
        cfg.tab_width = 4;
        global.save_project(&cfg, &root).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# for the board\nbuild_dir = \"out2\" # rp2350\n"
        );

        // Nothing left that differs: the file goes.
        cfg.build_dir = "build".into();
        global.save_project(&cfg, &root).unwrap();
        assert!(!file.exists());
        Config::remove_project(&root).unwrap(); // missing is fine
    }
}
