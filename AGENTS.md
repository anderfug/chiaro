# AGENTS.md — Chiaro

Context, plan and conventions for agents (and humans) working on this repo.
User-facing docs live in `README.md`.

## Goal and scope

A lightweight desktop editor for **C11 microcontroller projects**, mainly the
**Raspberry Pi Pico** with pico-sdk and CMake (`CMAKE_C_STANDARD 11`), plus simple Makefile projects.
C++ files are supported too (C++ grammar highlighting, clangd).

- **In scope:**
  - file tree, tabs, highlighting, smart indentation
  - code intelligence from clangd: diagnostics, completion, parameter hints, and next navigation
  - later, git awareness
- **Out of scope:** build and flash buttons. The user builds and flashes from a separate terminal. CMake/Makefile files are read only to produce `compile_commands.json` for clangd.
- **It's a private hobby project:** prefer short, readable code over production-grade robustness. Don't add atomic writes, defensive handling of states that can't really happen, guards against races nobody would notice, or polish logic. Fix a race only if it causes a visible bug (like the stale signature reply or the fallback completion). Keep data safety: files autosave, and the unsaved-changes prompts remain for when a save fails.

## Platforms

- **Primary:** Linux (`x86_64-unknown-linux-gnu`). All development and testing happens here.
- **Secondary:** the code must compile for **Intel macOS** (`x86_64-apple-darwin`, 10.15+).
  - Build on a Mac (natively, or `--target x86_64-apple-darwin` on Apple Silicon). Linux → macOS cross-compiling isn't supported, because tree-sitter compiles C via the `cc` crate and needs Apple's SDK.
  - Keep platform code small and behind `#[cfg(target_os = "macos")]`.

## Key decisions

- **Rust + egui/eframe**: pure Rust, no system GUI libraries. A C + GTK4 version was dropped, because shipping GTK on macOS (dylib bundling, signing) is too painful.
- **No C parsing of our own for semantics.** Diagnostics, completion and signature help come from **clangd over LSP**, fed `compile_commands.json`. tree-sitter is used only for highlighting and the project-symbol scan.
- **Pico:** clangd gets `--query-driver=<dir of arm-none-eabi-gcc>/arm-none-eabi-*,…` plus every compiler named in the compile database (resolved with `which`), so newlib/system headers resolve.
- **Makefile projects:** `compile_commands.json` is generated in the **project root** by parsing `make -n -B -k -w` (`makedb.rs`). No Bear or compiledb dependency. CMake wins when both build files exist.
- **pico-sdk is optional:** only pico-sdk projects need it, at the CMake configure step.
- **Include errors** (`code == "pp_file_not_found"` or a "file not found" message) get a whole-line tint.
- **User files:**
  - `config.toml` (global) and `<root>/.chiaro_config.toml` (project) are the user's. The Settings window and the theme menu change only the keys whose values changed, via `toml_edit`, so comments stay.
  - `history.toml` (data dir) is app-written: recent projects and their open tabs.

## Architecture

```
src/
  main.rs          entry; CLI: chiaro [PROJECT_DIR] [FILES...] (no dir → last project)
  app/mod.rs       App state, new, frame layout (eframe::App::ui), project switching +
                   history, open/save/close docs, shortcuts
  app/clangd.rs    clangd lifecycle, debounced didChange (300 ms), DIAGNOSTICS_HOLD (2000 ms),
                   completion/signature requests and replies
  app/configure.rs BuildSystem; CMake / Makefile configure job (one background thread)
  app/git_ui.rs    git commands: Git menu, branch menu (status bar) with per-branch submenus,
                   New/Rename Branch and Delete Branch dialogs, Commit dialog, the background
                   git job (`GitJob`), auto-stage, init, after_git_change
  app/search_ui.rs Find in Project modal (Ctrl+Shift+F/R): background search, hits, replace
  app/settings_ui.rs Settings window (⌘/Ctrl+,): Global / This project scopes, Form, save,
                   Use global settings, apply_settings
  app/files_ui.rs  file-tree actions: New File/Folder, Rename (= move), Delete dialogs; tabs
                   and clangd follow moves
  app/ui.rs        menus, banner, status bar, file tree, log panel, unsaved-changes dialogs,
                   egui_dock TabViewer
  app/icons.rs     file tree icons painted with shapes (folder, page, gear), colour per type
  app/tests.rs     egui_kittest UI tests
  editor/mod.rs    TextEdit + highlight layouter; gutter in the left margin; squiggles;
                   diagnostic hover logic; completion keys/ghost text; indent key interception
  editor/find.rs   find/replace bar (Ctrl+F/R): open/show, cached matches, highlights
  editor/view.rs   read-only viewer (outside the project, big files): visible rows only,
                   line index, selection, copy
  editor/popups.rs diagnostic popup, completion list, parameter hint
  completion.rs    pure: parse clangd completion replies, project-first ranking, fuzzy
                   refilter, accept (`()` for functions, cursor after it without params), ghost suffix; Session/Trigger
  navigation.rs    pure: NavPos, Back/Forward History, parse_location (definition reply)
  signature.rs     pure: parse signature help (UTF-16 label offsets → bytes, active param),
                   doxygen \brief summary + \param texts; Trigger
  git.rs           git CLI: head_text (the file in HEAD), status (branch + FileStatus per
                   file, Change per entry), run (any command, stdin), branches,
                   remote_branches, rollback,
                   branch_name_error, stage/unstage, log (LogEntry), run_remote (no login
                   prompts), remotes; pure: parse_log, parse_status, hunks (similar line diff), Hunk/Kind, old_text,
                   revert
  search.rs        pure text search: find_all, next_match, replace_all; search_project (no index),
                   replace in files on disk
  symbols.rs       names declared in the project's C/C++ files (tree-sitter); background scan
  lang.rs          Lang::{C, Cpp} of a path (`.h` follows the project), LSP languageId
  indent.rs        pure smart indent: newline, tab, shift_tab, close_brace, backspace,
                   reindent, toggle_comment → Edit;
                   matching_bracket; small C lexer `scan()`
  highlight.rs     tree-sitter-c/-cpp highlighting → byte spans → egui LayoutJob; Theme palette
  undo.rs          pure undo/redo history: text-only steps, typing grouped (1 s, same place)
  diagnostics.rs   Diagnostic, LineIndex (LSP UTF-16 ↔ byte), char/byte helpers
  document.rs      open file: text, dirty (hash), LSP version, layout cache, editor state
  project.rs       lazy file tree, notify watcher (files + `.git` activity), walker; Filter
                   (config hidden/ignored); `Project::git` (git status), `git_log`
  makedb.rs        `make -n` dry run → <root>/compile_commands.json; compilers_in_db()
  toolchain.rs     find clangd/cmake/make/arm-none-eabi-gcc (--version check), query-driver
                   globs, macOS login-shell env import
  config.rs        config.toml + the project's .chiaro_config.toml (with_project); save_global,
                   save_project, remove_project (toml_edit, changed keys only); GLOBAL_ONLY; load_toml
  history.rs       history.toml: recent projects (RECENT_MAX = 8), last_project(); per-project
                   Session (tabs, cursors, scroll, active tab)
  lsp/transport.rs Content-Length framing; reader/writer/stderr threads
  lsp/client.rs    generic client: request ids, notifications, null replies to server
                   requests; initialize declares completion, signatureHelp, hover, definition
  testutil.rs      (tests only) self-deleting TempDir, fixture copies
fonts/              Hack-Bold.ttf (light-mode keywords) + its license
assets/icon/        app icon (a dompap/bullfinch) in the bundle's sizes; 512x512.png is
                    embedded as the window/dock icon (main.rs)
fixtures/host-c11   plain C11 CMake project (no ARM toolchain needed)
fixtures/pico-blink pico-sdk blink with a deliberately missing header
fixtures/make-c99   plain Makefile project, deliberately missing header
testproject/        the user's own projects for real-world checks (git-ignored; never modify
                    the user's sources there)
```

## Status

| Area | Status |
|---|---|
| Window, file tree, tabs, open/edit/save, autosave (1 s), shortcuts, prompts when a save fails | ✅ |
| Find/replace in file (⌘/Ctrl+F, ⌘/Ctrl+R) and in project (⌘/Ctrl+Shift+F/R), case-sensitive substring | ✅ |
| Error dots in the file tree (open files only), Open Folder in New Window | ✅ |
| Viewer (files outside the project, read-only; files over `big_file_mb`: "(big)", plain, no clangd, editable in the project with Ctrl+S saves): find, select, copy, basic editing; Go to Line (Ctrl+G) everywhere; binary files show "(binary, 12 KB)", files over 128 MB "(file size 300 MB is above limit of 128 MB)" | ✅ verified with a 114 MB log |
| File tree: New File/Folder, Rename/move (also drag and drop), Delete (permanent, asks) | ✅ |
| File tree keyboard: Alt+1/⌘1 focus, ↑/↓, →/← folders (→ into a file's editor), Enter opens; ← at a file's start returns | ✅ |
| tree-sitter highlighting, line-number gutter, dark/light theme | ✅ |
| clangd: diagnostics (squiggles, gutter dots, selectable popup), include-error tint, held new diagnostics | ✅ verified with clangd 21 + pico-sdk + arm-none-eabi-gcc 14 |
| CMake configure banner; Makefile → compile database (regenerated on Makefile save) | ✅ verified on a real Makefile project |
| Smart indentation, `{`+Enter auto-close, Backspace in indentation goes to the previous tab stop, reindent (⌘/Ctrl+L), toggle comment (⌘/Ctrl+/), matching brackets (bold, faint box) | ✅ |
| Completion: ghost text + list, Tab or Enter accepts, Ctrl+Space, `.`/`->`/`#include` paths; project symbols first | ✅ verified on `testproject/pico2-blink` |
| C++: highlighting, symbol scan, clangd, New File types, `public:` reindent | ✅ |
| Signature help: parameter hint popup with doxygen docs | ✅ verified on `testproject/pico2-blink` |
| Go to definition (Ctrl+B), Back/Forward, read-only external files | ✅ verified on `testproject/pico2-blink` (`gpio_put` → pico-sdk `gpio.h`) |
| Theme in `config.toml`, Open Recent, last project reopens, tabs and positions restored | ✅ |
| Settings window: global (`config.toml`) or per project (`.chiaro_config.toml`, only what differs), Use global settings | ✅ tests; screenshot checked (dark and light) |
| Git: change marks against HEAD in the gutter (live), click one (or ⌘/Ctrl+Shift+D) for HEAD's lines with Revert/Copy | ✅ tests; marks seen in the real app, popup not yet tried by hand |
| Git status colours on file tree and tab names (changed, added, untracked, conflict), branch in the status bar | ✅ checked in the real app (dark and light) |
| Git: switch branch and New Branch from the status bar's branch menu; open files reload after git changes them | ✅ tests |
| Git: branch submenus (Checkout, Merge into current, Rename, Delete), remote branches (Checkout makes a tracking branch, Merge into current); conflicting merges are aborted | ✅ tests; screenshot checked |
| Git: running commands show a spinner ("pushing…") in the status bar; Rollback… on a file in the Commit dialog (right-click); status bar messages clear after 10 s | ✅ tests |
| Git: New File stages the new files, renaming a tracked file stages the rename; Git > Create Repository | ✅ tests |
| Git: Commit dialog (⌘/Ctrl+K): all changes with checkboxes (= staged), message, hook errors shown | ✅ tests; screenshot checked |
| Git Log: the bottom panel's second tab lists the current branch's commits (View or Git > Git Log) | ✅ tests; screenshot checked |
| Git: Pull (`--ff-only`), Push (first push creates the remote branch), Fetch; ahead/behind (↑2 ↓1) after the branch; no login prompts | ✅ tests with a local bare remote; real remotes not yet tried |
| Intel macOS build | ⏳ cfg-gated; not yet built on a real Mac |

## Roadmap

Grouped by theme; sizes: small = an afternoon, medium = a day or two, large = several days and needs design. Done and no longer listed: find/replace in file and project, autosave, own undo/redo, toggle comment, tree error dots, new window, file create/rename/move/delete.

### Editor
- **TODO highlight** (small): `TODO` inside comments gets a blue tint (colour or background, both themes); a `TODO` in code or strings is left alone.
  - Post-process `Highlighter::spans`: split `Kind::Comment` spans around each `TODO` into a new `Kind::Todo`, styled in `layout_job`.
  - Maybe also `FIXME`; later, list all TODOs via project search.
- **Hover docs** (small): resting on a function, macro or type shows its signature and docs from `textDocument/hover`.
  - A popup like the diagnostic one (selectable, stays open under the pointer).
  - Reuse `signature::parse_doc` for pico-sdk's raw doxygen.
- **Close other tabs** (small): right-clicking a tab offers "Close Other Tabs" (keep this one, close the rest).
  - Add it in `TabViewer::context_menu` (next to egui_dock's standard Close); push the other ids to `Viewer::close_requests`, so each is saved first like any close.

### clangd fixes and refactoring
- **Quick fixes** (medium): for clangd's "(fix available)", a "Fix: insert ';'" / "Fix: remove #include" button in the diagnostic popup that applies the edit as one undoable step.
  - Declare `publishDiagnostics.codeActionsInline: true` (checked with clangd 21) or ask with `textDocument/codeAction`.
  - The code-action plumbing is the base for the refactors below.
- **Rename refactoring** (large): rename a variable, function, type or macro everywhere it's used, only real uses (not comments, strings or unrelated names), via `textDocument/rename`.
  - Apply the `WorkspaceEdit` to open buffers (undoable) and to closed files on disk, like Find in Project's Replace All.
  - Ideally a preview of the affected files first.
- **Other refactors** (large): whatever clangd offers at the cursor (extract function/variable, inline, swap if branches, …) from a small menu (e.g. Alt+Enter), on top of quick fixes.

### Git
Done: change marks in the gutter and the change popup; status colours in the tree and tabs; branch menu (switch, New Branch) with ahead/behind counts; Commit dialog; Git Log; auto-stage; Create Repository; Pull (`--ff-only`), Push, Fetch (see Conventions > Git). The plumbing is the `git` CLI (not `gix`; avoid `git2`, since libgit2 complicates the macOS build), and the watcher reports `.git` activity (`Changes::git`).

Items:
- **Maybe:** folders tinted when something inside changed (the user chose files only for now); VS Code-style letter badges (M/A/U) after names, which would share the spot with the error dot.
- **More around changes** (medium each): previous/next change navigation; blame on hover; a side-by-side diff of the current file. Inline phantom deleted lines were rejected: egui's `TextEdit` can't show rows that aren't in the text (a tall-row trick makes the cursor and selection N rows tall).
- **More operations** (medium to large): pull with merge or rebase, and resolving merge conflicts in Chiaro (today pulls are `--ff-only` and a conflicting merge is aborted; both are left to the terminal); deleting remote branches; a login/passphrase dialog (today remote commands fail instead of prompting); stash; amend; add to `.gitignore` from the tree.

### Performance
- **Editing large files further** (large): files over `big_file_mb` open in the viewer (`editor/view.rs`), which opens a 114 MB log in about a second (+143 MB RAM: the text and a line index) and does basic editing of big files in the project (about 2–3 ms per key at 50 MB: `String::replace_range` plus shifting the line index). Highlighting, smart indent, Replace, word moves and clangd there would mean growing the viewer into the editor widget (maybe on a rope), since egui's `TextEdit` lays out the whole file as one galley: about 240 B of RAM per byte, and 25–40 ms per MB per frame (measured in release: 1 MB → 24 ms idle frame, 4 MB → 108 ms, 16 MB → 477 ms). The editor's own per-frame work is O(size) too: the layout-cache hash and job clone, line counting for the gutter and cursor, the undo history comparing the text.
  - Find in Project skips files over `big_file_mb`; the symbol scan skips files > 1 MB.
- **Incremental tree-sitter parsing or a rope-based buffer** (`ropey`) (large, only if needed): today every edit re-highlights and copies the whole file, which is fine for Pico-sized files.

### Builds (GitHub Actions)
- **CI and release builds** (small to medium): standard GitHub-hosted runners are free without a minute cap for public repos (this one is), Linux, macOS and Windows alike.
  - On every push: a matrix job runs `cargo fmt --check`, `clippy` and `cargo test` per OS (the clangd tests skip themselves where clangd isn't installed).
  - On a version tag (`v0.1.0`): release binaries attached to a GitHub Release.
  - Targets:
    - **Linux x86_64** on `ubuntu-22.04`: an older glibc than `ubuntu-latest`, so the binary runs on more distros.
    - **Apple Silicon** on `macos-latest` (arm64), the `.app` via cargo-bundle. Not a declared platform yet, but nothing in the code is Intel-specific.
    - **Maybe Windows** on `windows-latest`: all dependencies support it and tree-sitter's C builds with MSVC, but it was never tried. Risk: `canonicalize` gives `\\?\C:\…` paths, which may break matching documents to clangd URIs; CI only proves it compiles.
    - Intel Macs could build on `macos-15-intel` (GitHub's last Intel image, retired around fall 2027), or the two Mac builds could be merged into a universal binary with `lipo`.
  - Downloads are unsigned: macOS Gatekeeper blocks the app until right-click > Open (signing and notarizing needs a $99/year Apple Developer account), and Windows shows a SmartScreen warning.

### Maybe later
- **Tab / Shift+Tab on a multi-line selection:** indent or unindent every touched line (`indent.rs`, like `toggle_comment`). Today Tab replaces the selection.
- **Auto-close pairs:** typing `(`, `[`, `"` or `'` adds the closer, and typing the closer steps over it. Use `scan()` to skip strings and comments.
- **Comment continuation:** Enter inside `/* … */` or `/** … */` starts the next line with ` * `.
- **Go to file:** a fuzzy file-name picker (modal like Find in Project; file list from `project::walker`).
- **Go to symbol in file / in project:** `textDocument/documentSymbol` and `workspace/symbol` in the same picker.
- **Find usages:** Ctrl+B on a definition itself lists usages (`textDocument/references`), like IntelliJ; today clangd jumps to the declaration. The Find in Project hit list can be reused.
- **More history points:** Back/Forward also records tab switches and big cursor moves (today only jumps).
- **Snippet placeholders** for function parameters (`snippetSupport: true` + tab-stop state).
- **Open a single file / "Open With":** `chiaro some/file.c` opens the nearest project above it (`CMakeLists.txt`, `Makefile` or `.git`; else the file's folder) with the file in a tab; a `chiaro.desktop` (`%F`) for Linux. macOS Finder sends files as Apple Events, which winit doesn't pass on, so "Open With" there needs native code; dropping a file on the window (egui `dropped_files`) is a cheap substitute.

## Commands

```sh
cargo run -- fixtures/host-c11 src/main.c     # run on a fixture
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
cargo build --release
```

Dev hooks for scripted checks:
- `CHIARO_SCREENSHOT=out.ppm` (+ `CHIARO_SCREENSHOT_DELAY_MS`, default 3000) saves a screenshot and quits.
  - It's needed on GNOME Wayland, where external screenshot tools see black windows. Convert the output with Python PIL.
  - Occasionally no file appears if the window was never painted (occluded). Rerun, and use `timeout 25`.
- `CHIARO_AUTOCONFIGURE=1` runs the configure step (CMake or Makefile) at startup.
- Run the real app against temp `XDG_CONFIG_HOME`/`XDG_DATA_HOME` so it doesn't touch the user's `config.toml`/`history.toml`.

## Conventions and gotchas

### egui / egui_dock / fonts
- **egui 0.38 API** differs from older docs; check `~/.cargo/registry/src/*/egui-0.38.0` when unsure.
  - `App::ui(&mut self, ui, frame)` replaces `update`.
  - `egui::Panel::left/top/bottom(..).show(ui, ..)`.
  - Use `Id::unique`; `Id::new` is deprecated.
  - `TextEditOutput.response` is a `WidgetAtomResponse`; the inner `Response` is `.response`.
  - `CharIndex`/`ByteIndex` are newtypes.
  - `LayoutSection` requires `wrap_indent`.
- **egui_dock 0.23:** `OnCloseResponse` is at `egui_dock::tab_viewer::OnCloseResponse`. The tab context menu can't show shortcuts; keep the standard one. The tab body style (`Style::from_egui` + zero margin, stroke and rounding) lets the editor fill it edge to edge.
- **App icon:** `main.rs` sets it with `ViewportBuilder::with_icon`. Without it, eframe puts its own egui logo in the macOS dock at runtime (`NSApp.setApplicationIconImage`), even inside a bundle with an `.icns`. The PNG has Apple's template margin (an 824 px rounded square on a 1024 canvas, transparent around it) because the dock shows the image as is.
- **Fonts:** egui is built with `monochrome_emoji_fonts`. egui_kittest panics on missing glyphs: `●`, `Ⓒ` and `→` are missing, so use `•`, `📝`, `⚙`, `📄`, `📁`, `⚠`, `✖` and `>`.
- **tree-sitter-highlight:** for the same node the *later* capture wins, so `EXTRA_QUERY` is appended after the stock C query. The C++ grammar extends C's and its stock query only adds to the C one (as in its `tree-sitter.json`): the C++ query is C + C++ + `EXTRA_QUERY` + `EXTRA_CPP_QUERY`.
- **C or C++** (`lang.rs`): by extension; `.h`/`.inc` are C++ only when `App::cpp_project` is set. That comes from the compile database, not CMakeLists (Pico templates say `project(x C CXX ASM)` even for pure C): `makedb::cpp_in_db` looks for C++ sources inside the root, outside the build dir and outside nested git repos, because pico-sdk compiles its own `new_delete.cpp` into every program. It's recomputed on project open and after each configure; open docs' `lang` follows. clangd itself ignores our `languageId` (checked: forcing `"c"` for `.cpp` changes nothing); it goes by file name and compile command.

### Editor: keys, focus, popups
- **Key interception:** `TextEdit` reads `ui.input().events`.
  - Handlers remove their events *before* `TextEdit::show`, edit the text, and set the cursor with `TextEditState::load/store` + `set_char_range` (`cursor_of`/`set_cursor`).
  - Order: `handle_completion_keys`, then `handle_indent_keys`.
  - `REINDENT` (⌘/Ctrl+L) also fires with Shift held, since egui's `consume_shortcut` ignores an extra Shift; that's fine.
  - Reindent and toggle comment set `Document::pending_reindent` / `pending_comment`, which are applied on the next editor frame. `⌘/Ctrl+/` also matches with Shift held (`/` is Shift+7 on Nordic layouts).
- **Hidden and ignored files** (`project::Filter`, from `config.toml`'s `hidden` and `ignored`, both `.gitignore` patterns via `ignore::gitignore`):
  - The tree (`list_dir`) leaves out only `hidden` (default `.git`). Big and binary files open safely (the viewer), so nothing else needs hiding.
  - Ignored entries (`ignored` patterns, default `build`, `target`, `.cache`, `.idea`, `node_modules`, `.DS_Store`, `.pio`, `.ccls-cache`, `.vs`, `.venv`, `__pycache__`, `*.swp`, `*~`; `build_dir`, anchored to the root; `.gitignore`d files; anything inside an ignored folder) get `TreeNode::ignored`: name and icon in `Theme::ignored` (light: the preprocessor brown). Dotfiles aren't ignored by default: `.clangd` and `.github` are project files. The tree checks `.gitignore` files from the root down to the listed folder, deepest rule first.
  - Find in Project and the symbol scan go through `project::walker`, which skips hidden, ignored and gitignored entries.
  - The watcher refreshes the tree on any change outside `.git`, but asks for a symbol rescan only for changes not matched by `hidden`/`ignored`, so a build doesn't trigger rescans.
- **File tree rows** (`Tree::row` in `ui.rs`) are painted by hand, not `CollapsingHeader` + buttons, so arrows, icons and names line up in columns at every depth (`name_x`). The selected row (the active tab's file) is gray (78 dark / 208 light, a step past egui's hover gray 64 / 220), not egui's blue selection, which the git name colours are hard to read on. Folder open state is egui temp data keyed by path. Icons are shapes (`app/icons.rs`), since the emoji font's are tilted. Rows expose `Role::TreeItem` with the bare name; tabs have the same label, so tests look tree items up by role (`tree_item`).
- **File tree error dots:** painted circles after the name (`ErrorMarks`); a `•` glyph would clash with the tab's unsaved marker. clangd only reports diagnostics for open files.
- **Modals with a text field** (New File/Folder/Rename, Commit, New/Rename Branch, Find in Project, Go to Line) close on Esc or Cancel, not on a click outside (`ui::esc_closes` instead of `should_close`): the click would lose what was typed. It also takes the field's focus, so `esc_closes` gives focus back to the widget that last had it. Yes/no confirmations (Rollback, Delete Branch) still close on an outside click; the unsaved-changes and Changed on disk ones only close through their buttons.
- **Escape:** egui's `Memory::begin_pass` unfocuses on Esc before any widget code runs. While the completion list or the parameter hint is open, the TextEdit's `EventFilter.escape` is set. Esc closes the list first, then the hint (`take_escape`).
- **Clicking a popup** (completion list, diagnostic popup) must not unfocus the editor. While the pointer is over their layer, `surrender_focus_on = Never` is set. Both tricks come from egui's own `CompletionPopup`, which we don't use: it anchors to the whole widget and is synchronous.
- **Line height:** every section gets `TextFormat::line_height` (`config.line_height` × `font_size`); egui centres glyphs in the taller row. Anything painted per row (gutter numbers, ghost text) must be centred on the row rect, not placed at its top.
- **Drag auto-scroll** (`editor::drag_autoscroll`, editor and viewer): while a selection drag holds the pointer within a row of the top or bottom edge, or past it, the scroll area scrolls every frame (faster further out) and requests repaints. Deltas are clamped to the room left: egui doesn't clamp them at once, so resting past the top piled up scrolling and turning back down stalled. Leaving the window mid-drag: winit's CursorLeft becomes `PointerGone`, after which egui has no pointer position (the drag itself goes on), so `App::raw_input_hook` holds `PointerGone` back while a button is down (`hold_pointer_gone`) and sends it after the release. kittest doesn't call `raw_input_hook`; the test runs the filter on its events itself. egui's `TextEdit` alone only scrolls when the pointer moves. TextEdit re-reads the pointer every drag frame, so the selection follows the scroll by itself (one frame behind).
- **Matching brackets:** with the cursor right after a `()[]{}` (else right before one) and no selection, it and its match (`indent::matching_bracket`, on `scan()`'s brackets, so strings and comments are skipped; none if unbalanced or crossed) are drawn again in Hack Bold over a faint translucent box (white/black alpha), painted over the galley like ghost text, so the layout cache is untouched. Focused editor only.
- **Ghost text** is painted over the galley, so it only shows when the cursor is at the end of a line.
- **Diagnostic popup:** this is not an egui tooltip, because tooltips follow the pointer and turn `selectable_labels` off.
  - It's its own `Area`, with state `DiagHover` in egui temp data. It opens after `tooltip_delay` resting on a squiggle or gutter hit box, at a fixed spot below it, showing a snapshot of the messages.
  - It stays open within `DIAG_POPUP_SLACK` of the popup or its target, or during a selection drag that started inside. It closes on typing.
  - TextEdit ignores Copy when its selection is empty, so ⌘/Ctrl+C copies the label selection.
- **Undo/redo is ours** (`undo.rs`, `Document::undo`): egui's undoer stores the cursor with the text, so a selection after an undo dropped the redo history and a resting selection became an undo step. The editor removes ⌘/Ctrl+Z, ⌘/Ctrl+Shift+Z and ⌘/Ctrl+Y before `TextEdit` sees them, and records `(text, selection)` at the end of every frame: cursor moves never make steps; single typed/deleted characters at the same place less than 1 s apart join one step; anything else (paste, Enter, reindent, replace) is its own step.
- **Binary and huge files** (`Document::open`): both open read-only with empty text and `Document::placeholder` set; the viewer shows just that in parentheses, and clangd never sees them (`lsp_lang`).
  - Binary (a NUL in the first 8 KB, `document::looks_binary`, also used by Find in Project): "(binary, 12 KB)". Editing it as lossy UTF-8 and autosaving would corrupt it.
  - Over `MAX_FILE_SIZE` (128 MB): not read at all, "(file size 300 MB is above limit of 128 MB)" (GB from 1 GB). The viewer needs the file in RAM, reading it freezes the window, and f32 coordinates get coarse.
- **Autosave:** `App::autosave` saves dirty docs `AUTOSAVE` (1 s) after their last edit (quietly; a failure retries a second later). Big docs are saved by hand (⌘/Ctrl+S): writing 100 MB stalls the window briefly. Closing an edited big doc always asks (Save / Don't save / Cancel), and so do quitting and switching project (`save_before_closing_all` saves the others, then asks if anything is still unsaved; the dialog names the files). Closing a tab (Ctrl+W or its ✖, via `Viewer::close_requests`), switching project and quitting save first; the "Unsaved changes" modals only appear when a save fails.
- **Find bar** (`editor/find.rs`): drawn above the editor or the viewer in the tab. Its matches are cached per query and `Document::edits` (bumped in `mark_edited`), capped at `MAX_FIND`, so an open bar costs nothing per frame on a big file; the editor's highlight painting still searches afresh, since the text can change earlier in the same frame. egui's unfocused `TextEdit` collapses its selection to the cursor (IME handling), so while the bar has focus the *current match* is the one ending at the cursor; bar moves are jumps with `anchor` and `focus: false` (they scroll just enough, not centre). Esc closes the bar and selects the current match. Match highlights are translucent rects painted over the galley (visible lines only), not layout sections, so the layout cache is untouched.
- **Project search** (`app/search_ui.rs`, `search.rs`): no index; each query change starts a fresh walk (`project::walker`; files over `big_file_mb` (`Filter::big_limit`), binary or non-UTF-8 skipped) on a thread, open docs searched in their buffers, capped at `MAX_HITS`. Replace All finds every match (uncapped, synchronously) and replaces at once, no confirmation: it edits open buffers (autosave writes them) and rewrites closed files directly. egui keeps last frame's modal layer for one more frame and drops focus behind it, so a focusing jump made from the modal is re-applied the next frame.
- **The viewer** (`editor/view.rs`): files outside the project root, big files (over `big_file_mb`, "(big)" in the tab), binary and huge ones get a `Document::view` in `open_file`, and `TabViewer::ui` shows them in the viewer instead of the editor. Big files in the project are `View::editable`; `read_only()` is `view` without `editable`.
  - The viewer indexes line starts once (bytes and chars, so char↔byte is a binary search plus one line: `Document::byte_of_char`/`char_of_byte`) and lays out only the visible rows, one `LayoutJob` each via `highlight::layout_job`; tree-sitter spans are computed once at open (none for big files). Lines over 10k chars are cut with "…". Rows are placed relative to the top of the view in f64: with 1.6 M rows the content is ~31 M px tall, and `origin.y + line * row_h` in f32 spaced rows unevenly by 1–2 px and hid the last one.
  - One focusable area with the editor's id (`edit_id`), so Alt+1, `focus_editor` and ← to the tree work unchanged; a focus lock filter keeps the arrows. Caret and selection are bytes (`View::sel`): click/drag, Shift+click, double-click word, gutter click/drag for whole lines, arrows/Home/End/PageUp/PageDown (Shift extends), ⌘/Ctrl+A, copy on `Event::Copy`. No diagnostics are drawn.
  - Jumps (`Document::jump`, char indices) work as in the editor, so Go to Definition, Back/Forward, restored tabs, Find in Project hits and Go to Line land in it; it records `cursor_char` and `scroll` for them.
  - Big files never reach clangd: `Document::lsp_lang()` is `None` for them (not `lang = None`, which the C++ refresh and `set_path` would undo), and every didOpen and `is_c_like()` go through it. Ctrl+B in one says so in the status bar. Find in Project leaves their buffers out.
  - `Document::save` refuses read-only docs; they get `Theme::read_only_bg` (yellow tint) in the viewer and, via `TabViewer::tab_style_override`, on their tab. Editable ones get `Theme::big_bg` (blue).
  - **Editing** (editable only): `edit_keys` takes typed text, paste, cut, Enter (keeps the line's leading whitespace), Tab (spaces), Backspace/Delete and ⌘/Ctrl+Z/Shift+Z/Y out of the input before anything else sees them. Every change goes through `View::edit`, which updates the line index incrementally (starts inside the range go, new ones come in, later ones shift). Undo is an edit log (`Step`: at, removed, inserted, selection before), typing and single deletes at the same place within 1 s joined, not `undo.rs`'s whole-text snapshots. `mark_edited` doesn't hash big docs (always dirty after an edit). No Replace in the find bar (`view.is_some()`), no smart indent, reindent or comment toggle.
- **Status bar message** (`App::status`): set with `set_status` (never assigned directly: that restarts the timer, even for the same text), cleared `STATUS_TIMEOUT` (10 s) after it was last set (`expire_status`; it schedules a repaint for then). Anything worth keeping also goes to the Output log.
- **Go to Line** (Ctrl+G, also on macOS: ⌘G is Find Next there): a small modal (`go_to_line_modal`); Enter is a focusing jump to the line start (`Document::line_start_char`), recorded for Back.
- **Jumps:** `Document::jump` is applied by the editor on its next frame: cursor (and `anchor` selection) set before `TextEdit::show`, focus requested if `focus`. A focusing jump centres it instantly (`scroll_to_rect_animation` with `ScrollAnimation::none()`; plain `scroll_to_rect` animates); Back/Forward restore the exact `ScrollArea::scroll_offset`. kittest steps 0.25 s by default, which hides animations: the scroll test uses `with_step_dt(1/60)`. The editor records `Document::scroll` every frame for `NavPos`.
- **Navigation keys** are consumed in `App::shortcuts` before the editor runs: `BACK`/`FORWARD` are Alt+arrows (browser style; GNOME takes Ctrl+Alt+arrows for workspaces), ⌃⌘+arrows on macOS (⌥+arrows move by word there), plus the mouse's back/forward buttons. Brackets were dropped: they're AltGr chords on Nordic layouts.
- **File operations** (`app/files_ui.rs`, helpers in `project.rs`): the tree's context menus and drag and drop produce a `TreeAction`; dialogs are one `FileDialog` modal. Rename takes a root-relative path, so it also moves. `move_path` saves dirty docs under the path first, renames, then each doc gets `set_path` plus didClose/didOpen under its new uri. Delete is permanent (`remove_dir_all`) and closes tabs unsaved. After each change the tree is refreshed at once (the watcher comes later) and `App::reveal` opens the folders down to the new item and scrolls to it. Drag: rows (`Sense::click_and_drag`) set a `PathBuf` payload (`dnd_set_drag_payload`); folder rows, the project name and the empty space below the tree are drop targets. In kittest, drag with `PointerButton` events and `hover_at` steps in between. Back/Forward entries for moved or deleted files just fail to open. New File's `FileType` dropdown (default C file + header) names the files from a base name and fills them (`project::header_text`/`source_text`); all targets are checked before any is created, and the cursor lands between the header's guard lines. kittest finds the dropdown by `Role::ComboBox` (it has no label, only a value).
- **File tree keys:** the tree has one focus target, `tree_id()` (registered with `Sense::focusable_noninteractive` over the scroll area); rows aren't focusable. Clicking a row or Alt+1/⌘1 (`FOCUS_TREE`, `toggle_tree_focus`) focuses it. While focused, `set_focus_lock_filter` claims the arrows (else egui's `Memory::begin_pass` moves focus to other widgets on them). `tree_keys` runs before the tree is drawn, on last frame's visible rows (`App::tree_rows`); the cursor (`App::tree_cursor`) is outlined only while focused. Enter on a file opens it (focus stays); → opens it and focuses its editor (`focus_editor`: an editor without a saved cursor gets one at 0, since egui's `cursor_at_end` would put it at the end). A fresh ← in the editor with the cursor at 0 and nothing selected goes back to the tree (`left_out_of_editor`, in `shortcuts`); egui sets `repeat` itself from whether the key is still down, so holding ← to reach the start stops there (tests must send key releases, or the next press counts as a repeat). egui-winit only holds back text for Ctrl/Cmd, so Alt+1 also delivers the text "1" in the same frame; `shortcuts` drops the frame's `Event::Text` events, or the editor focused by the toggle would type it. kittest gives each `harness.event` its own frame, so the test pushes both via `input_mut()`.
- **Parameter hint:** a non-interactive `Area` above the cursor (below if the completion list flipped above).

### clangd / LSP
- **Paths:** documents are matched to server URIs by **canonical** path. The project path may go through a symlink, so compare canonical paths.
- **Request pattern** (completion, signature help, definition):
  - The editor sets `Document::*_wanted`.
  - `App::request_*` sends it with one request in flight (`completion_req`/`signature_req`); newer wants overwrite. Replies (`LspEvent::Response`) are matched by those ids only.
  - It waits until clangd is ready.
  - `request_at` calls `send_pending_change`, which flushes didChange first, bypassing the 300 ms debounce; the diagnostics hold still applies.
- **Completion:**
  - `update_completion` opens, refreshes or closes the `Session` from this frame's `Event::Text`.
  - clangd fuzzy-matches (`gpio_p` → `check_gpio_param`), so the local refilter is a subsequence match too.
  - With `--header-insertion=never`, only symbols visible through the file's includes are offered. Nothing appears inside comments or strings.
- **Fallback completion:** a request sent before clangd has built the file's preamble gets its fallback reply: every identifier in the file, no headers (only `__PRETTY_FUNCTION__` for `pr`; `main`, `x`, `y`, `p`, … after `p.`, with `main` ranked first as a project symbol). `Document::built` is cleared on didOpen and set by the first publishDiagnostics; `request_completion` leaves a doc's wanted request waiting until then. (An earlier version showed the fallback reply and re-requested once built: the test could still see and accept the fallback list under load.)
- **Ranking:** clangd doesn't say which header a suggestion comes from, so `symbols.rs` collects names *declared* in project files (file-tree filters, > 1 MB skipped), plus the current doc's unsaved names (`Document::declared_names`, cached by hash).
  - Ranking by "included with quotes" was rejected, because pico-sdk is included with `""` too.
  - The partition happens before truncating to `MAX_ITEMS`.
  - Rescans happen on open and on watcher add/remove/rename (a new scan replaces the receiver of a running one); a save updates that file's entry.
- **Signature help:**
  - Requested when `(`/`,` is typed, after a *function* was accepted (cursor right after its `(`), and on every text change or cursor move while the hint shows.
  - clangd answers `null` outside a call, which closes the hint, so there's no paren matching of our own.
  - A reply whose cursor or document version is stale is dropped, and re-requested if a hint is showing.
  - Capabilities declare `labelOffsetSupport` (so parameter labels are always offsets; string labels aren't handled) and `activeParameterSupport`.
  - pico-sdk docs arrive as raw doxygen (`\brief`, `\ingroup`, `\param`); `signature::parse_doc` cleans them up.
- **"(fix available)"** is appended by clangd itself whenever it has a fix-it. The edits only arrive with `publishDiagnostics.codeActionsInline: true` (checked with clangd 21: `insert ';'`, `remove #include directive`) or via `textDocument/codeAction`. Not used yet; see the roadmap.
- **unused-includes on `pico/stdlib.h`** is a false positive: it's an umbrella header without IWYU export pragmas. Users can set `hide_unused_includes = true` in `config.toml` (drops diagnostics with code `unused-includes` in `poll_lsp`), or use a `.clangd` `Diagnostics: Includes: IgnoreHeader`.

### Indentation (`indent.rs`)
- **Reindent style:**
  - brace depth × `tab_width`
  - `case` one level inside `switch`, with its body +1
  - braceless control headers +1
- **Left alone:**
  - preprocessor lines and continuations
  - block-comment continuation lines
  - `paren_depth > 0`
  - statement continuations: the previous code line doesn't end in `; { } : ,`
- Keep `reindent(reindent(x)) == reindent(x)`.
- **Auto-close on Enter** adds `}` only when the `{` ends the line, is a code brace (per `scan`), and the file's brace balance is > 0.
- `close_brace` steps over a lone `}` on the next line when the balance is ≤ 0, so a habitual `}` isn't doubled.
- **Backspace** (`indent::backspace`) with only spaces before the cursor deletes back to the previous tab stop (one level, the mirror of Tab). Anything else (column 0, a selection, text or a tab before the cursor) is egui's ordinary Backspace: the editor only takes the key when the rule applies, and only as the frame's first input (it's decided on the frame's starting text).

### Config, history, theme
- **Settings** (`config.rs`, `app/settings_ui.rs`):
  - `App::global` is `config.toml` (it holds the file path; only it writes). `App::cfg` is what's in effect: `global.with_project(root)` (the project file's keys over global; `GLOBAL_ONLY` keys, the tool paths and `theme`, are dropped with a warning), recomputed in `open_project`, which also sets `Toolchain::set_query_driver` and the editor `Theme` (`editor_theme`).
  - Writing (`write_keys`): `toml_edit` on the file as it is now; only keys whose values changed are set (a changed value keeps its comments) or removed (an option back to `None`). A comment right above a removed key goes with it (toml_edit counts it as the key's). `save_project` writes the keys where the project differs from global and removes keys now equal to global; with nothing left it deletes the file. `font_size`/`line_height` are `f64` so they're written as typed (`1.4`, not `1.399…`).
  - The window: a scope switch (Global / This project; it opens on This project when the file exists). The form (`Form`, lists one entry per line) starts from `global` or `cfg` and leaves out the tool paths and `query_driver` (set by hand in the files) and the theme (the Settings menu), so it has nothing global-only. Section headers are bigger text (light mode's strong text is as dark as plain). Fields are `FIELD_WIDTH` wide; each widget cell claims that width (`set_min_width`), since a grid cell only offers last frame's column width. In the project scope, keys that differ from global (recomputed every frame) have their names in git's modified blue (`Theme::git_color`) and a Reset button. Esc/Cancel close it (`esc_closes`).
  - `apply_settings` after a save: font, line height and tab width apply at once (the layout-cache key includes font size and row height); `hidden`, `ignored`, `build_dir` and `big_file_mb` reopen the project (`request_open_project`: saves, restores tabs, rebuilds the filter and the tree, restarts clangd).
  - Hand edits to either file take effect when the project is next opened (no watcher).
- **Theme:**
  - `App::new` applies `cfg.theme`. The Settings menu's radios call `Config::save_theme` on `App::global` (`save_global` with the theme changed).
  - `App::ui` rebuilds `highlight::Theme` when `dark_mode` changes, and the layout cache key includes `theme.dark`.
  - egui_kittest forces its own theme after `App::new`, so tests can't check the theme applied at startup.
  - **Palettes** (`Theme::color`): dark is VS Code Dark+, light is Xcode's Default (Light) with its "system" colours (we can't tell project symbols from SDK ones). Builtin types (`@type.builtin`) are keyword-coloured in light, character literals (`@string.char`) number-coloured, and function declaration names (`@function.declaration`) get their own colour. Light mode draws keywords and builtin types in bold (`Theme::font_for`): `fonts/Hack-Bold.ttf` is bundled and registered in `App::new` as family `highlight::BOLD_FAMILY`, since egui ships only Hack Regular. Hack Bold has the same advance width, so the grid stays aligned.
  - **Light-mode text:** `App::new` tweaks only the light style: `FontColorTransferFunction::Gamma(0.6)` (egui's light default `Off` draws thin, grayish glyphs) near-black `noninteractive`/`inactive` widget text (egui's are gray 80/60), panels at gray 252 (egui: 248) next to the white editor, and windows (dialogs, menus, popups) at gray 240, so their white text fields stand out.
- **History:**
  - `open_project` records the root in `history.toml`.
  - **Sessions:** `save_session` (on quit via `on_exit`, and in `open_project` before switching) stores the open tabs in dock order with canonical paths (CLI paths may be relative to the start dir), `cursor_char`, `Document::scroll` and the active tab. `open_project(root, restore)` then reopens them with `go_to` jumps (exact scroll; only the active one focuses). `App::new` passes `restore = false` when files are given on the command line. Sessions are kept only for projects in `recent`; missing files are skipped.
  - With no project argument, `App::new` opens `history.last_project()`.
  - Open Folder… and Open Recent go through `request_open_project`, which saves everything first (`open_project` clears all docs) and shows the unsaved-changes modal only if a save fails.
  - Open Folder in New Window… just starts another `chiaro <dir>` process (`current_exe`); the processes share nothing but `history.toml` (last writer wins).

### Git
- **HEAD text** (`git::head_text`): `git -C <dir> show HEAD:./<name>`; staged-but-uncommitted files give `""` (all added); untracked, outside a repo or no git give `None` (no marks). Read synchronously into `Document::git_base` on open (editor docs only, not the viewer), after a move, and for every doc when the watcher reports `.git` activity (any create/remove/rename in `.git` outside `objects`, e.g. `index.lock` → `index` on commit). Only a `.git` inside the project root is watched.
- **Reload from disk** (`Document::reload_from_disk`, `App::reload_doc`/`reload_changed_docs`): after Chiaro's own git commands, and `GIT_SETTLE` (300 ms) after the last `.git` activity (`settle_git`; not while Chiaro's git job runs: git takes `index.lock` before it rewrites the work tree, and a file caught mid-checkout looked deleted, closing its tab, or cut off). Each doc remembers its file's size and mtime (`Document::disk`, set on open, save and reload); `changed_on_disk` compares that stamp, then (editor docs) the text, so a touched but equal file is unchanged. Changed and unedited: the new text (undo history reset, so an undo can't bring the old branch's text back for autosave to write); gone: the tab closes; viewer docs, and files now binary or over `big_file_mb`: `Reload::Reopen` (closed and opened again through `open_file`, the active tab kept). Changed with unsaved edits: `disk_conflict`, and the "Changed on disk" modal (`disk_conflict_modal`) asks: Load from disk (`discard_edits` + reload) or Keep my version (`keep_mine` + save). **Writes never go over a changed file:** `write_doc` checks `changed_on_disk` first and raises the same conflict instead (autosave skips conflicted docs), which also covers edits typed while a pull or switch runs and files rewritten by other programs (the watcher doesn't report writes).
- **Hunks** (`Document::git_hunks`): `similar` line diff of the buffer against `git_base`, cached by `Document::edits`; adjacent delete + insert merge into one Modified hunk. Line ranges, and rows == lines (no wrap).
- **Marks** (`paint_changes`): a 3 px bar at the gutter's right edge, green/blue (VS Code colours, `change_color`) along added/modified lines; for deleted lines a grey one (the file tree arrows' colour), half a row tall, centred on the boundary where they were. The diagnostic gutter hover box stops 8 px short of them.
- **Change popup:** each mark is a click target (`ui.interact` after `TextEdit::show`, so it wins) named "Change at line N". It senses drags too: egui's hit test picks the top click and the top drag widget separately, and the `TextEdit` under it (click and drag) would otherwise move the cursor on the press. `ChangePopup` (egui temp data) lies over the lines below the change (its top on the row edge right below the change, or at a deletion's boundary; the same for every kind), with Revert and Copy on top and HEAD's lines (selectable) under them, lined up with the editor's text column (`CHANGE_TEXT_MARGIN` + the frame's margin and stroke) and rows: they're laid out with `highlight::layout_job` (the editor's font and row height), and the space between the buttons and the lines (`ChangePopup::pad`) is grown from where the first line landed last frame until it sits on a row edge (settles on the second frame); typing, scrolling, Esc or a click elsewhere closes it. A click on a mark leaves the editor focused (typing goes on): last frame's mark hit boxes (egui temp data, `change-marks`) count as popup area for `surrender_focus_on = Never`, like the other popups. Revert sets `Document::pending_revert`, applied next frame before `TextEdit` (one undo step).
- **Status** (`git::status`): `git -C <root> --no-optional-locks status --porcelain=v1 -z -b --untracked-files=all`, paths joined to `rev-parse --show-toplevel` (the repo may be above the root). `--no-optional-locks` is required: a plain `git status` refreshes the index (`index.lock` → `index`), the watcher reports that as `.git` activity, which would run it again, forever. Synchronous (~2 ms) into `Project::git` on project open, on watcher `scanned || git` changes, after every save (`App::write_doc`: the watcher reports only creates, removes and renames, not writes) and after Replace in closed files. A repo above the root still refreshes on saves, not on commits (only a `.git` inside the root is watched).
- **`FileStatus`** (`parse_status`): any `U`, `AA` or `DD` → Conflict; `??` → Untracked; other `D` → left out (deleted files aren't shown); `A` in X → Added; anything else (`M`, `R`, `T`, …) → Modified. Rename/copy entries (`R`/`C` in X, or in Y for a work-tree rename after `git add -N`) are followed by the old path (`Change::from`). Branch from the `## …` header (`main...origin/main` → `main`, `No commits yet on main` → `main`, detached → `HEAD (detached)`), shown after the root in the status bar.
- **Colours** (`Theme::git_color`, IntelliJ's scheme): modified blue, added green, untracked red-brown, conflict the error red. File names only (folders aren't tinted). In the tree the git colour comes before the ignored and the selected colour, except untracked files in an ignored place, which keep the ignored colour (a build folder not in `.gitignore` would turn all red). Tab titles get the git colour too (by `Document::canonical`); clangd errors don't colour tabs (the tree's error dot and the status bar's count show them).
- **Commands** (`app/git_ui.rs`): reads (status, branches, HEAD text) run synchronously; commands that change things and may take a while (switch, commit: hooks, big checkouts) run as one background job (`App::git_job`, `git::run` on a thread, polled by `poll_git_job`; one at a time, menu items disabled meanwhile). While it runs, the status bar shows a spinner and `GitJob::doing` ("pushing…"), and the old status message is cleared. Its output goes to the Output log, a failure's telling line to the status bar; then `after_git_change` re-reads status and HEAD and reloads changed files. Switching, merging and pulling (`start_after_saving`) first saves every edited file (`save_before_closing_all`) and refuses if one can't be saved; git itself refuses when local changes would be overwritten (its message is shown). New Branch (`switch -c`, from the current commit) checks the name first (`git check-ref-format --branch`, existing branches) and shows the problem in the dialog.
- **Branch menu** (`branch_menu`): the status bar's branch name is a `menu_button` listing Local branches, then Remote ones (`git::remote_branches`: `for-each-ref refs/remotes`, without `origin/HEAD`; as fresh as the last fetch or pull, both of which `--prune`), then New Branch…. Names are monospace, the current one in Hack Bold (the only bold font we have). Each name is a nested `menu_button`, so hovering opens its submenu to the right with what applies: local branches Checkout, Merge into <current> (not on a detached HEAD), Rename…, Delete… (the current branch: only Rename…); remote ones Checkout (`origin/x`: switch to the local `x` if there is one, else `switch --track origin/x`) and Merge into <current> (the way to pull when `--ff-only` can't). Everything is disabled while a git job runs.
  - **Merge** (`GitJob::Merge`): `merge --no-edit` as the git job; if it fails with a merge in progress (`MERGE_HEAD`), the job thread runs `merge --abort` and the status bar says "conflicts merging x: nothing changed; merge it in a terminal" (the user's choice: nothing left half-done).
  - **Rename** (the New Branch dialog with `BranchDialog::rename`): `branch -m`, synchronous; a branch that had an upstream loses it (`--unset-upstream`), so its next Push creates the new name on the remote with `-u` (the old remote branch stays).
  - **Delete**: decided when opened, without parsing git's (possibly translated) messages: `merge-base --is-ancestor x HEAD` fails → a warning that its commits will be lost and Delete Anyway; else "Delete branch x?". Both run `branch -D`.
- **Auto-stage** (`App::stage_new`, `stage_rename`): files made with New File are `git add`ed at once (green, not red); files from the terminal or a build stay untracked. Renaming or moving a tracked file or folder (`tracked`: `git ls-files`, asked before the rename) stages both sides (`git add -A -- from to`), so git records a rename; untracked ones stay untracked. New Folder stages nothing (git has no empty folders). **Create Repository** (Git menu, when the project isn't in a repo) runs `git init` in the root.
- **Commit dialog** (`commit_modal`, ⌘/Ctrl+K or Git > Commit…): every entry of `git status` (`Status::changes`, deleted files too; renames as "new (from old)"; unstaged ones the config hides or ignores, `Filter::excludes`, left out, so a build folder not in `.gitignore` isn't offered) with a checkbox that is "staged": toggling runs `git::stage` (`add -A --`) or `git::unstage` (`restore --staged`, or `rm --cached` before the first commit) at once, plus an All files box. Conflicts can't be checked; nothing in the dialog changes the index while a git job runs. Commit (or ⌘/Ctrl+Enter) needs a message and something staged; it re-stages the staged files still on disk first (a checked file goes in as it is now, edits since included; a partial `git add -p` from the terminal is overridden; staged deletions and renames' old paths are left out, since one path that's in neither the index nor the work tree fails the whole `git add`, and a failure stops the commit), then runs `commit -q -F -` (message on stdin) as the git job. A failure (hook output, missing identity) shows in the dialog, which stays open; success closes it and clears the message, which is otherwise kept while the dialog is closed. `stage`/`unstage` with no paths do nothing (`git add -A` alone would stage everything). **Rollback…** (right-click a row: `container_context_menu` on the row, since the label alone doesn't sense clicks; not for untracked or conflicted files) asks in a second modal, saves edited files, then `git::rollback`: `restore --source=HEAD --staged --worktree` (a deleted file comes back), a rename restores the old path and `rm -f`s the new one, a copy (`status.renames=copies`) only removes the copy, an added file is only unstaged (it stays on disk, untracked); open tabs reload (or close) via `after_git_change`. kittest: the dialog is centred and grows over its first frames, so let it settle before clicking a row.
- **Remote commands** (Git > Pull / Push / Fetch, `GitJob::remote`): run as the git job through `git::run_remote`, which never asks for a login: `GIT_TERMINAL_PROMPT=0`, no `GIT_ASKPASS`/`SSH_ASKPASS`, `-c core.askPass=`, and ssh with `BatchMode=yes` and `ConnectTimeout=15` (via `GIT_SSH_COMMAND`, only when neither `GIT_SSH_COMMAND` nor `core.sshCommand` is set, so a custom ssh setup keeps working); keys in ssh-agent and saved HTTPS credentials still work. Without this, Chiaro started from a terminal let ssh ask for a password or host key on that terminal and wait (checked: plain `git fetch` hung, `run_remote` failed in 70 ms). Login-looking failures (`LOGIN_ERRORS`) put "login needed: run the command once in a terminal" in the status bar; other failures show git's telling line (`summary`: `[rejected]`, then `fatal:`, then `error:`). Pull saves edited files first and is `git pull --ff-only` (diverged branches: git's "Not possible to fast-forward"; merge/rebase in the terminal). Push is `git push`, or for a branch without an upstream `git push -u <origin or the first remote> <branch>`, which creates it on the remote; disabled on a detached HEAD, and all three need a remote. **Ahead/behind** (`Status::upstream`, `ahead`, `behind`, from the `## main...origin/main [ahead 1, behind 2]` header) show after the branch name as `↑1 ↓2` (only non-zero parts) in monospace: the arrows are only in Hack, not in the proportional Ubuntu font (kittest would panic). "Behind" is as fresh as the last fetch, pull or push.
- **Git Log** (`git_log_view`): the bottom panel has two tabs, Output and Git Log (`App::log_tab`, `show_panel`; View > Output Log / Git Log / Hide Bottom Panel, Git > Git Log; configure output switches to Output). `git::log` reads the newest 1000 commits of HEAD (`%h`, author, `%Y-%m-%d %H:%M`, subject; absolute dates never go stale) into `Project::git_log` on open, on `.git` activity and after Chiaro's git commands. Rows are plain labels in fixed-width columns (`show_rows`), not clickable.
- **Change popup keys:** ⌘/Ctrl+Shift+D (`SHOW_CHANGE`, also in the Edit menu) sets `Document::pending_change`; the editor opens the hunk on the cursor's line (for a deletion, the line below or above where it was) like a click. Only this open focuses Revert (`ChangePopup::focus`), so Enter/Space click it (egui's own); `button_keys` locks the arrows and Tab on the focused button (`set_focus_lock_filter`, else egui moves focus out of the popup) and moves between the buttons, wrapping. When the popup closes while one of its buttons had focus (Esc, the shortcut, Revert), the editor gets focus back unless something else took it, and, except after Revert, the selection saved at open (`ChangePopup::restore`, anchor and cursor): egui's unfocused `TextEdit` collapses a selection to its cursor.

### Build system / toolchain
- **Build system:** `App::build_system()` → `BuildSystem::{CMake, Make, None}`, and `run_configure()` dispatches on it. `compile_db_dir()` prefers `<root>/compile_commands.json` over `build/`.
- **Makefile parser:**
  - make runs with `LC_ALL=C`, so "Entering directory" lines aren't translated.
  - `cd X &&` only applies within one recipe line.
  - If a file appears twice, the later entry wins.
- **Tool discovery** runs each candidate with `--version`, to skip broken shims such as pip's `~/.local/bin/cmake`.
- **macOS env import** (`toolchain::import_login_shell_env`) must run before any threads start, because it uses `set_var`.

### Tests
- UI tests (egui_kittest) and the clangd integration test skip their LSP parts when clangd isn't on `PATH`.
- Give each test its own temp dir; tests run in parallel. Use `testutil::TempDir::new(name)` or `TempDir::fixture(name, "host-c11")`: it's removed on drop, even when the test panics.
- App UI tests share helpers in `app/tests.rs` (`project`, `app_on`, `clangd_app`, `step_until`, `type_text`, ...); `step_until` returns whether the condition held, so assert on it.
- **Never** use `Config::load()` / `History::load()` in tests. Use `Config::default()` / `History::in_memory()`, or `load_from(temp path)`, so the user's files are never written.
- **Known flake:** `completion_ranks_project_symbols_first` fails now and then under load (about 1–2 runs in 10 on main as well, the whole run taking ~21 s instead of ~4.5 s: clangd is slow to answer). Rerun before suspecting a change.
- **For timing-sensitive clangd tests,** check that a test fails without the feature (a control run). The ranking test uses `pump_ready` vs `printf` because clangd alone puts `printf` first.
