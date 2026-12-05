//! Go to definition and Back/Forward: the jump history and parsing clangd's
//! `textDocument/definition` reply.

use std::path::PathBuf;

use egui::Vec2;
use serde_json::Value;

use crate::diagnostics::LspPos;
use crate::lsp::uri_to_path;

/// A place in a file to come back to.
#[derive(Clone, Debug, PartialEq)]
pub struct NavPos {
    /// Canonical path.
    pub path: PathBuf,
    /// Cursor as a char index.
    pub cursor: usize,
    /// The editor's scroll offset.
    pub scroll: Vec2,
}

/// Places left by jumps, for Back and Forward.
#[derive(Default)]
pub struct History {
    back: Vec<NavPos>,
    forward: Vec<NavPos>,
}

impl History {
    /// A jump is leaving `from`.
    pub fn jumped(&mut self, from: NavPos) {
        self.back.push(from);
        self.forward.clear();
    }

    /// Where Back goes from `current`.
    pub fn back(&mut self, current: NavPos) -> Option<NavPos> {
        let to = self.back.pop()?;
        self.forward.push(current);
        Some(to)
    }

    /// Where Forward goes from `current`.
    pub fn forward(&mut self, current: NavPos) -> Option<NavPos> {
        let to = self.forward.pop()?;
        self.back.push(current);
        Some(to)
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

/// The first target of a definition reply: `Location`, `Location[]` or
/// `LocationLink[]`. `None` for `null` or no results.
pub fn parse_location(result: &Value) -> Option<(PathBuf, LspPos)> {
    let loc = match result {
        Value::Array(items) => items.first()?,
        other => other,
    };
    let uri = loc.get("uri").or_else(|| loc.get("targetUri"))?.as_str()?;
    let range = loc
        .get("range")
        .or_else(|| loc.get("targetSelectionRange"))?;
    let pos = |key| range.pointer(key).and_then(Value::as_u64);
    Some((
        uri_to_path(uri)?,
        LspPos {
            line: pos("/start/line")? as u32,
            character: pos("/start/character")? as u32,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pos(path: &str, cursor: usize) -> NavPos {
        NavPos {
            path: path.into(),
            cursor,
            scroll: Vec2::ZERO,
        }
    }

    #[test]
    fn back_and_forward() {
        let mut h = History::default();
        assert!(!h.can_go_back());
        h.jumped(pos("/a.c", 1));
        h.jumped(pos("/b.h", 2));
        // Now at /c.h:3.
        assert_eq!(h.back(pos("/c.h", 3)), Some(pos("/b.h", 2)));
        assert_eq!(h.back(pos("/b.h", 2)), Some(pos("/a.c", 1)));
        assert_eq!(h.back(pos("/a.c", 1)), None);
        assert_eq!(h.forward(pos("/a.c", 1)), Some(pos("/b.h", 2)));
        // A new jump drops what was ahead.
        h.jumped(pos("/b.h", 5));
        assert!(!h.can_go_forward());
        assert_eq!(h.back(pos("/d.c", 0)), Some(pos("/b.h", 5)));
    }

    #[test]
    fn parses_locations_and_links() {
        let range =
            json!({"start": {"line": 4, "character": 7}, "end": {"line": 4, "character": 9}});
        let want = Some((
            PathBuf::from("/p/util.h"),
            LspPos {
                line: 4,
                character: 7,
            },
        ));
        let loc = json!({"uri": "file:///p/util.h", "range": range});
        assert_eq!(parse_location(&loc), want);
        assert_eq!(parse_location(&json!([loc])), want);
        let link = json!([{"targetUri": "file:///p/util.h", "targetRange": range, "targetSelectionRange": range}]);
        assert_eq!(parse_location(&link), want);
        assert_eq!(parse_location(&Value::Null), None);
        assert_eq!(parse_location(&json!([])), None);
    }
}
