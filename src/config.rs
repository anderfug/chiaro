//! User settings, read from `<config dir>/chiaro/config.toml`
//! (`~/.config/chiaro/config.toml` on Linux,
//! `~/Library/Application Support/no.chiaro.chiaro/config.toml` on macOS).
//! The file is the user's: the app only ever changes its `theme` line (from
//! the Settings menu).

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::DeserializeOwned;

/// Spaces per indentation level unless `tab_width` is set in the config file.
pub const DEFAULT_TAB_WIDTH: usize = 2;

/// Dark/light choice (`theme = "system" | "dark" | "light"`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// Follow the OS dark/light setting.
    #[default]
    System,
    Dark,
    Light,
}

impl Theme {
    fn as_str(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
    }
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

#[derive(Debug, Clone, Deserialize)]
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
    pub font_size: f32,
    /// Editor row height as a multiple of `font_size` (like CSS `line-height`).
    pub line_height: f32,
    /// Spaces inserted per indentation level (Tab, Enter after `{`, reindent).
    pub tab_width: usize,
    /// Dark/light; the Settings menu writes it back to the file.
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
    /// The file `save_theme` writes; `None` (the default) never writes, so
    /// tests using `Config::default()` can't touch the user's file.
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

    /// Set the theme and write it to the config file. Only the top-level
    /// `theme = ...` line changes (added first if missing), so comments and
    /// other settings stay as written.
    pub fn save_theme(&mut self, theme: Theme) -> std::io::Result<()> {
        self.theme = theme;
        let Some(path) = &self.file else {
            return Ok(());
        };
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let line = format!("theme = \"{}\"", theme.as_str());
        let mut lines: Vec<&str> = text.lines().collect();
        // Only lines before the first `[table]` are top-level keys.
        let top = lines
            .iter()
            .position(|l| l.trim_start().starts_with('['))
            .unwrap_or(lines.len());
        let is_theme = |l: &&str| {
            l.trim_start()
                .strip_prefix("theme")
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        };
        match lines[..top].iter().position(is_theme) {
            Some(i) => lines[i] = &line,
            None => lines.insert(0, &line),
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, lines.join("\n") + "\n")
    }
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
        assert_eq!(text, "theme = \"dark\"\n# hello\nfont_size = 12.0\n");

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
}
