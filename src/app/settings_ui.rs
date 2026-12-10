//! The Settings window: the global settings (`config.toml`) or the current
//! project's (`<root>/.chiaro_config.toml`, which holds only what differs
//! from global).

use super::*;
use crate::config::{self, PROJECT_FILE};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Global,
    Project,
}

pub(super) struct SettingsDialog {
    scope: Scope,
    form: Form,
    /// Why the last Save failed.
    error: Option<String>,
    /// Keys the project's file sets (as saved), for the note in Global.
    overrides: Vec<String>,
}

/// An editable copy of what the window shows of a `Config` (not the tool
/// paths, `query_driver` or the theme): lists one entry per line.
#[derive(Clone)]
struct Form {
    font_size: f64,
    line_height: f64,
    tab_width: usize,
    hidden: String,
    ignored: String,
    big_file_mb: f64,
    build_dir: String,
    cmake_args: String,
    make_args: String,
    hide_unused_includes: bool,
}

impl Form {
    fn new(c: &Config) -> Self {
        let lines = |v: &[String]| v.join("\n");
        Self {
            font_size: c.font_size,
            line_height: c.line_height,
            tab_width: c.tab_width,
            hidden: lines(&c.hidden),
            ignored: lines(&c.ignored),
            big_file_mb: c.big_file_mb,
            build_dir: c.build_dir.clone(),
            cmake_args: lines(&c.cmake_args),
            make_args: lines(&c.make_args),
            hide_unused_includes: c.hide_unused_includes,
        }
    }

    /// `base` with this form's values.
    fn config(&self, base: &Config) -> Config {
        let lines = |s: &str| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect()
        };
        let mut c = base.clone();
        c.font_size = self.font_size;
        c.line_height = self.line_height;
        c.tab_width = self.tab_width;
        c.hidden = lines(&self.hidden);
        c.ignored = lines(&self.ignored);
        c.big_file_mb = self.big_file_mb;
        c.build_dir = self.build_dir.trim().to_owned();
        c.cmake_args = lines(&self.cmake_args);
        c.make_args = lines(&self.make_args);
        c.hide_unused_includes = self.hide_unused_includes;
        c
    }

    /// Put `from`'s value of `key` back (Reset in the project scope).
    fn reset(&mut self, key: &str, from: &Form) {
        match key {
            "font_size" => self.font_size = from.font_size,
            "line_height" => self.line_height = from.line_height,
            "tab_width" => self.tab_width = from.tab_width,
            "hidden" => self.hidden = from.hidden.clone(),
            "ignored" => self.ignored = from.ignored.clone(),
            "big_file_mb" => self.big_file_mb = from.big_file_mb,
            "build_dir" => self.build_dir = from.build_dir.clone(),
            "cmake_args" => self.cmake_args = from.cmake_args.clone(),
            "make_args" => self.make_args = from.make_args.clone(),
            "hide_unused_includes" => self.hide_unused_includes = from.hide_unused_includes,
            _ => {}
        }
    }
}

/// Text fields and lists.
const FIELD_WIDTH: f32 = 460.0;

/// What a row needs to know besides its widget.
struct Rows<'a> {
    /// Keys that differ from global (project scope): named in blue, with Reset.
    differs: &'a [String],
    resets: Vec<&'static str>,
    /// The name of a setting that differs (git's modified blue).
    changed: egui::Color32,
}

impl Rows<'_> {
    /// One grid row: the label, the widget and, when it differs from global (project
    /// scope), the name in blue and Reset.
    fn row(
        &mut self,
        ui: &mut egui::Ui,
        key: &'static str,
        label: &str,
        widget: impl FnOnce(&mut egui::Ui),
    ) {
        let differs = self.differs.iter().any(|k| k == key);
        if differs {
            ui.colored_label(self.changed, label);
        } else {
            ui.label(label);
        }
        // A grid cell only offers last frame's column width: claim it.
        ui.scope(|ui| {
            ui.set_min_width(FIELD_WIDTH);
            widget(ui);
        });
        if differs {
            if ui
                .small_button("Reset")
                .on_hover_text("Use the global value")
                .clicked()
            {
                self.resets.push(key);
            }
        } else {
            ui.label("");
        }
        ui.end_row();
    }
}

fn group(
    ui: &mut egui::Ui,
    title: &str,
    rows: &mut Rows<'_>,
    add: impl FnOnce(&mut egui::Ui, &mut Rows<'_>),
) {
    ui.add_space(8.0);
    // Bigger, since light mode's strong text is as dark as plain text.
    ui.label(RichText::new(title).size(16.0).strong());
    egui::Grid::new(("settings", title))
        .num_columns(3)
        .min_col_width(130.0)
        .spacing([12.0, 6.0])
        .show(ui, |ui| add(ui, rows));
}

/// A one-entry-per-line list; past 5 lines it scrolls (a TextEdit grows
/// with its text).
fn list<'a>(id: &'a str, text: &'a mut String) -> impl FnOnce(&mut egui::Ui) + 'a {
    move |ui| {
        const ROWS: usize = 5;
        let long = text.lines().count() > ROWS;
        // Its own id: moving into the scroll area mustn't lose the focus.
        let edit = egui::TextEdit::multiline(text)
            .id(egui::Id::unique(("settings-list", id)))
            .font(egui::TextStyle::Monospace)
            .desired_rows(1)
            .desired_width(FIELD_WIDTH);
        if !long {
            ui.add(edit);
            return;
        }
        let height = ui.text_style_height(&egui::TextStyle::Monospace) * ROWS as f32 + 8.0;
        egui::ScrollArea::vertical()
            .id_salt(id)
            .max_height(height)
            .min_scrolled_height(height)
            .show(ui, |ui| ui.add(edit));
    }
}

fn line<'a>(text: &'a mut String, hint: &'a str) -> impl FnOnce(&mut egui::Ui) + 'a {
    move |ui| {
        ui.add(
            egui::TextEdit::singleline(text)
                .hint_text(hint)
                .desired_width(FIELD_WIDTH),
        );
    }
}

impl App {
    pub(super) fn open_settings(&mut self) {
        if self.settings.is_some() {
            return;
        }
        let root = self.root().map(Path::to_path_buf);
        let has_file = root.as_ref().is_some_and(|r| r.join(PROJECT_FILE).exists());
        let scope = if has_file {
            Scope::Project
        } else {
            Scope::Global
        };
        self.settings = Some(SettingsDialog {
            scope,
            form: Form::new(self.scope_config(scope)),
            error: None,
            overrides: root.map_or_else(Vec::new, |r| self.global.with_project(&r).1),
        });
    }

    /// What a scope edits: the global settings, or those in effect for the
    /// project.
    fn scope_config(&self, scope: Scope) -> &Config {
        match scope {
            Scope::Global => &self.global,
            Scope::Project => &self.cfg,
        }
    }

    pub(super) fn settings_modal(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.settings.take() else {
            return;
        };
        let root = self.root().map(Path::to_path_buf);
        let has_file = root.as_ref().is_some_and(|r| r.join(PROJECT_FILE).exists());
        let global_form = Form::new(&self.global);
        let scope = dialog.scope;
        let project = scope == Scope::Project;
        // What the project's file would hold.
        let differs = if project {
            config::differing(&self.global, &dialog.form.config(&self.cfg))
        } else {
            Vec::new()
        };
        let mut rows = Rows {
            differs: &differs,
            resets: Vec::new(),
            changed: self.theme.git_color(crate::git::FileStatus::Modified),
        };
        let (mut save, mut use_global, mut cancel) = (false, false, false);
        let modal = egui::Modal::new(egui::Id::unique("settings")).show(ctx, |ui| {
            ui.set_width(760.0);
            ui.heading("Settings");
            ui.horizontal(|ui| {
                ui.radio_value(&mut dialog.scope, Scope::Global, "Global");
                ui.add_enabled_ui(root.is_some(), |ui| {
                    ui.radio_value(&mut dialog.scope, Scope::Project, "This project");
                });
            });
            if project {
                ui.weak(format!(
                    "Saved in the project's {PROJECT_FILE}: only what differs from the global settings."
                ));
            } else {
                ui.weak("For every project, in config.toml.");
                if !dialog.overrides.is_empty() {
                    ui.weak(format!(
                        "This project sets its own: {}.",
                        dialog.overrides.join(", ")
                    ));
                }
            }
            ui.separator();
            let form = &mut dialog.form;
            egui::ScrollArea::vertical()
                .max_height(460.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    group(ui, "Editor", &mut rows, |ui, rows| {
                        rows.row(ui, "font_size", "Font size", |ui| {
                            ui.add(egui::DragValue::new(&mut form.font_size).range(6.0..=48.0).speed(0.5));
                        });
                        rows.row(ui, "line_height", "Line height", |ui| {
                            ui.add(
                                egui::DragValue::new(&mut form.line_height)
                                    .range(1.0..=3.0)
                                    .speed(0.05)
                                    .fixed_decimals(2),
                            );
                        });
                        rows.row(ui, "tab_width", "Tab width", |ui| {
                            ui.add(egui::DragValue::new(&mut form.tab_width).range(1..=16));
                        });
                    });
                    group(ui, "Files", &mut rows, |ui, rows| {
                        rows.row(ui, "hidden", "Hidden", list("hidden", &mut form.hidden));
                        rows.row(ui, "ignored", "Ignored", list("ignored", &mut form.ignored));
                        rows.row(ui, "big_file_mb", "Big file", |ui| {
                            ui.add(
                                egui::DragValue::new(&mut form.big_file_mb)
                                    .range(0.1..=128.0)
                                    .speed(0.1)
                                    .suffix(" MB"),
                            );
                        });
                    });
                    group(ui, "Build", &mut rows, |ui, rows| {
                        rows.row(ui, "build_dir", "Build folder", line(&mut form.build_dir, "build"));
                        rows.row(ui, "cmake_args", "CMake arguments", list("cmake_args", &mut form.cmake_args));
                        rows.row(ui, "make_args", "make arguments", list("make_args", &mut form.make_args));
                    });
                    group(ui, "clangd", &mut rows, |ui, rows| {
                        rows.row(
                            ui,
                            "hide_unused_includes",
                            "Hide unused includes",
                            |ui| {
                                ui.checkbox(&mut form.hide_unused_includes, "");
                            },
                        );
                    });
                });
            ui.separator();
            if let Some(error) = &dialog.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.horizontal(|ui| {
                save = ui.button("Save").clicked();
                if project {
                    use_global = ui
                        .add_enabled(has_file, egui::Button::new("Use global settings"))
                        .on_hover_text(format!("Remove {PROJECT_FILE}"))
                        .clicked();
                }
                cancel = ui.button("Cancel").clicked();
            });
        });
        for key in rows.resets {
            dialog.form.reset(key, &global_form);
        }
        if dialog.scope != scope {
            dialog.form = Form::new(self.scope_config(dialog.scope));
            dialog.error = None;
        }
        let done = if save {
            Some(self.save_settings(scope, &dialog.form))
        } else if use_global {
            Some(self.use_global_settings())
        } else {
            None
        };
        match done {
            Some(Ok(())) => return,
            Some(Err(e)) => dialog.error = Some(e),
            None if cancel || ui::esc_closes(&modal) => return,
            None => {}
        }
        self.settings = Some(dialog);
    }

    fn save_settings(&mut self, scope: Scope, form: &Form) -> Result<(), String> {
        let old = self.cfg.clone();
        let root = self.root().map(Path::to_path_buf);
        let saved = match (scope, root) {
            (Scope::Project, Some(root)) => {
                self.global.save_project(&form.config(&self.cfg), &root)
            }
            _ => {
                let new = form.config(&self.global);
                self.global.save_global(new)
            }
        };
        saved.map_err(|e| format!("cannot save: {e}"))?;
        self.apply_settings(&old);
        Ok(())
    }

    fn use_global_settings(&mut self) -> Result<(), String> {
        let old = self.cfg.clone();
        let root = self.root().map(Path::to_path_buf).ok_or("no project")?;
        Config::remove_project(&root).map_err(|e| format!("cannot remove {PROJECT_FILE}: {e}"))?;
        self.apply_settings(&old);
        Ok(())
    }

    /// Bring the settings in effect up to date after a save: the editor's
    /// font and tab width apply at once; what the tree, search, the symbol
    /// scan or clangd depend on reopens the project (tabs restored).
    fn apply_settings(&mut self, old: &Config) {
        let root = self.root().map(Path::to_path_buf);
        self.cfg = match &root {
            Some(r) => self.global.with_project(r).0,
            None => self.global.clone(),
        };
        self.theme = editor_theme(&self.cfg, self.theme.dark);
        self.set_status("settings saved");
        const REOPEN: &[&str] = &["hidden", "ignored", "build_dir", "big_file_mb"];
        let changed = config::differing(old, &self.cfg);
        if let Some(root) = root
            && changed.iter().any(|k| REOPEN.contains(&k.as_str()))
        {
            self.log_line("settings changed: reopening the project");
            self.request_open_project(root);
        }
    }
}
