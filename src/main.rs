//! cthrough — a small C editor for microcontroller (Raspberry Pi Pico) projects.

mod app;
mod completion;
mod config;
mod diagnostics;
mod document;
mod editor;
mod highlight;
mod history;
mod indent;
mod lang;
mod lsp;
mod makedb;
mod navigation;
mod project;
mod search;
mod signature;
mod symbols;
#[cfg(test)]
mod testutil;
mod toolchain;
mod undo;

use std::path::PathBuf;

fn main() -> eframe::Result {
    // Must run before any thread is spawned (it may set env vars on macOS).
    toolchain::import_login_shell_env();
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,cthrough=info"),
    )
    .init();

    // Usage: cthrough [PROJECT_DIR] [FILES...]  (files relative to the project)
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let root: Option<PathBuf> = args.next();
    let files: Vec<PathBuf> = args.collect();
    let cfg = config::Config::load();
    let history = history::History::load();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("cthrough")
            .with_app_id("cthrough")
            .with_inner_size([1200.0, 800.0])
            .with_min_inner_size([500.0, 300.0]),
        ..Default::default()
    };
    eframe::run_native(
        "cthrough",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, cfg, history, root, files)))),
    )
}
