//! Names declared in the project's own files, so completion can rank them
//! above SDK and libc symbols. clangd does not say which header a
//! suggestion comes from, so we find declarations ourselves with
//! tree-sitter: functions, variables, parameters, typedefs, struct/union/enum
//! tags, enumerators, fields and `#define`s.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use tree_sitter::{Node, Parser};

use crate::lang::Lang;
use crate::project::Filter;

/// Files bigger than this are skipped by [`scan`] (generated tables etc.).
const MAX_FILE_SIZE: u64 = 1 << 20;

/// Every name declared in `text` (C or C++ source or header).
pub fn declared_names(text: &str, lang: Lang) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut parser = Parser::new();
    let language = match lang {
        Lang::C => tree_sitter_c::LANGUAGE,
        Lang::Cpp => tree_sitter_cpp::LANGUAGE,
    };
    if parser.set_language(&language.into()).is_err() {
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
            | "preproc_function_def"
            | "class_specifier"
            | "namespace_definition"
            | "alias_declaration" => {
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

/// The identifier a declarator declares: `*f(int)` → `f`, `a[3] = {..}` → `a`,
/// `&r` → `r`, `Led::on()` → `on`.
fn innermost(mut node: Node) -> Option<Node> {
    loop {
        match node.kind() {
            "identifier" | "field_identifier" | "type_identifier" => return Some(node),
            "parenthesized_declarator" | "reference_declarator" => node = node.named_child(0)?,
            "qualified_identifier" => node = node.child_by_field_name("name")?,
            _ => node = node.child_by_field_name("declarator")?,
        }
    }
}

/// Declared names of every C/C++ file in the project, keyed by canonical
/// path. Skips what `filter` ignores (build output, dotfiles, `.gitignore`d
/// files). `cpp_project` decides how `.h` files are parsed.
pub fn scan(filter: &Filter, cpp_project: bool) -> HashMap<PathBuf, HashSet<String>> {
    let mut files = HashMap::new();
    for entry in crate::project::walker(filter).build().flatten() {
        let path = entry.path();
        let Some(lang) = Lang::of(path, cpp_project) else {
            continue;
        };
        if entry.metadata().map_or(true, |m| m.len() > MAX_FILE_SIZE) {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        files.insert(canonical, declared_names(&text, lang));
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
        let names = declared_names(src, Lang::C);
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
    fn finds_cpp_declarations() {
        let src = r#"
namespace hw {
class Led : public Pin {
public:
    explicit Led(int pin);
    void toggle();
    int &level(int &out);
private:
    int pin_;
};
using LedPtr = Led *;
}
void hw::Led::toggle() { int local = 0; }
template <typename T> T clamp_to(T v) { return v; }
"#;
        let names = declared_names(src, Lang::Cpp);
        for want in [
            "hw", "Led", "toggle", "level", "out", "pin_", "LedPtr", "local", "clamp_to", "v",
        ] {
            assert!(names.contains(want), "missing {want}: {names:?}");
        }
        assert!(!names.contains("Pin"), "a base class is a use");
    }

    #[test]
    fn scans_project_files_but_not_build_output() {
        let root = crate::testutil::TempDir::new("symbols");
        root.write("src/util.h", "int project_fn(void);\n");
        root.write("build/gen.c", "int generated_fn(void);\n");
        root.write("notes.txt", "int not_c(void);\n");
        root.write("src/led.cpp", "int cpp_fn();\n");
        let filter = Filter::new(&root, &crate::config::Config::default());
        let symbols = ProjectSymbols::new(scan(&filter, false));
        assert!(symbols.contains("cpp_fn"));
        assert!(symbols.contains("project_fn"));
        assert!(!symbols.contains("generated_fn"));
        assert!(!symbols.contains("not_c"));
    }
}
