# cthrough

A small desktop editor for C11 microcontroller projects, mainly the Raspberry Pi Pico.

- Written in Rust with egui. Runs on Linux and Intel Macs (macOS 10.15+).
- Code intelligence from clangd: diagnostics, completion, parameter hints and go to definition.
- Reads CMake (pico-sdk) and simple Makefile projects to give clangd the right compiler flags.
- File tree, tabs, syntax highlighting, smart indentation, dark and light themes.
- C++ files work too: C++ highlighting, and clangd handles them like C. `.h` files count as C++ when the project builds its own C++ sources.
- No build or flash buttons: you build and flash from your own terminal.

![The editor in dark mode: a C file with a missing semicolon, and clangd's error in a popup over the squiggle](docs/screenshots/editor.png)

![Find in Project in light mode: matches grouped by file, with the file tree behind](docs/screenshots/search.png)

## Prerequisites

- [Rust](https://rustup.rs), to build cthrough.
- **clangd**, for code intelligence.
- **cmake** for CMake projects, **make** for Makefile projects.
- **arm-none-eabi-gcc** with newlib, for Pico/ARM projects.
- [pico-sdk](https://github.com/raspberrypi/pico-sdk) (optional), only for pico-sdk projects, with `PICO_SDK_PATH` set.

Linux (Ubuntu/Debian):

```sh
sudo apt install clangd cmake make gcc-arm-none-eabi libnewlib-arm-none-eabi
```

macOS (Intel):

```sh
xcode-select --install                 # macOS SDK and clangd
brew install cmake
brew install --cask gcc-arm-embedded   # not the arm-none-eabi-gcc formula: it lacks newlib
```

On macOS, Xcode's clangd is enough. Avoid `brew install llvm`, which may build LLVM from source on Intel Macs. For a newer clangd, use a [ready-made release](https://github.com/clangd/clangd/releases) instead.

## Build

```sh
cargo build --release
./target/release/cthrough [PROJECT_DIR] [FILES...]
```

Without a folder, cthrough reopens the last project. Every project reopens with the tabs it was left with, each at its cursor and scroll position (unless files are given on the command line). To build for an Intel Mac from an Apple Silicon Mac:

```sh
rustup target add x86_64-apple-darwin
cargo build --release --target x86_64-apple-darwin
cargo install cargo-bundle && cargo bundle --release --target x86_64-apple-darwin   # optional .app
```

Build on a Mac: cross-compiling from Linux needs Apple's SDK.

## Usage

Files are saved automatically a second after you stop typing.

Right-click the file tree to create, rename or delete files and folders (File > New File… works too). Drag an item onto a folder, or onto the project name, to move it; renaming to another path (`src/app/led.c`) moves it as well. Open tabs follow, and deleting is permanent (it asks first). New File creates a C file plus header by default (`led` → `led.h` with an `LED_H` include guard, and `led.c` including it); the dropdown also offers the C++ pair (`led.hpp` + `led.cpp`), lone headers and source files, or any other file.

If a project has no `compile_commands.json` yet, a banner offers to generate it, by running CMake or a `make` dry run.

| Shortcut | Action |
|---|---|
| ⌘/Ctrl+O | Open project folder |
| ⌘/Ctrl+S, ⌘/Ctrl+W | Save, close tab |
| ⌘/Ctrl+L | Reindent selection or file |
| ⌘/Ctrl+/ | Comment / uncomment lines |
| ⌘/Ctrl+F, ⌘/Ctrl+R | Find, replace in file |
| ⌘/Ctrl+Shift+F, ⌘/Ctrl+Shift+R | Find, replace in project |
| Ctrl+Space, Tab | Show completions, accept |
| ⌘/Ctrl+B | Go to definition |
| Alt+← / Alt+→ (macOS: ⌃⌘← / ⌃⌘→), mouse back/forward buttons | Back / Forward |
| Alt+1 (macOS: ⌘1) | Focus the file tree, or back to the editor |
| ↑ / ↓ (in the file tree) | Move |
| → / ← (in the file tree) | Open / close folder; → on a file opens it and moves into its editor |
| Enter (in the file tree) | Open / close folder, open file (focus stays in the tree) |
| ← at the very start of a file | Back to the file tree |

## Configuration

Optional: `~/.config/cthrough/config.toml` on Linux, `~/Library/Application Support/no.cthrough.cthrough/config.toml` on macOS.

```toml
clangd = "/path/to/clangd"                  # default: searched on PATH
cmake_args = ["-DPICO_BOARD=pico_w"]
make_args = ["all"]                         # extra args for the `make -n` dry run
font_size = 14.0
line_height = 1.4                           # row height as a multiple of font_size
tab_width = 2
theme = "system"                            # system | dark | light
hide_unused_includes = true                 # hide clangd's "not used directly" warnings
```

## License

MIT, see [LICENSE](LICENSE). The bundled Hack Bold font (`fonts/`) is under its own
MIT/Bitstream Vera license, see [fonts/Hack-LICENSE.md](fonts/Hack-LICENSE.md).
