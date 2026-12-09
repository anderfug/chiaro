//! Changes against git's HEAD: the committed text comes from the `git` CLI,
//! the line diff (`similar`) is computed in-process as you type.

use std::ops::Range;
use std::path::Path;
use std::process::Command;

use crate::diagnostics::char_index;
use crate::indent::Edit;

/// The file's text in HEAD. A file staged but not committed yet gives `""`
/// (all of it is added); untracked files, files outside a repository, or no
/// `git` at all give `None` (no change marks).
pub fn head_text(path: &Path) -> Option<String> {
    let dir = path.parent()?;
    let name = path.file_name()?.to_str()?;
    let show = |spec: String| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["show", &spec])
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    show(format!("HEAD:./{name}")).or_else(|| show(format!(":./{name}")).map(|_| String::new()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Added,
    Modified,
    Deleted,
}

/// One changed region: line ranges in HEAD's text (`old`) and the buffer
/// (`new`). A deletion has an empty `new` range at the line after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

impl Hunk {
    pub fn kind(&self) -> Kind {
        if self.old.is_empty() {
            Kind::Added
        } else if self.new.is_empty() {
            Kind::Deleted
        } else {
            Kind::Modified
        }
    }
}

/// The changed regions of `text` against `base`, top to bottom.
pub fn hunks(base: &str, text: &str) -> Vec<Hunk> {
    let diff = similar::TextDiff::from_lines(base, text);
    let mut out: Vec<Hunk> = Vec::new();
    for op in diff.ops() {
        if matches!(op, similar::DiffOp::Equal { .. }) {
            continue;
        }
        let (old, new) = (op.old_range(), op.new_range());
        // A delete next to an insert is one modified region.
        match out.last_mut() {
            Some(h) if h.old.end == old.start && h.new.end == new.start => {
                h.old.end = old.end;
                h.new.end = new.end;
            }
            _ => out.push(Hunk { old, new }),
        }
    }
    out
}

/// Byte range of lines `lines` in `text` (lines keep their line breaks).
fn line_bytes(text: &str, lines: &Range<usize>) -> Range<usize> {
    let mut starts = text.split_inclusive('\n').scan(0, |at, line| {
        let start = *at;
        *at += line.len();
        Some(start)
    });
    let start = starts.nth(lines.start).unwrap_or(text.len());
    let end = if lines.is_empty() {
        start
    } else {
        starts.nth(lines.len() - 1).unwrap_or(text.len())
    };
    start..end
}

/// HEAD's lines of `hunk`.
pub fn old_text<'a>(base: &'a str, hunk: &Hunk) -> &'a str {
    &base[line_bytes(base, &hunk.old)]
}

/// Put HEAD's lines back in place of the hunk's; the cursor goes to the
/// start of the region.
pub fn revert(text: &str, base: &str, hunk: &Hunk) -> Edit {
    let range = line_bytes(text, &hunk.new);
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..range.start]);
    out.push_str(old_text(base, hunk));
    out.push_str(&text[range.end..]);
    let cursor = char_index(&out, range.start);
    Edit {
        text: out,
        cursor: (cursor, cursor),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, TempDir};

    fn h(old: Range<usize>, new: Range<usize>) -> Hunk {
        Hunk { old, new }
    }

    #[test]
    fn hunks_of_each_kind() {
        let base = "a\nb\nc\nd\n";
        assert_eq!(hunks(base, base), vec![]);
        // Added in the middle, at the start, at the end.
        assert_eq!(hunks(base, "a\nb\nx\nc\nd\n"), vec![h(2..2, 2..3)]);
        assert_eq!(hunks(base, "x\na\nb\nc\nd\n"), vec![h(0..0, 0..1)]);
        assert_eq!(hunks(base, "a\nb\nc\nd\nx\n"), vec![h(4..4, 4..5)]);
        // Modified, and a modification next to an insertion.
        assert_eq!(hunks(base, "a\nB\nc\nd\n"), vec![h(1..2, 1..2)]);
        assert_eq!(hunks(base, "a\nB\nx\nc\nd\n"), vec![h(1..2, 1..3)]);
        // Deleted: an empty `new` range at the line after.
        assert_eq!(hunks(base, "a\nd\n"), vec![h(1..3, 1..1)]);
        assert_eq!(hunks(base, "a\nb\nc\n"), vec![h(3..4, 3..3)]);
        // Two separate changes.
        assert_eq!(
            hunks(base, "A\nb\nc\nD\n"),
            vec![h(0..1, 0..1), h(3..4, 3..4)]
        );
        // CRLF.
        assert_eq!(hunks("a\r\nb\r\n", "a\r\nB\r\n"), vec![h(1..2, 1..2)]);
        assert_eq!(h(1..1, 1..2).kind(), Kind::Added);
        assert_eq!(h(1..2, 1..2).kind(), Kind::Modified);
        assert_eq!(h(1..2, 1..1).kind(), Kind::Deleted);
    }

    #[test]
    fn revert_restores_head() {
        let base = "a\nb\nc\nd";
        for text in [
            "a\nb\nx\nc\nd",
            "x\na\nb\nc\nd",
            "a\nb\nc\nd\nx",
            "a\nB\nc\nd",
            "a\nB\nx\nc\nd",
            "a\nd",
            "a\nb\nc",
            "a\nb\nc\nd\n",
            "",
        ] {
            let mut t = text.to_string();
            // Revert from the bottom up, so earlier hunks' lines stay put.
            for hunk in hunks(base, text).iter().rev() {
                t = revert(&t, base, hunk).text;
            }
            assert_eq!(t, base, "from {text:?}");
        }
        let e = revert("a\nB\nc\n", "a\nb\nc\n", &h(1..2, 1..2));
        assert_eq!((e.text.as_str(), e.cursor), ("a\nb\nc\n", (2, 2)));
        assert_eq!(old_text("a\nb\nc\n", &h(1..3, 1..1)), "b\nc\n");
    }

    #[test]
    fn head_text_from_git() {
        let dir = TempDir::new("git-head");
        let git = |args: &[&str]| testutil::git(&dir, args);
        let outside = dir.write("lone.c", "x\n");
        assert_eq!(head_text(&outside), None);
        if !git(&["init", "-q"]) {
            return; // no git
        }
        let committed = dir.write("src/a.c", "int a;\n");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(&committed, "int b;\n").unwrap();
        let staged = dir.write("src/new.c", "int n;\n");
        git(&["add", "src/new.c"]);
        let untracked = dir.write("src/u.c", "int u;\n");
        assert_eq!(head_text(&committed).as_deref(), Some("int a;\n"));
        assert_eq!(head_text(&staged).as_deref(), Some(""));
        assert_eq!(head_text(&untracked), None);
    }
}
