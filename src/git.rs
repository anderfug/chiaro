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
    /// The branch it tracks (`origin/main`), if any.
    pub upstream: Option<String>,
    /// Commits to push and to pull, as of the last fetch.
    pub ahead: usize,
    pub behind: usize,
    /// The repository's top folder.
    pub top: PathBuf,
    /// By absolute path (deleted files left out).
    pub files: HashMap<PathBuf, FileStatus>,
    /// Every changed file, deleted ones too, in git's order (the Commit
    /// dialog's list).
    pub changes: Vec<Change>,
}

/// One entry of `git status`.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// Absolute.
    pub path: PathBuf,
    /// A rename's or copy's old path.
    pub from: Option<PathBuf>,
    /// git's XY: the index's and the work tree's state (`' '`, `M`, `A`,
    /// `D`, `R`, `?`, `U`...).
    pub x: char,
    pub y: char,
}

impl Change {
    pub fn conflict(&self) -> bool {
        self.x == 'U'
            || self.y == 'U'
            || (self.x, self.y) == ('A', 'A')
            || (self.x, self.y) == ('D', 'D')
    }

    /// Something of it is staged.
    pub fn staged(&self) -> bool {
        !self.conflict() && !matches!(self.x, ' ' | '?')
    }

    pub fn deleted(&self) -> bool {
        !self.conflict() && (self.x == 'D' || self.y == 'D')
    }

    /// Its colour in the tree and tabs (`None`: deleted).
    pub fn status(&self) -> Option<FileStatus> {
        Some(if self.conflict() {
            FileStatus::Conflict
        } else if self.x == '?' {
            FileStatus::Untracked
        } else if self.deleted() {
            return None;
        } else if self.x == 'A' {
            FileStatus::Added
        } else {
            FileStatus::Modified
        })
    }

    /// In words, for the Commit dialog.
    pub fn describe(&self) -> &'static str {
        match self.status() {
            None => "deleted",
            Some(FileStatus::Conflict) => "conflict",
            Some(FileStatus::Untracked) => "untracked",
            Some(FileStatus::Added) => "new",
            Some(FileStatus::Modified) if self.from.is_some() => "renamed",
            Some(FileStatus::Modified) => "modified",
        }
    }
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
    let mut git = Command::new("git");
    git.arg("-C").arg(root).args(args);
    finish(git, stdin)
}

/// [`run`] for commands that talk to a remote (pull, push, fetch): they
/// never ask for a login, they fail. No terminal or GUI password prompts,
/// and ssh in batch mode (no passphrase or new-host questions; keys in
/// ssh-agent still work), unless the user has their own ssh command set up.
/// Started from a terminal, ssh would otherwise ask on it, and wait.
pub fn run_remote(root: &Path, args: &[&str]) -> Result<String, String> {
    let mut git = Command::new("git");
    git.arg("-C")
        .arg(root)
        .args(["-c", "core.askPass="])
        // Give up on a stalled HTTP transfer.
        .args([
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=30",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS");
    let own_ssh = std::env::var_os("GIT_SSH_COMMAND").is_some()
        || run(root, &["config", "core.sshCommand"], None).is_ok();
    if !own_ssh {
        git.env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o ConnectTimeout=15",
        );
    }
    finish(git, None)
}

/// The remote branches git knows of (`origin/dev`), as of the last fetch,
/// without the `origin/HEAD` pointers.
pub fn remote_branches(root: &Path) -> Vec<String> {
    let args = [
        "for-each-ref",
        "--format=%(refname:lstrip=2)",
        "refs/remotes",
    ];
    run(root, &args, None)
        .map(|out| {
            out.lines()
                .filter(|l| !l.ends_with("/HEAD"))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The repository's remotes (`origin`...).
pub fn remotes(root: &Path) -> Vec<String> {
    run(root, &["remote"], None)
        .map(|out| out.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Run `git`, feeding it `stdin`; see [`run`].
fn finish(mut git: Command, stdin: Option<&str>) -> Result<String, String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = git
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
    let mut status = Status {
        top: top.to_path_buf(),
        ..Status::default()
    };
    let mut fields = out.split('\0');
    while let Some(entry) = fields.next() {
        if let Some(head) = entry.strip_prefix("## ") {
            parse_head(head, &mut status);
            continue;
        }
        let mut xy = entry.chars();
        let (Some(x), Some(y), Some(path)) = (xy.next(), xy.next(), entry.get(3..)) else {
            continue;
        };
        // A rename or copy, staged (X) or not (Y, after `git add -N`), is
        // followed by its old path.
        let from = (matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C'))
            .then(|| fields.next())
            .flatten()
            .map(|old| top.join(old));
        let change = Change {
            path: top.join(path),
            from,
            x,
            y,
        };
        if let Some(file) = change.status() {
            status.files.insert(change.path.clone(), file);
        }
        status.changes.push(change);
    }
    status
}

/// One commit in the Git Log panel.
#[derive(Debug, Clone, PartialEq)]
pub struct LogEntry {
    /// Abbreviated.
    pub hash: String,
    pub author: String,
    /// `YYYY-MM-DD HH:MM` (absolute: never goes stale on screen).
    pub date: String,
    pub subject: String,
}

/// The newest `max` commits of the current branch (none before the first).
pub fn log(root: &Path, max: usize) -> Vec<LogEntry> {
    let max = format!("-n{max}");
    let args = [
        "log",
        &max,
        "--format=%h%x00%an%x00%ad%x00%s",
        "--date=format:%Y-%m-%d %H:%M",
    ];
    run(root, &args, None)
        .map(|out| parse_log(&out))
        .unwrap_or_default()
}

/// One commit per line, its fields NUL-separated.
fn parse_log(out: &str) -> Vec<LogEntry> {
    out.lines()
        .filter_map(|line| {
            let mut f = line.split('\0');
            Some(LogEntry {
                hash: f.next()?.to_string(),
                author: f.next()?.to_string(),
                date: f.next()?.to_string(),
                subject: f.next()?.to_string(),
            })
        })
        .collect()
}

/// `Status::branch` on a detached HEAD.
pub const DETACHED: &str = "HEAD (detached)";

/// The `## ` header of `git status -b`: `main...origin/main [ahead 1,
/// behind 2]`, `No commits yet on main`, `HEAD (no branch)`.
fn parse_head(head: &str, status: &mut Status) {
    let head = head.strip_prefix("No commits yet on ").unwrap_or(head);
    if head.starts_with("HEAD (no branch)") {
        status.branch = Some(DETACHED.into());
        return;
    }
    let (refs, counts) = head.split_once(" [").unwrap_or((head, ""));
    let (branch, upstream) = match refs.split_once("...") {
        Some((branch, upstream)) => (branch, Some(upstream.to_string())),
        None => (refs, None),
    };
    status.branch = Some(branch.to_string());
    status.upstream = upstream;
    for part in counts.trim_end_matches(']').split(", ") {
        let n = |word: &str| part.strip_prefix(word).and_then(|n| n.trim().parse().ok());
        if let Some(n) = n("ahead") {
            status.ahead = n;
        } else if let Some(n) = n("behind") {
            status.behind = n;
        }
    }
}

/// Stage `paths` as they are now (new, changed and deleted files).
pub fn stage(root: &Path, paths: &[PathBuf]) -> Result<String, String> {
    // Without paths, `git add -A` would stage everything.
    if paths.is_empty() {
        return Ok(String::new());
    }
    let mut args = vec!["add", "-A", "--"];
    args.extend(paths.iter().filter_map(|p| p.to_str()));
    run(root, &args, None)
}

/// Take `paths` out of the next commit (their changes stay in the files).
pub fn unstage(root: &Path, paths: &[PathBuf]) -> Result<String, String> {
    if paths.is_empty() {
        return Ok(String::new());
    }
    // Before the first commit there's no HEAD to restore the index from.
    let mut args = if run(root, &["rev-parse", "--verify", "-q", "HEAD"], None).is_ok() {
        vec!["restore", "--staged", "--"]
    } else {
        vec!["rm", "--cached", "-q", "-r", "--"]
    };
    args.extend(paths.iter().filter_map(|p| p.to_str()));
    run(root, &args, None)
}

/// Undo `change`: the file as in HEAD again, staged and on disk (a deleted
/// one comes back). A renamed file goes back to its old name; an added one
/// is only unstaged (it stays on disk, untracked).
pub fn rollback(root: &Path, change: &Change) -> Result<String, String> {
    let path = change.path.to_str().unwrap_or_default();
    let restore = |p: &str| {
        let args = [
            "restore",
            "--source=HEAD",
            "--staged",
            "--worktree",
            "--",
            p,
        ];
        run(root, &args, None)
    };
    match &change.from {
        // A copy's source stays as it is.
        Some(_) if change.x == 'C' || change.y == 'C' => {
            run(root, &["rm", "-q", "-f", "--", path], None)
        }
        Some(from) => {
            restore(from.to_str().unwrap_or_default())?;
            run(root, &["rm", "-q", "-f", "--", path], None)
        }
        None if change.x == 'A' => run(root, &["rm", "--cached", "-q", "--", path], None),
        None => restore(path),
    }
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
                   DU du.c\0 R wt.c\0wt-old.c\0";
        let status = parse_status(out, top);
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.top, top);
        // Every entry for the Commit dialog, deleted ones too: what's staged,
        // and in words.
        let changes: Vec<_> = status
            .changes
            .iter()
            .map(|c| {
                let name = c.path.strip_prefix(top).unwrap().to_str().unwrap();
                (name, c.staged(), c.describe())
            })
            .collect();
        assert_eq!(
            changes,
            [
                ("a.c", false, "modified"),
                ("b.c", true, "modified"),
                ("c.c", true, "modified"),
                ("new/x.c", false, "untracked"),
                ("s.c", true, "new"),
                ("t.c", true, "new"),
                ("gone.c", false, "deleted"),
                ("rm.c", true, "deleted"),
                ("new.c", true, "renamed"),
                ("u.c", false, "conflict"),
                ("aa.c", false, "conflict"),
                ("du.c", false, "conflict"),
                // A rename in the work tree (after `git add -N`).
                ("wt.c", false, "renamed"),
            ]
        );
        assert_eq!(
            status.changes[12].from.as_deref(),
            Some(Path::new("/r/wt-old.c"))
        );
        assert_eq!(
            status.changes[8].from.as_deref(),
            Some(Path::new("/r/old.c"))
        );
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
            ("/r/wt.c", Modified),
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
        let empty = parse_status("", top);
        assert!(empty.branch.is_none() && empty.files.is_empty() && empty.changes.is_empty());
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
    fn log_entries() {
        let out = "abc1234\x00Ann\x002026-12-09 10:00\x00Fix: blink\x00rate\n\
                   def5678\x00Bob\x002026-12-08 09:30\x00Init\nbroken line\n";
        let log = parse_log(out);
        assert_eq!(log.len(), 2);
        assert_eq!(
            log[0],
            LogEntry {
                hash: "abc1234".into(),
                author: "Ann".into(),
                date: "2026-12-09 10:00".into(),
                subject: "Fix: blink".into(),
            }
        );
        assert_eq!(log[1].subject, "Init");

        let dir = TempDir::new("git-log");
        if !testutil::git(&dir, &["init", "-q", "-b", "main"]) {
            return; // no git
        }
        assert!(super::log(&dir, 10).is_empty(), "no commits yet");
        for (i, msg) in ["one", "two", "three"].iter().enumerate() {
            dir.write("a.c", &format!("int a{i};\n"));
            testutil::git(&dir, &["add", "."]);
            testutil::git(&dir, &["commit", "-q", "-m", msg]);
        }
        let subjects: Vec<_> = super::log(&dir, 2).into_iter().map(|e| e.subject).collect();
        assert_eq!(subjects, ["three", "two"]);
    }

    #[test]
    fn rollback_changes() {
        let dir = TempDir::new("git-rollback");
        let git = |args: &[&str]| testutil::git(&dir, args);
        if !git(&["init", "-q", "-b", "main"]) {
            return; // no git
        }
        for (name, text) in [("m.c", "m"), ("d.c", "d"), ("r.c", "r")] {
            dir.write(name, text);
        }
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        dir.write("m.c", "edited");
        git(&["add", "m.c"]);
        dir.write("m.c", "edited again");
        std::fs::remove_file(dir.join("d.c")).unwrap();
        git(&["mv", "r.c", "moved.c"]);
        dir.write("new.c", "new");
        git(&["add", "new.c"]);
        for change in status(&dir).changes {
            rollback(&dir, &change).unwrap();
        }
        let read = |n: &str| std::fs::read_to_string(dir.join(n)).ok();
        assert_eq!(read("m.c").as_deref(), Some("m"));
        assert_eq!(read("d.c").as_deref(), Some("d"));
        assert_eq!(read("r.c").as_deref(), Some("r"));
        assert_eq!(read("moved.c"), None);
        assert_eq!(read("new.c").as_deref(), Some("new"), "kept, untracked");
        let left: Vec<_> = status(&dir).changes.iter().map(|c| c.x).collect();
        assert_eq!(left, ['?']);
    }

    #[test]
    fn rollback_a_copy_keeps_its_source() {
        let dir = TempDir::new("git-rollback-copy");
        let git = |args: &[&str]| testutil::git(&dir, args);
        if !git(&["init", "-q", "-b", "main"]) {
            return; // no git
        }
        git(&["config", "status.renames", "copies"]);
        dir.write("a.c", "int a;\nint b;\nint c;\nint d;\n");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        // (git looks for copies among the changed files: a.c is edited too.)
        std::fs::copy(dir.join("a.c"), dir.join("b.c")).unwrap();
        dir.write("a.c", "int a;\nint b;\nint c;\nint edited;\n");
        git(&["add", "."]);
        let changes = status(&dir).changes;
        let copy = changes.iter().find(|c| c.x == 'C').expect("a copy");
        rollback(&dir, copy).unwrap();
        assert!(!dir.join("b.c").exists());
        let a = std::fs::read_to_string(dir.join("a.c")).unwrap();
        assert!(a.contains("edited"), "the source keeps its edits");
    }

    #[test]
    fn status_header() {
        let head = |h: &str| {
            let s = parse_status(&format!("## {h}\0"), Path::new("/r"));
            (s.branch.unwrap(), s.upstream, s.ahead, s.behind)
        };
        let up = |u: &str| Some(u.to_string());
        assert_eq!(head("main"), ("main".into(), None, 0, 0));
        assert_eq!(
            head("main...origin/main"),
            ("main".into(), up("origin/main"), 0, 0)
        );
        assert_eq!(
            head("dev...origin/dev [ahead 1]"),
            ("dev".into(), up("origin/dev"), 1, 0)
        );
        assert_eq!(
            head("dev...origin/dev [behind 12]"),
            ("dev".into(), up("origin/dev"), 0, 12)
        );
        assert_eq!(
            head("main...origin/main [ahead 3, behind 2]"),
            ("main".into(), up("origin/main"), 3, 2)
        );
        assert_eq!(
            head("x...origin/x [gone]"),
            ("x".into(), up("origin/x"), 0, 0)
        );
        assert_eq!(head("No commits yet on main"), ("main".into(), None, 0, 0));
        assert_eq!(
            head("HEAD (no branch)"),
            ("HEAD (detached)".into(), None, 0, 0)
        );
    }

    #[test]
    fn remote_commands() {
        // A bare repository as the remote, and two clones of it.
        let dir = TempDir::new("git-remote");
        let remote = dir.join("remote.git");
        let (a, b) = (dir.join("a"), dir.join("b"));
        if !testutil::git(&dir, &["init", "-q", "--bare", "-b", "main", "remote.git"]) {
            return; // no git
        }
        testutil::git(&dir, &["init", "-q", "-b", "main", "a"]);
        testutil::git(&a, &["remote", "add", "origin", remote.to_str().unwrap()]);
        let commit = |repo: &Path, text: &str| {
            std::fs::write(repo.join("a.c"), text).unwrap();
            testutil::git(repo, &["add", "."]);
            testutil::git(repo, &["commit", "-q", "-m", text]);
        };
        assert_eq!(remotes(&a), ["origin"]);
        commit(&a, "one");
        // The first push of a branch creates it (and its upstream).
        assert!(status(&a).upstream.is_none());
        run_remote(&a, &["push", "-u", "origin", "main"]).unwrap();
        assert_eq!(status(&a).upstream.as_deref(), Some("origin/main"));
        commit(&a, "two");
        assert_eq!(status(&a).ahead, 1);
        run_remote(&a, &["push"]).unwrap();
        assert_eq!(status(&a).ahead, 0);
        // Another clone: behind after a fetch, then a fast-forward pull.
        let to = b.to_str().unwrap();
        testutil::git(&dir, &["clone", "-q", remote.to_str().unwrap(), to]);
        // A clone has origin/HEAD too; it's left out.
        assert_eq!(remote_branches(&b), ["origin/main"]);
        commit(&a, "three");
        run_remote(&a, &["push"]).unwrap();
        run_remote(&b, &["fetch"]).unwrap();
        assert_eq!(status(&b).behind, 1);
        run_remote(&b, &["pull", "--ff-only"]).unwrap();
        assert_eq!(std::fs::read_to_string(b.join("a.c")).unwrap(), "three");
        // Diverged: --ff-only refuses.
        commit(&a, "four");
        run_remote(&a, &["push"]).unwrap();
        commit(&b, "local");
        let err = run_remote(&b, &["pull", "--ff-only"]).unwrap_err();
        assert!(err.contains("fast-forward"), "{err}");
        // Nobody there: a quick error, no prompt, no hang.
        testutil::git(
            &b,
            &["remote", "add", "nowhere", "https://127.0.0.1:1/x.git"],
        );
        let started = std::time::Instant::now();
        assert!(run_remote(&b, &["fetch", "nowhere"]).is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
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
