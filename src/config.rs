//! User settings, read from `<config dir>/cthrough/config.toml`
//! (`~/.config/cthrough/config.toml` on Linux,
//! `~/Library/Application Support/no.cthrough.cthrough/config.toml` on macOS).

use std::path::PathBuf;

use serde::Deserialize;

/// Spaces per indentation level unless `tab_width` is set in the config file.
pub const DEFAULT_TAB_WIDTH: usize = 2;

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
        }
    }
}

impl Config {
    pub fn path() -> Option<PathBuf> {
        directories::ProjectDirs::from("no", "cthrough", "cthrough")
            .map(|d| d.config_dir().join("config.toml"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                log::warn!("ignoring invalid {}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }
}
