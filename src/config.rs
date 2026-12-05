//! User settings, read from `<config dir>/cthrough/config.toml`
//! (`~/.config/cthrough/config.toml` on Linux,
//! `~/Library/Application Support/no.cthrough.cthrough/config.toml` on macOS).
//! The file is the user's: the app only ever changes its `theme` line (from
//! the Settings menu), keeping comments and everything else as written.

use std::path::{Path, PathBuf};

use serde::Deserialize;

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
    /// Spaces inserted per indentation level (Tab, Enter after `{`, reindent).
    pub tab_width: usize,
    /// Dark/light; the Settings menu writes it back to the file.
    pub theme: Theme,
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
            tab_width: DEFAULT_TAB_WIDTH,
            theme: Theme::System,
            file: None,
        }
    }
}

impl Config {
    pub fn path() -> Option<PathBuf> {
        directories::ProjectDirs::from("no", "cthrough", "cthrough")
            .map(|d| d.config_dir().join("config.toml"))
    }

    pub fn load() -> Self {
        match Self::path() {
            Some(path) => Self::load_from(path),
            None => Self::default(),
        }
    }

    /// The config in `path` (defaults if missing or invalid); `save_theme`
    /// writes back to it.
    pub fn load_from(path: PathBuf) -> Self {
        let mut cfg = match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                log::warn!("ignoring invalid {}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        };
        cfg.file = Some(path);
        cfg
    }

    /// Set the theme and write it to the config file, changing only the
    /// `theme` line (comments and other settings stay as they are). A file
    /// that isn't valid TOML is left alone: rewriting it would lose the
    /// user's text.
    pub fn save_theme(&mut self, theme: Theme) -> Result<(), String> {
        self.theme = theme;
        let Some(path) = &self.file else {
            return Ok(());
        };
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let mut doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e| format!("{} is not valid TOML; theme not saved: {e}", path.display()))?;
        match doc.get_mut("theme").and_then(toml_edit::Item::as_value_mut) {
            // Keep a trailing comment on the line.
            Some(value) => {
                let decor = value.decor().clone();
                *value = theme.as_str().into();
                *value.decor_mut() = decor;
            }
            None => doc["theme"] = toml_edit::value(theme.as_str()),
        }
        write_atomic(path, &doc.to_string())
            .map_err(|e| format!("cannot save {}: {e}", path.display()))
    }
}

/// Write `text` to `path` via a temp file and a rename, so a crash can't
/// leave half a file. Creates the directory if needed.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("cthrough-config-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("sub/config.toml")
    }

    fn cleanup(path: &Path) {
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn save_theme_changes_only_the_theme_line() {
        let path = temp_file("edit");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = "# my editor settings\nfont_size = 16.0   # bigger\n\n# colours\ntheme = \"dark\"  # for night work\ntab_width = 4\n";
        std::fs::write(&path, original).unwrap();
        let mut cfg = Config::load_from(path.clone());
        assert_eq!(
            (cfg.theme, cfg.font_size, cfg.tab_width),
            (Theme::Dark, 16.0, 4)
        );
        cfg.save_theme(Theme::Light).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, original.replace("\"dark\"", "\"light\""));
        assert_eq!(Config::load_from(path.clone()).theme, Theme::Light);
        cleanup(&path);
    }

    #[test]
    fn save_theme_adds_the_line_or_creates_the_file() {
        let path = temp_file("add");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "# hello\nfont_size = 12.0\n").unwrap();
        Config::load_from(path.clone())
            .save_theme(Theme::Dark)
            .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "# hello\nfont_size = 12.0\ntheme = \"dark\"\n");
        cleanup(&path);

        let path = temp_file("create");
        Config::load_from(path.clone())
            .save_theme(Theme::Light)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "theme = \"light\"\n"
        );
        cleanup(&path);
    }

    #[test]
    fn invalid_file_is_left_alone_and_default_never_writes() {
        let path = temp_file("invalid");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let broken = "font_size = [oops\n";
        std::fs::write(&path, broken).unwrap();
        let mut cfg = Config::load_from(path.clone());
        assert!(cfg.save_theme(Theme::Dark).is_err());
        assert_eq!(cfg.theme, Theme::Dark, "still applied for this session");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        cleanup(&path);

        let mut cfg = Config::default();
        assert!(cfg.save_theme(Theme::Dark).is_ok());
        assert!(cfg.file.is_none());
    }
}
