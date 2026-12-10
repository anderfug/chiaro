//! Project file tree: lazily listed directories, kept fresh by a file watcher.

use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use notify::{RecursiveMode, Watcher};

/// What the tree hides (`hidden` in the config) and what Find in Project and
/// the symbol scan skip (`ignored`, `build_dir`, the hidden entries, and
/// `.gitignore`d files). Both lists use `.gitignore` patterns, relative to
/// the root.
#[derive(Clone)]
pub struct Filter {
    root: PathBuf,
    hidden: Gitignore,
    ignored: Gitignore,
    /// Find in Project skips files bigger than this (`big_file_mb`; they
    /// open read-only and unsearchable anyway).
    pub big_limit: u64,
}

impl Filter {
    pub fn new(root: &Path, cfg: &crate::config::Config) -> Self {
        let rules = |patterns: Vec<&String>| {
            let mut builder = GitignoreBuilder::new(root);
            for p in patterns {
                if let Err(e) = builder.add_line(None, p) {
                    log::warn!("ignoring the pattern {p:?}: {e}");
                }
            }
            builder.build().unwrap_or_else(|_| Gitignore::empty())
        };
        // The build dir, anchored to the root (a relative path, normally).
        let build = format!("/{}", cfg.build_dir.trim_matches('/'));
        let build = Path::new(&cfg.build_dir).is_relative().then_some(&build);
        Self {
            root: root.to_path_buf(),
            hidden: rules(cfg.hidden.iter().collect()),
            ignored: rules(cfg.hidden.iter().chain(&cfg.ignored).chain(build).collect()),
            big_limit: cfg.big_limit(),
        }
    }

    fn hides(&self, path: &Path, is_dir: bool) -> bool {
        self.hidden.matched(path, is_dir).is_ignore()
    }

    /// Is `path` (under the root, or relative to it), or a folder it's in,
    /// hidden or ignored? `.gitignore` files aren't consulted here.
    fn ignores(&self, path: &Path, is_dir: bool) -> bool {
        self.ignored
            .matched_path_or_any_parents(path, is_dir)
            .is_ignore()
    }

    /// Is `path` (absolute) inside the root and hidden or ignored by the
    /// config (`hidden`, `ignored`, `build_dir`)? `.gitignore` isn't consulted.
    pub fn excludes(&self, path: &Path) -> bool {
        path.starts_with(&self.root) && self.ignores(path, path.is_dir())
    }

    /// The `.gitignore` files that apply in `dir`, deepest first.
    fn gitignores(&self, dir: &Path) -> Vec<Gitignore> {
        dir.ancestors()
            .take_while(|d| d.starts_with(&self.root))
            .map(|d| Gitignore::new(d.join(".gitignore")).0)
            .filter(|g| !g.is_empty())
            .collect()
    }
}

/// Does the deepest `.gitignore` rule matching `path` ignore it?
fn gitignored(rules: &[Gitignore], path: &Path, is_dir: bool) -> bool {
    rules
        .iter()
        .map(|g| g.matched(path, is_dir))
        .find(|m| !m.is_none())
        .is_some_and(|m| m.is_ignore())
}

pub struct TreeNode {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    /// Skipped by Find in Project and the symbol scan (drawn in its own colour).
    pub ignored: bool,
    /// `None` until the directory is first expanded.
    pub children: Option<Vec<TreeNode>>,
}

impl TreeNode {
    fn new(path: PathBuf, is_dir: bool, ignored: bool) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Self {
            path,
            name,
            is_dir,
            ignored,
            children: None,
        }
    }

    pub fn children(&mut self, filter: &Filter) -> &mut Vec<TreeNode> {
        let (path, ignored) = (&self.path, self.ignored);
        self.children
            .get_or_insert_with(|| list_dir(path, filter, ignored))
    }

    /// Re-read every directory that has been listed, keeping the same
    /// lazily-loaded shape.
    fn refresh(&mut self, filter: &Filter) {
        let Some(old) = self.children.take() else {
            return;
        };
        self.children = Some(list_dir(&self.path, filter, self.ignored));
        restore_open(self, &old, filter);
    }
}

/// Re-list the children of `node` that were listed in `old`.
fn restore_open(node: &mut TreeNode, old: &[TreeNode], filter: &Filter) {
    for kid in node.children.iter_mut().flatten() {
        if let Some(prev) = old.iter().find(|p| p.path == kid.path)
            && let Some(prev_kids) = &prev.children
        {
            kid.children = Some(list_dir(&kid.path, filter, kid.ignored));
            restore_open(kid, prev_kids, filter);
        }
    }
}

/// Walks the project for Find in Project and the symbol scan: skips what
/// `filter` hides or ignores, and `.gitignore`d files.
pub fn walker(filter: &Filter) -> ignore::WalkBuilder {
    let mut builder = ignore::WalkBuilder::new(&filter.root);
    let filter = filter.clone();
    builder
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .parents(true)
        .require_git(false)
        .filter_entry(move |e| {
            !filter.ignores(e.path(), e.file_type().is_some_and(|t| t.is_dir()))
        });
    builder
}

/// List one directory, all but what `filter` hides: dirs first, then
/// files, both alphabetically. Everything in an ignored dir is ignored.
fn list_dir(dir: &Path, filter: &Filter, ignored: bool) -> Vec<TreeNode> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let gitignores = filter.gitignores(dir);
    let mut nodes: Vec<TreeNode> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let is_dir = path.is_dir();
            if filter.hides(&path, is_dir) {
                return None;
            }
            let ignored =
                ignored || filter.ignores(&path, is_dir) || gitignored(&gitignores, &path, is_dir);
            Some(TreeNode::new(path, is_dir, ignored))
        })
        .collect();
    nodes.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    nodes
}

/// Commits shown in the Git Log panel.
const GIT_LOG_MAX: usize = 1000;

pub struct Project {
    pub root: PathBuf,
    pub tree: TreeNode,
    pub filter: Filter,
    /// `git status`: the branch, and files for the tree's and tabs' name
    /// colours.
    pub git: crate::git::Status,
    /// The current branch's newest commits (the Git Log panel).
    pub git_log: Vec<crate::git::LogEntry>,
    _watcher: Option<notify::RecommendedWatcher>,
    changes: Receiver<Change>,
}

/// What the watcher saw.
enum Change {
    /// Files changed; `scanned`: somewhere [`walker`] goes (ignoring
    /// `.gitignore`).
    Files { scanned: bool },
    /// Something in `.git` changed.
    Git,
}

/// What changed since the last [`Project::poll_changes`].
#[derive(Default)]
pub struct Changes {
    /// Somewhere the symbol scan looks (not in `build` etc.).
    pub scanned: bool,
    /// In `.git` (HEAD may have moved).
    pub git: bool,
}

impl Project {
    pub fn open(root: PathBuf, filter: Filter, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let mut tree = TreeNode::new(root.clone(), true, false);
        tree.children(&filter);
        let (tx, rx) = channel();
        let watch_root = root.clone();
        let watch_filter = filter.clone();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(event) = res else { return };
            if !matches!(
                event.kind,
                notify::EventKind::Create(_)
                    | notify::EventKind::Remove(_)
                    | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
            ) {
                return;
            }
            let rels: Vec<&Path> = event
                .paths
                .iter()
                .filter_map(|p| p.strip_prefix(&watch_root).ok())
                .collect();
            // Inside `.git`, files change on every git command: only told as
            // git activity (commit, checkout, pull...), objects left out.
            let (git, files): (Vec<&Path>, Vec<&Path>) =
                rels.into_iter().partition(|rel| rel.starts_with(".git"));
            if git.iter().any(|rel| !rel.starts_with(".git/objects")) {
                let _ = tx.send(Change::Git);
                wake();
            }
            if !files.is_empty() {
                let scanned = files
                    .iter()
                    .any(|rel| !watch_filter.ignores(rel, watch_root.join(rel).is_dir()));
                let _ = tx.send(Change::Files { scanned });
                wake();
            }
        })
        .and_then(|mut w| w.watch(&root, RecursiveMode::Recursive).map(|_| w))
        .map_err(|e| log::warn!("file watcher unavailable: {e}"))
        .ok();
        Self {
            git: crate::git::status(&root),
            git_log: crate::git::log(&root, GIT_LOG_MAX),
            root,
            tree,
            filter,
            _watcher: watcher,
            changes: rx,
        }
    }

    /// Re-run `git status` (after saves and git activity).
    pub fn read_git_status(&mut self) {
        self.git = crate::git::status(&self.root);
    }

    /// Re-read the commits (after git activity: HEAD may have moved).
    pub fn read_git_log(&mut self) {
        self.git_log = crate::git::log(&self.root, GIT_LOG_MAX);
    }

    /// Re-read the tree if the watcher reported file changes.
    pub fn poll_changes(&mut self) -> Changes {
        let (mut files, mut out) = (false, Changes::default());
        while let Ok(change) = self.changes.try_recv() {
            match change {
                Change::Files { scanned } => {
                    files = true;
                    out.scanned |= scanned;
                }
                Change::Git => out.git = true,
            }
        }
        if files {
            self.refresh();
        }
        out
    }

    /// Re-read every directory the tree has listed.
    pub fn refresh(&mut self) {
        self.tree.refresh(&self.filter);
    }
}

// ------------------------------------------------------ file operations

/// Where `input` (a name or relative path like `sub/x.c`) points from
/// `base`, which must lie in `root`. Refuses empty input, absolute paths,
/// paths leaving `root`, and targets that already exist.
pub fn target(root: &Path, base: &Path, input: &str) -> Result<PathBuf, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("enter a name".into());
    }
    let rel = Path::new(input);
    if rel.is_absolute() {
        return Err("use a path inside the project".into());
    }
    let mut path = base.to_path_buf();
    for part in rel.components() {
        match part {
            Component::Normal(p) => path.push(p),
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => {}
            _ => return Err("use a path inside the project".into()),
        }
    }
    if !path.starts_with(root) || path == root {
        return Err("use a path inside the project".into());
    }
    if path.exists() {
        return Err(format!("{} already exists", input));
    }
    Ok(path)
}

/// `path` after moving `from` to `to`, if `path` is `from` or inside it.
pub fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() {
        to.to_path_buf()
    } else {
        to.join(rest)
    })
}

/// Create a file holding `text` (and missing parent folders); never overwrites.
pub fn create_file(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(text.as_bytes())
}

/// The include guard for the header `name`: `my-led.h` → `MY_LED_H`.
pub fn header_guard(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// A new header `name`: its include guard around three empty lines.
pub fn header_text(name: &str) -> String {
    let g = header_guard(name);
    format!("#ifndef {g}\n#define {g}\n\n\n\n#endif /* {g} */\n")
}

/// A new C file: empty, or including its `header`.
pub fn source_text(header: Option<&str>) -> String {
    header.map_or_else(String::new, |h| format!("#include \"{h}\"\n\n"))
}

/// Rename or move `from` to `to`, creating `to`'s missing parent folders.
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(from, to)
}

/// Delete a file, or a folder with everything in it. Permanently.
pub fn delete(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_stay_new_and_inside_the_root() {
        let dir = crate::testutil::TempDir::fixture("target", "host-c11");
        let src = dir.join("src");
        assert_eq!(target(&dir, &src, "led.c"), Ok(src.join("led.c")));
        assert_eq!(target(&dir, &src, " sub/x.c "), Ok(src.join("sub/x.c")));
        assert_eq!(target(&dir, &src, "../lib/x.c"), Ok(dir.join("lib/x.c")));
        assert!(target(&dir, &src, "").is_err());
        assert!(target(&dir, &src, "main.c").is_err(), "exists");
        assert!(target(&dir, &src, "../../x.c").is_err(), "leaves the root");
        assert!(target(&dir, &src, "..").is_err(), "the root itself");
        assert!(target(&dir, &src, "/tmp/x.c").is_err());
    }

    #[test]
    fn new_headers_get_guards_and_sources_include_them() {
        assert_eq!(header_guard("led.h"), "LED_H");
        assert_eq!(header_guard("my-led2.h"), "MY_LED2_H");
        assert_eq!(
            header_text("led.h"),
            "#ifndef LED_H\n#define LED_H\n\n\n\n#endif /* LED_H */\n"
        );
        assert_eq!(source_text(Some("led.h")), "#include \"led.h\"\n\n");
        assert_eq!(source_text(None), "");
    }

    #[test]
    fn moved_maps_the_path_and_its_contents_only() {
        let (from, to) = (Path::new("/p/src"), Path::new("/p/lib/src"));
        assert_eq!(moved(from, from, to), Some(to.to_path_buf()));
        assert_eq!(
            moved(Path::new("/p/src/a/b.c"), from, to),
            Some(PathBuf::from("/p/lib/src/a/b.c"))
        );
        assert_eq!(moved(Path::new("/p/src2/b.c"), from, to), None);
    }

    #[test]
    fn lists_all_but_hidden_dirs_first_and_marks_ignored() {
        let dir = crate::testutil::TempDir::fixture("list", "host-c11");
        dir.write("build/CMakeCache.txt", "");
        dir.write(".git/HEAD", "");
        dir.write(".clangd", "");
        dir.write(".gitignore", "*.log\n!keep.log\n");
        dir.write("src/out.log", "");
        dir.write("src/keep.log", "");
        dir.write("out/rp2350/x.c", "");
        dir.write("lib/out/rp2350/y.c", "");
        let mut cfg = crate::config::Config::default();
        cfg.build_dir = "out/rp2350".into();
        let filter = Filter::new(&dir, &cfg);
        let list = |path: &Path, ignored| -> Vec<(String, bool)> {
            list_dir(path, &filter, ignored)
                .into_iter()
                .map(|n| (n.name, n.ignored))
                .collect()
        };
        let top = list(&dir, false);
        let s = |name: &str, ignored| (name.to_string(), ignored);
        assert_eq!(
            top,
            [
                s("build", true),
                s("lib", false),
                s("out", false),
                s("src", false),
                s(".clangd", false),
                s(".gitignore", false),
                s("CMakeLists.txt", false)
            ]
        );
        let src = list(&dir.join("src"), false);
        assert!(src.contains(&s("out.log", true)), "{src:?}");
        assert!(src.contains(&s("keep.log", false)), "{src:?}");
        assert!(src.contains(&s("main.c", false)), "{src:?}");
        assert_eq!(list(&dir.join("build"), true), [s("CMakeCache.txt", true)]);
        assert_eq!(list(&dir.join("out"), false), [s("rp2350", true)]);

        let walked: Vec<PathBuf> = walker(&filter)
            .build()
            .flatten()
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .map(|e| e.path().strip_prefix(&*dir).unwrap().to_path_buf())
            .collect();
        assert!(walked.contains(&PathBuf::from("src/main.c")), "{walked:?}");
        assert!(
            walked.contains(&PathBuf::from("src/keep.log")),
            "{walked:?}"
        );
        assert!(
            !walked
                .iter()
                .any(|p| p.starts_with("build") || p.starts_with(".git"))
        );
        assert!(!walked.contains(&PathBuf::from("src/out.log")));
        assert!(
            !walked.contains(&PathBuf::from("out/rp2350/x.c")),
            "build_dir"
        );
        assert!(
            walked.contains(&PathBuf::from("lib/out/rp2350/y.c")),
            "anchored"
        );
        assert!(walked.contains(&PathBuf::from(".clangd")));
    }
}
