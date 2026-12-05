# cthrough

A small desktop editor for C11 microcontroller projects, mainly Raspberry Pi Pico with pico-sdk and CMake. Written in Rust with egui. It runs on Linux and builds for Intel Macs (macOS 10.15+).

- **Project tree** of the opened folder. `build/`, `.git/`, dotfiles and anything in `.gitignore` are hidden, and the tree refreshes when files change on disk.
- **Tabs**: closable. `•` marks unsaved changes. Closing or quitting with unsaved files asks first.
- **C syntax highlighting** with tree-sitter.
- **Smart indentation**: Enter keeps the indent, `{` + Enter opens a level and adds the `}`, `}` snaps back, Tab inserts spaces, and ⌘/Ctrl+L reindents (see [Editing](#editing)).
- **Completion from clangd**: suggestions as you type, your own project's symbols first, shown as grey text at the cursor plus a list; Tab accepts (see [Completion](#completion)).
- **Parameter hints**: inside a call, a popup above the line shows the function's parameters with the current one highlighted, plus its doc comment (see [Parameter hints](#parameter-hints)).
- **Diagnostics from clangd** (LSP): red and yellow squiggles, gutter dots, error/warning counts, and a popup when you rest the mouse on a squiggle or dot. The popup stays put while you move onto it, so you can select its text and copy it (⌘/Ctrl+C).
- **Include errors** (`'foo.h' file not found`) are highlighted on the whole `#include` line.
- **CMake integration**: if `build/compile_commands.json` is missing, a banner offers *Configure (CMake)*. It runs `cmake -S . -B build -DCMAKE_EXPORT_COMPILE_COMMANDS=ON` and restarts clangd so include paths and defines are correct.
- **Makefile projects**: for a folder with a `Makefile`/`makefile` (and no `CMakeLists.txt`), the banner offers *Generate from Makefile*. It parses a dry run (`make -n -B -k -w`, nothing is compiled) into `<project>/compile_commands.json`, so clangd uses the Makefile's real flags (`-std=`, `-I`, `-D`…). Saving the Makefile in the editor regenerates it. Add `compile_commands.json` to your `.gitignore`.
- **Pico aware**: clangd is started with `--query-driver` pointing at `arm-none-eabi-gcc`, so newlib headers (`<stdint.h>`, `<stdio.h>`…) and pico-sdk headers resolve correctly.

## Setup

You need a Rust toolchain ([rustup](https://rustup.rs)) to build cthrough, and **clangd** for diagnostics, completion and navigation. The rest depends on your projects:

| Tool | Needed for |
|---|---|
| `clangd` | code intelligence (required) |
| `cmake` | CMake projects (to generate `compile_commands.json`) |
| `make` | Makefile projects |
| `arm-none-eabi-gcc` + newlib | Pico / ARM projects, so clangd finds the target's headers |
| [pico-sdk](https://github.com/raspberrypi/pico-sdk) | only pico-sdk projects, at the CMake configure step |

### Linux (Ubuntu/Debian)

```sh
sudo apt install clangd cmake make
sudo apt install gcc-arm-none-eabi libnewlib-arm-none-eabi   # for Pico / ARM projects
```

### macOS (Intel)

```sh
xcode-select --install                 # Command Line Tools: the macOS SDK, plus clangd
brew install cmake
brew install --cask gcc-arm-embedded   # for Pico / ARM projects; or the Arm GNU Toolchain .pkg
```

The Command Line Tools (or Xcode) include clangd, which is enough; check with `xcrun clangd --version`. A newer clangd is optional. Don't use `brew install llvm` for it: on Intel Macs Homebrew may build LLVM from source, which takes hours. Download a ready-made one from [clangd releases](https://github.com/clangd/clangd/releases) and put its `bin/` on your `PATH` instead (if macOS blocks it, run `xattr -dr com.apple.quarantine` on the unzipped folder). cthrough uses the first working `clangd` on `PATH`, then Homebrew's, then Xcode's.

Avoid the plain `arm-none-eabi-gcc` Homebrew formula: it ships without newlib.

When started from Finder or the Dock, the app imports `PATH` and `PICO_*` variables from your login shell, so tools installed by Homebrew are found.

### pico-sdk (optional)

For pico-sdk projects, clone the SDK and point `PICO_SDK_PATH` at it (use `~/.zprofile` on macOS):

```sh
git clone --recurse-submodules https://github.com/raspberrypi/pico-sdk ~/pico/pico-sdk
echo 'export PICO_SDK_PATH=~/pico/pico-sdk' >> ~/.profile
```

Broken tool shims on `PATH` (such as pip's `~/.local/bin/cmake`) are skipped: cthrough runs each candidate with `--version` and uses the first that works.

## Build and run

```sh
cargo run --release -- ~/code/my-pico-project            # open a project
cargo run --release -- ~/code/my-pico-project main.c     # ...and open files in tabs
```

Started without a folder, cthrough reopens the last project you had open, if it still exists.

Or use **File → Open Folder…** (⌘/Ctrl+O). **File → Open Recent** lists the last 8 projects, newest first. *Clear Recent* empties the list. Opening another project closes all tabs, so if files have unsaved changes it asks first: *Save all and open*, *Open without saving* or *Cancel*. Menu items show their shortcuts.

**Settings → Theme**: *Follow system* (default), *Dark mode* or *Light mode*. Dark mode uses VS Code-like colours, light mode Xcode-like ones. The choice is saved as `theme = …` in `config.toml` (see [Configuration](#configuration-optional)).

| Shortcut | Action |
|---|---|
| ⌘/Ctrl+O | Open project folder |
| ⌘/Ctrl+S | Save current tab |
| ⌘/Ctrl+W | Close current tab |
| ⌘/Ctrl+L or ⌘/Ctrl+Shift+L | Reindent selection (whole file if nothing is selected) |
| Ctrl+Space (also on macOS) | Show completion suggestions |
| ⌘/Ctrl+B, ⌘/Ctrl+click | Go to definition |
| Alt+← / Alt+→ (macOS: ⌘[ / ⌘]) | Back / Forward |

### Editing

Indentation always uses spaces: 2 per level, or `tab_width` from the config.

| Key | Effect |
|---|---|
| Enter | New line with the same indentation. One level deeper after a line ending in `{`. If that `{` is still unclosed (the file has more `{` than `}`), the `}` is added on the line below; between `{` and `}` the `}` moves to its own line. |
| Tab | Spaces up to the next tab stop |
| Shift+Tab | Removes one level from the current line |
| `}` on an empty line | Snaps to the indentation of the line with the matching `{`. Right above an auto-added `}` it steps over it instead of adding a second one. |
| ⌘/Ctrl+L, ⌘/Ctrl+Shift+L, **Edit → Reindent** | Reindents the selected lines, or the whole file |

Reindent puts code at brace depth, plus one level for statements after a braceless `if`/`else`/`for`/`while`/`do`. `case` labels sit one level inside `switch`, their statements one more. Blank lines are emptied. Left as written:
- preprocessor lines and macro bodies
- lines inside a multi-line `( … )` (aligned parameters)
- statement continuations (`| x`, `? a : b`)
- the lines after the first line of a block comment

It only changes leading whitespace and can be undone with ⌘/Ctrl+Z.

### Navigation

Like IntelliJ: **Ctrl+B** (⌘B) or **Ctrl+click** on a name jumps to its definition, as clangd finds it. Definitions in another file open it in a tab. Files outside the project (pico-sdk, libc headers) open **read-only**, with a yellow tint on the editor and its tab, and you can keep navigating from there.

**Back** and **Forward** walk through your jumps. They return to the same file, cursor and scroll position, and reopen a tab you closed. They're also in the **Navigate** menu.

| | Linux | macOS |
|---|---|---|
| Back | Alt+←, Ctrl+Alt+←, Ctrl+[, mouse back button | ⌘[, ⌥⌘←, mouse back button |
| Forward | Alt+→, Ctrl+Alt+→, Ctrl+], mouse forward button | ⌘], ⌥⌘→, mouse forward button |

Ctrl+Alt+arrows is IntelliJ's binding, but GNOME uses it to switch workspaces, so Alt+arrows is there too.

### Completion

Suggestions come from clangd and cover what the file can see through its `#include`s: your project, the pico-sdk headers you include, and libc/newlib. That means functions, types, macros, constants, locals, and struct fields after `.` or `->`. Functions from headers you haven't included are not offered.

Names declared in your own project (any `.c`/`.h` under the project folder, except `build/` and ignored files, plus the unsaved text of the file you're editing) come first. pico-sdk, libc and keywords follow, in clangd's order. The list is refreshed when you save a file or files are added/removed.

The list opens:
- after 2 identifier characters
- after `.` and `->`
- while typing an `#include "…"` / `<…>` path
- on Ctrl+Space

Nothing shows inside comments or strings.

| Key | Effect |
|---|---|
| Tab | Accept the selected suggestion. Functions get `()` with the cursor inside. With no suggestions showing, Tab indents as usual. |
| ↑ / ↓ | Choose a suggestion |
| Esc | Close the list |
| Enter | Always a new line (never accepts) |
| Click | Accept that suggestion |

The selected suggestion's remaining text is shown in grey at the cursor when the cursor is at the end of a line. Mid-line only the list is shown, so the grey text never covers code.

### Parameter hints

Typing `(` or `,` in a call, or accepting a function with Tab (`gpio_put(|)`), shows a popup above the line:

```
gpio_put(uint gpio, bool value) -> void
Drive a single GPIO high/low
gpio: GPIO number
```

The parameter the cursor is on is underlined and moves as you type commas. Below it are the doc comment's summary (`\brief`) and that parameter's `\param` text, when the function has them (pico-sdk functions do). The popup follows the cursor and closes when the cursor leaves the call's parentheses, on Esc (the editor keeps focus), or when the editor loses focus.

### Building for an Intel Mac

Build on a Mac, not on Linux: cross-compiling needs Apple's SDK.

```sh
# on an Intel Mac
cargo build --release
# on an Apple Silicon Mac
rustup target add x86_64-apple-darwin
cargo build --release --target x86_64-apple-darwin
# optional .app bundle
cargo install cargo-bundle && cargo bundle --release --target x86_64-apple-darwin
```

## Configuration (optional)

`~/.config/cthrough/config.toml` (Linux) or `~/Library/Application Support/no.cthrough.cthrough/config.toml` (macOS):

```toml
clangd = "/usr/local/opt/llvm/bin/clangd"   # default: searched on PATH and common locations
cmake = "/usr/local/bin/cmake"
query_driver = "/opt/arm/bin/arm-none-eabi-*" # default: derived from where arm-none-eabi-gcc is
build_dir = "build"
cmake_args = ["-DPICO_BOARD=pico_w"]
make = "/usr/local/bin/gmake"                # Makefile projects
make_args = ["all", "CC=arm-none-eabi-gcc"]  # extra args for the `make -n` dry run
font_size = 14.0
tab_width = 2                                # spaces per indent level
theme = "system"                             # system | dark | light (the Settings menu writes this)
```

cthrough only ever changes the `theme` line here, when you pick a theme in the Settings menu (the line is added at the top if missing). Your comments and other settings stay as written. If there is no file yet, picking a theme creates it.

The recent projects are kept separately, in `history.toml` in the data folder: `~/.local/share/cthrough/history.toml` on Linux, next to `config.toml` on macOS. cthrough writes that one itself.

### Makefile support: limits

It's meant for simple Makefiles: compiler lines must appear in `make -n` output (explicit rules, pattern rules and make's built-in `%.o: %.c` all work). A dry run still evaluates `$(shell …)` and runs recipe lines marked `+` or using `$(MAKE)`. Exotic setups (generated Makefiles, wrapper scripts that hide the compiler) may produce no entries; then the log says so. For those, [Bear](https://github.com/rizsotto/Bear) (`bear -- make`) can produce `compile_commands.json` in the project root, and cthrough picks it up automatically.

## Project layout

```
src/
  main.rs          entry point, CLI args
  app/             App state and layout (mod.rs), clangd glue (clangd.rs), CMake/Makefile
                   configure step (configure.rs), menus/panels/dialogs/tabs (ui.rs), UI tests
  editor/          code editor widget: TextEdit + highlighting + gutter + squiggles, completion
                   keys, ghost text (mod.rs); diagnostic popup, suggestion list, parameter hint
                   (popups.rs)
  completion.rs    clangd completion replies → suggestions; ranking, filtering, accepting, ghost text
  symbols.rs       names declared in the project's files (tree-sitter), for ranking
  signature.rs     clangd signature help replies → parameter hint (incl. doxygen \brief/\param)
  navigation.rs    go to definition: parsing clangd's reply, Back/Forward history
  indent.rs        smart indentation: Enter/Tab/`}` handling and reindent (small C lexer)
  highlight.rs     tree-sitter C highlighting → egui LayoutJob
  diagnostics.rs   LSP diagnostics, UTF-16 position mapping, include-error detection
  document.rs      open file state (dirty, LSP version, layout cache)
  project.rs       file tree + file watcher
  history.rs       recent projects in history.toml (Open Recent, reopen last project)
  makedb.rs        Makefile projects: make dry run → compile_commands.json
  toolchain.rs     finding clangd / cmake / make / arm-none-eabi-gcc on Linux & macOS
  config.rs        config file
  lsp/transport.rs JSON-RPC framing over clangd's stdio
  lsp/client.rs    generic LSP client (requests, notifications)
fixtures/
  host-c11/        plain C11 CMake project (no ARM toolchain needed)
  pico-blink/      pico-sdk blink (CMAKE_C_STANDARD 11) with a deliberately missing header
  make-c99/        plain Makefile project (-std=c99 -Isrc) with a deliberately missing header
```

## Tests

```sh
cargo test
```

- Unit tests: LSP framing, UTF-16 mapping, include-error detection, highlighting, and the `make -n` parser (cd, line continuations, nested make, ccache, cross compilers), indentation (Enter, Tab, `}`, reindent of blocks, switch, braceless ifs, macros, continuations), completion (parsing clangd replies, ranking project symbols first, filtering, accepting, ghost text), project symbol scanning, and signature help (parameter ranges, doxygen docs). The parser is also run against real `make` on the fixture.
- An LSP integration test runs against a real clangd, if one is on `PATH`.
- Fifteen headless UI tests use egui_kittest: open a file from the tree, type, check the `•` marker, save with Ctrl+S, see the include error appear and clear, get the unsaved-changes prompt, generate the compile database for a Makefile project, type with smart indent and reindent with both shortcuts, switch dark/light in the Settings menu, and complete with real clangd: `clamp_` + Tab → `clamp_i32()`, struct fields after `.`, `#include "ut` → `util.h`, Esc closes; a project function ranked above `printf`; and the parameter hint after Tab, moving with commas, closed by Esc and by leaving the call; and the diagnostic popup staying open while hovered, with its text selected and copied; the theme written to `config.toml` with its comments kept, the recent projects in `history.toml` with Open Recent switching projects, the last project reopening at start (a project argument wins); the unsaved-changes prompt when switching; and go to definition with Ctrl+B and Ctrl+click (into a header, within the file, and read-only into `stdio.h`), with Back/Forward restoring the cursor and scroll position.

Dev aids for scripted checks:
- `CTHROUGH_SCREENSHOT=out.ppm` saves a screenshot after `CTHROUGH_SCREENSHOT_DELAY_MS` and quits.
- `CTHROUGH_AUTOCONFIGURE=1` runs the configure step (CMake or Makefile) at startup.

## Roadmap

Building and flashing stay in your own terminal; cthrough only reads the build setup (CMake/Makefile) to give clangd the right flags. The roadmap is about code intelligence and git. Completion, parameter hints and go to definition are done.

1. **More navigation**: hover docs, usages on Ctrl+B at a definition, go to symbol.
2. **Git**: changed-line markers in the gutter, file status colours in the tree, current branch in the status bar.
3. Maybe parameter placeholders when accepting a function (`gpio_put(gpio, value)` with Tab between them).
4. Possibly a rope-based (`ropey`) editor widget if very large files or undo grouping become a limit.

## License

MIT, see [LICENSE](LICENSE).
