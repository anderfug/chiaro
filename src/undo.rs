//! Undo/redo for the editor. egui's own undoer stores the cursor with the
//! text, so a selection after an undo counts as an edit (and drops the
//! redo history), and a resting selection becomes an undo step. Here only
//! text changes make steps; the cursor is just restored with them.

/// The text and selection (sorted char indices) at some point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub text: String,
    pub cursor: (usize, usize),
}

/// Most undo steps kept per document.
const MAX_UNDOS: usize = 300;
/// Typed characters less than this many seconds apart form one step.
const GROUP_GAP: f64 = 1.0;

#[derive(Default)]
pub struct UndoHistory {
    undos: Vec<Snapshot>,
    redos: Vec<Snapshot>,
    /// The state recorded last frame.
    last: Option<Snapshot>,
    /// When and where (cursor after it) the last typed character was
    /// recorded; `None`: the next edit starts a new step.
    typing: Option<(f64, usize)>,
}

impl UndoHistory {
    /// Call every frame with the current state. A text change starts a new
    /// undo step, except single typed (or deleted) characters, which join
    /// the previous one while they come quickly and at the same place.
    pub fn record(&mut self, text: &str, cursor: (usize, usize), now: f64) {
        let Some(last) = self.last.as_mut() else {
            self.last = Some(Snapshot {
                text: text.to_owned(),
                cursor,
            });
            return;
        };
        if last.text == text {
            last.cursor = cursor; // a cursor move: not a step
            return;
        }
        let typed = one_char_edit(&last.text, text);
        let joins = typed
            && self
                .typing
                .is_some_and(|(t, at)| now - t < GROUP_GAP && last.cursor == (at, at));
        if !joins {
            self.undos.push(last.clone());
            if self.undos.len() > MAX_UNDOS {
                self.undos.remove(0);
            }
        }
        self.redos.clear();
        self.typing = typed.then_some((now, cursor.1));
        *last = Snapshot {
            text: text.to_owned(),
            cursor,
        };
    }

    /// Step back from `current`; the state to show.
    pub fn undo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let to = self.undos.pop()?;
        self.redos.push(current);
        Some(self.moved_to(to))
    }

    /// Step forward from `current` (after undos); the state to show.
    pub fn redo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let to = self.redos.pop()?;
        self.undos.push(current);
        Some(self.moved_to(to))
    }

    fn moved_to(&mut self, to: Snapshot) -> Snapshot {
        self.last = Some(to.clone());
        self.typing = None;
        to
    }
}

/// Is `new` `old` with one character inserted or deleted?
fn one_char_edit(old: &str, new: &str) -> bool {
    let prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    let removed = &old.as_bytes()[prefix..old.len() - suffix];
    let inserted = &new.as_bytes()[prefix..new.len() - suffix];
    let one_char = |b: &[u8]| std::str::from_utf8(b).is_ok_and(|s| s.chars().count() == 1);
    match (removed.is_empty(), inserted.is_empty()) {
        (true, false) => one_char(inserted) && inserted != b"\n",
        (false, true) => one_char(removed),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(text: &str, at: usize) -> Snapshot {
        Snapshot {
            text: text.to_owned(),
            cursor: (at, at),
        }
    }

    #[test]
    fn typing_groups_and_cursor_moves_are_not_steps() {
        let mut h = UndoHistory::default();
        h.record("", (0, 0), 0.0);
        h.record("a", (1, 1), 0.1);
        h.record("ab", (2, 2), 0.2);
        h.record("ab", (0, 2), 0.5); // selecting: not a step
        h.record("abc", (3, 3), 3.0); // after a pause: a new step
        assert_eq!(
            h.undo(snap("abc", 3)),
            Some(Snapshot {
                text: "ab".into(),
                cursor: (0, 2)
            })
        );
        assert_eq!(h.undo(snap("ab", 2)).map(|s| s.text), Some(String::new()));
        assert_eq!(h.undo(snap("", 0)), None);

        // Moving the cursor after undo keeps the redos.
        h.record("", (0, 0), 4.0);
        assert_eq!(h.redo(snap("", 0)).map(|s| s.text), Some("ab".into()));
        assert_eq!(h.redo(snap("ab", 2)).map(|s| s.text), Some("abc".into()));
        assert_eq!(h.redo(snap("abc", 3)), None);

        // A new edit after undo drops them.
        h.undo(snap("abc", 3));
        h.record("abX", (3, 3), 9.0);
        assert_eq!(h.redo(snap("abX", 3)), None);
    }

    #[test]
    fn typing_somewhere_else_is_a_new_step() {
        let mut h = UndoHistory::default();
        h.record("abc", (3, 3), 0.0);
        h.record("abcd", (4, 4), 0.1);
        h.record("abcd", (0, 0), 0.2);
        h.record("Xabcd", (1, 1), 0.3);
        assert_eq!(
            h.undo(snap("Xabcd", 1)).map(|s| s.text),
            Some("abcd".into())
        );
    }

    #[test]
    fn pastes_and_newlines_are_their_own_steps() {
        assert!(one_char_edit("ab", "abc"));
        assert!(one_char_edit("abc", "ac"));
        assert!(one_char_edit("aa", "aaa"));
        assert!(one_char_edit("a", "aø"));
        assert!(!one_char_edit("a", "abc"), "paste");
        assert!(!one_char_edit("a", "a\n"), "Enter");
        assert!(!one_char_edit("abc", "aXc"), "replace");
        let mut h = UndoHistory::default();
        h.record("", (0, 0), 0.0);
        h.record("x", (1, 1), 0.1);
        h.record("xpasted", (7, 7), 0.2);
        assert_eq!(h.undo(snap("xpasted", 7)).map(|s| s.text), Some("x".into()));
    }
}
