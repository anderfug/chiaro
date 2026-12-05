//! Names declared in the project's own files, so completion can rank them
//! above SDK and libc symbols. clangd does not say which header a
//! suggestion comes from, so we find declarations ourselves with
//! tree-sitter: functions, variables, parameters, typedefs, struct/union/enum
//! tags, enumerators, fields and `#define`s.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use tree_sitter::{Node, Parser};

/// Files bigger than this are skipped by [`scan`] (generated tables etc.).
const MAX_FILE_SIZE: u64 = 1 << 20;

/// Every name declared in `text` (C source or header).
pub fn declared_names(text: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_c::LANGUAGE.into())
        .is_err()
    {
        return names;
    }
    let Some(tree) = parser.parse(text, None) else {
        return names;
    };
    let src = text.as_bytes();
    let mut add = |node: Node| {
        if let Ok(name) = node.utf8_text(src) {
            names.insert(name.to_string());
        }
    };
    // Iterative walk: deeply nested code must not overflow the stack.
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        match node.kind() {
            "function_definition"
            | "declaration"
            | "type_definition"
            | "field_declaration"
            | "parameter_declaration" => {
                let mut c = node.walk();
                for d in node.children_by_field_name("declarator", &mut c) {
                    if let Some(id) = innermost(d) {
                        add(id);
                    }
                }
            }
            "struct_specifier"
            | "union_specifier"
            | "enum_specifier"
            | "enumerator"
            | "preproc_def"
            | "preproc_function_def" => {
                if let Some(name) = node.child_by_field_name("name") {
                    add(name);
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return names;
            }
        }
    }
}

/// The identifier a declarator declares: `*f(int)` → `f`, `a[3] = {..}` → `a`.
fn innermost(mut node: Node) -> Option<Node> {
    loop {
        match node.kind() {
            "identifier" | "field_identifier" | "type_identifier" => return Some(node),
            "parenthesized_declarator" => node = node.named_child(0)?,
            _ => node = node.child_by_field_name("declarator")?,
        }
    }
}

/// Declared names of every `.c`/`.h` file under `root`, keyed by canonical
/// path. Skips what the file tree hides (`.gitignore`, dotfiles, build
/// output).
pub fn scan(root: &Path) -> HashMap<PathBuf, HashSet<String>> {
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_global(false)
        .parents(true)
        .require_git(false)
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !(e.file_type().is_some_and(|t| t.is_dir())
                && crate::project::HIDDEN_DIRS.contains(&name.as_ref()))
        })
        .build();
    let mut files = HashMap::new();
    for entry in walker.flatten() {
        let path = entry.path();
        let is_c = matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("c" | "h" | "C" | "H")
        );
        if !is_c || entry.metadata().map_or(true, |m| m.len() > MAX_FILE_SIZE) {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        files.insert(canonical, declared_names(&text));
    }
    files
}

/// Declared names per project file.
#[derive(Default)]
pub struct ProjectSymbols {
    files: HashMap<PathBuf, HashSet<String>>,
}

impl ProjectSymbols {
    pub fn new(files: HashMap<PathBuf, HashSet<String>>) -> Self {
        Self { files }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.files.values().any(|names| names.contains(name))
    }

    pub fn set_file(&mut self, path: PathBuf, names: HashSet<String>) {
        self.files.insert(path, names);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_declarations_not_uses() {
        let src = r#"
#include <stdio.h>
#define LED_PIN 25
#define MAX(a, b) ((a) > (b) ? (a) : (b))
typedef struct point { int x, y; } point_t;
typedef unsigned (*callback_t)(void *ctx);
enum mode { MODE_OFF, MODE_ON = 3 };
union u { float f; unsigned bits; };
static const char *names[4] = {0};
int counter;
char *dup_name(const char *src, size_t len);
static int add(int a, int b) {
    int sum = a + b;
    printf("%d\n", sum);
    return sum;
}
"#;
        let names = declared_names(src);
        for want in [
            "LED_PIN",
            "MAX",
            "point",
            "x",
            "y",
            "point_t",
            "callback_t",
            "ctx",
            "mode",
            "MODE_OFF",
            "MODE_ON",
            "u",
            "f",
            "bits",
            "names",
            "counter",
            "dup_name",
            "src",
            "len",
            "add",
            "a",
            "b",
            "sum",
        ] {
            assert!(names.contains(want), "missing {want}: {names:?}");
        }
        for not in ["printf", "stdio", "size_t", "int"] {
            assert!(!names.contains(not), "unexpected {not}");
        }
    }

    #[test]
    fn scans_project_files_but_not_build_output() {
        let root = std::env::temp_dir().join(format!("cthrough-symbols-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("build")).unwrap();
        std::fs::write(root.join("src/util.h"), "int project_fn(void);\n").unwrap();
        std::fs::write(root.join("build/gen.c"), "int generated_fn(void);\n").unwrap();
        std::fs::write(root.join("notes.txt"), "int not_c(void);\n").unwrap();
        let symbols = ProjectSymbols::new(scan(&root));
        assert!(symbols.contains("project_fn"));
        assert!(!symbols.contains("generated_fn"));
        assert!(!symbols.contains("not_c"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
