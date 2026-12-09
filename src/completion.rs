//! Code completion: turning clangd's `textDocument/completion` replies into
//! suggestions, filtering them as the user keeps typing, and applying the
//! accepted one. The editor shows them as grey "ghost" text plus a list
//! (`editor.rs`); `App` sends the requests (`app.rs`).
//!
//! Cursor positions are char indices, like egui's cursors.

use serde_json::Value;

use crate::diagnostics::{LineIndex, LspPos, byte_index, char_index};
use crate::indent::Edit;

/// Identifier length before suggestions open on their own (Ctrl+Space,
/// `.`, `->` and `#include` paths open them at any length).
pub const MIN_PREFIX: usize = 2;
/// Most suggestions kept from one reply.
pub const MAX_ITEMS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Function,
    Variable,
    Field,
    Type,
    Constant,
    Keyword,
    File,
    Folder,
    Other,
}

impl Kind {
    fn from_lsp(kind: u64) -> Self {
        match kind {
            2..=4 => Kind::Function,            // method, function, constructor
            5 | 10 => Kind::Field,              // field, property
            6 => Kind::Variable,                // variable
            7 | 8 | 13 | 22 | 25 => Kind::Type, // class, interface (typedef), enum, struct, type param
            12 | 20 | 21 => Kind::Constant,     // value, enum member, constant
            14 => Kind::Keyword,
            17 => Kind::File,
            19 => Kind::Folder,
            _ => Kind::Other, // text (clangd: object-like macros), snippet, ...
        }
    }

    /// One-letter tag shown in the list (plain ASCII: always in the fonts).
    pub fn letter(self) -> &'static str {
        match self {
            Kind::Function => "f",
            Kind::Variable => "v",
            Kind::Field => "m",
            Kind::Type => "T",
            Kind::Constant => "c",
            Kind::Keyword => "k",
            Kind::File => "h",
            Kind::Folder => "d",
            Kind::Other => "#",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// What the list shows, e.g. `gpio_put(uint gpio, bool value)`.
    pub label: String,
    /// What accepting inserts (without the `()` added for functions).
    pub insert: String,
    /// What the typed prefix is matched against.
    pub filter: String,
    pub kind: Kind,
    /// Type or return type, e.g. `void`.
    pub detail: String,
}

impl Item {
    /// A function without parameters: its label's parentheses hold nothing
    /// (or `void`), like `stdio_init_all()`.
    pub fn no_params(&self) -> bool {
        let (Some(open), Some(close)) = (self.label.find('('), self.label.rfind(')')) else {
            return false;
        };
        open < close && matches!(self.label[open + 1..close].trim(), "" | "void")
    }
}

/// A completion list attached to a document while the user types a word.
#[derive(Clone, Debug, Default)]
pub struct Session {
    /// Where the replaced text starts (char index); the typed prefix is
    /// `text[start..cursor]`.
    pub start: usize,
    pub items: Vec<Item>,
    /// Index into [`visible`]'s result.
    pub selected: usize,
    /// The selection moved by keyboard: scroll the list to it.
    pub scroll_to_selected: bool,
}

impl Session {
    /// A session waiting for its first reply.
    pub fn waiting(start: usize) -> Self {
        Self {
            start,
            ..Self::default()
        }
    }
}

/// What the editor asks `App` to request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trigger {
    /// Cursor (char index) at the time of the request.
    pub cursor: usize,
    /// `.`, `>`, `"`, `<` or `/` when one of those opened the list; `None`
    /// for typing an identifier or Ctrl+Space.
    pub character: Option<char>,
}

impl Trigger {
    /// `CompletionContext` for the request.
    pub fn context(&self) -> Value {
        match self.character {
            Some(c) => serde_json::json!({"triggerKind": 2, "triggerCharacter": c.to_string()}),
            None => serde_json::json!({"triggerKind": 1}),
        }
    }
}

pub fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Is `line` (or the line holding `byte`) an `#include`?
pub fn is_include_line(text: &str, byte: usize) -> bool {
    let start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..].trim_start();
    line.strip_prefix('#')
        .is_some_and(|rest| rest.trim_start().starts_with("include"))
}

/// Start (char index) of the identifier ending at `cursor`.
pub fn ident_start(text: &str, cursor: usize) -> usize {
    let byte = byte_index(text, cursor);
    let n = text[..byte]
        .chars()
        .rev()
        .take_while(|c| is_ident_char(*c))
        .count();
    cursor - n
}

/// Can the typed text between a session's start and the cursor still be
/// completed? (An identifier, or a path on an `#include` line.)
pub fn prefix_ok(text: &str, start: usize, cursor: usize) -> bool {
    if cursor < start {
        return false;
    }
    let (a, b) = (byte_index(text, start), byte_index(text, cursor));
    let include = is_include_line(text, a);
    text[a..b]
        .chars()
        .all(|c| is_ident_char(c) || (include && matches!(c, '/' | '.' | '-' | '+')))
}

/// Parse a completion reply (a `CompletionItem[]` or `CompletionList`).
/// Returns the replace start (char index) and at most [`MAX_ITEMS`] items:
/// those `is_project` accepts (declared in the user's own files) first, then
/// the rest, each group in clangd's order.
pub fn parse(
    result: &Value,
    text: &str,
    cursor: usize,
    is_project: impl Fn(&str) -> bool,
) -> (usize, Vec<Item>) {
    let raw = match result {
        Value::Array(items) => items.as_slice(),
        Value::Object(list) => list
            .get("items")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice),
        _ => &[],
    };
    let mut start = None;
    let mut items = Vec::new();
    for it in raw {
        let s = |key: &str| it.get(key).and_then(Value::as_str);
        let edit = it.get("textEdit");
        let new_text = edit.and_then(|e| e.get("newText")).and_then(Value::as_str);
        if start.is_none()
            && let Some(pos) = edit.and_then(|e| e.pointer("/range/start"))
            && let (Some(line), Some(character)) = (
                pos.get("line").and_then(Value::as_u64),
                pos.get("character").and_then(Value::as_u64),
            )
        {
            let index = LineIndex::new(text);
            let byte = index.byte_of(
                text,
                LspPos {
                    line: line as u32,
                    character: character as u32,
                },
            );
            start = Some(char_index(text, byte));
        }
        // clangd prefixes labels with a space or `•` (header-insertion marker).
        let label = s("label")
            .unwrap_or("")
            .trim_start_matches([' ', '•'])
            .to_string();
        let insert = new_text
            .or_else(|| s("insertText"))
            .map_or_else(|| label.clone(), str::to_string);
        if insert.is_empty() {
            continue;
        }
        items.push(Item {
            filter: s("filterText").map_or_else(|| insert.clone(), str::to_string),
            kind: Kind::from_lsp(it.get("kind").and_then(Value::as_u64).unwrap_or(1)),
            detail: s("detail").unwrap_or("").trim().to_string(),
            label,
            insert,
        });
    }
    // Ranked before truncating, so a project symbol far down the reply stays.
    let (mut items, rest): (Vec<Item>, Vec<Item>) =
        items.into_iter().partition(|it| is_project(&it.filter));
    items.extend(rest);
    items.truncate(MAX_ITEMS);
    let start = start
        .filter(|&s| s <= cursor)
        .unwrap_or_else(|| ident_start(text, cursor));
    (start, items)
}

/// Case-insensitive subsequence match (clangd matches fuzzily too, so
/// refiltering locally keeps the same items it sent).
fn fuzzy_match(candidate: &str, prefix: &str) -> bool {
    let mut chars = candidate.chars().flat_map(char::to_lowercase);
    prefix
        .chars()
        .flat_map(char::to_lowercase)
        .all(|p| chars.any(|c| c == p))
}

/// Indices of the items matching the typed prefix, in clangd's order.
pub fn visible(items: &[Item], prefix: &str) -> Vec<usize> {
    // On include lines the prefix may span folders (`pico/st`); match the
    // last path segment, which is what clangd's filter text holds.
    let prefix = prefix.rsplit('/').next().unwrap_or(prefix);
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| fuzzy_match(&it.filter, prefix))
        .map(|(i, _)| i)
        .collect()
}

/// Byte offset just past the identifier that continues after `byte`.
fn ident_end(text: &str, byte: usize) -> usize {
    byte + text[byte..]
        .char_indices()
        .find(|(_, c)| !is_ident_char(*c))
        .map_or(text.len() - byte, |(i, _)| i)
}

/// Does accepting `item` add `()`? (A function not already followed by `(`.)
fn adds_parens(text: &str, end_byte: usize, item: &Item) -> bool {
    item.kind == Kind::Function && !text[end_byte..].starts_with('(')
}

/// Replace `start..cursor` and the rest of the identifier under the cursor
/// with `item`. Functions get `()` with the cursor inside, or after it when
/// they take no parameters.
pub fn accept(text: &str, start: usize, cursor: usize, item: &Item) -> Edit {
    let a = byte_index(text, start.min(cursor));
    let mut b = ident_end(text, byte_index(text, cursor));
    // Include paths end in `"`/`>`: don't double one that is already there.
    if let Some(close) = item
        .insert
        .chars()
        .last()
        .filter(|c| matches!(c, '"' | '>'))
        && text[b..].starts_with(close)
    {
        b += 1;
    }
    let parens = adds_parens(text, b, item);
    let mut out = String::with_capacity(text.len() + item.insert.len() + 2);
    out.push_str(&text[..a]);
    out.push_str(&item.insert);
    if parens {
        out.push('(');
    }
    if parens && item.no_params() {
        out.push(')');
    }
    let cursor = char_index(&out, out.len());
    if parens && !item.no_params() {
        out.push(')');
    }
    out.push_str(&text[b..]);
    Edit {
        text: out,
        cursor: (cursor, cursor),
    }
}

/// The grey text shown after the cursor: what Tab would add, if `item`
/// extends the typed prefix.
pub fn ghost(text: &str, cursor: usize, prefix: &str, item: &Item) -> Option<String> {
    let rest = item.insert.strip_prefix(prefix)?;
    let b = ident_end(text, byte_index(text, cursor));
    let mut s = rest.to_string();
    if adds_parens(text, b, item) {
        s.push_str("()");
    }
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Shaped like clangd 21's reply for `gpio_p` (see the M4 spike).
    fn reply() -> Value {
        let item = |label: &str, kind: u64, detail: &str, name: &str| {
            json!({
                "label": label, "kind": kind, "detail": detail, "filterText": name,
                "insertText": name, "sortText": format!("40{name}"),
                "textEdit": {"newText": name, "range": {
                    "start": {"line": 1, "character": 4}, "end": {"line": 1, "character": 10}}}
            })
        };
        json!({"isIncomplete": true, "items": [
            item(" gpio_put(uint gpio, bool value)", 3, "void", "gpio_put"),
            item(" check_gpio_param(uint gpio)", 3, "void", "check_gpio_param"),
            item("•gpio_pull_up(uint gpio)", 3, "void", "gpio_pull_up"),
            item(" uint32_t", 8, "", "uint32_t"),
        ]})
    }

    #[test]
    fn parse_clangd_reply() {
        let text = "int main(void) {\n    gpio_p\n}";
        let cursor = char_index(text, text.find("gpio_p").unwrap() + 6);
        let (start, items) = parse(&reply(), text, cursor, |_| false);
        assert_eq!(start, cursor - 6);
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].label, "gpio_put(uint gpio, bool value)");
        assert_eq!(items[0].insert, "gpio_put");
        assert_eq!(items[0].kind, Kind::Function);
        assert_eq!(items[0].detail, "void");
        assert_eq!(items[2].label, "gpio_pull_up(uint gpio)");
        assert_eq!(items[3].kind, Kind::Type);
        // A bare array without textEdit falls back to the identifier start.
        let arr = json!([{"label": "foo", "kind": 6}]);
        let (start, items) = parse(&arr, "x = fo", 6, |_| false);
        assert_eq!((start, items[0].insert.as_str()), (4, "foo"));
        assert!(parse(&Value::Null, "", 0, |_| false).1.is_empty());
    }

    #[test]
    fn project_symbols_rank_first_before_truncation() {
        let mut raw: Vec<Value> = (0..80)
            .map(|i| json!({"label": format!("sdk_{i}"), "kind": 3}))
            .collect();
        raw.insert(70, json!({"label": "my_fn", "kind": 3}));
        raw.insert(5, json!({"label": "my_var", "kind": 6}));
        let (_, items) = parse(&Value::Array(raw), "my", 2, |n| n.starts_with("my_"));
        assert_eq!(items.len(), MAX_ITEMS);
        let names: Vec<&str> = items.iter().take(3).map(|i| i.insert.as_str()).collect();
        assert_eq!(names, ["my_var", "my_fn", "sdk_0"]);
    }

    #[test]
    fn visible_filters_fuzzily_in_order() {
        let (_, items) = parse(&reply(), "\n    gpio_p", 11, |_| false);
        let names = |idx: Vec<usize>| -> Vec<String> {
            idx.into_iter().map(|i| items[i].insert.clone()).collect()
        };
        assert_eq!(
            names(visible(&items, "gpio_p")),
            ["gpio_put", "check_gpio_param", "gpio_pull_up"]
        );
        assert_eq!(
            names(visible(&items, "GPIO_PU")),
            ["gpio_put", "gpio_pull_up"]
        );
        assert_eq!(names(visible(&items, "gpio_pul")), ["gpio_pull_up"]);
        assert!(visible(&items, "zz").is_empty());
        // Include paths match on the last segment.
        let files = vec![Item {
            label: "stdlib.h".into(),
            insert: "stdlib.h\"".into(),
            filter: "stdlib.h".into(),
            kind: Kind::File,
            detail: String::new(),
        }];
        assert_eq!(visible(&files, "pico/std"), [0]);
    }

    fn func(name: &str) -> Item {
        Item {
            label: format!("{name}(int x)"),
            insert: name.into(),
            filter: name.into(),
            kind: Kind::Function,
            detail: "void".into(),
        }
    }

    fn render(e: &Edit) -> String {
        let b = byte_index(&e.text, e.cursor.0);
        format!("{}|{}", &e.text[..b], &e.text[b..])
    }

    #[test]
    fn accept_inserts_parens_and_replaces_word() {
        // Function: `name(|)`.
        assert_eq!(
            render(&accept("  gpio_p;", 2, 8, &func("gpio_put"))),
            "  gpio_put(|);"
        );
        // Already followed by `(`: name only.
        assert_eq!(
            render(&accept("gpio_p(1)", 0, 6, &func("gpio_put"))),
            "gpio_put|(1)"
        );
        // Cursor mid-word: the tail is replaced, not duplicated.
        assert_eq!(
            render(&accept("gpio_pxyz = 1", 0, 6, &func("gpio_put"))),
            "gpio_put(|) = 1"
        );
        // No parameters: `name()|`.
        for label in ["stdio_init_all()", "stdio_init_all(void)"] {
            let none = Item {
                label: label.into(),
                ..func("stdio_init_all")
            };
            assert!(none.no_params());
            assert_eq!(
                render(&accept("stdio_in;", 0, 8, &none)),
                "stdio_init_all()|;"
            );
        }
        assert!(!func("gpio_put").no_params());
        // Not a function: just the name.
        let ty = Item {
            kind: Kind::Type,
            ..func("uint32_t")
        };
        assert_eq!(render(&accept("uint3 x", 0, 5, &ty)), "uint32_t| x");
        // Include path: the closing quote isn't doubled.
        let file = Item {
            label: "stdlib.h".into(),
            insert: "stdlib.h\"".into(),
            filter: "stdlib.h".into(),
            kind: Kind::File,
            detail: String::new(),
        };
        let text = "#include \"pico/st\"";
        assert_eq!(
            render(&accept(text, 15, 17, &file)),
            "#include \"pico/stdlib.h\"|"
        );
    }

    #[test]
    fn ghost_shows_what_tab_adds() {
        let f = func("gpio_put");
        assert_eq!(ghost("gpio_p", 6, "gpio_p", &f).as_deref(), Some("ut()"));
        assert_eq!(ghost("gpio_p(", 6, "gpio_p", &f).as_deref(), Some("ut"));
        // Fuzzy match that doesn't extend the prefix: no ghost.
        assert_eq!(
            ghost("gpio_p", 6, "gpio_p", &func("check_gpio_param")),
            None
        );
        let v = Item {
            kind: Kind::Variable,
            ..func("on")
        };
        assert_eq!(ghost("on", 2, "on", &v), None);
    }

    #[test]
    fn prefix_and_include_helpers() {
        assert_eq!(ident_start("x = gpio_p", 10), 4);
        assert!(prefix_ok("x = gpio_p", 4, 10));
        assert!(!prefix_ok("x = gpio_p(", 4, 11));
        assert!(!prefix_ok("x = gp", 5, 4));
        assert!(is_include_line("a\n  #  include \"pico/st", 10));
        assert!(prefix_ok("#include \"pico/st", 10, 17));
        assert!(!prefix_ok("x = a/b", 4, 7));
    }
}
