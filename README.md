# cthrough

A small desktop editor for C11 microcontroller projects, mainly Raspberry Pi Pico with pico-sdk and CMake. Written in Rust with egui. It runs on Linux and builds for Intel Macs (macOS 10.15+).

- **Project tree** of the opened folder. `build/`, `.git/`, dotfiles and anything in `.gitignore` are hidden, and the tree refreshes when files change on disk.
- **Tabs**: closable. `•` marks unsaved changes. Closing or quitting with unsaved files asks first.
- **C syntax highlighting** with tree-sitter.
- **Smart indentation**: Enter keeps the indent, `{` + Enter opens a level and adds the `}`, `}` snaps back, Tab inserts spaces, and ⌘/Ctrl+L reindents (see [Editing](#editing)).
- **Completion from clangd**: suggestions as you type, shown as grey text at the cursor plus a list; Tab accepts (see [Completion](#completion)).
- **Diagnostics from clangd** (LSP): red and yellow squiggles, gutter dots, hover tooltips and error/warning counts.
- **Include errors** (`'foo.h' file not found`) are highlighted on the whole `#include` line.
- **CMake integration**: if `build/compile_commands.json` is missing, a banner offers *Configure (CMake)*. It runs `cmake -S . -B build -DCMAKE_EXPORT_COMPILE_COMMANDS=ON` and restarts clangd so include paths and defines are correct.
- **Makefile projects**: for a folder with a `Makefile`/`makefile` (and no `CMakeLists.txt`), the banner offers *Generate from Makefile*. It parses a dry run (`make -n -B -k -w`, nothing is compiled) into `<project>/compile_commands.json`, so clangd uses the Makefile's real flags (`-std=`, `-I`, `-D`…). Saving the Makefile in the editor regenerates it. Add `compile_commands.json` to your `.gitignore`.
- **Pico aware**: clangd is started with `--query-driver` pointing at `arm-none-eabi-gcc`, so newlib headers (`<stdint.h>`, `<stdio.h>`…) and pico-sdk headers resolve correctly.

## Setup

### Linux (Ubuntu/Debian)

```sh
sudo apt install clangd cmake ninja-build gcc-arm-none-eabi libnewlib-arm-none-eabi
git clone --recurse-submodules https://github.com/raspberrypi/pico-sdk ~/pico/pico-sdk
echo 'export PICO_SDK_PATH=~/pico/pico-sdk' >> ~/.profile
```

> On this machine `~/.local/bin/cmake` is a broken pip shim. cthrough detects that and uses `/usr/bin/cmake` instead. You may still want to `rm ~/.local/bin/cmake` so your shell uses the right one.

### macOS (Intel)

```sh
xcode-select --install
brew install llvm cmake ninja          # clangd → /usr/local/opt/llvm/bin/clangd
brew install --cask gcc-arm-embedded   # or the Arm GNU Toolchain .pkg from developer.arm.com
git clone --recurse-submodules https://github.com/raspberrypi/pico-sdk ~/pico/pico-sdk
echo 'export PICO_SDK_PATH=~/pico/pico-sdk' >> ~/.zprofile
```

Avoid the plain `arm-none-eabi-gcc` Homebrew formula: it ships without newlib.

When started from Finder or the Dock, the app imports `PATH` and `PICO_*` variables from your login shell, so tools installed by Homebrew are found.

## Build and run

```sh
cargo run --release -- ~/code/my-pico-project            # open a project
cargo run --release -- ~/code/my-pico-project main.c     # ...and open files in tabs
```

Or use **File → Open Folder…** (⌘/Ctrl+O). Menu items show their shortcuts.

**Settings → Theme**: *Follow system* (default), *Dark mode* or *Light mode*. The choice is not saved; each start follows the OS again.

| Shortcut | Action |
|---|---|
| ⌘/Ctrl+O | Open project folder |
| ⌘/Ctrl+S | Save current tab |
| ⌘/Ctrl+W | Close current tab |
| ⌘/Ctrl+L or ⌘/Ctrl+Shift+L | Reindent selection (whole file if nothing is selected) |
| Ctrl+Space (also on macOS) | Show completion suggestions |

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
- statement continuations (`| x`, `? a : b`, `= {1, 2,` with aligned rows)
- string continuations

Block-comment lines move along with the line that opens the comment. The bodies of `extern "C" {` and `namespace x {` are not indented. It only changes leading whitespace and can be undone with ⌘/Ctrl+Z.

### Completion

Suggestions come from clangd and cover what the file can see through its `#include`s: your project, the pico-sdk headers you include, and libc/newlib. That means functions, types, macros, constants, locals, and struct fields after `.` or `->`. Functions from headers you haven't included are not offered.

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

`.github/workflows/ci.yml` does the same on a GitHub macOS runner and uploads the x86_64 binary as an artifact.

## Configuration (optional)

`~/.config/cthrough/config.toml` (Linux) or `~/Library/Application Support/no.cthrough.cthrough/config.toml` (macOS):

```toml
clangd = "/usr/local/opt/llvm/bin/clangd"   # default: searched on PATH and common locations
cmake = "/usr/local/bin/cmake"
query_driver = "/opt/arm/bin/arm-none-eabi-*" # default: derived from where arm-none-eabi-gcc is
build_dir = "build"
cmake_args = ["-G", "Ninja", "-DPICO_BOARD=pico_w"]
make = "/usr/local/bin/gmake"                # Makefile projects
make_args = ["all", "CC=arm-none-eabi-gcc"]  # extra args for the `make -n` dry run
font_size = 14.0
tab_width = 2                                # spaces per indent level
```

### Makefile support: limits

It's meant for simple Makefiles: compiler lines must appear in `make -n` output (explicit rules, pattern rules and make's built-in `%.o: %.c` all work). A dry run still evaluates `$(shell …)` and runs recipe lines marked `+` or using `$(MAKE)`. Exotic setups (generated Makefiles, wrapper scripts that hide the compiler) may produce no entries; then the log says so. For those, [Bear](https://github.com/rizsotto/Bear) (`bear -- make`) can produce `compile_commands.json` in the project root, and cthrough picks it up automatically.

## Project layout

```
src/
  main.rs          entry point, CLI args
  app.rs           window layout, tabs, menus, clangd lifecycle, CMake configure job
  editor.rs        code editor widget: TextEdit + highlighting + gutter + squiggles + tooltips,
                   completion keys, ghost text and suggestion list
  completion.rs    clangd completion replies → suggestions; filtering, accepting, ghost text
  indent.rs        smart indentation: Enter/Tab/`}` handling and reindent (small C lexer)
  highlight.rs     tree-sitter C highlighting → egui LayoutJob
  diagnostics.rs   LSP diagnostics, UTF-16 position mapping, include-error detection
  document.rs      open file state (dirty, LSP version, layout cache)
  project.rs       file tree + file watcher
  makedb.rs        Makefile projects: make dry run → compile_commands.json
  toolchain.rs     finding clangd / cmake / make / arm-none-eabi-gcc on Linux & macOS
  config.rs        config file
  lsp/transport.rs JSON-RPC framing over clangd's stdio
  lsp/client.rs    generic LSP client (requests, notifications, progress)
fixtures/
  host-c11/        plain C11 CMake project (no ARM toolchain needed)
  pico-blink/      pico-sdk blink (CMAKE_C_STANDARD 11) with a deliberately missing header
  make-c99/        plain Makefile project (-std=c99 -Isrc) with a deliberately missing header
```

## Tests

```sh
cargo test
```

- Unit tests: LSP framing, UTF-16 mapping, include-error detection, highlighting, and the `make -n` parser (cd, line continuations, nested make, ccache, cross compilers), indentation (Enter, Tab, `}`, reindent of blocks, switch, braceless ifs, macros, continuations), and completion (parsing clangd replies, filtering, accepting, ghost text). The parser is also run against real `make` on the fixture.
- An LSP integration test runs against a real clangd, if one is on `PATH`.
- Seven headless UI tests use egui_kittest: open a file from the tree, type, check the `•` marker, save with Ctrl+S, see the include error appear and clear, get the unsaved-changes prompt, generate the compile database for a Makefile project, type with smart indent and reindent with both shortcuts, switch dark/light in the Settings menu, and complete with real clangd: `clamp_` + Tab → `clamp_i32()`, struct fields after `.`, `#include "ut` → `util.h`, Esc closes.

Dev aids for scripted checks:
- `CTHROUGH_SCREENSHOT=out.ppm` saves a screenshot after `CTHROUGH_SCREENSHOT_DELAY_MS` and quits.
- `CTHROUGH_AUTOCONFIGURE=1` runs the configure step (CMake or Makefile) at startup.

## Roadmap

Building and flashing stay in your own terminal; cthrough only reads the build setup (CMake/Makefile) to give clangd the right flags. The roadmap is about code intelligence. Completion is done. The LSP client already declares signature-help, hover and definition support, so each next step is one request plus UI:

1. **Signature help** on `(` (parameter hints for the function being called), **hover** docs, **go to definition** (F12 / ⌘-click).
2. Maybe parameter placeholders when accepting a function (`gpio_put(gpio, value)` with Tab between them).
3. Possibly a rope-based (`ropey`) editor widget if very large files or undo grouping become a limit.
