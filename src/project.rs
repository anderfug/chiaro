//! Project file tree: lazily listed directories, kept fresh by a file watcher.

use std::path::{Path, PathBuf};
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_fixture_dirs_first_and_hides_build() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/host-c11");
        let names: Vec<String> = list_dir(&root).into_iter().map(|n| n.name).collect();
        assert_eq!(names.first().map(String::as_str), Some("src"));
        assert!(names.contains(&"CMakeLists.txt".to_string()));
        assert!(!names.contains(&"build".to_string()));
    }
}
