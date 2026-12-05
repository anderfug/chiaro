# AGENTS.md — cthrough

Context, plan and conventions for agents (and humans) working on this repo.
User-facing docs live in `README.md`.

## Goal

A lightweight desktop editor for **C11 microcontroller projects**, mainly the
**Raspberry Pi Pico** with pico-sdk and CMake (`CMAKE_C_STANDARD 11`).

- Project file tree, tabs, C syntax highlighting.
- Include/import error highlighting, plus general diagnostics.
- Room to grow into completion, function-call suggestions, signature help and go-to-definition.

## Platform targets

- **Primary:** Linux (`x86_64-unknown-linux-gnu`). All development and testing happens here.
- **Secondary:** the code must compile for **Intel macOS** (`x86_64-apple-darwin`, macOS 10.15+).
  - Build on a Mac (natively, or `--target x86_64-apple-darwin` on Apple Silicon). Linux → macOS cross-compiling is not supported, because tree-sitter compiles C through the `cc` crate and needs Apple's SDK.
  - CI (`.github/workflows/ci.yml`) builds the Intel binary on a macOS runner.
  - Keep platform-specific code small and behind `#[cfg(target_os = "macos")]`.

## Key decisions

- **Rust + egui/eframe** (pure Rust, no system GUI libraries). A C + GTK4/GtkSourceView version was considered and dropped: shipping a GTK app on macOS (dylib bundling, signing) is too painful.
- **No C parsing of our own:** diagnostics, and later completion, come from **clangd over LSP**, fed CMake's `compile_commands.json`.
- **Pico detail:** clangd runs with `--query-driver=<dir of arm-none-eabi-gcc>/arm-none-eabi-*,...` so newlib system headers resolve through the cross compiler.
- **Include errors** are detected by `code == "pp_file_not_found"` (or a "file not found" message) and get a whole-line tint.
- **pico-sdk is optional:** only pico-sdk projects need it, at the CMake configure step.
- **Makefile projects:** `compile_commands.json` is generated in the **project root** (the user's choice) by parsing `make -n -B -k -w` (`src/makedb.rs`). No Bear or compiledb dependency. CMake wins when both build files exist.
- **`--query-driver`** also includes every compiler named in the compile database (resolved with `which`), so unusual compiler paths still get their system headers.

## Architecture

```
src/
  main.rs          entry; CLI: cthrough [PROJECT_DIR] [FILES...]
  app.rs           App state/layout, egui_dock tabs, menus, banners, dialogs,
                   clangd lifecycle, debounced didChange (300 ms), new diagnostics held until 2000 ms of quiet (`DIAGNOSTICS_HOLD`), CMake configure job
  editor.rs        TextEdit + highlight layouter; gutter painted in the left margin;
                   squiggles via galley.pos_from_cursor; hover tooltips;
                   handle_indent_keys() intercepts Enter/Tab/Shift+Tab/`}` + pending reindent
  completion.rs    pure completion logic: parse clangd replies (textEdit start, labels),
                   fuzzy refilter, accept (`()` for functions), ghost suffix, Session/Trigger
  indent.rs        pure smart-indent functions (newline, tab, shift_tab, close_brace,
                   reindent) on (text, char selection) → Edit; small C lexer `scan()`
  highlight.rs     tree-sitter-c highlighting → byte spans → egui LayoutJob
  diagnostics.rs   Diagnostic, LineIndex (LSP UTF-16 ↔ byte), char/byte helpers
  document.rs      Document (text, dirty via hash, LSP version, layout cache)
  project.rs       lazy file tree (ignore crate), notify watcher
  makedb.rs        Makefile projects: parse `make -n` dry run → <root>/compile_commands.json;
                   compilers_in_db() for --query-driver
  toolchain.rs     find clangd/cmake/make/arm-none-eabi-gcc (validates with --version),
                   query-driver globs, macOS login-shell env import
  config.rs        optional TOML config (directories crate)
  lsp/transport.rs Content-Length framing, reader/writer/stderr threads
  lsp/client.rs    generic client: request ids → method, notifications, progress,
                   replies to server requests; initialize declares completion,
                   signatureHelp, hover and definition already
fixtures/host-c11  plain C11 CMake project (no ARM toolchain needed)
fixtures/pico-blink pico-sdk blink with a deliberately missing header
fixtures/make-c99  plain Makefile project (-std=c99 -Isrc), deliberately missing header
testproject/        the user's own projects for real-world checks (git-ignored)
```

## Status

| Milestone | Status |
|---|---|
| M0: cargo skeleton, fixtures, README, toolchain setup | ✅ done |
| M1: window, open folder, file tree, tabs, open/edit/save, ⌘/Ctrl shortcuts, unsaved-changes prompts | ✅ done |
| M2: tree-sitter highlighting + line-number gutter | ✅ done |
| M3: toolchain discovery, LSP client, squiggles/gutter/tooltips, include-error tint, Configure banner + log panel | ✅ done, verified with real clangd 21 + pico-sdk + arm-none-eabi-gcc 14 |
| Makefile projects: "Generate from Makefile", regenerate on Makefile save, DB in project root | ✅ done, verified on a real Makefile project (10 entries; only real error is `<bsd/stdlib.h>` without libbsd-dev) |
| Smart indentation: Enter keeps/extends indent, Tab = `tab_width` spaces (default `config::DEFAULT_TAB_WIDTH` = 2), `}` snap, reindent (⌘/Ctrl+L, ⌘/Ctrl+Shift+L, Edit menu) | ✅ done, checked on a real Makefile project at width 4 (monocypher untouched; own code only 2→4 spaces) |
| Intel macOS build | ⏳ code is cfg-gated and CI is set up; not yet built on a real Mac |
| M4a: completion: ghost text + list, Tab accepts, Ctrl+Space, `.`/`->`/`#include` paths | ✅ done, verified with clangd 21 on `testproject/pico2-blink` (dark + light screenshots) and two kittest UI tests |
| M4b: signature help, hover, go-to-definition | ⏭ next |

## Next steps (M4)

Out of scope: build and flash buttons. The user builds and flashes from a separate terminal. CMake/Makefile files are read only to produce `compile_commands.json` for clangd (diagnostics, include checking, later completion).

1. **Signature help** on `(`: parameter hints for the call being typed (the user's preferred way to see parameters; accepting a function only inserts `name()`). Then **hover** docs and **go to definition** (F12 / ⌘-click). Follow the completion pattern: request from `App`, at most one in flight, reply handled in `poll_lsp`'s `Response` arm.
2. Maybe snippet placeholders for function parameters (needs `snippetSupport: true` + tab-stop state).
3. Possibly switch to a rope-based (`ropey`) editor widget if large files or undo grouping become a problem.
4. Possible extras: incremental tree-sitter parsing, an outline view, find/replace, Tab on multi-line selection, comment continuation, auto-close pairs.

## Commands

```sh
cargo run -- fixtures/host-c11 src/main.c     # run on a fixture
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
cargo build --release
```

Dev hooks for scripted checks:
- `CTHROUGH_SCREENSHOT=out.ppm` (+ `CTHROUGH_SCREENSHOT_DELAY_MS`) saves a screenshot and quits.
  - Needed on GNOME Wayland, where external screenshot tools see black windows.
  - Convert with Python PIL.
- `CTHROUGH_AUTOCONFIGURE=1` runs the configure step (CMake or Makefile) at startup.

## Conventions and gotchas

- **egui 0.38 API** differs from older docs. Check `~/.cargo/registry/src/*/egui-0.38.0` when unsure. Key differences:
  - `App::ui(&mut self, ui, frame)` replaces `update`.
  - `egui::Panel::left/top/bottom(..).show(ui, ..)`.
  - `Id::unique`, since `Id::new` is deprecated.
  - `TextEditOutput.response` is a `WidgetAtomResponse`; reach the inner `Response` through `.response`.
  - `CharIndex(usize)` / `ByteIndex(usize)` newtypes.
  - `LayoutSection` requires `wrap_indent`.
  - `ColorImage::resolution()` and `pixels()`.
- **egui_dock 0.23:** `OnCloseResponse` lives at `egui_dock::tab_viewer::OnCloseResponse`.
- **Fonts:** egui is built with `monochrome_emoji_fonts` so icons look the same on Linux and macOS. Use only glyphs those bundled fonts contain.
  - egui_kittest panics on missing glyphs. `●`, `Ⓒ` and `→` are missing; use `•`, `📝`, `⚙`, `📄`, `📁`, `⚠`, `✖` and `>`.
- **tree-sitter-highlight:** for the same node, the *later* (innermost) capture wins. That's why `EXTRA_QUERY` is appended after the stock C query.
- **Paths:** documents are matched to server URIs by **canonical** path. The project path may go through a symlink, so compare canonical paths.
- **Tool discovery** runs each candidate with `--version`, to skip broken shims such as the pip `~/.local/bin/cmake`.
- **macOS env import** (`toolchain::import_login_shell_env`) must run before any threads start, because it uses `set_var`.
- **App build-system logic:** `App::build_system()` → `BuildSystem::{CMake, Make, None}`; `run_configure()` dispatches on it. `compile_db_dir()` prefers `<root>/compile_commands.json` over `build/`.
- **Makefile parser:** runs make with `LC_ALL=C` so "Entering directory" lines aren't translated. `cd X &&` only applies within one recipe line. If a file appears twice, the later entry wins.
- **Screenshot hook:** on Wayland it can occasionally produce no file if the window never gets painted (occluded). Just rerun.
- **Key interception:** egui's `TextEdit` reads keys from `ui.input().events`. `editor::handle_indent_keys` removes Enter (no modifiers), Tab/Shift+Tab and `Event::Text("}")` from `i.events` *before* `TextEdit::show`, edits the text and stores the cursor via `TextEditState::load/store` + `set_char_range`. Shortcuts: `REINDENT_ALT` (Shift) is consumed before `REINDENT`, or Ctrl+L would swallow Ctrl+Shift+L. Reindent sets `Document::pending_reindent`, applied on the next editor frame.
- **Auto-close on Enter** (`indent::newline`): adds `}` only if the `{` ends the line, is a code brace (per `scan`) and the file's brace balance is > 0. `close_brace` steps over a lone `}` on the next line when the balance is already ≤ 0, so typing `}` out of habit doesn't double it.
- **Completion flow:**
  - `editor.rs` decides when to open, refresh or close a `completion::Session`, in `update_completion` after `TextEdit::show` (based on this frame's `Event::Text`).
  - It sets `Document::completion_wanted`. `App::request_completion` sends it and keeps one request in flight (`App::completion_req`); newer typing just overwrites `completion_wanted`.
  - Before requesting, any pending `didChange` is flushed so clangd sees the current text. That bypasses the 300 ms debounce; the diagnostics hold still applies.
  - Replies fill the session in `App::apply_completion`. They are dropped if the session was closed meanwhile.
  - clangd fuzzy-matches (`gpio_p` → `check_gpio_param`), so the local refilter (`completion::visible`) is a subsequence match too.
  - With `--header-insertion=never`, clangd only offers symbols visible through the file's includes (checked: `pwm_set_w` without `hardware/pwm.h` → 0 items). Nothing shows inside comments or strings.
- **Completion keys/focus** (`handle_completion_keys`, before the indent keys):
  - Tab, ↑/↓ and Esc are taken only while the list has visible items; Ctrl+Space always.
  - Esc would otherwise unfocus the editor in egui's `Memory::begin_pass`, before any widget code runs. So while the list is open, the TextEdit's `EventFilter.escape` is set.
  - Clicking the list must not unfocus the editor, so `surrender_focus_on` is set to `Never` while the pointer is over the popup layer. Both tricks come from egui's own `CompletionPopup` (`text_edit/completion.rs`), which we don't use: it anchors to the whole widget and asks for suggestions synchronously.
- **Ghost text** is painted over the galley, so it is only drawn when the cursor is at the end of a line.
- **Reindent style** (`indent.rs`): brace depth × `tab_width`; `case` one level inside `switch`, its body +1; braceless control headers +1. Left alone: preprocessor lines and continuations, `paren_depth > 0`, statement continuations (previous code line doesn't end in `; { } :`, or ends in `,` inside a brace opened mid-line), string continuations. Braces opened on `extern`/`namespace` lines don't indent. Keep `reindent(reindent(x)) == reindent(x)`.
- **Theme:** `App::new` sets `ThemePreference::System`; Settings menu switches it (not persisted: eframe's `persistence` feature is off). Each frame `App::ui` rebuilds `highlight::Theme` when `ui.visuals().dark_mode` changes; the layout cache key includes `theme.dark`. `editor::severity_color(sev, dark)` has a palette per mode. egui_kittest forces its own theme after `App::new`, so tests can't check the OS default.
- **Tests:** UI tests (egui_kittest) and the clangd integration test skip their LSP parts when clangd is not on `PATH`. Give each test its own temp dir, because tests run in parallel.
