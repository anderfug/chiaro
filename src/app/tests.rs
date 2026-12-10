use super::ui::folder_name;
use super::*;
use crate::git;
use crate::testutil::{self, TempDir};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use std::time::Instant;

// ------------------------------------------------------------ helpers

/// A fresh copy of the host-c11 fixture plus extra `files`.
fn project(name: &str, files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::fixture(name, "host-c11");
    for (rel, text) in files {
        dir.write(rel, text);
    }
    dir
}

/// The app on `root` with `files` open in tabs, after a few frames.
fn app(
    cfg: Config,
    history: History,
    root: Option<&Path>,
    files: &[&str],
) -> Harness<'static, App> {
    let root = root.map(Path::to_path_buf);
    let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1200.0, 800.0))
        .build_eframe(move |cc| App::new(cc, cfg, history, root, files));
    harness.run_steps(3);
    harness
}

/// The app on `root` with nothing persisted (the usual case).
fn app_on(root: &Path, files: &[&str]) -> Harness<'static, App> {
    app(Config::default(), History::in_memory(), Some(root), files)
}

/// The app with `src/demo.c` of a new host-c11 copy open and focused,
/// or `None` when there is no clangd (the test then skips).
fn clangd_app(name: &str, files: &[(&str, &str)]) -> Option<(TempDir, Harness<'static, App>)> {
    let dir = project(name, files);
    let mut harness = app_on(&dir, &["src/demo.c"]);
    if harness.state().tc.clangd.is_none() {
        eprintln!("clangd not found; skipping");
        return None;
    }
    focus_editor(&mut harness);
    Some((dir, harness))
}

fn step_until(
    harness: &mut Harness<'_, App>,
    secs: u64,
    mut done: impl FnMut(&Harness<'_, App>) -> bool,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        harness.step();
        if done(harness) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// The only open document.
fn the_doc(app: &App) -> &Document {
    app.docs.values().next().expect("a document is open")
}

fn text(harness: &Harness<'_, App>) -> String {
    the_doc(harness.state()).text.clone()
}

fn focus_editor(harness: &mut Harness<'_, App>) {
    harness.get_by_role(Role::MultilineTextInput).focus();
    harness.run_steps(2);
}

/// Activate the tab of `name` and focus its editor.
fn focus_editor_of(harness: &mut Harness<'_, App>, name: &str) {
    harness.get_by_label(name).click();
    harness.run_steps(2);
    harness.get_by_label(&format!("Editor: {name}")).focus();
    harness.run_steps(2);
}

fn type_text(harness: &mut Harness<'_, App>, text: &str) {
    harness
        .get_by_role(Role::MultilineTextInput)
        .type_text(text);
    harness.run_steps(1);
}

/// Press `key` (no modifiers) and let two frames pass.
fn press(harness: &mut Harness<'_, App>, key: Key) {
    harness.key_press(key);
    harness.run_steps(2);
}

/// Replace the (only) document's text, as an edit.
fn set_text(harness: &mut Harness<'_, App>, text: &str) {
    let doc = harness.state_mut().docs.values_mut().next().unwrap();
    doc.text = text.to_owned();
    doc.mark_edited();
}

/// Select chars `a..b` in the active editor (as a jump would).
fn select(harness: &mut Harness<'_, App>, a: usize, b: usize) {
    let id = harness.state_mut().active_doc().unwrap();
    harness.state_mut().docs.get_mut(&id).unwrap().jump = Some(Jump {
        cursor: b,
        anchor: Some(a),
        scroll: None,
        focus: true,
    });
    harness.run_steps(2);
}

/// Put the active editor's cursor at char index `at`.
fn place_cursor(harness: &mut Harness<'_, App>, at: usize) {
    select(harness, at, at);
}

/// Does the open completion list contain `name`?
fn suggests(app: &App, name: &str) -> bool {
    the_doc(app)
        .completion
        .as_ref()
        .is_some_and(|s| s.items.iter().any(|i| i.insert == name))
}

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap()
}

fn open_recent_menu(harness: &mut Harness<'_, App>) {
    harness.get_by_label("File").click();
    harness.run_steps(2);
    harness.get_by_label("Open Recent").click();
    harness.run_steps(2);
}

// ------------------------------------------------- files, tabs, saving

#[test]
fn open_edit_save_and_diagnose() {
    let dir = project("edit", &[]);
    let mut harness = app_on(&dir, &[]);

    // Open src/main.c through the file tree.
    harness.get_by_label_contains("src").click();
    harness.run_steps(3);
    harness.get_by_label_contains("main.c").click();
    harness.run_steps(3);
    assert_eq!(harness.state().docs.len(), 1, "main.c open in a tab");

    // Typing marks the tab dirty.
    focus_editor(&mut harness);
    type_text(&mut harness, "/* edited */");
    harness.run_steps(2);
    assert!(text(&harness).contains("/* edited */"));
    assert!(the_doc(harness.state()).dirty);
    assert!(harness.query_by_label_contains("main.c •").is_some());

    // Cmd/Ctrl+S saves to disk and clears the marker.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::S);
    harness.run_steps(3);
    let on_disk = std::fs::read_to_string(dir.join("src/main.c")).unwrap();
    assert!(on_disk.contains("/* edited */"));
    assert!(!the_doc(harness.state()).dirty);
    assert!(harness.query_by_label_contains("main.c •").is_none());

    // With clangd: the missing header is diagnosed, and removing it
    // (debounced didChange) clears the include error.
    if harness.state().tc.clangd.is_none() {
        eprintln!("clangd not found; skipping diagnostics part");
        return;
    }
    let has_include_error = |h: &Harness<'_, App>| {
        the_doc(h.state())
            .diagnostics
            .iter()
            .any(|d| d.is_include_error())
    };
    assert!(step_until(&mut harness, 20, has_include_error));
    let fixed = text(&harness).replace("#include \"nope.h\"", "");
    set_text(&mut harness, &fixed);
    assert!(
        step_until(&mut harness, 20, |h| !has_include_error(h)),
        "include error clears after didChange"
    );
}

#[test]
fn edits_are_autosaved() {
    let dir = project("autosave", &[]);
    let mut harness = app_on(&dir, &["src/util.c"]);
    focus_editor(&mut harness);
    type_text(&mut harness, "/* auto */");
    assert!(the_doc(harness.state()).dirty, "not saved at once");
    assert!(
        step_until(&mut harness, 5, |h| !the_doc(h.state()).dirty),
        "saved after AUTOSAVE"
    );
    let on_disk = std::fs::read_to_string(dir.join("src/util.c")).unwrap();
    assert!(on_disk.contains("/* auto */"));
}

#[test]
fn closing_dirty_tab_saves_or_asks_if_that_fails() {
    let dir = project("close", &[]);
    let mut harness = app_on(&dir, &["src/util.c", "CMakeLists.txt"]);

    // Cmd/Ctrl+W on a dirty tab saves it and closes.
    focus_editor_of(&mut harness, "util.c");
    type_text(&mut harness, "/* closed */");
    harness.key_press_modifiers(Modifiers::COMMAND, Key::W);
    harness.run_steps(3);
    assert_eq!(harness.state().docs.len(), 1);
    let on_disk = std::fs::read_to_string(dir.join("src/util.c")).unwrap();
    assert!(on_disk.contains("/* closed */"), "saved on close");

    // If the save fails (the file can't be written) it asks.
    std::fs::rename(dir.join("CMakeLists.txt"), dir.join("moved.txt")).unwrap();
    std::fs::create_dir(dir.join("CMakeLists.txt")).unwrap();
    focus_editor(&mut harness);
    type_text(&mut harness, "y");
    harness.key_press_modifiers(Modifiers::COMMAND, Key::W);
    harness.run_steps(3);
    assert_eq!(harness.state().docs.len(), 1);
    assert!(
        harness
            .query_by_label_contains("Save changes to CMakeLists.txt")
            .is_some()
    );
    harness.get_by_label("Don't save").click();
    harness.run_steps(3);
    assert!(harness.state().docs.is_empty(), "closed after Don't save");
}

#[test]
fn makefile_project_generates_compile_db() {
    let dir = TempDir::fixture("make", "make-c99");
    let mut harness = app_on(&dir, &[]);
    if harness.state().tc.make.is_none() {
        eprintln!("make not found; skipping");
        return;
    }
    assert_eq!(harness.state().build_system(), BuildSystem::Make);

    // The banner offers the Makefile action; it writes the DB in the root.
    harness.get_by_label("Generate from Makefile").click();
    assert!(
        step_until(&mut harness, 20, |h| h.state().job.is_none()
            && h.state().has_compile_db()),
        "compile_commands.json generated"
    );
    assert!(dir.join("compile_commands.json").is_file());
    assert_eq!(harness.state().compile_db_dir(), Some(canonical(&dir)));
    assert!(harness.query_by_label("Generate from Makefile").is_none());

    // With clangd: -Isrc from the Makefile makes "util/strutil.h"
    // resolve, while main.c's deliberately missing header is reported.
    if harness.state().tc.clangd.is_none() {
        return;
    }
    harness.state_mut().open_file(&dir.join("src/core/thing.c"));
    harness.state_mut().open_file(&dir.join("src/main.c"));
    let include_errors = |app: &App, name: &str| -> Option<usize> {
        let doc = app.docs.values().find(|d| d.path.ends_with(name))?;
        Some(
            doc.diagnostics
                .iter()
                .filter(|d| d.is_include_error())
                .count(),
        )
    };
    assert!(
        step_until(&mut harness, 20, |h| include_errors(h.state(), "main.c")
            .is_some_and(|n| n > 0)),
        "main.c include error"
    );
    // Give thing.c a moment too; it must stay free of include errors.
    step_until(&mut harness, 3, |_| false);
    assert_eq!(include_errors(harness.state(), "thing.c"), Some(0));
}

#[test]
fn backspace_goes_to_the_previous_tab_stop() {
    let dir = project("backspace", &[("src/demo.c", "")]);
    let mut harness = app_on(&dir, &["src/demo.c"]);
    focus_editor(&mut harness);

    type_text(&mut harness, "int main(void) {");
    harness.key_press(Key::Enter);
    harness.run_steps(1);
    assert_eq!(text(&harness), "int main(void) {\n  \n}");

    // Off a tab stop: back to the previous one.
    type_text(&mut harness, "   ");
    harness.key_press(Key::Backspace);
    harness.run_steps(1);
    assert_eq!(text(&harness), "int main(void) {\n    \n}");

    // One level per Backspace, then an ordinary one joins the lines.
    for _ in 0..3 {
        harness.key_press(Key::Backspace);
        harness.run_steps(1);
    }
    type_text(&mut harness, "b");
    assert_eq!(text(&harness), "int main(void) {b\n}");
}

#[test]
fn changes_against_head_show_and_revert() {
    let base = "int a;\nint b;\n";
    let dir = project("git-changes", &[("src/demo.c", base)]);
    if !testutil::git(&dir, &["init", "-q"]) {
        return; // no git
    }
    testutil::git(&dir, &["add", "."]);
    testutil::git(&dir, &["commit", "-q", "-m", "init"]);
    let mut harness = app_on(&dir, &["src/demo.c"]);
    focus_editor(&mut harness);

    // A new line 2: an added change, whose popup reverts it.
    place_cursor(&mut harness, 6);
    press(&mut harness, Key::Enter);
    type_text(&mut harness, "int x;");
    assert_eq!(text(&harness), "int a;\nint x;\nint b;\n");
    let doc = harness.state_mut().docs.values_mut().next().unwrap();
    assert_eq!(
        doc.git_hunks(),
        [git::Hunk {
            old: 1..1,
            new: 1..2
        }]
    );
    harness.get_by_label("Change at line 2").click();
    harness.run_steps(2);
    harness.get_by_label("Revert").click();
    harness.run_steps(3);
    assert_eq!(text(&harness), base);
    assert!(harness.query_by_label("Revert").is_none(), "popup closed");
    // One undo step brings the line back.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run_steps(2);
    assert_eq!(text(&harness), "int a;\nint x;\nint b;\n");

    // The keyboard: the shortcut on the added line opens it with Revert
    // focused, so Enter reverts.
    let show_change = |harness: &mut Harness<'_, App>| {
        harness.key_press_modifiers(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::D);
        harness.run_steps(2);
    };
    place_cursor(&mut harness, 9);
    show_change(&mut harness);
    press(&mut harness, Key::Enter);
    harness.run_steps(1);
    assert_eq!(text(&harness), base, "Enter on the focused Revert");

    // A modified line: the popup shows HEAD's text. → Enter is Copy (the
    // popup stays), ← Enter is Revert.
    // A click leaves the editor focused.
    let editor = editor::edit_id(the_doc(harness.state()).id);
    let editor_focused = |harness: &Harness<'_, App>| harness.ctx.memory(|m| m.has_focus(editor));
    set_text(&mut harness, "int A;\nint b;\n");
    harness.run_steps(2);
    place_cursor(&mut harness, 6);
    harness.get_by_label("Change at line 1").click();
    harness.run_steps(2);
    assert!(
        harness.query_by_label("int a;").is_some(),
        "HEAD's line shown"
    );
    assert!(
        editor_focused(&harness),
        "the click keeps the editor focused"
    );
    press(&mut harness, Key::Escape);
    assert!(
        harness.query_by_label("int a;").is_none(),
        "Escape closes it"
    );
    harness.get_by_label("Change at line 1").click();
    harness.run_steps(2);
    type_text(&mut harness, "q");
    harness.run_steps(1);
    assert_eq!(text(&harness), "int A;q\nint b;\n");
    assert!(
        harness.query_by_label("Revert").is_none(),
        "typing closes it"
    );
    set_text(&mut harness, "int A;\nint b;\n");
    harness.run_steps(2);
    place_cursor(&mut harness, 2);
    show_change(&mut harness);
    press(&mut harness, Key::ArrowRight);
    press(&mut harness, Key::Enter);
    assert_eq!(text(&harness), "int A;\nint b;\n", "Copy changes nothing");
    assert!(harness.query_by_label("Revert").is_some(), "still open");
    press(&mut harness, Key::ArrowLeft);
    press(&mut harness, Key::Enter);
    harness.run_steps(1);
    assert_eq!(text(&harness), base, "← then Enter reverts");

    // Escape from a focused button closes it and focuses the editor again,
    // with the selection it had (egui drops it while unfocused).
    set_text(&mut harness, "int A;\nint b;\n");
    harness.run_steps(2);
    select(&mut harness, 5, 1);
    show_change(&mut harness);
    assert!(harness.query_by_label("Revert").is_some());
    assert!(!editor_focused(&harness), "Revert has focus");
    press(&mut harness, Key::ArrowRight);
    press(&mut harness, Key::Escape);
    assert!(harness.query_by_label("Revert").is_none());
    assert!(editor_focused(&harness), "editor focused");
    assert_eq!(selection(&mut harness), (1, 5), "selection back");
    assert_eq!(text(&harness), "int A;\nint b;\n");
    // An unchanged line has nothing to show.
    place_cursor(&mut harness, 9);
    show_change(&mut harness);
    assert!(harness.query_by_label("Revert").is_none());

    // A commit made outside (the terminal) moves HEAD: the watcher re-reads it.
    std::fs::write(dir.join("src/demo.c"), "int A;\nint b;\n").unwrap();
    testutil::git(&dir, &["commit", "-q", "-am", "second"]);
    assert!(step_until(&mut harness, 10, |h| the_doc(h.state())
        .git_base
        .as_deref()
        == Some("int A;\nint b;\n")));
    let doc = harness.state_mut().docs.values_mut().next().unwrap();
    assert!(doc.git_hunks().is_empty());
}

#[test]
fn git_status_follows_saves_and_git() {
    use git::FileStatus::*;
    let dir = project("git-status-app", &[("src/a.c", "int a;\n")]);
    if !testutil::git(&dir, &["init", "-q", "-b", "trunk"]) {
        return; // no git
    }
    testutil::git(&dir, &["add", "."]);
    testutil::git(&dir, &["commit", "-q", "-m", "init"]);
    dir.write("src/a.c", "int b;\n");
    dir.write("src/staged.c", "int s;\n");
    testutil::git(&dir, &["add", "src/staged.c"]);
    dir.write("src/u.c", "int u;\n");
    let mut harness = app_on(&dir, &["src/a.c"]);
    let top = std::fs::canonicalize(&*dir).unwrap();
    let status_of = move |h: &Harness<'_, App>, rel: &str| {
        h.state()
            .project
            .as_ref()
            .unwrap()
            .git
            .files
            .get(&top.join(rel))
            .copied()
    };
    assert_eq!(status_of(&harness, "src/a.c"), Some(Modified));
    assert_eq!(status_of(&harness, "src/staged.c"), Some(Added));
    assert_eq!(status_of(&harness, "src/u.c"), Some(Untracked));
    assert_eq!(status_of(&harness, "src/main.c"), None, "unchanged");
    assert!(
        harness.query_by_label("trunk").is_some(),
        "branch in the status bar"
    );

    // `git add` and a commit in the terminal (the watcher sees `.git`).
    testutil::git(&dir, &["add", "src/u.c"]);
    assert!(step_until(&mut harness, 10, |h| status_of(h, "src/u.c") == Some(Added)));
    testutil::git(&dir, &["commit", "-q", "-am", "second"]);
    assert!(step_until(&mut harness, 10, |h| h
        .state()
        .project
        .as_ref()
        .unwrap()
        .git
        .files
        .is_empty()));
    // A save marks the file changed again (the watcher doesn't report
    // writes; the save itself re-reads the status).
    set_text(&mut harness, "int c;\n");
    harness.key_press_modifiers(Modifiers::COMMAND, Key::S);
    assert!(step_until(&mut harness, 10, |h| status_of(h, "src/a.c")
        == Some(Modified)));
}

/// A repository in `dir` with everything committed on `main`; false
/// without git.
fn git_repo(dir: &Path) -> bool {
    let git = |args: &[&str]| testutil::git(dir, args);
    if !git(&["init", "-q", "-b", "main"]) {
        return false;
    }
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    true
}

#[test]
fn edits_never_overwrite_a_file_changed_on_disk() {
    let dir = project("disk-conflict", &[("src/a.c", "int a;\n")]);
    let mut harness = app_on(&dir, &["src/a.c"]);
    let disk = || std::fs::read_to_string(dir.join("src/a.c")).unwrap();
    // Another program (or git) writes the file while it has unsaved edits:
    // autosave doesn't write over it, a dialog asks.
    set_text(&mut harness, "int mine;\n");
    dir.write("src/a.c", "int theirs;\n");
    assert!(step_until(&mut harness, 10, |h| h
        .query_by_label("Changed on disk")
        .is_some()));
    assert_eq!(disk(), "int theirs;\n");
    harness.get_by_label("Load from disk").click();
    harness.run_steps(2);
    assert_eq!(the_doc(harness.state()).text, "int theirs;\n");
    assert!(!the_doc(harness.state()).dirty);
    assert!(harness.query_by_label("Changed on disk").is_none());
    // Again, keeping the buffer this time.
    set_text(&mut harness, "int mine;\n");
    dir.write("src/a.c", "int theirs again;\n");
    assert!(step_until(&mut harness, 10, |h| h
        .query_by_label("Changed on disk")
        .is_some()));
    harness.get_by_label("Keep my version").click();
    harness.run_steps(2);
    assert_eq!(disk(), "int mine;\n");
    assert!(!the_doc(harness.state()).dirty);
}

#[test]
fn files_wait_for_a_running_git_command() {
    let dir = project("git-wait", &[("src/a.c", "int a;\n")]);
    if !git_repo(&dir) {
        return;
    }
    let mut harness = app_on(&dir, &["src/a.c"]);
    // While a git command runs (a pull, say), a file it deleted for a
    // moment isn't taken for gone.
    let (tx, rx) = std::sync::mpsc::channel();
    harness.state_mut().git_job = Some((git_ui::GitJob::Pull, rx));
    std::fs::remove_file(dir.join("src/a.c")).unwrap();
    testutil::git(&dir, &["update-ref", "refs/heads/activity", "HEAD"]);
    let later = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < later {
        harness.step();
    }
    assert_eq!(harness.state().docs.len(), 1, "the tab stays open");
    // git writes the new version and finishes: the tab shows it.
    dir.write("src/a.c", "int pulled;\n");
    tx.send(Ok(String::new())).unwrap();
    assert!(step_until(&mut harness, 10, |h| the_doc(h.state()).text
        == "int pulled;\n"));
}

#[test]
fn files_turning_binary_or_big_reopen_in_the_viewer() {
    let small = "x".repeat(100);
    let dir = project(
        "git-reopen",
        &[("src/a.c", "int a;\n"), ("big.txt", &"b".repeat(3000))],
    );
    let git = |args: &[&str]| testutil::git(&dir, args);
    if !git_repo(&dir) {
        return;
    }
    git(&["switch", "-q", "-c", "other"]);
    std::fs::write(dir.join("src/a.c"), b"\x7fELF\0\0binary").unwrap();
    dir.write("big.txt", &"c".repeat(3000));
    dir.write("small.txt", &small);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "other"]);
    git(&["switch", "-q", "main"]);
    let mut cfg = Config::default();
    cfg.big_file_mb = 0.001; // about 1 KB
    let mut harness = app(
        cfg,
        History::in_memory(),
        Some(&dir),
        &["src/a.c", "big.txt"],
    );
    let doc = |h: &Harness<'_, App>, name: &str| {
        let docs = &h.state().docs;
        docs.values().find(|d| d.path.ends_with(name)).map(|d| {
            (
                d.view.is_some(),
                d.placeholder.clone(),
                d.text.chars().next(),
            )
        })
    };
    assert_eq!(doc(&harness, "big.txt"), Some((true, None, Some('b'))));
    git(&["switch", "-q", "other"]);
    // a.c is binary now: the viewer's placeholder, not lossy text.
    assert!(step_until(&mut harness, 10, |h| doc(h, "a.c").is_some_and(
        |(view, p, _)| view && p.is_some_and(|p| p.starts_with("binary"))
    )));
    // The big file (in the viewer) shows the new version.
    assert!(step_until(&mut harness, 10, |h| doc(h, "big.txt")
        .is_some_and(|(_, _, c)| c == Some('c'))));
}

#[test]
fn branch_switch_in_the_terminal_reloads_open_files() {
    let dir = project("git-reload", &[("src/a.c", "int main_a;\n")]);
    let git = |args: &[&str]| testutil::git(&dir, args);
    if !git(&["init", "-q", "-b", "main"]) {
        return; // no git
    }
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    git(&["switch", "-q", "-c", "feature"]);
    dir.write("src/a.c", "int feature_a;\n");
    dir.write("src/only.c", "int only;\n");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "feature"]);
    let mut harness = app_on(&dir, &["src/a.c", "src/only.c"]);
    assert_eq!(harness.state().docs.len(), 2);

    // Back to main: a.c shows main's text, unedited; only.c is gone.
    git(&["switch", "-q", "main"]);
    assert!(step_until(&mut harness, 10, |h| h.state().docs.len() == 1));
    let doc = the_doc(harness.state());
    assert_eq!(doc.text, "int main_a;\n");
    assert!(!doc.dirty);
    // An undo doesn't bring the other branch's text back.
    focus_editor(&mut harness);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run_steps(2);
    assert_eq!(text(&harness), "int main_a;\n");
    assert_eq!(
        std::fs::read_to_string(dir.join("src/a.c")).unwrap(),
        "int main_a;\n"
    );
}

#[test]
fn commit_dialog_rolls_back_a_file() {
    let dir = project("git-rollback-app", &[("src/a.c", "int a;\n")]);
    let git = |args: &[&str]| testutil::git(&dir, args);
    if !git(&["init", "-q", "-b", "main"]) {
        return; // no git
    }
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    let mut harness = app_on(&dir, &["src/a.c"]);
    // An edit not saved yet: Rollback saves it first, then undoes it.
    set_text(&mut harness, "int edited;\n");
    harness.run_steps(1);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::K);
    harness.run_steps(2);
    assert!(step_until(&mut harness, 10, |h| h
        .query_by_label_contains("src/a.c")
        .is_some()));
    harness.run_steps(2); // the dialog settles (centred, it grows)
    harness.get_by_label("modified").click_secondary();
    harness.run_steps(2);
    harness.get_by_label("Rollback…").click();
    harness.run_steps(2);
    assert!(
        harness
            .query_by_label_contains("its changes are lost")
            .is_some()
    );
    harness.get_by_label("Rollback").click();
    harness.run_steps(2);
    assert!(step_until(&mut harness, 10, |h| the_doc(h.state()).text == "int a;\n"));
    assert!(!the_doc(harness.state()).dirty);
    assert_eq!(
        std::fs::read_to_string(dir.join("src/a.c")).unwrap(),
        "int a;\n"
    );
    assert!(harness.query_by_label("No changes.").is_some());
}

#[test]
fn commit_takes_latest_edits_with_a_staged_deletion() {
    let dir = project(
        "git-commit-latest",
        &[("src/a.c", "int a;\n"), ("src/b.c", "int b;\n")],
    );
    let git = |args: &[&str]| testutil::git(&dir, args);
    if !git_repo(&dir) {
        return;
    }
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@t"]);
    git(&["rm", "-q", "src/b.c"]);
    dir.write("src/a.c", "int staged;\n");
    git(&["add", "src/a.c"]);
    dir.write("src/a.c", "int latest;\n"); // edited after staging
    let mut harness = app_on(&dir, &[]);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::K);
    harness.run_steps(2);
    harness.get_by_role(Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(Role::MultilineTextInput)
        .type_text("both");
    harness.run_steps(1);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    assert!(step_until(&mut harness, 10, |h| h
        .state()
        .git_job
        .is_none()
        && h.state().commit.is_none()));
    let committed = git::run(&dir, &["show", "HEAD:src/a.c"], None).unwrap();
    assert_eq!(committed, "int latest;");
    assert!(git::run(&dir, &["show", "HEAD:src/b.c"], None).is_err());
}

#[test]
fn commit_dialog_leaves_out_unstaged_ignored_files() {
    let dir = project("git-commit-ignored", &[("src/a.c", "int a;\n")]);
    if !git_repo(&dir) {
        return;
    }
    // `build` is in the default `ignored` but not in a `.gitignore`.
    dir.write("build/out.o", "x");
    dir.write("build/keep.o", "x");
    testutil::git(&dir, &["add", "build/keep.o"]);
    dir.write("src/new.c", "int n;\n");
    let mut harness = app_on(&dir, &[]);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::K);
    assert!(step_until(&mut harness, 10, |h| h
        .query_by_label_contains("src/new.c")
        .is_some()));
    assert!(harness.query_by_label_contains("build/keep.o").is_some());
    assert!(harness.query_by_label_contains("build/out.o").is_none());
    // All files doesn't stage it either.
    harness.get_by_label("All files").click();
    harness.run_steps(2);
    let changes = &harness.state().project.as_ref().unwrap().git.changes;
    let out = changes.iter().find(|c| c.path.ends_with("build/out.o"));
    assert!(!out.unwrap().staged());
}

#[test]
fn commit_dialog_waits_for_a_running_git_command() {
    let dir = project("git-commit-busy", &[("src/a.c", "int a;\n")]);
    if !git_repo(&dir) {
        return;
    }
    dir.write("src/a.c", "int edited;\n");
    let mut harness = app_on(&dir, &[]);
    let (_tx, rx) = std::sync::mpsc::channel();
    harness.state_mut().git_job = Some((git_ui::GitJob::Pull, rx));
    harness.key_press_modifiers(Modifiers::COMMAND, Key::K);
    harness.run_steps(4);
    harness.get_by_label_contains("src/a.c").click();
    harness.run_steps(2);
    let changes = &harness.state().project.as_ref().unwrap().git.changes;
    assert!(!changes[0].staged(), "no staging while git runs");
}

#[test]
fn status_message_expires() {
    let dir = project("status-expires", &[("src/a.c", "int a;\n")]);
    let mut harness = app_on(&dir, &[]);
    harness.state_mut().set_status("hello");
    harness.run_steps(1);
    assert!(harness.query_by_label("hello").is_some());
    // Set again near the end of its time: it stays another full timeout.
    harness.state_mut().status_since -= STATUS_TIMEOUT - Duration::from_millis(500);
    harness.state_mut().set_status("hello");
    std::thread::sleep(Duration::from_millis(600));
    harness.run_steps(1);
    assert!(harness.query_by_label("hello").is_some(), "timer restarted");
    harness.state_mut().status_since -= STATUS_TIMEOUT;
    harness.run_steps(2);
    assert!(harness.query_by_label("hello").is_none());
    assert!(harness.state().status.is_empty());
}

/// The project's current branch, as `git status` last said.
fn branch(app: &App) -> Option<String> {
    app.project.as_ref().and_then(|p| p.git.branch.clone())
}

#[test]
fn branch_menu_creates_and_switches_branches() {
    let dir = project("git-branches", &[("src/a.c", "int main_a;\n")]);
    let git = |args: &[&str]| testutil::git(&dir, args);
    if !git(&["init", "-q", "-b", "main"]) {
        return; // no git
    }
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    let mut harness = app_on(&dir, &["src/a.c"]);

    // New Branch from the status bar's branch menu: an invalid name is
    // refused in the dialog, then "feature" is made and checked out.
    harness.get_by_label("main").click();
    harness.run_steps(2);
    harness.get_by_label("New Branch…").click();
    harness.run_steps(2);
    type_in_field(&mut harness, 0, "bad..name");
    press(&mut harness, Key::Enter);
    assert!(harness.query_by_label_contains("not a valid").is_some());
    harness.get_by_role(Role::TextInput).focus();
    harness.run_steps(1);
    for _ in 0.."bad..name".len() {
        harness.key_press(Key::Backspace);
    }
    type_in_field(&mut harness, 0, "feature");
    press(&mut harness, Key::Enter);
    assert!(step_until(&mut harness, 10, |h| branch(h.state())
        .as_deref()
        == Some("feature")));
    assert!(
        harness.query_by_label("feature").is_some(),
        "shown in the status bar"
    );

    // A commit on feature (an edit in the app, committed in the terminal).
    set_text(&mut harness, "int feature_a;\n");
    harness.key_press_modifiers(Modifiers::COMMAND, Key::S);
    harness.run_steps(2);
    git(&["commit", "-q", "-am", "feature"]);

    // Back to main from the menu: the open file shows main's text again.
    branch_action(&mut harness, "feature", "main", "Checkout");
    assert!(step_until(&mut harness, 10, |h| branch(h.state())
        .as_deref()
        == Some("main")));
    assert!(step_until(&mut harness, 10, |h| the_doc(h.state()).text
        == "int main_a;\n"));
    assert!(!the_doc(harness.state()).dirty);
}

#[test]
fn commit_dialog_stages_and_commits() {
    let dir = project("git-commit", &[("src/a.c", "int a;\n")]);
    let git = |args: &[&str]| testutil::git(&dir, args);
    if !git(&["init", "-q", "-b", "main"]) {
        return; // no git
    }
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@t"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    dir.write("src/a.c", "int b;\n");
    dir.write("src/n.c", "int n;\n");
    git(&["add", "src/n.c"]);
    dir.write("src/u.c", "int u;\n");
    let mut harness = app_on(&dir, &[]);
    let staged = |h: &Harness<'_, App>, rel: &str| {
        let git = &h.state().project.as_ref().unwrap().git;
        git.changes
            .iter()
            .any(|c| c.path.ends_with(rel) && c.staged())
    };
    let last_subject = || {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&*dir)
            .args(["log", "-1", "--format=%s"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };

    // Ctrl+K: every change listed, the staged new file checked.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::K);
    harness.run_steps(2);
    assert!(harness.state().commit.is_some());
    for name in ["src/a.c", "src/n.c", "src/u.c"] {
        assert!(harness.query_by_label(name).is_some(), "{name} listed");
    }
    assert!(staged(&harness, "src/n.c") && !staged(&harness, "src/a.c"));
    // Checking the modified file stages it.
    harness.get_by_label("src/a.c").click();
    harness.run_steps(2);
    assert!(staged(&harness, "src/a.c"));
    assert!(!staged(&harness, "src/u.c"));

    // A hook that says no: its words in the dialog, which stays open.
    let hook = dir.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\necho 'hook says no' >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    harness.get_by_role(Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(Role::MultilineTextInput)
        .type_text("Change a, add n");
    harness.run_steps(1);
    harness.get_by_label("Commit").click();
    // (In the dialog and the status bar.)
    assert!(step_until(&mut harness, 10, |h| h
        .query_all_by_label_contains("hook says no")
        .count()
        == 2));
    assert!(harness.state().commit.is_some());
    assert_eq!(last_subject(), "init");

    // Without it, Ctrl+Enter commits: the dialog closes, the message is
    // cleared, the untracked file stays out.
    // (Also: a checked file goes in as it is now, edits since included.)
    std::fs::remove_file(&hook).unwrap();
    dir.write("src/a.c", "int c;\n");
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    assert!(step_until(&mut harness, 10, |h| h.state().commit.is_none()));
    assert_eq!(last_subject(), "Change a, add n");
    let committed = std::process::Command::new("git")
        .arg("-C")
        .arg(&*dir)
        .args(["show", "HEAD:src/a.c"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&committed.stdout), "int c;\n");
    assert!(harness.state().commit_message.is_empty());
    let changes = &harness.state().project.as_ref().unwrap().git.changes;
    assert_eq!(changes.len(), 1);
    assert!(changes[0].path.ends_with("src/u.c"));

    // Git > Git Log: the bottom panel lists the commits, newest first; a
    // commit made in the terminal shows up too (the watcher).
    harness.get_by_label("Git").click();
    harness.run_steps(2);
    harness.get_by_label("Git Log").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Change a, add n").is_some());
    assert!(harness.query_by_label("init").is_some());
    git(&["add", "src/u.c"]);
    git(&["commit", "-q", "-m", "Add u"]);
    assert!(step_until(&mut harness, 10, |h| h
        .query_by_label("Add u")
        .is_some()));
    let log = &harness.state().project.as_ref().unwrap().git_log;
    assert_eq!(log[0].subject, "Add u");
    assert_eq!(log.len(), 3);
}

/// In the status bar's branch menu (on `current`), pick `action` in
/// `branch`'s submenu.
fn branch_action(harness: &mut Harness<'_, App>, current: &str, branch: &str, action: &str) {
    harness.get_by_label(current).click();
    harness.run_steps(2);
    // The current branch is in the menu too: its item comes after the button.
    harness.get_all_by_label(branch).last().unwrap().hover();
    harness.run_steps(3);
    harness.get_by_label(action).click();
    harness.run_steps(2);
}

/// The repository's local branches.
fn local_branches(dir: &Path) -> Vec<String> {
    crate::git::branches(dir)
}

#[test]
fn branch_submenus_merge_rename_and_delete() {
    let dir = project("git-branch-actions", &[("src/a.c", "int a;\n")]);
    let git = |args: &[&str]| testutil::git(&dir, args);
    if !git(&["init", "-q", "-b", "main"]) {
        return; // no git
    }
    let commit = |file: &str, text: &str| {
        dir.write(file, text);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", text]);
    };
    commit("src/a.c", "int a;\n");
    git(&["branch", "dev"]);
    git(&["switch", "-q", "-c", "feature"]);
    commit("src/a.c", "int a_feature;\n");
    commit("src/feat.c", "int feat;\n");
    git(&["switch", "-q", "-c", "clash", "main"]);
    commit("src/a.c", "int a_clash;\n");
    git(&["switch", "-q", "-c", "unmerged", "main"]);
    commit("src/u.c", "int u;\n");
    git(&["switch", "-q", "main"]);
    let mut harness = app_on(&dir, &["src/a.c"]);
    let job_done = |h: &Harness<'_, App>| h.state().git_job.is_none();

    // Merge feature into main: the open file follows.
    branch_action(&mut harness, "main", "feature", "Merge into main");
    assert!(step_until(&mut harness, 10, job_done));
    assert_eq!(harness.state().status, "merged feature");
    assert!(dir.join("src/feat.c").exists());
    assert!(step_until(&mut harness, 10, |h| the_doc(h.state()).text
        == "int a_feature;\n"));

    // A merge with conflicts is aborted: nothing changes.
    branch_action(&mut harness, "main", "clash", "Merge into main");
    assert!(step_until(&mut harness, 10, job_done));
    let status = harness.state().status.clone();
    assert!(status.starts_with("conflicts merging clash"), "{status}");
    let merge_head = ["rev-parse", "-q", "--verify", "MERGE_HEAD"];
    assert!(
        crate::git::run(&dir, &merge_head, None).is_err(),
        "no merge going on"
    );
    let porcelain = crate::git::run(&dir, &["status", "--porcelain"], None).unwrap();
    assert_eq!(porcelain, "", "clean working tree");
    assert_eq!(the_doc(harness.state()).text, "int a_feature;\n");
    assert_eq!(
        std::fs::read_to_string(dir.join("src/a.c")).unwrap(),
        "int a_feature;\n"
    );

    // Rename dev: an invalid name is refused, then dev2.
    branch_action(&mut harness, "main", "dev", "Rename…");
    type_in_field(&mut harness, 0, "..");
    press(&mut harness, Key::Enter);
    assert!(harness.query_by_label_contains("not a valid").is_some());
    harness.get_by_role(Role::TextInput).focus();
    harness.run_steps(1);
    harness.key_press(Key::Backspace);
    harness.key_press(Key::Backspace);
    type_in_field(&mut harness, 0, "2");
    press(&mut harness, Key::Enter);
    let branches = local_branches(&dir);
    assert!(branches.contains(&"dev2".into()) && !branches.contains(&"dev".into()));
    // The current branch too.
    branch_action(&mut harness, "main", "main", "Rename…");
    harness.get_by_role(Role::TextInput).focus();
    harness.run_steps(1);
    for _ in 0.."main".len() {
        harness.key_press(Key::Backspace);
    }
    type_in_field(&mut harness, 0, "trunk");
    press(&mut harness, Key::Enter);
    assert_eq!(branch(harness.state()).as_deref(), Some("trunk"));

    // Delete a merged branch: a plain question.
    branch_action(&mut harness, "trunk", "dev2", "Delete…");
    assert!(harness.query_by_label("Delete branch dev2?").is_some());
    harness.get_by_label("Delete").click();
    harness.run_steps(2);
    assert!(!local_branches(&dir).contains(&"dev2".into()));
    // An unmerged one: a warning first.
    branch_action(&mut harness, "trunk", "unmerged", "Delete…");
    assert!(harness.query_by_label_contains("has commits").is_some());
    harness.get_by_label("Delete Anyway").click();
    harness.run_steps(2);
    assert!(!local_branches(&dir).contains(&"unmerged".into()));
    assert_eq!(harness.state().status, "deleted branch unmerged");
}

/// Pick `item` in the Git menu.
fn git_menu(harness: &mut Harness<'_, App>, item: &str) {
    harness.get_by_label("Git").click();
    harness.run_steps(2);
    harness.get_by_label(item).click();
    harness.run_steps(2);
}

#[test]
fn push_fetch_and_pull_with_a_remote() {
    let dir = project("git-remote-app", &[("src/a.c", "int one;\n")]);
    let git = |args: &[&str]| testutil::git(&dir, args);
    // The remote is a bare repository next to the project.
    let remote = TempDir::new("git-remote-app-origin");
    if !testutil::git(&remote, &["init", "-q", "--bare", "-b", "main"]) {
        return; // no git
    }
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@t"]);
    git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    // A slow remote, so the running push can be seen.
    let hook = remote.join("hooks/pre-receive");
    std::fs::write(&hook, "#!/bin/sh\nsleep 1\n").unwrap();
    let mut perms = std::fs::metadata(&hook).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&hook, perms).unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "one"]);
    let mut harness = app_on(&dir, &["src/a.c"]);
    let git_status = |h: &Harness<'_, App>| {
        let g = &h.state().project.as_ref().unwrap().git;
        (g.upstream.clone(), g.ahead, g.behind)
    };
    let job_done = |h: &Harness<'_, App>| h.state().git_job.is_none();

    // The first push creates main on the remote and tracks it; while it
    // runs, the status bar says so.
    git_menu(&mut harness, "Push");
    assert!(harness.query_by_label("pushing…").is_some());
    assert!(step_until(&mut harness, 10, job_done));
    std::fs::remove_file(&hook).unwrap();
    assert_eq!(git_status(&harness), (Some("origin/main".into()), 0, 0));
    assert!(testutil::git(
        &remote,
        &["rev-parse", "-q", "--verify", "main"]
    ));
    assert_eq!(harness.state().status, "pushed");

    // A commit (in the terminal): one to push, shown after the branch.
    dir.write("src/b.c", "int b;\n");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "b"]);
    assert!(step_until(&mut harness, 10, |h| h
        .query_by_label("↑1")
        .is_some()));
    git_menu(&mut harness, "Push");
    assert!(step_until(&mut harness, 10, job_done));
    assert!(harness.query_by_label("↑1").is_none());

    // Someone else pushes a change to the open file: Fetch shows it, Pull
    // brings it into the tab.
    let other = TempDir::new("git-remote-app-other");
    let to = other.join("b");
    testutil::git(
        &other,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            to.to_str().unwrap(),
        ],
    );
    std::fs::write(to.join("src/a.c"), "int two;\n").unwrap();
    testutil::git(&to, &["commit", "-q", "-am", "two"]);
    testutil::git(&to, &["push", "-q"]);
    git_menu(&mut harness, "Fetch");
    assert!(step_until(&mut harness, 10, |h| h
        .query_by_label("↓1")
        .is_some()));
    git_menu(&mut harness, "Pull");
    assert!(step_until(&mut harness, 10, job_done));
    assert_eq!(git_status(&harness), (Some("origin/main".into()), 0, 0));
    assert!(step_until(&mut harness, 10, |h| the_doc(h.state()).text
        == "int two;\n"));
    assert!(!the_doc(harness.state()).dirty);

    // Diverged: --ff-only refuses and says so; nothing changes.
    std::fs::write(to.join("src/a.c"), "int three;\n").unwrap();
    testutil::git(&to, &["commit", "-q", "-am", "three"]);
    testutil::git(&to, &["push", "-q"]);
    dir.write("src/c.c", "int c;\n");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "c"]);
    git_menu(&mut harness, "Fetch");
    assert!(step_until(&mut harness, 10, |h| h
        .query_by_label("↑1 ↓1")
        .is_some()));
    git_menu(&mut harness, "Pull");
    assert!(step_until(&mut harness, 10, job_done));
    let status = harness.state().status.clone();
    assert!(status.contains("fast-forward"), "{status}");
    assert_eq!(the_doc(harness.state()).text, "int two;\n");
    // Merging origin/main instead: a pull that merges.
    branch_action(&mut harness, "main", "origin/main", "Merge into main");
    assert!(step_until(&mut harness, 10, job_done));
    assert_eq!(harness.state().status, "merged origin/main");
    assert!(step_until(&mut harness, 10, |h| the_doc(h.state()).text
        == "int three;\n"));
    assert_eq!(git_status(&harness), (Some("origin/main".into()), 2, 0));

    // A branch someone else pushed: listed after a fetch, checked out as a
    // local branch tracking it.
    testutil::git(&to, &["switch", "-q", "-c", "theirs"]);
    testutil::git(&to, &["push", "-q", "-u", "origin", "theirs"]);
    git_menu(&mut harness, "Fetch");
    assert!(step_until(&mut harness, 10, job_done));
    branch_action(&mut harness, "main", "origin/theirs", "Checkout");
    assert!(step_until(&mut harness, 10, job_done));
    assert_eq!(branch(harness.state()).as_deref(), Some("theirs"));
    assert_eq!(git_status(&harness).0.as_deref(), Some("origin/theirs"));
}

#[test]
fn smart_indent_and_reindent() {
    let dir = project("indent", &[("src/demo.c", "")]);
    let mut harness = app_on(&dir, &["src/demo.c"]);
    focus_editor(&mut harness);

    type_text(&mut harness, "int main(void) {");
    harness.key_press(Key::Enter);
    harness.run_steps(1);
    assert_eq!(
        text(&harness),
        "int main(void) {\n  \n}",
        "Enter after {{ indents and adds the closing brace"
    );

    type_text(&mut harness, "return 0;");
    harness.key_press(Key::Enter);
    harness.run_steps(1);
    type_text(&mut harness, "}");
    assert_eq!(
        text(&harness),
        "int main(void) {\n  return 0;\n}",
        "typing }} steps over the auto-inserted one"
    );

    harness.key_press(Key::Enter);
    harness.run_steps(1);
    harness.key_press(Key::Tab);
    harness.run_steps(1);
    assert!(text(&harness).ends_with("}\n  "), "Tab inserts 2 spaces");
    assert!(the_doc(harness.state()).dirty);

    // Ctrl+L reindents the whole file; with Shift too (egui ignores an
    // extra Shift).
    let messy = "void f(void) {\nif (x) {\n y();\n      }\n}\n";
    let want = "void f(void) {\n  if (x) {\n    y();\n  }\n}\n";
    for shortcut in [
        Modifiers::COMMAND,
        Modifiers::COMMAND.plus(Modifiers::SHIFT),
    ] {
        set_text(&mut harness, messy);
        harness.run_steps(1);
        harness.key_press_modifiers(shortcut, Key::L);
        harness.run_steps(2);
        assert_eq!(text(&harness), want, "reindent with {shortcut:?}");
    }
    // Ctrl+/ comments the line and uncomments it again; extra Shift is
    // allowed (`/` is Shift+7 on Nordic layouts).
    set_text(&mut harness, "  x();");
    harness.run_steps(1);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Slash);
    harness.run_steps(2);
    assert_eq!(text(&harness), "  // x();");
    harness.key_press_modifiers(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Slash);
    harness.run_steps(2);
    assert_eq!(text(&harness), "  x();");
}

// ------------------------------------------- menus, config, history

#[test]
fn open_tabs_and_positions_come_back() {
    let files = TempDir::new("session-files");
    let hist = files.join("history.toml");
    let (dir, other) = (project("session", &[]), project("session-other", &[]));
    let start = |root: Option<&Path>, files: &[&str]| {
        app(
            Config::default(),
            History::load_from(hist.clone()),
            root,
            files,
        )
    };

    // Two tabs; main.c active with the cursor three lines down.
    let mut harness = start(Some(&dir), &["src/util.c", "src/main.c"]);
    focus_editor_of(&mut harness, "main.c");
    for _ in 0..3 {
        harness.key_press(Key::ArrowDown);
    }
    harness.run_steps(2);
    let (name, cursor) = active(&mut harness);
    assert_eq!(name, "main.c");
    assert!(cursor > 0);
    eframe::App::on_exit(harness.state_mut()); // quitting saves the session
    drop(harness);

    // Started without a project: the last one, with its tabs as left.
    let mut harness = start(None, &[]);
    harness.run_steps(3);
    let tabs: Vec<String> = harness
        .state()
        .dock
        .iter_all_tabs()
        .map(|(_, id)| harness.state().docs[id].file_name())
        .collect();
    assert_eq!(tabs, ["util.c", "main.c"]);
    assert_eq!(active(&mut harness), ("main.c".to_owned(), cursor));

    // Switching projects saves too; coming back restores.
    harness.state_mut().open_project(other.to_path_buf(), true);
    harness.run_steps(2);
    assert!(harness.state().docs.is_empty(), "nothing remembered there");
    harness.state_mut().open_project(dir.to_path_buf(), true);
    harness.run_steps(3);
    assert_eq!(harness.state().docs.len(), 2);
    assert_eq!(active(&mut harness), ("main.c".to_owned(), cursor));
    drop(harness);

    // Files on the command line replace the remembered tabs.
    let mut harness = start(Some(&dir), &["src/util.h"]);
    assert_eq!(harness.state().docs.len(), 1);
    assert_eq!(active(&mut harness).0, "util.h");
}

/// In the open Settings window, replace the Build folder field's text.
fn set_build_folder(harness: &mut Harness<'_, App>, from: &str, to: &str) {
    harness
        .get_all_by_role(Role::TextInput)
        .find(|n| n.value().as_deref() == Some(from))
        .expect("the Build folder field")
        .focus();
    harness.run_steps(1);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.event(egui::Event::Text(to.into()));
    harness.run_steps(2);
}

#[test]
fn settings_save_for_the_project_or_globally() {
    let files = TempDir::new("settings-files");
    let global_file = files.write("config.toml", "# mine\ntab_width = 2\n");
    let dir = project("settings-proj", &[("src/a.c", "int a;\n")]);
    let project_file = dir.join(crate::config::PROJECT_FILE);
    let cfg = Config::load_from(global_file.clone());
    let mut harness = app(cfg, History::in_memory(), Some(&dir), &[]);
    let open = |harness: &mut Harness<'_, App>| {
        harness.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
        harness.run_steps(6); // the modal settles (centred, it grows)
    };

    // This project: an edit is tagged, and Reset puts the global value back.
    open(&mut harness);
    harness.get_by_label("This project").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Reset").is_none());
    set_build_folder(&mut harness, "build", "out");
    harness.get_by_label("Reset").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Reset").is_none());

    // Saved for the project: only the difference, in the project's file.
    set_build_folder(&mut harness, "build", "out");
    harness.get_by_label("Save").click();
    harness.run_steps(3);
    assert!(harness.state().settings.is_none());
    assert_eq!(
        std::fs::read_to_string(&project_file).unwrap(),
        "build_dir = \"out\"\n"
    );
    assert_eq!(harness.state().cfg.build_dir, "out");
    assert_eq!(harness.state().global.build_dir, "build");
    assert_eq!(
        std::fs::read_to_string(&global_file).unwrap(),
        "# mine\ntab_width = 2\n"
    );

    // It opens on the project's settings now; Use global settings removes them.
    open(&mut harness);
    assert!(harness.query_by_label("Use global settings").is_some());
    harness.get_by_label("Use global settings").click();
    harness.run_steps(3);
    assert!(!project_file.exists());
    assert_eq!(harness.state().cfg.build_dir, "build");

    // Global: written to config.toml, comments kept, in effect at once.
    open(&mut harness);
    set_build_folder(&mut harness, "build", "out");
    harness.get_by_label("Save").click();
    harness.run_steps(3);
    assert_eq!(
        std::fs::read_to_string(&global_file).unwrap(),
        "# mine\ntab_width = 2\nbuild_dir = \"out\"\n"
    );
    assert_eq!(harness.state().cfg.build_dir, "out");
    assert!(!project_file.exists());
}

#[test]
fn theme_and_recent_projects_persist() {
    let files = TempDir::new("persist-files");
    let cfg = files.write("config.toml", "# my settings\nfont_size = 14.0\n");
    let hist = files.join("history.toml");
    let (a, b) = (project("recent-a", &[]), project("recent-b", &[]));
    let start = |root: Option<&Path>| {
        app(
            Config::load_from(cfg.clone()),
            History::load_from(hist.clone()),
            root,
            &[],
        )
    };
    let saved = || History::load_from(hist.clone()).recent;
    let mut harness = start(Some(&a));
    assert_eq!(saved(), [canonical(&a)], "opening a project records it");

    // The theme applies and is written into config.toml, keeping the rest.
    // (egui_kittest forces its own theme, so the OS default isn't testable.)
    harness.get_by_label("Settings").click();
    harness.run_steps(2);
    harness.get_by_label("Light mode").click();
    harness.run_steps(2);
    press(&mut harness, Key::Escape);
    assert!(!harness.state().theme.dark);
    assert_eq!(
        std::fs::read_to_string(&cfg).unwrap(),
        "# my settings\nfont_size = 14.0\ntheme = \"light\"\n"
    );

    // Menus show their shortcuts.
    harness.get_by_label("File").click();
    harness.run_steps(2);
    for label in ["Open Folder… Ctrl+O", "Save Ctrl+S", "Close Tab Ctrl+W"] {
        harness.get_by_label(label);
    }
    press(&mut harness, Key::Escape);

    // Open Recent lists the newest first and opens a project.
    harness.state_mut().open_project(b.to_path_buf(), true);
    harness.run_steps(2);
    assert_eq!(saved(), [canonical(&b), canonical(&a)]);
    open_recent_menu(&mut harness);
    harness
        .get_by_label(&canonical(&a).display().to_string())
        .click();
    harness.run_steps(2);
    assert_eq!(harness.state().root(), Some(canonical(&a).as_path()));
    assert_eq!(saved(), [canonical(&a), canonical(&b)]);

    // A new start reads the theme back and reopens the last project,
    // unless a project is given.
    let restarted = start(None);
    assert_eq!(restarted.state().cfg.theme, crate::config::Theme::Light);
    assert_eq!(restarted.state().root(), Some(canonical(&a).as_path()));
    let restarted = start(Some(&b));
    assert_eq!(restarted.state().root(), Some(canonical(&b).as_path()));
}

#[test]
fn switching_project_saves_first() {
    let files = TempDir::new("switch-files");
    let hist = files.join("history.toml");
    let (a, b) = (project("switch-a", &[]), project("switch-b", &[]));
    let mut pre = History::load_from(hist.clone());
    pre.add_recent(&b);
    pre.save();
    let mut harness = app(
        Config::default(),
        History::load_from(hist),
        Some(&a),
        &["src/util.c"],
    );
    focus_editor(&mut harness);
    type_text(&mut harness, "/* switched */");
    assert!(the_doc(harness.state()).dirty);

    // No question: the edit is saved and the other project opens.
    open_recent_menu(&mut harness);
    harness.get_by_label_contains(&folder_name(&b)).click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Unsaved changes").is_none());
    assert_eq!(harness.state().root(), Some(canonical(&b).as_path()));
    let util = std::fs::read_to_string(a.join("src/util.c")).unwrap();
    assert!(util.contains("/* switched */"), "saved before switching");
}

// ------------------------------------------- clangd: code intelligence

#[test]
fn completion_suggests_and_tab_accepts() {
    let demo = "#include \"util.h\"\n#include \"ticks.h\"\n\nint main(void) {\n  ";
    let files = [
        ("src/demo.c", demo),
        ("src/ticks.h", "int ticks_now(void);\n"),
    ];
    let Some((_dir, mut harness)) = clangd_app("complete", &files) else {
        return;
    };
    type_text(&mut harness, "clamp_");
    assert!(
        step_until(&mut harness, 20, |h| suggests(h.state(), "clamp_i32")),
        "clangd suggests clamp_i32 for `clamp_`"
    );
    harness.run_steps(2);
    assert!(
        harness
            .query_by_label_contains("clamp_i32(int32_t v")
            .is_some(),
        "the list shows the signature"
    );

    // Tab accepts: `clamp_i32(|)`.
    press(&mut harness, Key::Tab);
    let doc = the_doc(harness.state());
    assert!(doc.text.ends_with("  clamp_i32()"), "{:?}", doc.text);
    assert_eq!(
        doc.cursor_char,
        doc.text.chars().count() - 1,
        "cursor between the parens"
    );
    assert!(doc.dirty);
    assert!(doc.completion.is_none());

    // Escape closes an open list and keeps the editor focused; Tab then indents.
    harness.key_press(Key::End);
    type_text(&mut harness, ";");
    harness.key_press(Key::Enter);
    type_text(&mut harness, "clamp");
    assert!(step_until(&mut harness, 20, |h| suggests(
        h.state(),
        "clamp_i32"
    )));
    harness.run_steps(2);
    press(&mut harness, Key::Escape);
    assert!(the_doc(harness.state()).completion.is_none());
    press(&mut harness, Key::Tab);
    // Column 7 -> the next 2-space tab stop is one space away.
    assert!(
        text(&harness).ends_with("  clamp_i32();\n  clamp "),
        "{:?}",
        text(&harness)
    );

    // Enter accepts too; a function without parameters gets `()` with the
    // cursor after it.
    harness.key_press(Key::Enter);
    type_text(&mut harness, "ticks_");
    assert!(step_until(&mut harness, 20, |h| suggests(
        h.state(),
        "ticks_now"
    )));
    harness.run_steps(2);
    press(&mut harness, Key::Enter);
    let doc = the_doc(harness.state());
    assert!(doc.text.ends_with("\n  ticks_now()"), "{:?}", doc.text);
    assert_eq!(
        doc.cursor_char,
        doc.text.chars().count(),
        "cursor after `()`"
    );
}

#[test]
fn completion_members_and_include_paths() {
    let demo =
        "#include \"util.h\"\nstruct pt { int x; int y; };\nint main(void) {\n  struct pt p;\n  p";
    let Some((_dir, mut harness)) = clangd_app("complete2", &[("src/demo.c", demo)]) else {
        return;
    };

    // `.` lists the struct's fields; fields get no parens.
    type_text(&mut harness, ".");
    assert!(
        step_until(&mut harness, 20, |h| suggests(h.state(), "x")
            && suggests(h.state(), "y")),
        "fields after `.`"
    );
    harness.run_steps(2);
    press(&mut harness, Key::Tab);
    assert!(text(&harness).ends_with("  p.x"), "{:?}", text(&harness));

    // `#include "ut` offers util.h; accepting closes the quote.
    type_text(&mut harness, ";");
    harness.key_press(Key::Enter);
    type_text(&mut harness, "#include \"ut");
    assert!(
        step_until(&mut harness, 20, |h| suggests(h.state(), "util.h\"")),
        "include path completion"
    );
    harness.run_steps(2);
    press(&mut harness, Key::Tab);
    assert!(
        text(&harness).ends_with("#include \"util.h\""),
        "{:?}",
        text(&harness)
    );
}

#[test]
fn completion_ranks_project_symbols_first() {
    let Some((_dir, mut harness)) = clangd_app(
        "rank",
        &[
            ("src/pr.h", "void pump_ready(void);\n"),
            (
                "src/demo.c",
                "#include <stdio.h>\n#include \"pr.h\"\nint main(void) {\n  ",
            ),
        ],
    ) else {
        return;
    };
    // The scan runs in the background: wait until it found pr.h.
    assert!(step_until(&mut harness, 10, |h| h
        .state()
        .symbols
        .contains("pump_ready")));
    // clangd alone ranks `printf` above `pump_ready` for `pr`.
    type_text(&mut harness, "pr");
    assert!(step_until(&mut harness, 20, |h| suggests(
        h.state(),
        "printf"
    )));
    let items = &the_doc(harness.state()).completion.as_ref().unwrap().items;
    assert_eq!(items[0].insert, "pump_ready", "project symbol first");
}

#[test]
fn signature_help_follows_the_call() {
    let demo = "#include \"util.h\"\nint main(void) {\n  ";
    let Some((_dir, mut harness)) = clangd_app("signature", &[("src/demo.c", demo)]) else {
        return;
    };
    let active = |h: &Harness<'_, App>| {
        the_doc(h.state())
            .signature
            .as_ref()
            .filter(|s| s.label.starts_with("clamp_i32("))
            .map(|s| s.active)
    };
    type_text(&mut harness, "clamp_i");
    assert!(step_until(&mut harness, 20, |h| suggests(
        h.state(),
        "clamp_i32"
    )));
    harness.run_steps(2);

    // Accepting the function shows its parameters, first one active.
    harness.key_press(Key::Tab);
    assert!(
        step_until(&mut harness, 10, |h| active(h) == Some(Some(0))),
        "signature after Tab: {:?}",
        the_doc(harness.state()).signature
    );
    harness.run_steps(2);
    assert!(
        harness
            .query_by_label_contains("clamp_i32(int32_t v, int32_t lo")
            .is_some(),
        "the hint is on screen"
    );

    // A comma moves to the next parameter.
    type_text(&mut harness, "1, ");
    assert!(step_until(&mut harness, 10, |h| active(h) == Some(Some(1))));

    // Escape closes the hint but keeps the editor focused.
    press(&mut harness, Key::Escape);
    assert!(the_doc(harness.state()).signature.is_none());
    type_text(&mut harness, "2");
    harness.run_steps(1);
    assert!(text(&harness).ends_with("clamp_i32(1, 2)"));

    // The next comma brings it back; leaving the call closes it.
    type_text(&mut harness, ",");
    assert!(step_until(&mut harness, 10, |h| active(h) == Some(Some(2))));
    harness.key_press(Key::End);
    assert!(
        step_until(&mut harness, 10, |h| the_doc(h.state()).signature.is_none()),
        "cursor after `)` closes the hint"
    );
}

#[test]
fn diagnostic_popup_stays_and_text_can_be_copied() {
    let demo = "#include \"nope.h\"\nint main(void) { return 0; }\n";
    let Some((_dir, mut harness)) = clangd_app("diagpopup", &[("src/demo.c", demo)]) else {
        return;
    };
    assert!(step_until(&mut harness, 20, |h| the_doc(h.state())
        .diagnostics
        .iter()
        .any(|d| d.is_include_error())));

    // Rest the pointer on the gutter of line 1 (the include error).
    let editor = harness.get_by_role(Role::MultilineTextInput).rect();
    let font = egui::FontId::monospace(Config::default().font_size as f32);
    let row_h = harness.ctx.fonts_mut(|f| f.row_height(&font));
    harness.hover_at(egui::pos2(
        editor.left() + 8.0,
        editor.top() + 4.0 + row_h / 2.0,
    ));
    let popup_text = "file not found";
    assert!(
        step_until(&mut harness, 5, |h| h
            .query_by_label_contains(popup_text)
            .is_some()),
        "popup opens after resting on the gutter"
    );

    // Moving onto the popup keeps it open (it doesn't follow the pointer).
    let label = harness.get_by_label_contains(popup_text).rect();
    harness.hover_at(label.center());
    harness.run_steps(3);
    assert!(harness.query_by_label_contains(popup_text).is_some());

    // Drag across the message and copy it.
    let from = label.left_center() + egui::vec2(1.0, 0.0);
    let to = label.right_center() - egui::vec2(1.0, 0.0);
    harness.hover_at(from);
    harness.run_steps(1);
    harness.drag_at(from);
    harness.run_steps(1);
    harness.hover_at(to);
    harness.run_steps(1);
    harness.event(egui::Event::PointerButton {
        pos: to,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run_steps(1);
    harness.event(egui::Event::Copy);
    harness.step();
    let copied: Vec<&String> = harness
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t),
            _ => None,
        })
        .collect();
    assert!(
        copied.iter().any(|t| t.contains("'nope.h' file not found")),
        "copied {copied:?}"
    );
    assert!(harness.query_by_label_contains(popup_text).is_some());
    assert!(
        harness.get_by_role(Role::MultilineTextInput).is_focused(),
        "selecting in the popup keeps the editor focused"
    );

    // Leaving it closes it.
    harness.hover_at(egui::pos2(editor.right() - 20.0, editor.bottom() - 20.0));
    harness.run_steps(3);
    assert!(harness.query_by_label_contains(popup_text).is_none());
}

// ------------------------------------------------- navigation

/// Wait until clangd answers requests.
fn wait_ready(harness: &mut Harness<'_, App>) {
    assert!(step_until(harness, 20, |h| h
        .state()
        .lsp
        .as_ref()
        .is_some_and(|l| l.is_ready())));
}

/// File name and cursor of the active editor.
fn active(harness: &mut Harness<'_, App>) -> (String, usize) {
    let id = harness.state_mut().active_doc().unwrap();
    let doc = &harness.state().docs[&id];
    (doc.file_name(), doc.cursor_char)
}

fn back(harness: &mut Harness<'_, App>) {
    harness.key_press_modifiers(BACK.modifiers, BACK.logical_key);
    harness.run_steps(3);
}

fn forward(harness: &mut Harness<'_, App>) {
    harness.key_press_modifiers(FORWARD.modifiers, FORWARD.logical_key);
    harness.run_steps(3);
}

#[test]
fn ctrl_b_goes_to_a_header_and_back_and_forward() {
    let pt = "#pragma once\ntypedef struct { int x; } point_t;\n";
    let demo = "#include \"pt.h\"\nint main(void) {\n  point_t p = {0};\n  return p.x;\n}\n";
    let Some((_dir, mut harness)) =
        clangd_app("goto-header", &[("src/pt.h", pt), ("src/demo.c", demo)])
    else {
        return;
    };
    wait_ready(&mut harness);
    let use_at = demo.find("point_t").unwrap() + 2;
    place_cursor(&mut harness, use_at);
    // Nothing to go back to yet.
    harness.get_by_label("Navigate").click();
    harness.run_steps(2);
    let back_item = harness.get_by_label_contains("Back");
    assert!(back_item.accesskit_node().is_disabled());
    press(&mut harness, Key::Escape);
    focus_editor(&mut harness);
    place_cursor(&mut harness, use_at);

    harness.key_press_modifiers(Modifiers::COMMAND, Key::B);
    let def_at = pt.find("point_t").unwrap();
    assert!(
        step_until(&mut harness, 20, |h| h.state().docs.len() == 2),
        "pt.h opens"
    );
    harness.run_steps(2);
    assert_eq!(active(&mut harness), ("pt.h".into(), def_at));

    back(&mut harness);
    assert_eq!(active(&mut harness), ("demo.c".into(), use_at));
    forward(&mut harness);
    assert_eq!(active(&mut harness), ("pt.h".into(), def_at));
}

#[test]
fn same_file_jump_scrolls_and_back_restores_the_view() {
    let demo = format!(
        "static int helper(void);\nint main(void) {{\n  return helper();\n}}\n{}static int helper(void) {{\n  return 1;\n}}\n",
        "\n".repeat(120)
    );
    // 60 fps steps (kittest's default 0.25 s would hide a scroll animation).
    let dir = project("goto-same", &[("src/demo.c", &demo)]);
    let root = dir.to_path_buf();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1200.0, 800.0))
        .with_step_dt(1.0 / 60.0)
        .build_eframe(move |cc| {
            let files = vec![PathBuf::from("src/demo.c")];
            App::new(
                cc,
                Config::default(),
                History::in_memory(),
                Some(root),
                files,
            )
        });
    harness.run_steps(3);
    if harness.state().tc.clangd.is_none() {
        return;
    }
    focus_editor(&mut harness);
    wait_ready(&mut harness);
    let call_at = demo.find("helper()").unwrap() + 1;
    place_cursor(&mut harness, call_at);

    harness.key_press_modifiers(Modifiers::COMMAND, Key::B);
    let def_at = demo.rfind("helper").unwrap();
    assert!(step_until(&mut harness, 20, |h| the_doc(h.state())
        .cursor_char
        == def_at));
    // Scrolling is instant: the view doesn't move after the jump's frame.
    harness.run_steps(1);
    let scrolled = the_doc(harness.state()).scroll.y;
    assert!(scrolled > 500.0, "the definition is scrolled into view");
    harness.run_steps(5);
    assert_eq!(the_doc(harness.state()).scroll.y, scrolled, "no animation");

    harness.key_press_modifiers(Modifiers::ALT, Key::ArrowLeft);
    harness.run_steps(2);
    let doc = the_doc(harness.state());
    assert_eq!(doc.cursor_char, call_at);
    assert_eq!(doc.scroll.y, 0.0, "the view is back at the top");
}

#[test]
fn definitions_outside_the_project_open_read_only() {
    let demo = "#include <stdio.h>\nint main(void) {\n  printf(\"hi\");\n}\n";
    let Some((_dir, mut harness)) = clangd_app("goto-external", &[("src/demo.c", demo)]) else {
        return;
    };
    wait_ready(&mut harness);
    let call_at = demo.find("printf").unwrap() + 2;
    place_cursor(&mut harness, call_at);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::B);
    assert!(
        step_until(&mut harness, 20, |h| h.state().docs.len() == 2),
        "stdio.h opens"
    );
    harness.run_steps(2);
    let id = harness.state_mut().active_doc().unwrap();
    let header = &harness.state().docs[&id];
    assert!(header.read_only(), "{} is read-only", header.path.display());
    assert!(header.view.is_some(), "it opens in the viewer");
    let before = header.text.clone();

    // Typing, Enter and Tab change nothing; Ctrl+S refuses.
    harness
        .input_mut()
        .events
        .push(egui::Event::Text("x".into()));
    harness.run_steps(1);
    harness.key_press(Key::Enter);
    harness.key_press(Key::Tab);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::S);
    harness.run_steps(2);
    let header = &harness.state().docs[&id];
    assert_eq!(header.text, before);
    assert!(!header.dirty);

    back(&mut harness);
    assert_eq!(active(&mut harness), ("demo.c".into(), call_at));
}

#[test]
fn hide_unused_includes_drops_clangds_warning() {
    let src = "#include \"util.h\"\nint main(void) { return 0; }\n";
    let unused = |h: &Harness<'_, App>| {
        let doc = the_doc(h.state());
        doc.built.then(|| {
            doc.diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("unused-includes"))
        })
    };
    for hide in [false, true] {
        let dir = project(&format!("unused-{hide}"), &[("src/demo.c", src)]);
        let mut cfg = Config::default();
        cfg.hide_unused_includes = hide;
        let mut harness = app(cfg, History::in_memory(), Some(&dir), &["src/demo.c"]);
        if harness.state().tc.clangd.is_none() {
            eprintln!("clangd not found; skipping");
            return;
        }
        assert!(step_until(&mut harness, 20, |h| unused(h).is_some()));
        assert_eq!(
            unused(&harness),
            Some(!hide),
            "hide_unused_includes = {hide}"
        );
    }
}

// ------------------------------------------- find / replace

/// The active editor's selection (sorted char indices).
fn selection(harness: &mut Harness<'_, App>) -> (usize, usize) {
    let id = harness.state_mut().active_doc().unwrap();
    editor::find::selection(&harness.ctx, editor::edit_id(id))
}

/// The `n`th single-line text field (find query, replacement…).
fn type_in_field(harness: &mut Harness<'_, App>, n: usize, text: &str) {
    harness
        .get_all_by_role(Role::TextInput)
        .nth(n)
        .expect("text field")
        .focus();
    harness.run_steps(1);
    harness
        .get_all_by_role(Role::TextInput)
        .nth(n)
        .unwrap()
        .type_text(text);
    harness.run_steps(2);
}

#[test]
fn find_bar_steps_through_matches_and_replaces() {
    let source = "int a = 1;\nint b = a + a;\n";
    let dir = project("find", &[("src/find.c", source)]);
    let mut harness = app_on(&dir, &["src/find.c"]);
    focus_editor(&mut harness);
    place_cursor(&mut harness, 0);

    // Ctrl+F, then typing selects the first match after the cursor.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::F);
    harness.run_steps(2);
    assert!(the_doc(harness.state()).find.is_some(), "bar open");
    // (The editor's cursor ends up at the end of the current match.)
    type_in_field(&mut harness, 0, "a");
    assert_eq!(the_doc(harness.state()).cursor_char, 5);
    harness.get_by_label("1 / 3");

    // Enter: next; Shift+Enter: previous; wraps around.
    for want in [20, 24, 5] {
        press(&mut harness, Key::Enter);
        assert_eq!(the_doc(harness.state()).cursor_char, want);
    }
    harness.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    harness.run_steps(2);
    assert_eq!(
        the_doc(harness.state()).cursor_char,
        24,
        "previous wraps to the end"
    );
    harness.get_by_label("3 / 3");

    // Esc closes the bar and selects the current match in the editor;
    // Ctrl+F then takes the selection as the query.
    press(&mut harness, Key::Escape);
    assert!(the_doc(harness.state()).find.is_none(), "bar closed");
    assert_eq!(selection(&mut harness), (23, 24));
    harness.key_press_modifiers(Modifiers::COMMAND, Key::F);
    harness.run_steps(2);
    let query = &the_doc(harness.state()).find.as_ref().unwrap().query;
    assert_eq!(query, "a");

    // Ctrl+R shows the replace row; Replace All changes every match.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::R);
    harness.run_steps(2);
    type_in_field(&mut harness, 1, "x");
    harness.get_by_label("Replace All").click();
    harness.run_steps(2);
    assert_eq!(text(&harness), "int x = 1;\nint b = x + x;\n");
    assert!(the_doc(harness.state()).dirty);
}

#[test]
fn project_search_opens_hits_and_replaces_everywhere() {
    let dir = project(
        "find-project",
        &[
            ("src/one.c", "int needle;\n"),
            ("src/two.c", "// needle\n"),
            ("src/three.c", "needle needle\n"),
        ],
    );
    let mut harness = app_on(&dir, &["src/two.c"]);
    focus_editor(&mut harness);

    harness.key_press_modifiers(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::F);
    harness.run_steps(2);
    type_in_field(&mut harness, 0, "needle");
    let found = |h: &Harness<'_, App>| {
        h.state()
            .project_search
            .as_ref()
            .is_some_and(|s| s.hits.len() == 4)
    };
    assert!(step_until(&mut harness, 5, found), "4 hits in 3 files");

    // Clicking a hit opens its file with the match selected.
    harness.get_by_label_contains("int needle;").click();
    harness.run_steps(3);
    assert!(harness.state().project_search.is_none(), "modal closed");
    assert_eq!(active(&mut harness).0, "one.c");
    assert_eq!(selection(&mut harness), (4, 10));

    // Replace All: open files in their buffer, closed ones on disk.
    harness.key_press_modifiers(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::R);
    harness.run_steps(2);
    assert!(step_until(&mut harness, 5, found));
    type_in_field(&mut harness, 1, "pin");
    harness.get_by_label("Replace All").click();
    harness.run_steps(2);
    let three = std::fs::read_to_string(dir.join("src/three.c")).unwrap();
    assert_eq!(three, "pin pin\n");
    let texts: Vec<String> = harness
        .state()
        .docs
        .values()
        .map(|d| d.text.clone())
        .collect();
    assert!(texts.contains(&"int pin;\n".to_owned()), "{texts:?}");
    assert!(texts.contains(&"// pin\n".to_owned()), "{texts:?}");
}

// ------------------------------------------- undo / redo

#[test]
fn selecting_after_undo_keeps_redo() {
    let dir = project("undo", &[("src/undo.c", "aaa\nbbb\nccc\n")]);
    let mut harness = app_on(&dir, &["src/undo.c"]);
    focus_editor(&mut harness);
    let settle = |h: &mut Harness<'_, App>| h.run_steps(8); // > 1 s of frames

    // Cut "bbb\n", then paste something at the end.
    select(&mut harness, 4, 8);
    settle(&mut harness);
    harness.key_press(Key::Delete);
    settle(&mut harness);
    assert_eq!(text(&harness), "aaa\nccc\n");
    select(&mut harness, 8, 8);
    harness.event(egui::Event::Paste("bb".into()));
    settle(&mut harness);
    let pasted = text(&harness);
    assert_eq!(pasted, "aaa\nccc\nbb");

    // Undo twice, select something (to copy it): no undo step, and redo
    // still brings both edits back.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    settle(&mut harness);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    settle(&mut harness);
    assert_eq!(text(&harness), "aaa\nbbb\nccc\n");
    select(&mut harness, 4, 7);
    settle(&mut harness);
    for _ in 0..2 {
        harness.key_press_modifiers(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);
        settle(&mut harness);
    }
    assert_eq!(text(&harness), pasted, "redo after a selection");

    // A selection alone is never an undo step: one undo removes the paste.
    select(&mut harness, 0, 3);
    settle(&mut harness);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    settle(&mut harness);
    assert_eq!(text(&harness), "aaa\nccc\n", "undo skips the selection");
}

// ------------------------------------------------- file operations

/// The file tree item named `name` (a tab may have the same label).
fn tree_item<'a>(harness: &'a Harness<'_, App>, name: &'a str) -> egui_kittest::Node<'a> {
    harness.get_by_role_and_label(Role::TreeItem, name)
}

/// Right-click the tree item named `item` and choose `entry`.
fn tree_menu(harness: &mut Harness<'_, App>, item: &str, entry: &str) {
    tree_item(harness, item).click_secondary();
    harness.run_steps(2);
    harness.get_by_label(entry).click();
    harness.run_steps(2);
}

/// Pick `label` in the New File dialog's type dropdown.
fn choose_type(harness: &mut Harness<'_, App>, label: &str) {
    harness.get_by_role(Role::ComboBox).click();
    harness.run_steps(2);
    harness.get_by_label(label).click();
    harness.run_steps(2);
}

/// Type into the file dialog's name field and press Enter.
fn type_name(harness: &mut Harness<'_, App>, text: &str) {
    harness.get_by_role(Role::TextInput).type_text(text);
    harness.run_steps(1);
    harness.key_press(Key::Enter);
    harness.run_steps(3);
}

#[test]
fn typing_modals_ignore_clicks_outside() {
    let dir = project("modal-click-outside", &[]);
    let mut harness = app_on(&dir, &[]);
    tree_menu(&mut harness, "src", "New File…");
    harness.get_by_role(Role::TextInput).type_text("led");
    harness.run_steps(1);
    // A click on the backdrop (top left corner) leaves it open.
    let corner = egui::pos2(5.0, 5.0);
    harness.hover_at(corner);
    harness.event(button(corner, true));
    harness.event(button(corner, false));
    harness.run_steps(2);
    assert!(harness.state().file_dialog.is_some());
    harness.event(egui::Event::Text("s".into()));
    harness.run_steps(1);
    let typed = harness.query_all_by_value("leds").next().is_some();
    assert!(typed, "the field still has focus");
    press(&mut harness, Key::Escape);
    assert!(harness.state().file_dialog.is_none());
}

#[test]
fn new_file_and_folder_from_the_tree() {
    let dir = project("newfile", &[]);
    let mut harness = app_on(&dir, &[]);

    // The default type: a header with its guard plus a C file including it.
    tree_menu(&mut harness, "src", "New File…");
    assert!(
        harness
            .query_by_label("Creates src/led.h and src/led.c")
            .is_none()
    );
    harness.get_by_role(Role::TextInput).type_text("led");
    harness.run_steps(1);
    assert!(
        harness
            .query_by_label("Creates src/led.h and src/led.c")
            .is_some()
    );
    harness.key_press(Key::Enter);
    harness.run_steps(3);
    let header = std::fs::read_to_string(dir.join("src/led.h")).unwrap();
    assert_eq!(
        header,
        "#ifndef LED_H\n#define LED_H\n\n\n\n#endif /* LED_H */\n"
    );
    let source = std::fs::read_to_string(dir.join("src/led.c")).unwrap();
    assert_eq!(source, "#include \"led.h\"\n\n");
    assert_eq!(harness.state().docs.len(), 2, "both open");
    let middle = header.find("\n\n\n").unwrap() + 2;
    assert_eq!(active(&mut harness), ("led.h".to_owned(), middle));
    assert!(harness.state().file_dialog.is_none());

    // An existing half of a pair keeps the dialog open and creates nothing.
    tree_menu(&mut harness, "src", "New File…");
    type_name(&mut harness, "util");
    assert!(harness.state().file_dialog.is_some());
    assert!(harness.query_by_label("util.h already exists").is_some());
    press(&mut harness, Key::Escape);
    assert!(harness.state().file_dialog.is_none());

    // Other types from the dropdown.
    tree_menu(&mut harness, "src", "New File…");
    choose_type(&mut harness, "C file");
    type_name(&mut harness, "pins.c");
    assert_eq!(std::fs::read_to_string(dir.join("src/pins.c")).unwrap(), "");
    assert!(!dir.join("src/pins.h").exists());

    tree_menu(&mut harness, "src", "New File…");
    choose_type(&mut harness, "Other file");
    type_name(&mut harness, "notes.txt");
    assert!(dir.join("src/notes.txt").is_file());
    assert_eq!(active(&mut harness).0, "notes.txt");

    tree_menu(&mut harness, "src", "New Folder…");
    type_name(&mut harness, "drivers");
    assert!(dir.join("src/drivers").is_dir());
    assert!(
        harness.query_by_label("drivers").is_some(),
        "shown in the tree"
    );
}

#[test]
fn new_and_renamed_files_are_staged() {
    use git::FileStatus::*;
    let dir = project("git-stage", &[]);
    let mut harness = app_on(&dir, &[]);
    // Not a repository yet: Git > Create Repository.
    assert!(!harness.state().project.as_ref().unwrap().git.repo);
    harness.get_by_label("Git").click();
    harness.run_steps(2);
    harness.get_by_label("Create Repository").click();
    harness.run_steps(2);
    if !harness.state().project.as_ref().unwrap().git.repo {
        return; // no git
    }
    let git = |args: &[&str]| testutil::git(&dir, args);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    let top = canonical(&dir);
    let status_of = move |h: &Harness<'_, App>, rel: &str| {
        h.state()
            .project
            .as_ref()
            .unwrap()
            .git
            .files
            .get(&top.join(rel))
            .copied()
    };
    let porcelain = || {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&*dir)
            .args(["status", "--porcelain"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };

    // New File: staged at once (green, not red).
    harness.get_by_label("src").click();
    harness.run_steps(2);
    tree_menu(&mut harness, "src", "New File…");
    choose_type(&mut harness, "C file");
    type_name(&mut harness, "pins.c");
    assert_eq!(status_of(&harness, "src/pins.c"), Some(Added));

    // Renaming a tracked file stages the rename.
    tree_menu(&mut harness, "main.c", "Rename…");
    type_name(&mut harness, "app");
    assert!(
        porcelain().contains("R  src/main.c -> src/app.c"),
        "{}",
        porcelain()
    );
    assert_eq!(status_of(&harness, "src/app.c"), Some(Modified));

    // An untracked file (made in the terminal) stays untracked when renamed.
    dir.write("src/scratch.c", "");
    harness.state_mut().read_git_status();
    harness.run_steps(2);
    tree_menu(&mut harness, "scratch.c", "Rename…");
    type_name(&mut harness, "scratch2");
    assert_eq!(status_of(&harness, "src/scratch2.c"), Some(Untracked));
}

#[test]
fn rename_moves_the_open_file_with_its_edits() {
    let dir = project("rename", &[]);
    let mut harness = app_on(&dir, &["src/main.c"]);
    harness.get_by_label("src").click();
    harness.run_steps(2);
    focus_editor(&mut harness);
    type_text(&mut harness, "/* moved */");
    // The stem `main` is selected: typing replaces it.
    tree_menu(&mut harness, "main.c", "Rename…");
    type_name(&mut harness, "app/blink");
    let new = dir.join("src/app/blink.c");
    assert!(!dir.join("src/main.c").exists());
    assert!(
        std::fs::read_to_string(&new)
            .unwrap()
            .contains("/* moved */")
    );
    let doc = the_doc(harness.state());
    assert_eq!(doc.canonical, canonical(&new));
    assert_eq!(doc.file_name(), "blink.c");
    assert!(
        harness
            .query_by_role_and_label(Role::TreeItem, "blink.c")
            .is_some(),
        "revealed in the tree"
    );

    // Later edits are autosaved to the new place.
    focus_editor(&mut harness);
    type_text(&mut harness, "/* again */");
    assert!(step_until(&mut harness, 5, |_| {
        std::fs::read_to_string(&new).is_ok_and(|t| t.contains("/* again */"))
    }));
    assert!(!dir.join("src/main.c").exists());
}

#[test]
fn delete_asks_then_removes_and_closes_the_tab() {
    let dir = project("delete", &[]);
    let mut harness = app_on(&dir, &["src/util.c"]);
    harness.get_by_label("src").click();
    harness.run_steps(2);
    tree_menu(&mut harness, "util.c", "Delete…");
    harness
        .get_by_role_and_label(Role::Button, "Cancel")
        .click();
    harness.run_steps(2);
    assert!(dir.join("src/util.c").exists(), "cancelled");

    tree_menu(&mut harness, "util.c", "Delete…");
    harness
        .get_by_role_and_label(Role::Button, "Delete")
        .click();
    harness.run_steps(2);
    assert!(!dir.join("src/util.c").exists());
    assert!(harness.state().docs.is_empty(), "its tab closed");

    // Folders go with everything in them.
    tree_menu(&mut harness, "src", "Delete…");
    harness
        .get_by_role_and_label(Role::Button, "Delete")
        .click();
    harness.run_steps(2);
    assert!(!dir.join("src").exists());
}

/// The file tree's keyboard cursor, by file name.
fn tree_cursor(harness: &Harness<'_, App>) -> Option<String> {
    let path = harness.state().tree_cursor.as_ref()?;
    Some(path.file_name()?.to_string_lossy().into_owned())
}

fn shown(harness: &Harness<'_, App>, name: &str) -> bool {
    harness
        .query_by_role_and_label(Role::TreeItem, name)
        .is_some()
}

#[test]
fn file_tree_keyboard_navigation() {
    let dir = project("tree-keys", &[]);
    let mut harness = app_on(&dir, &[]);

    // A click opens `src` and gives the tree focus, the cursor on it.
    tree_item(&harness, "src").click();
    harness.run_steps(2);
    assert_eq!(tree_cursor(&harness).as_deref(), Some("src"));
    assert!(shown(&harness, "main.c"));

    // Left closes the folder, Right opens it again.
    press(&mut harness, Key::ArrowLeft);
    assert!(!shown(&harness, "main.c"), "closed");
    press(&mut harness, Key::ArrowRight);
    assert!(shown(&harness, "main.c"), "open");

    // Down/Up move through the visible rows.
    press(&mut harness, Key::ArrowDown);
    assert_eq!(tree_cursor(&harness).as_deref(), Some("main.c"));
    press(&mut harness, Key::ArrowDown);
    assert_eq!(tree_cursor(&harness).as_deref(), Some("util.c"));
    press(&mut harness, Key::ArrowUp);
    assert_eq!(tree_cursor(&harness).as_deref(), Some("main.c"));

    // Enter on a file opens it; the tree keeps focus.
    press(&mut harness, Key::Enter);
    assert_eq!(active(&mut harness).0, "main.c");
    let id = harness.state_mut().active_doc().unwrap();
    let editor_focused = |h: &Harness<'_, App>| h.ctx.memory(|m| m.has_focus(editor::edit_id(id)));
    assert!(!editor_focused(&harness));
    press(&mut harness, Key::ArrowDown);
    assert_eq!(
        tree_cursor(&harness).as_deref(),
        Some("util.c"),
        "still in the tree"
    );
    press(&mut harness, Key::ArrowUp);

    // Right on a file opens it and focuses its editor.
    press(&mut harness, Key::ArrowRight);
    assert!(editor_focused(&harness));

    // Left at the very start of the file goes back to the tree, but not as
    // a key repeat (holding ← to get there), nor from elsewhere in the file.
    // egui marks a press as a repeat while the key is still down.
    let left = |h: &mut Harness<'_, App>, pressed| {
        h.input_mut().events.push(egui::Event::Key {
            key: Key::ArrowLeft,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(2);
    };
    press(&mut harness, Key::ArrowRight);
    left(&mut harness, true);
    assert!(
        editor_focused(&harness),
        "from char 1: just moves to the start"
    );
    assert_eq!(active(&mut harness).1, 0);
    left(&mut harness, true);
    assert!(editor_focused(&harness), "held down: a repeat stays");
    left(&mut harness, false);
    left(&mut harness, true);
    assert!(!editor_focused(&harness), "a fresh press leaves");
    left(&mut harness, false);
    assert_eq!(tree_cursor(&harness).as_deref(), Some("main.c"));
    press(&mut harness, Key::ArrowRight);
    assert!(editor_focused(&harness));

    // Alt+1 goes to the tree (cursor on the active file) and back. On Linux
    // the key also arrives as the text "1" in the same frame (`h.event`
    // would give each its own frame), which must not be typed.
    let focus_tree = |h: &mut Harness<'_, App>| {
        h.input_mut().events.extend([
            egui::Event::Key {
                key: FOCUS_TREE.logical_key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: FOCUS_TREE.modifiers,
            },
            egui::Event::Text("1".into()),
        ]);
        h.run_steps(2);
    };
    let original = text(&harness);
    focus_tree(&mut harness);
    assert_eq!(text(&harness), original, "no \"1\" typed");
    assert!(!editor_focused(&harness));
    assert_eq!(tree_cursor(&harness).as_deref(), Some("main.c"));
    // Arrows move the tree's cursor, not the editor's.
    let before = active(&mut harness).1;
    press(&mut harness, Key::ArrowDown);
    assert_eq!(tree_cursor(&harness).as_deref(), Some("util.c"));
    assert_eq!(active(&mut harness).1, before);
    focus_tree(&mut harness);
    assert!(editor_focused(&harness));
    assert_eq!(text(&harness), original, "no \"1\" typed on the way back");

    // Enter on a folder closes (and opens) it.
    focus_tree(&mut harness);
    press(&mut harness, Key::ArrowUp);
    press(&mut harness, Key::ArrowUp);
    assert_eq!(tree_cursor(&harness).as_deref(), Some("src"));
    press(&mut harness, Key::Enter);
    assert!(!shown(&harness, "main.c"), "closed");
    press(&mut harness, Key::Enter);
    assert!(shown(&harness, "main.c"), "open");
}

#[test]
fn dragging_a_file_onto_a_folder_moves_it() {
    let dir = project("drag", &[("lib/x.h", "")]);
    let mut harness = app_on(&dir, &["src/util.c"]);
    harness.get_by_label("src").click();
    harness.run_steps(2);
    let from = tree_item(&harness, "util.c").rect().center();
    let to = harness.get_by_label("lib").rect().center();
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    harness.hover_at(from);
    harness.run_steps(1);
    harness.event(button(from, true));
    harness.run_steps(1);
    for t in [0.25, 0.5, 0.75, 1.0] {
        harness.hover_at(from + (to - from) * t);
        harness.run_steps(1);
    }
    harness.event(button(to, false));
    harness.run_steps(3);
    assert!(dir.join("lib/util.c").is_file());
    assert!(!dir.join("src/util.c").exists());
    assert_eq!(
        the_doc(harness.state()).canonical,
        canonical(&dir.join("lib/util.c")),
        "the tab follows"
    );
}

#[test]
fn clangd_follows_a_renamed_file() {
    let demo = "int main(void) { return undefined_name; }\n";
    let Some((dir, mut harness)) = clangd_app("rename-clangd", &[("src/demo.c", demo)]) else {
        return;
    };
    let has_error = |h: &Harness<'_, App>| the_doc(h.state()).counts().0 > 0;
    assert!(step_until(&mut harness, 20, has_error), "diagnosed");
    let (from, to) = (dir.join("src/demo.c"), dir.join("src/renamed.c"));
    harness.state_mut().move_path(&from, &to).unwrap();
    assert!(!has_error(&harness), "the old diagnostics are cleared");
    assert!(
        step_until(&mut harness, 20, has_error),
        "clangd diagnoses the file under its new name"
    );
}

// ------------------------------------------------------------- C++

#[test]
fn cpp_files_are_diagnosed_and_completed() {
    let demo = "class Led {\npublic:\n  void toggle() { level = !level; }\n  bool level = false;\n};\nint main() {\n  undefined_call();\n  Led led;\n  led";
    let dir = project("cpp", &[("src/demo.cpp", demo)]);
    let mut harness = app_on(&dir, &["src/demo.cpp"]);
    if harness.state().tc.clangd.is_none() {
        eprintln!("clangd not found; skipping");
        return;
    }
    assert_eq!(the_doc(harness.state()).lang, Some(Lang::Cpp));
    focus_editor(&mut harness);
    let diagnosed = |h: &Harness<'_, App>| {
        the_doc(h.state())
            .diagnostics
            .iter()
            .any(|d| d.message.contains("undefined_call"))
    };
    assert!(step_until(&mut harness, 20, diagnosed), "diagnosed");
    // The class itself (lines 0-4) parses as C++.
    let in_class: Vec<_> = the_doc(harness.state())
        .diagnostics
        .iter()
        .filter(|d| d.start.line < 5)
        .map(|d| d.message.clone())
        .collect();
    assert!(in_class.is_empty(), "{in_class:?}");

    type_text(&mut harness, ".");
    assert!(
        step_until(&mut harness, 20, |h| suggests(h.state(), "toggle")
            && suggests(h.state(), "level")),
        "members after `.`"
    );
}

// ------------------------------------------------------------ the viewer

/// 200 lines of 20 bytes ("line 007 alpha beta\n") in `big.c`, opened as a
/// big file (the limit is 1 KB).
fn big_app(name: &str) -> (TempDir, Harness<'static, App>, String) {
    let text: String = (0..200)
        .map(|i| format!("line {i:03} alpha beta\n"))
        .collect();
    let dir = project(name, &[("big.c", &text)]);
    let mut cfg = Config::default();
    cfg.big_file_mb = 0.001;
    let mut harness = app(cfg, History::in_memory(), Some(&dir), &["big.c"]);
    harness.run_steps(2);
    (dir, harness, text)
}

/// Where (line, col) of the active viewer is on screen (unscrolled).
fn viewer_pos(harness: &Harness<'_, App>, name: &str, line: usize, col: f32) -> egui::Pos2 {
    let app = harness.state();
    let theme = &app.theme;
    let char_w = harness.ctx.fonts_mut(|f| f.glyph_width(&theme.font, '0'));
    let lines = the_doc(app).line_count();
    let gutter_w = lines.to_string().len().max(3) as f32 * char_w + 22.0;
    let rect = harness.get_by_label(&format!("Viewer: {name}")).rect();
    egui::pos2(
        rect.min.x + gutter_w + col * char_w,
        rect.min.y + 4.0 + (line as f32 + 0.5) * theme.line_height,
    )
}

fn copied(harness: &mut Harness<'_, App>) -> Vec<String> {
    harness.event(egui::Event::Copy);
    harness.step();
    harness
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn big_files_open_in_the_viewer() {
    let (_dir, mut harness, text) = big_app("viewer-big");
    assert!(
        harness.query_by_label("big.c (big)").is_some(),
        "the tab says (big)"
    );
    assert!(
        harness.query_by_role(Role::MultilineTextInput).is_none(),
        "no TextEdit"
    );
    let doc = the_doc(harness.state());
    assert!(doc.big && !doc.read_only() && doc.view.as_ref().unwrap().editable);
    assert!(
        doc.lang.is_some() && !doc.is_c_like(),
        "a C file, but clangd never sees it"
    );
    harness.state_mut().update_cpp_project();
    assert!(
        !the_doc(harness.state()).is_c_like(),
        "not even after the language is recomputed"
    );

    // Drag from line 2, column 5 to line 3, column 9 and copy.
    let from = viewer_pos(&harness, "big.c", 2, 5.0);
    let to = viewer_pos(&harness, "big.c", 3, 9.0);
    harness.hover_at(from);
    harness.run_steps(1);
    harness.event(button(from, true));
    harness.run_steps(1);
    harness.hover_at(to);
    harness.run_steps(1);
    harness.event(button(to, false));
    harness.run_steps(1);
    assert_eq!(copied(&mut harness), [&text[2 * 20 + 5..3 * 20 + 9]]);

    // A click in the gutter selects the whole line.
    let gutter = viewer_pos(&harness, "big.c", 4, -4.0);
    harness.event(button(gutter, true));
    harness.event(button(gutter, false));
    harness.run_steps(1);
    assert_eq!(copied(&mut harness), ["line 004 alpha beta\n"]);

    // A double-click selects a word.
    let word = viewer_pos(&harness, "big.c", 5, 11.0);
    harness.input_mut().events.extend([
        button(word, true),
        button(word, false),
        button(word, true),
        button(word, false),
    ]);
    harness.run_steps(1);
    assert_eq!(copied(&mut harness), ["alpha"]);
}

/// Type `s` into the focused widget (one `Text` event per char).
fn type_chars(harness: &mut Harness<'_, App>, s: &str) {
    for c in s.chars() {
        harness.input_mut().events.push(egui::Event::Text(c.into()));
        harness.step();
    }
}

#[test]
fn big_files_in_the_project_are_edited_and_saved_by_hand() {
    let (dir, mut harness, text) = big_app("viewer-edit");
    let path = dir.join("big.c");
    // Click line 2 after "line 002": the caret is at byte 2 * 20 + 8.
    let at = viewer_pos(&harness, "big.c", 2, 8.0);
    harness.event(button(at, true));
    harness.event(button(at, false));
    harness.run_steps(1);
    let caret = 2 * 20 + 8;
    let edited = |h: &Harness<'_, App>| the_doc(h.state()).text.clone();

    type_chars(&mut harness, "xyz");
    let mut want = text.clone();
    want.insert_str(caret, "xyz");
    assert_eq!(edited(&harness), want);
    assert!(the_doc(harness.state()).dirty);
    assert!(
        harness.query_by_label("big.c (big) •").is_some(),
        "unsaved mark"
    );

    // Backspace deletes, paste inserts (an indented line), and Enter
    // keeps that line's indent.
    harness.key_press(Key::Backspace);
    harness.event(egui::Event::Paste("\n    p".into()));
    harness.key_press(Key::Enter);
    harness.run_steps(1);
    want.replace_range(caret..caret + 3, "xy\n    p\n    ");
    assert_eq!(edited(&harness), want);

    // Undo: the newline, the paste, the Backspace, the typing as one step.
    for _ in 0..4 {
        harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    }
    harness.run_steps(1);
    assert_eq!(edited(&harness), text);
    harness.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    harness.run_steps(1);
    assert_eq!(
        edited(&harness),
        want[..caret].to_owned() + "xyz" + &text[caret..]
    );

    // Cut copies and deletes the selection (a double-clicked word).
    let word = viewer_pos(&harness, "big.c", 5, 11.0);
    harness.input_mut().events.extend([
        button(word, true),
        button(word, false),
        button(word, true),
        button(word, false),
    ]);
    harness.run_steps(1);
    harness.event(egui::Event::Cut);
    harness.run_steps(1);
    assert!(!edited(&harness).contains("line 005 alpha"));
    assert!(edited(&harness).contains("line 005  beta"));

    // Not autosaved, even long after the last edit; Ctrl+S saves.
    harness.state_mut().docs.values_mut().for_each(|d| {
        d.last_edit -= Duration::from_secs(5);
    });
    harness.run_steps(3);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert!(the_doc(harness.state()).dirty);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::S);
    harness.run_steps(1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited(&harness));
    assert!(!the_doc(harness.state()).dirty);

    // Switching project with an edited big file asks (and names it).
    type_chars(&mut harness, "q");
    let saved = std::fs::read_to_string(&path).unwrap();
    harness.state_mut().request_open_project(dir.join("src"));
    harness.run_steps(2);
    assert!(
        harness
            .query_by_label_contains("Unsaved changes in big.c.")
            .is_some()
    );
    harness.get_by_label("Cancel").click();
    harness.run_steps(2);

    // Closing it asks too: Cancel keeps it, Don't save drops the edit.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::W);
    harness.run_steps(2);
    assert!(
        harness
            .query_by_label_contains("Save changes to big.c")
            .is_some()
    );
    harness.get_by_label("Cancel").click();
    harness.run_steps(2);
    assert_eq!(harness.state().docs.len(), 1);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::W);
    harness.run_steps(2);
    harness.get_by_label("Don't save").click();
    harness.run_steps(2);
    assert!(harness.state().docs.is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
}

#[test]
fn big_files_outside_the_project_are_read_only() {
    let outside = TempDir::new("viewer-outside");
    let path = outside.write("log.txt", &"some log line\n".repeat(200));
    let dir = project("viewer-outside-project", &[]);
    let mut cfg = Config::default();
    cfg.big_file_mb = 0.001;
    let mut harness = app(cfg, History::in_memory(), Some(&dir), &[]);
    let id = harness.state_mut().open_file(&path).unwrap();
    harness.run_steps(2);
    harness.get_by_label("Viewer: log.txt").click();
    harness.run_steps(1);
    type_chars(&mut harness, "x");
    let doc = &harness.state().docs[&id];
    assert!(doc.big && doc.read_only());
    assert!(!doc.text.contains('x') && !doc.dirty);
}

/// Press at `from`, move to `rest` and hold the button there for 6 frames,
/// then release: the scroll offset and selection end after each frame, and
/// twice after the release.
fn drag_and_rest(
    harness: &mut Harness<'_, App>,
    from: egui::Pos2,
    rest: egui::Pos2,
) -> Vec<(f32, usize)> {
    let at = |h: &Harness<'_, App>| {
        let doc = the_doc(h.state());
        (doc.scroll.y, doc.cursor_char)
    };
    harness.hover_at(from);
    harness.run_steps(1);
    harness.event(button(from, true));
    harness.run_steps(1);
    harness.hover_at(rest);
    let mut seen = Vec::new();
    for _ in 0..6 {
        harness.step();
        seen.push(at(harness));
    }
    harness.event(button(rest, false));
    for _ in 0..2 {
        harness.run_steps(2);
        seen.push(at(harness));
    }
    seen
}

#[test]
fn selecting_past_the_bottom_keeps_scrolling() {
    // Resting below the view scrolls on every frame, and the selection
    // follows; releasing stops it.
    let check = |seen: Vec<(f32, usize)>| {
        // (The selection follows a frame behind the scroll.)
        for w in seen[..6].windows(2) {
            assert!(w[1].0 > w[0].0 && w[1].1 >= w[0].1, "{seen:?}");
        }
        assert!(seen[5].1 > seen[1].1, "{seen:?}");
        assert_eq!(seen[7].0, seen[6].0, "stops on release: {seen:?}");
    };
    let below = |h: &Harness<'_, App>| egui::pos2(300.0, h.ctx.content_rect().bottom() - 2.0);

    let (_dir, mut harness, _text) = big_app("autoscroll-viewer");
    let from = viewer_pos(&harness, "big.c", 2, 5.0);
    let rest = below(&harness);
    check(drag_and_rest(&mut harness, from, rest));

    let text: String = (0..300).map(|i| format!("int v{i:03};\n")).collect();
    let dir = project("autoscroll-editor", &[("src/long.c", &text)]);
    let mut harness = app_on(&dir, &["src/long.c"]);
    let rect = harness.get_by_label("Editor: long.c").rect();
    let from = rect.min + egui::vec2(80.0, 30.0);
    let rest = below(&harness);
    check(drag_and_rest(&mut harness, from, rest));
}

#[test]
fn find_and_go_to_line_in_the_viewer() {
    let (_dir, mut harness, _text) = big_app("viewer-find");
    harness.get_by_label("Viewer: big.c").click();
    harness.run_steps(1);

    // Ctrl+F finds and selects the match.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::F);
    harness.run_steps(2);
    harness.get_by_role(Role::TextInput).type_text("line 010");
    harness.run_steps(2);
    let sel = |h: &Harness<'_, App>| the_doc(h.state()).view.as_ref().unwrap().sel;
    assert_eq!(sel(&harness), (200, 208));
    assert!(harness.query_by_label("1 / 1").is_some());
    harness.key_press(Key::Escape);
    harness.run_steps(2);
    assert!(the_doc(harness.state()).find.is_none());
    assert_eq!(active(&mut harness), ("big.c".into(), 208));

    // Ctrl+G 150 scrolls down to line 150; Back returns.
    harness.key_press_modifiers(Modifiers::CTRL, Key::G);
    harness.run_steps(2);
    harness.get_by_role(Role::TextInput).type_text("150");
    harness.key_press(Key::Enter);
    harness.run_steps(3);
    assert_eq!(active(&mut harness), ("big.c".into(), 149 * 20));
    assert!(the_doc(harness.state()).scroll.y > 0.0, "scrolled down");
    back(&mut harness);
    assert_eq!(active(&mut harness), ("big.c".into(), 208));
    assert_eq!(
        the_doc(harness.state()).scroll.y,
        0.0,
        "the view is back at the top"
    );
}

#[test]
fn go_to_line_in_the_editor() {
    let dir = project("goto-line", &[]);
    let mut harness = app_on(&dir, &["src/main.c"]);
    focus_editor(&mut harness);
    let before = the_doc(harness.state()).cursor_char;
    harness.key_press_modifiers(Modifiers::CTRL, Key::G);
    harness.run_steps(2);
    harness.get_by_role(Role::TextInput).type_text("6");
    harness.key_press(Key::Enter);
    harness.run_steps(3);
    let text = text(&harness);
    let line6 = text.find("#define LED_PIN").unwrap();
    assert_eq!(the_doc(harness.state()).cursor_char, line6);
    back(&mut harness);
    assert_eq!(the_doc(harness.state()).cursor_char, before);
}

#[test]
fn binary_and_huge_files_show_a_placeholder() {
    // A binary file opens read-only, with no text: just "(binary)".
    let dir = project("binary", &[("blob.bin", "ab\0cd")]);
    let mut harness = app_on(&dir, &[]);
    let id = harness
        .state_mut()
        .open_file(&dir.join("blob.bin"))
        .unwrap();
    harness.run_steps(2);
    let doc = &harness.state().docs[&id];
    assert_eq!(doc.placeholder.as_deref(), Some("binary, 5 bytes"));
    assert!(doc.read_only() && doc.text.is_empty());
    assert!(harness.query_by_label("(binary, 5 bytes)").is_some());
    harness.state_mut().close_doc(id);

    // Files over the hard limit open unread (a sparse file: no disk space used).
    let huge = dir.join("huge.log");
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(300 << 20)
        .unwrap();
    let id = harness.state_mut().open_file(&huge).unwrap();
    harness.run_steps(2);
    let doc = &harness.state().docs[&id];
    assert!(doc.read_only() && doc.text.is_empty() && doc.lsp_lang().is_none());
    assert!(
        harness
            .query_by_label("(file size 300 MB is above limit of 128 MB)")
            .is_some()
    );
}

#[test]
fn selection_drags_turn_back_at_the_top_at_once() {
    // Holding the pointer above the top after reaching it must not pile up
    // scrolling: turning back down scrolls on the next frames.
    let text: String = (0..300).map(|i| format!("int v{i:03};\n")).collect();
    let dir = project("autoscroll-turn", &[("src/long.c", &text)]);
    for (big, label) in [(false, "Editor: long.c"), (true, "Viewer: long.c")] {
        let mut cfg = Config::default();
        if big {
            cfg.big_file_mb = 0.001;
        }
        let mut harness = app(cfg, History::in_memory(), Some(&dir), &["src/long.c"]);
        let from = harness.get_by_label(label).rect().min + egui::vec2(80.0, 300.0);
        let screen = harness.ctx.content_rect();
        harness.hover_at(from);
        harness.run_steps(1);
        harness.event(button(from, true));
        harness.run_steps(1);
        let mut rest = |y: f32, frames: usize| {
            harness.hover_at(egui::pos2(300.0, y));
            harness.run_steps(frames);
            the_doc(harness.state()).scroll.y
        };
        assert!(rest(screen.bottom() - 2.0, 4) > 0.0, "{label}: down");
        assert_eq!(rest(screen.top() + 2.0, 10), 0.0, "{label}: up to the top");
        assert!(
            rest(screen.bottom() - 2.0, 2) > 0.0,
            "{label}: back down at once"
        );
    }
}

#[test]
fn pointer_gone_is_held_back_during_a_drag() {
    use egui::Event;
    let gone = || Event::PointerGone;
    let moved = || Event::PointerMoved(egui::pos2(1.0, 2.0));
    let (press, release) = (
        button(egui::Pos2::ZERO, true),
        button(egui::Pos2::ZERO, false),
    );
    let run = |events: Vec<Event>, down: bool, left: &mut bool| {
        let mut events = events;
        super::hold_pointer_gone(&mut events, down, left);
        events
    };
    let mut left = false;
    // Not dragging: passed on.
    assert_eq!(run(vec![gone()], false, &mut left), [gone()]);
    // Pressed this frame, then gone: held until the release.
    assert_eq!(
        run(vec![press.clone(), gone()], false, &mut left),
        std::slice::from_ref(&press)
    );
    assert!(left);
    assert_eq!(run(vec![], true, &mut left), []);
    assert_eq!(
        run(vec![release.clone()], true, &mut left),
        [release.clone(), gone()]
    );
    assert!(!left);
    // Back inside before the release: nothing to send.
    run(vec![gone()], true, &mut left);
    assert_eq!(
        run(vec![moved(), release.clone()], true, &mut left),
        [moved(), release]
    );
}

#[test]
fn selection_drags_keep_scrolling_when_the_pointer_leaves_the_window() {
    // winit reports leaving the window as PointerGone, even mid-drag; with
    // it held back, egui keeps the last position and the drag goes on.
    let text: String = (0..300).map(|i| format!("int v{i:03};\n")).collect();
    let dir = project("autoscroll-gone", &[("src/long.c", &text)]);
    let mut harness = app_on(&dir, &["src/long.c"]);
    let from = harness.get_by_label("Editor: long.c").rect().min + egui::vec2(80.0, 30.0);
    let edge = egui::pos2(300.0, harness.ctx.content_rect().bottom() - 1.0);
    harness.hover_at(from);
    harness.run_steps(1);
    harness.event(button(from, true));
    harness.run_steps(1);
    harness.hover_at(edge);
    harness.run_steps(1);
    let mut events = vec![egui::Event::PointerGone];
    let mut left = false;
    super::hold_pointer_gone(&mut events, true, &mut left);
    harness.input_mut().events.extend(events);
    let scroll = |h: &Harness<'_, App>| the_doc(h.state()).scroll.y;
    // (egui still has the position on the frame PointerGone arrives.)
    harness.run_steps(2);
    let (before, cursor) = (scroll(&harness), the_doc(harness.state()).cursor_char);
    harness.run_steps(4);
    assert!(scroll(&harness) > before + 100.0, "keeps scrolling");
    assert!(
        the_doc(harness.state()).cursor_char > cursor,
        "and selecting"
    );
}
