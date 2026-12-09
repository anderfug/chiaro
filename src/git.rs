//! Changes against git's HEAD: the committed text comes from the `git` CLI,
//! the line diff (`similar`) is computed in-process as you type.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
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

/// A file's state in `git status` (deleted files aren't listed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileStatus {
    /// Tracked, changed against HEAD (staged or not).
    Modified,
    /// New and staged, not committed yet.
    Added,
    /// New, not added to git.
    Untracked,
    /// Unresolved merge conflict.
    Conflict,
}

/// The current branch and the files with a [`FileStatus`].
#[derive(Debug, Default, PartialEq)]
pub struct Status {
    /// The root is inside a git repository (and git runs).
    pub repo: bool,
    pub branch: Option<String>,
    /// By absolute path.
    pub files: HashMap<PathBuf, FileStatus>,
}

/// `git status` of the repository `root` is in (empty outside one, or
/// without git). `--no-optional-locks`: a plain `git status` refreshes the
/// index (`index.lock`), which the watcher reports as git activity, which
/// would run this again, forever.
pub fn status(root: &Path) -> Status {
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .arg("--no-optional-locks")
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    // Paths are relative to the repository's top, which may be above `root`.
    let Some(top) = git(&["rev-parse", "--show-toplevel"]) else {
        return Status::default();
    };
    let args = [
        "status",
        "--porcelain=v1",
        "-z",
        "-b",
        "--untracked-files=all",
    ];
    let status = git(&args)
        .map(|out| parse_status(&out, Path::new(top.trim_end())))
        .unwrap_or_default();
    Status {
        repo: true,
        ..status
    }
}

/// Run `git -C root args`, with `stdin` as its input. Its output, or what it
/// said went wrong (stderr, else stdout: e.g. "nothing to commit").
pub fn run(root: &Path, args: &[&str], stdin: Option<&str>) -> Result<String, String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if let (Some(text), Some(mut input)) = (stdin, child.stdin.take()) {
        let _ = input.write_all(text.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim_end().to_string();
    if out.status.success() {
        Ok(text(&out.stdout))
    } else {
        let err = text(&out.stderr);
        Err(if err.is_empty() {
            text(&out.stdout)
        } else {
            err
        })
    }
}

/// The repository's local branches.
pub fn branches(root: &Path) -> Vec<String> {
    run(root, &["branch", "--format=%(refname:short)"], None)
        .map(|out| out.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Why `name` can't be a new branch (`None`: it can).
pub fn branch_name_error(root: &Path, name: &str) -> Option<String> {
    if name.is_empty() {
        Some("enter a name".into())
    } else if run(root, &["check-ref-format", "--branch", name], None).is_err() {
        Some(format!("\"{name}\" is not a valid branch name"))
    } else if branches(root).iter().any(|b| b == name) {
        Some(format!("branch {name} already exists"))
    } else {
        None
    }
}

/// Parse `git status --porcelain=v1 -z -b`: a `## branch...upstream` header,
/// then `XY path` entries (a rename or copy is followed by its old path).
fn parse_status(out: &str, top: &Path) -> Status {
    let mut status = Status::default();
    let mut fields = out.split('\0');
    while let Some(entry) = fields.next() {
        if let Some(head) = entry.strip_prefix("## ") {
            let name = head.strip_prefix("No commits yet on ").unwrap_or(head);
            status.branch = Some(if name.starts_with("HEAD (no branch)") {
                "HEAD (detached)".to_string()
            } else {
                name.split("...").next().unwrap_or(name).to_string()
            });
            continue;
        }
        let (Some(xy), Some(path)) = (entry.get(..2), entry.get(3..)) else {
            continue;
        };
        if xy.starts_with(['R', 'C']) {
            fields.next(); // the old path
        }
        let file = if xy.contains('U') || xy == "AA" || xy == "DD" {
            FileStatus::Conflict
        } else if xy == "??" {
            FileStatus::Untracked
        } else if xy.contains('D') {
            continue;
        } else if xy.starts_with('A') {
            FileStatus::Added
        } else {
            FileStatus::Modified
        };
        status.files.insert(top.join(path), file);
    }
    status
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
    fn status_entries() {
        use FileStatus::*;
        let top = Path::new("/r");
        let out = "## main...origin/main [ahead 1]\0 M a.c\0M  b.c\0MM c.c\0?? new/x.c\0\
                   A  s.c\0AM t.c\0 D gone.c\0D  rm.c\0R  new.c\0old.c\0UU u.c\0AA aa.c\0\
                   DU du.c\0";
        let status = parse_status(out, top);
        assert_eq!(status.branch.as_deref(), Some("main"));
        let mut got: Vec<_> = status.files.into_iter().collect();
        got.sort();
        let want = [
            ("/r/a.c", Modified),
            ("/r/aa.c", Conflict),
            ("/r/b.c", Modified),
            ("/r/c.c", Modified),
            ("/r/du.c", Conflict),
            ("/r/new/x.c", Untracked),
            ("/r/new.c", Modified),
            ("/r/s.c", Added),
            ("/r/t.c", Added),
            ("/r/u.c", Conflict),
        ];
        let want: Vec<_> = want.iter().map(|(p, s)| (PathBuf::from(p), *s)).collect();
        assert_eq!(got, want);
        // Other headers; nothing at all.
        let branch = |out: &str| parse_status(out, top).branch;
        assert_eq!(branch("## dev\0").as_deref(), Some("dev"));
        assert_eq!(
            branch("## No commits yet on main\0").as_deref(),
            Some("main")
        );
        assert_eq!(
            branch("## HEAD (no branch)\0").as_deref(),
            Some("HEAD (detached)")
        );
        assert_eq!(parse_status("", top), Status::default());
    }

    #[test]
    fn status_from_git() {
        let dir = TempDir::new("git-status");
        let git = |args: &[&str]| testutil::git(&dir, args);
        assert_eq!(status(&dir), Status::default(), "not a repository");
        if !git(&["init", "-q", "-b", "trunk"]) {
            return; // no git
        }
        assert!(status(&dir).repo);
        let changed = dir.write("app/src/a.c", "int a;\n");
        dir.write("app/src/same.c", "int s;\n");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(&changed, "int b;\n").unwrap();
        let staged = dir.write("app/src/staged.c", "int n;\n");
        git(&["add", "app/src/staged.c"]);
        let untracked = dir.write("app/new/u.c", "int u;\n");
        // From the repository's top, and from a project inside it.
        let top = std::fs::canonicalize(&*dir).unwrap();
        let abs = |p: &Path| top.join(p.strip_prefix(&*dir).unwrap());
        for root in [top.clone(), top.join("app")] {
            let status = status(&root);
            assert_eq!(status.branch.as_deref(), Some("trunk"));
            let mut got: Vec<_> = status.files.into_iter().collect();
            got.sort();
            assert_eq!(
                got,
                [
                    (abs(&untracked), FileStatus::Untracked),
                    (abs(&changed), FileStatus::Modified),
                    (abs(&staged), FileStatus::Added),
                ],
                "from {root:?}"
            );
        }
    }

    #[test]
    fn run_branches_and_names() {
        let dir = TempDir::new("git-run");
        if !testutil::git(&dir, &["init", "-q", "-b", "main"]) {
            return; // no git
        }
        dir.write("a.c", "int a;\n");
        assert_eq!(run(&dir, &["add", "a.c"], None), Ok(String::new()));
        // The message through stdin, several lines.
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-F",
            "-",
        ];
        assert!(run(&dir, &commit, Some("First\n\nBody\n")).is_ok());
        let msg = run(&dir, &["log", "-1", "--format=%B"], None).unwrap();
        assert_eq!(msg, "First\n\nBody");
        // Nothing to commit: git says so on stdout.
        let err = run(&dir, &commit, Some("again")).unwrap_err();
        assert!(err.contains("nothing"), "{err}");
        assert!(run(&dir, &["switch", "nope"], None).is_err());
        run(&dir, &["branch", "dev"], None).unwrap();
        assert_eq!(branches(&dir), ["dev", "main"]);
        assert_eq!(branch_name_error(&dir, "new-thing"), None);
        assert!(branch_name_error(&dir, "dev").unwrap().contains("exists"));
        assert!(
            branch_name_error(&dir, "a..b")
                .unwrap()
                .contains("not a valid")
        );
        assert!(branch_name_error(&dir, "").is_some());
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
