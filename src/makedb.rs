//! Generate `compile_commands.json` for plain Makefile projects by parsing
//! the output of a make dry run (`make -n -B -k -w`).
//!
//! Caveat: a dry run still evaluates `$(shell …)` and executes recipe lines
//! marked with `+` or containing `$(MAKE)`; nothing is compiled.

use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

/// Makefile names GNU make looks for, in its search order.
const MAKEFILE_NAMES: &[&str] = &["GNUmakefile", "makefile", "Makefile"];

/// Wrappers that may precede the real compiler.
const WRAPPERS: &[&str] = &["ccache", "sccache", "distcc", "icecc"];

/// Compiler options whose value is the next token (when not glued on).
const OPTS_WITH_ARG: &[&str] = &[
    "-o",
    "-I",
    "-D",
    "-U",
    "-include",
    "-imacros",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-MF",
    "-MT",
    "-MQ",
    "-x",
    "-L",
    "-l",
    "-Xlinker",
    "-Xassembler",
    "-Xpreprocessor",
    "--sysroot",
    "-target",
    "-arch",
];

const SOURCE_EXTS: &[&str] = &["c", "cc", "cpp", "cxx", "c++", "m", "s", "S"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub directory: String,
    pub file: String,
    pub arguments: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub entries: usize,
    /// Lines from make's stderr (errors, warnings), for the log.
    pub messages: Vec<String>,
}

pub fn find_makefile(root: &Path) -> Option<PathBuf> {
    MAKEFILE_NAMES
        .iter()
        .map(|n| root.join(n))
        .find(|p| p.is_file())
}

pub fn is_makefile(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| MAKEFILE_NAMES.contains(&n))
}

/// Run the dry run in `root` and write `<root>/compile_commands.json`.
pub fn generate(make: &Path, root: &Path, extra_args: &[String]) -> io::Result<Summary> {
    let output = Command::new(make)
        .args(["-n", "-B", "-k", "-w"])
        .args(extra_args)
        .current_dir(root)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let entries = parse_dry_run(&stdout, root);
    if !entries.is_empty() {
        let json = serde_json::to_string_pretty(&entries).map_err(io::Error::other)?;
        std::fs::write(root.join("compile_commands.json"), json)?;
    }
    Ok(Summary {
        entries: entries.len(),
        messages: String::from_utf8_lossy(&output.stderr)
            .lines()
            .map(str::to_string)
            .collect(),
    })
}

/// Turn make dry-run output into compile database entries.
pub fn parse_dry_run(output: &str, root: &Path) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut dirs: Vec<PathBuf> = vec![root.to_path_buf()];

    for line in logical_lines(output) {
        let trimmed = line.trim();
        if let Some(dir) = directory_change(trimmed, "Entering directory") {
            dirs.push(absolute(dirs.last().expect("non-empty"), Path::new(&dir)));
            continue;
        }
        if directory_change(trimmed, "Leaving directory").is_some() {
            if dirs.len() > 1 {
                dirs.pop();
            }
            continue;
        }
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("make") && trimmed.contains(": ")
        {
            continue;
        }
        // Each recipe line runs in its own shell starting in make's directory.
        let mut cwd = dirs.last().expect("non-empty").clone();
        for command in split_commands(trimmed) {
            let tokens = tokenize(&command);
            if tokens.first().map(String::as_str) == Some("cd") {
                if let Some(dir) = tokens.get(1) {
                    cwd = absolute(&cwd, Path::new(dir));
                }
                continue;
            }
            for entry in compile_entries(&tokens, &cwd) {
                entries.retain(|e| e.file != entry.file);
                entries.push(entry);
            }
        }
    }
    entries
}

/// Compiler paths used in an existing compile database (for clangd's
/// `--query-driver`). Bare names are left for the caller to resolve.
pub fn compilers_in_db(path: &Path) -> Vec<String> {
    #[derive(Deserialize)]
    struct Raw {
        arguments: Option<Vec<String>>,
        command: Option<String>,
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(raw) = serde_json::from_str::<Vec<Raw>>(&text) else {
        return Vec::new();
    };
    let mut compilers: Vec<String> = raw
        .into_iter()
        .filter_map(|r| match (r.arguments, r.command) {
            (Some(args), _) => args.into_iter().next(),
            (None, Some(cmd)) => tokenize(&cmd).into_iter().next(),
            _ => None,
        })
        .collect();
    compilers.sort();
    compilers.dedup();
    compilers
}

/// Does the compile database `db` build C++ sources of the project itself?
/// Only files in `root` count, outside `build_dir` and outside nested git
/// repos (a vendored SDK): pico-sdk compiles its own `new_delete.cpp` into
/// every program, C or not.
pub fn cpp_in_db(db: &Path, root: &Path, build_dir: &Path) -> bool {
    #[derive(Deserialize)]
    struct Raw {
        directory: Option<String>,
        file: String,
    }
    let Ok(text) = std::fs::read_to_string(db) else {
        return false;
    };
    let Ok(raw) = serde_json::from_str::<Vec<Raw>>(&text) else {
        return false;
    };
    raw.iter().any(|r| {
        let file = Path::new(r.directory.as_deref().unwrap_or("")).join(&r.file);
        crate::lang::Lang::is_cpp_source(&file)
            && std::fs::canonicalize(&file).is_ok_and(|f| own_file(&f, root, build_dir))
    })
}

/// Is `file` the project's own: in `root`, not in `build_dir`, not in a
/// nested git repo?
fn own_file(file: &Path, root: &Path, build_dir: &Path) -> bool {
    if !file.starts_with(root) || file.starts_with(build_dir) {
        return false;
    }
    file.ancestors()
        .skip(1)
        .take_while(|d| *d != root)
        .all(|d| !d.join(".git").exists())
}

/// Lines with backslash-newline continuations joined.
fn logical_lines(output: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for raw in output.lines() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(stripped) = raw.strip_suffix('\\') {
            current.push_str(stripped);
            current.push(' ');
        } else {
            current.push_str(raw);
            lines.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// `make[1]: Entering directory '/x/y'` → `/x/y`.
fn directory_change(line: &str, what: &str) -> Option<String> {
    if !line.starts_with("make") {
        return None;
    }
    let rest = &line[line.find(what)? + what.len()..];
    let rest = rest.trim();
    let inner = rest
        .trim_start_matches(['\'', '`', '"'])
        .trim_end_matches(['\'', '"']);
    Some(inner.to_string())
}

/// Split a shell line into commands on unquoted `&&`, `||`, `;` and `|`.
fn split_commands(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                } else if c == '\\'
                    && q == '"'
                    && let Some(n) = chars.next()
                {
                    cur.push(n);
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '\\' => {
                    cur.push(c);
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                }
                ';' => out.push(std::mem::take(&mut cur)),
                '&' | '|' => {
                    if chars.peek() == Some(&c) {
                        chars.next();
                    }
                    out.push(std::mem::take(&mut cur));
                }
                _ => cur.push(c),
            },
        }
    }
    out.push(cur);
    out.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Minimal POSIX-shell-like word splitting (quotes and backslashes).
fn tokenize(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_token = true;
                for n in chars.by_ref() {
                    if n == '\'' {
                        break;
                    }
                    cur.push(n);
                }
            }
            '"' => {
                in_token = true;
                while let Some(n) = chars.next() {
                    match n {
                        '"' => break,
                        '\\' => {
                            if let Some(m) = chars.next() {
                                if !matches!(m, '"' | '\\' | '$' | '`') {
                                    cur.push('\\');
                                }
                                cur.push(m);
                            }
                        }
                        _ => cur.push(n),
                    }
                }
            }
            '\\' => {
                in_token = true;
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            _ => {
                in_token = true;
                cur.push(c);
            }
        }
    }
    if in_token {
        tokens.push(cur);
    }
    tokens
}

/// Is this program name a C/C++ compiler driver?
/// Accepts e.g. `gcc`, `cc`, `clang-18`, `arm-none-eabi-gcc`, `/opt/x/bin/g++-13`.
fn is_compiler(program: &str) -> bool {
    let name = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program);
    // Strip a trailing version suffix: "-13", "-18.1".
    let name = match name.rsplit_once('-') {
        Some((head, ver))
            if !ver.is_empty() && ver.chars().all(|c| c.is_ascii_digit() || c == '.') =>
        {
            head
        }
        _ => name,
    };
    ["gcc", "cc", "clang", "g++", "c++", "clang++"]
        .iter()
        .any(|c| name == *c || name.ends_with(&format!("-{c}")))
}

fn compile_entries(tokens: &[String], cwd: &Path) -> Vec<Entry> {
    // Skip env assignments and compiler wrappers.
    let mut start = 0;
    while let Some(t) = tokens.get(start) {
        let is_assignment = t.contains('=')
            && !t.starts_with('-')
            && t.split('=').next().is_some_and(|k| {
                !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            });
        let is_wrapper = WRAPPERS.contains(
            &Path::new(t)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(""),
        );
        if is_assignment || is_wrapper {
            start += 1;
        } else {
            break;
        }
    }
    let args = &tokens[start..];
    let Some(program) = args.first() else {
        return Vec::new();
    };
    if !is_compiler(program) || !args.iter().any(|a| a == "-c") {
        return Vec::new();
    }
    let mut sources = Vec::new();
    let mut skip_next = false;
    for arg in &args[1..] {
        if skip_next {
            skip_next = false;
            continue;
        }
        if OPTS_WITH_ARG.contains(&arg.as_str()) {
            skip_next = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        let is_source = Path::new(arg)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| SOURCE_EXTS.contains(&e));
        if is_source {
            sources.push(arg.clone());
        }
    }
    let directory = cwd.to_string_lossy().into_owned();
    sources
        .into_iter()
        .map(|src| Entry {
            directory: directory.clone(),
            file: absolute(cwd, Path::new(&src))
                .to_string_lossy()
                .into_owned(),
            arguments: args.to_vec(),
        })
        .collect()
}

/// Join and lexically normalize (`.`/`..`) without touching the filesystem.
fn absolute(base: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    const ROOT: &str = "/proj";

    fn parse(out: &str) -> Vec<Entry> {
        parse_dry_run(out, Path::new(ROOT))
    }

    #[test]
    fn simple_makefile_output() {
        let out = "make: Entering directory '/proj'\n\
gcc -O3 -std=c99 -Wall -D_XOPEN_SOURCE=700 -Isrc -c src/main.c -o objects/main.o\n\
gcc -O3 -std=c99 -Wall -D_XOPEN_SOURCE=700 -Isrc -c src/core/store.c -o objects/core/store.o\n\
gcc -O3 -std=c99 -o app objects/main.o objects/core/store.o -lbsd\n\
make: Leaving directory '/proj'\n";
        let e = parse(out);
        assert_eq!(e.len(), 2, "link line ignored");
        assert_eq!(e[0].file, "/proj/src/main.c");
        assert_eq!(e[0].directory, "/proj");
        assert_eq!(e[1].file, "/proj/src/core/store.c");
        assert!(e[0].arguments.contains(&"-std=c99".to_string()));
        assert!(e[0].arguments.contains(&"-Isrc".to_string()));
        assert_eq!(e[0].arguments[0], "gcc");
    }

    #[test]
    fn cd_continuations_and_nested_make() {
        let out = "cd lib && cc -c util.c\n\
make[1]: Entering directory '/proj/drivers'\n\
arm-none-eabi-gcc-13 -mcpu=cortex-m0plus \\\n  -I ../include -c uart.c -o uart.o\n\
make[1]: Leaving directory '/proj/drivers'\n\
cc -c top.c\n";
        let e = parse(out);
        let files: Vec<&str> = e.iter().map(|e| e.file.as_str()).collect();
        assert_eq!(
            files,
            ["/proj/lib/util.c", "/proj/drivers/uart.c", "/proj/top.c"]
        );
        assert_eq!(e[1].directory, "/proj/drivers");
        assert!(e[1].arguments.iter().any(|a| a == "-mcpu=cortex-m0plus"));
    }

    #[test]
    fn wrappers_env_and_option_arguments() {
        let out = "CCACHE_DIR=/tmp ccache /usr/bin/clang-18 -I include.c -o out.c -c real.c\n\
echo gcc -c fake.c\n\
ar rcs libx.a a.o b.o\n\
mkdir -p objects; gcc -c 'with space.c' -o x.o\n";
        let e = parse(out);
        let files: Vec<&str> = e.iter().map(|e| e.file.as_str()).collect();
        assert_eq!(files, ["/proj/real.c", "/proj/with space.c"]);
        assert_eq!(
            e[0].arguments[0], "/usr/bin/clang-18",
            "wrapper and env dropped"
        );
    }

    #[test]
    fn later_duplicate_wins() {
        let e = parse("gcc -O0 -c a.c\ngcc -O2 -c a.c\n");
        assert_eq!(e.len(), 1);
        assert!(e[0].arguments.contains(&"-O2".to_string()));
    }

    #[test]
    fn tokenizer_and_compiler_names() {
        assert_eq!(
            tokenize(r#"gcc -DNAME="a b" 'x y' z\ w"#),
            ["gcc", "-DNAME=a b", "x y", "z w"]
        );
        for c in [
            "gcc",
            "cc",
            "clang-18",
            "arm-none-eabi-gcc",
            "/opt/x/bin/g++-13",
            "clang++",
        ] {
            assert!(is_compiler(c), "{c}");
        }
        for c in ["echo", "ar", "make", "gcc-ar", "ld", "mcc-tool"] {
            assert!(!is_compiler(c), "{c}");
        }
    }

    #[test]
    fn cpp_counts_only_the_projects_own_sources() {
        let dir = TempDir::new("cpp-in-db");
        let root = std::fs::canonicalize(&*dir).unwrap();
        let build = root.join("build");
        let db = dir.join("compile_commands.json");
        assert!(!cpp_in_db(&db, &root, &build), "no database");
        let write_db = |files: &[&str]| {
            let entries: Vec<_> = files
                .iter()
                .map(|f| {
                    dir.write(f, "");
                    serde_json::json!({"directory": root, "file": f, "arguments": ["c++"]})
                })
                .collect();
            std::fs::write(&db, serde_json::to_string(&entries).unwrap()).unwrap();
        };
        write_db(&["src/main.c", "build/gen.cpp", "sdk/lib/new_delete.cpp"]);
        dir.write("sdk/.git/HEAD", "");
        assert!(
            !cpp_in_db(&db, &root, &build),
            "build output and a submodule"
        );
        write_db(&["src/main.c", "src/led.cpp"]);
        assert!(cpp_in_db(&db, &root, &build));
    }

    #[test]
    fn generate_from_real_make() {
        let Ok(make) = which::which("make") else {
            eprintln!("make not found; skipping");
            return;
        };
        let dir = TempDir::fixture("makedb", "make-c99");
        let summary = generate(&make, &dir, &[]).unwrap();
        assert_eq!(summary.entries, 3, "messages: {:?}", summary.messages);
        let db = dir.join("compile_commands.json");
        let entries: Vec<Entry> =
            serde_json::from_str(&std::fs::read_to_string(&db).unwrap()).unwrap();
        assert!(
            entries
                .iter()
                .all(|e| e.arguments.contains(&"-std=c99".to_string())
                    && e.arguments.contains(&"-Isrc".to_string()))
        );
        assert!(entries.iter().any(|e| e.file.ends_with("src/core/thing.c")));
        assert_eq!(compilers_in_db(&db), ["cc"]);
        // Dry run: nothing was compiled.
        assert!(!dir.join("app").exists());
    }
}
