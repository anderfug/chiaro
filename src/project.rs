//! Project file tree: lazily listed directories, kept fresh by a file watcher.

use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use notify::{RecursiveMode, Watcher};

/// Directory names never shown in the tree.
const HIDDEN_DIRS: &[&str] = &["build", ".git", "target", ".cache", "node_modules"];

pub struct TreeNode {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    /// `None` until the directory is first expanded.
    pub children: Option<Vec<TreeNode>>,
}

impl TreeNode {
    fn new(path: PathBuf, is_dir: bool) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Self {
            path,
            name,
            is_dir,
            children: None,
        }
    }

    pub fn children(&mut self) -> &mut Vec<TreeNode> {
        let path = &self.path;
        self.children.get_or_insert_with(|| list_dir(path))
    }

    /// Re-read every directory that has been listed, keeping the same
    /// lazily-loaded shape.
    pub fn refresh(&mut self) {
        let Some(old) = self.children.take() else {
            return;
        };
        self.children = Some(list_dir(&self.path));
        restore_open(self, &old);
    }
}

/// Re-list the children of `node` that were listed in `old`.
fn restore_open(node: &mut TreeNode, old: &[TreeNode]) {
    for kid in node.children.iter_mut().flatten() {
        if let Some(prev) = old.iter().find(|p| p.path == kid.path)
            && let Some(prev_kids) = &prev.children
        {
            kid.children = Some(list_dir(&kid.path));
            restore_open(kid, prev_kids);
        }
    }
}

/// Walks `dir` like the file tree shows it: honors `.gitignore`, hides
/// dotfiles and [`HIDDEN_DIRS`].
pub fn walker(dir: &Path) -> ignore::WalkBuilder {
    let mut builder = ignore::WalkBuilder::new(dir);
    builder
        .hidden(true)
        .git_ignore(true)
        .git_global(false)
        .parents(true)
        .require_git(false)
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !(e.file_type().is_some_and(|t| t.is_dir()) && HIDDEN_DIRS.contains(&name.as_ref()))
        });
    builder
}

/// List one directory: dirs first, then files, both alphabetically.
pub fn list_dir(dir: &Path) -> Vec<TreeNode> {
    let mut nodes: Vec<TreeNode> = walker(dir)
        .max_depth(Some(1))
        .build()
        .flatten()
        .filter(|e| e.depth() == 1)
        .map(|e| {
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            TreeNode::new(e.into_path(), is_dir)
        })
        .collect();
    nodes.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    nodes
}

pub struct Project {
    pub root: PathBuf,
    pub tree: TreeNode,
    _watcher: Option<notify::RecommendedWatcher>,
    changes: Receiver<()>,
}

impl Project {
    pub fn open(root: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let mut tree = TreeNode::new(root.clone(), true);
        tree.children();
        let (tx, rx) = channel();
        let watch_root = root.clone();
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
            let relevant = event.paths.iter().any(|p| {
                p.strip_prefix(&watch_root).is_ok_and(|rel| {
                    !rel.components().any(|c| {
                        let s = c.as_os_str().to_string_lossy();
                        HIDDEN_DIRS.contains(&s.as_ref()) || s.starts_with('.')
                    })
                })
            });
            if relevant {
                let _ = tx.send(());
                wake();
            }
        })
        .and_then(|mut w| w.watch(&root, RecursiveMode::Recursive).map(|_| w))
        .map_err(|e| log::warn!("file watcher unavailable: {e}"))
        .ok();
        Self {
            root,
            tree,
            _watcher: watcher,
            changes: rx,
        }
    }

    /// Re-read the tree if the watcher reported changes. Returns true if so.
    pub fn poll_changes(&mut self) -> bool {
        let mut changed = false;
        while self.changes.try_recv().is_ok() {
            changed = true;
        }
        if changed {
            self.tree.refresh();
        }
        changed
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
    fn lists_fixture_dirs_first_and_hides_build() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/host-c11");
        let names: Vec<String> = list_dir(&root).into_iter().map(|n| n.name).collect();
        assert_eq!(names.first().map(String::as_str), Some("src"));
        assert!(names.contains(&"CMakeLists.txt".to_string()));
        assert!(!names.contains(&"build".to_string()));
    }
}
