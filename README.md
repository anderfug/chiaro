# Chiaro

A small desktop editor for C11 microcontroller projects, mainly the Raspberry Pi Pico.

- Written in Rust with egui. Runs on Linux and Intel Macs (macOS 10.15+).
- Code intelligence from clangd: diagnostics, completion, parameter hints and go to definition.
- Reads CMake (pico-sdk) and simple Makefile projects to give clangd the right compiler flags.
- File tree, tabs, syntax highlighting, smart indentation, dark and light themes.
- C++ files work too: C++ highlighting, and clangd handles them like C. `.h` files count as C++ when the project builds its own C++ sources.
- No build or flash buttons: you build and flash from your own terminal.

![The editor in dark mode: a C file with a missing semicolon, and clangd's error in a popup over the squiggle](docs/screenshots/editor.png)

![Find in Project: matches grouped by file, with the file tree behind](docs/screenshots/search.png)

## Prerequisites

- [Rust](https://rustup.rs), to build Chiaro.
- **clangd**, for code intelligence.

Linux (Ubuntu/Debian):

```sh
sudo apt install clangd
```

macOS (Intel):

```sh
xcode-select --install   # macOS SDK and clangd
```

## Build

```sh
cargo build --release
./target/release/chiaro [PROJECT_DIR] [FILES...]
```

## clangd and compile_commands.json

Diagnostics, completion, parameter hints and go to definition all come from [clangd](https://clangd.llvm.org), which Chiaro starts in the background for each project. To understand your code, clangd needs to know how each file is compiled: the include paths, defines and compiler flags. It reads them from `compile_commands.json`, a compile database that lists the exact compiler command for every source file. Without it, clangd can't find your headers or the SDK's, and you get "file not found" errors.

Chiaro generates the database for you. When a project has none, a banner offers to create it (the Project menu has the same command):

- **CMake projects:** Chiaro runs `cmake -S . -B build -DCMAKE_EXPORT_COMPILE_COMMANDS=ON`, which writes `build/compile_commands.json`. Extra arguments go in `cmake_args` in the config (for example `-DPICO_BOARD=pico_w`).
- **Makefile projects:** Chiaro runs `make -n` (a dry run that only prints the commands) and writes `compile_commands.json` to the project root from its output. It does this again whenever you save the Makefile.

You can also make the file yourself, for example with CMake as above or with [Bear](https://github.com/rizsotto/Bear) (`bear -- make`). A `compile_commands.json` in the project root is used first, then the one in `build/`.

## Configuration

Settings > Settings… (⌘/Ctrl+,) edits the editor, file, build and clangd settings below, either **globally** or for **this project** only (the theme is in the Settings menu; tool paths and `query_driver` only in the files):

- **Global** settings live in `~/.config/chiaro/config.toml` on Linux, `~/Library/Application Support/no.chiaro.chiaro/config.toml` on macOS.
- **Project** settings live in `.chiaro_config.toml` in the project's root, and hold only what differs from the global ones. "Use global settings" removes the file. The tool paths (`clangd`, `cmake`, `make`) and `theme` are global only (ignored in a project file), so a cloned repo's file can't make Chiaro run another program.

Saving changes only the settings you edited, so comments in the files stay. You can also edit the files by hand; they're read when a project opens.

```toml
clangd = "/path/to/clangd"                  # default: searched on PATH
cmake_args = ["-DPICO_BOARD=pico_w"]
make_args = ["all"]                         # extra args for the `make -n` dry run
font_size = 14.0
line_height = 1.4                           # row height as a multiple of font_size
tab_width = 2
theme = "system"                            # system | dark | light
hide_unused_includes = true                 # hide clangd's "not used directly" warnings
big_file_mb = 2.0                           # bigger files open plain, without clangd: editable
                                            # in the project (saved with Ctrl+S, not autosaved;
                                            # closing asks), read-only outside it
hidden = [".git"]                           # not shown in the file tree (.gitignore patterns)
ignored = ["build", "target", ".cache", ".idea", "node_modules", ".DS_Store", ".pio",
           ".ccls-cache", ".vs", ".venv", "__pycache__", "*.swp", "*~"]
                                            # shown in brown, skipped by search and symbol scan,
                                            # like build_dir and .gitignore'd files
```

## License

MIT, see [LICENSE](LICENSE). The bundled Hack Bold font (`fonts/`) is under its own
MIT/Bitstream Vera license, see [fonts/Hack-LICENSE.md](fonts/Hack-LICENSE.md).
