//! Diagnostics as received from the language server, plus position mapping
//! between LSP (line, UTF-16 column) and Rust string offsets.

use std::ops::Range;

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error = 1,
    Warning = 2,
    Information = 3,
    Hint = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LspPos {
    pub line: u32,
    /// UTF-16 code units, per the LSP default position encoding.
    pub character: u32,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub start: LspPos,
    pub end: LspPos,
    pub severity: Severity,
    pub message: String,
    pub code: Option<String>,
    pub source: Option<String>,
}

impl Diagnostic {
    pub fn from_lsp(v: &Value) -> Option<Self> {
        let pos = |p: &Value| -> Option<LspPos> {
            Some(LspPos {
                line: p.get("line")?.as_u64()? as u32,
                character: p.get("character")?.as_u64()? as u32,
            })
        };
        let range = v.get("range")?;
        let severity = match v.get("severity").and_then(Value::as_u64) {
            Some(2) => Severity::Warning,
            Some(3) => Severity::Information,
            Some(4) => Severity::Hint,
            _ => Severity::Error,
        };
        let code = match v.get("code") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        };
        Some(Self {
            start: pos(range.get("start")?)?,
            end: pos(range.get("end")?)?,
            severity,
            message: v.get("message")?.as_str()?.to_string(),
            code,
            source: v.get("source").and_then(Value::as_str).map(str::to_string),
        })
    }

    /// `#include` of a header that cannot be found.
    pub fn is_include_error(&self) -> bool {
        if self.code.as_deref() == Some("pp_file_not_found") {
            return true;
        }
        let m = self.message.to_ascii_lowercase();
        m.contains("file not found") && (m.starts_with('\'') || m.contains("include"))
    }
}

/// Byte offsets of each line start, for fast position conversion.
pub struct LineIndex {
    starts: Vec<usize>,
    len: usize,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Self {
            starts,
            len: text.len(),
        }
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// Byte range of `line` without its trailing newline (clamped).
    pub fn line_range(&self, text: &str, line: usize) -> Range<usize> {
        if line >= self.starts.len() {
            return self.len..self.len;
        }
        let start = self.starts[line];
        let mut end = self.starts.get(line + 1).copied().unwrap_or(self.len);
        let bytes = text.as_bytes();
        while end > start && matches!(bytes[end - 1], b'\n' | b'\r') {
            end -= 1;
        }
        start..end
    }

    /// Line number containing byte offset `byte`.
    pub fn line_of(&self, byte: usize) -> usize {
        match self.starts.binary_search(&byte) {
            Ok(i) => i,
            Err(i) => i - 1,
        }
    }

    /// LSP position -> byte offset (clamped to the line / text).
    pub fn byte_of(&self, text: &str, pos: LspPos) -> usize {
        let line = pos.line as usize;
        if line >= self.starts.len() {
            return self.len;
        }
        let range = self.line_range(text, line);
        let mut units = 0u32;
        for (i, ch) in text[range.clone()].char_indices() {
            if units >= pos.character {
                return range.start + i;
            }
            units += ch.len_utf16() as u32;
        }
        range.end
    }

    /// Byte offset -> LSP position (for requests such as completion).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn lsp_of(&self, text: &str, byte: usize) -> LspPos {
        let byte = byte.min(self.len);
        let line = self.line_of(byte);
        let start = self.starts[line];
        let character = text[start..byte]
            .chars()
            .map(|c| c.len_utf16() as u32)
            .sum();
        LspPos {
            line: line as u32,
            character,
        }
    }
}

/// Byte offset -> char index (what egui's `CCursor` uses).
pub fn char_index(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())].chars().count()
}

/// Char index -> byte offset.
pub fn byte_index(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn utf16_roundtrip() {
        // 'ø' is 2 bytes / 1 UTF-16 unit, '𝄞' is 4 bytes / 2 UTF-16 units.
        let text = "int a;\n// ø𝄞x\r\nend";
        let idx = LineIndex::new(text);
        assert_eq!(idx.line_count(), 3);
        let x_byte = text.find('x').unwrap();
        let pos = idx.lsp_of(text, x_byte);
        assert_eq!(
            pos,
            LspPos {
                line: 1,
                character: 6
            }
        );
        assert_eq!(idx.byte_of(text, pos), x_byte);
        // Past end of line clamps to the line end (before \r\n).
        let clamped = idx.byte_of(
            text,
            LspPos {
                line: 1,
                character: 99,
            },
        );
        assert_eq!(&text[clamped..clamped + 2], "\r\n");
        // Past end of text clamps to text length.
        assert_eq!(
            idx.byte_of(
                text,
                LspPos {
                    line: 9,
                    character: 0
                }
            ),
            text.len()
        );
        assert_eq!(idx.line_range(text, 2), text.len() - 3..text.len());
    }

    #[test]
    fn char_byte_conversion() {
        let text = "aø𝄞b";
        assert_eq!(char_index(text, text.find('b').unwrap()), 3);
        assert_eq!(byte_index(text, 3), text.find('b').unwrap());
        assert_eq!(byte_index(text, 99), text.len());
    }

    #[test]
    fn include_error_classification() {
        let d = |msg: &str, code: Option<&str>| {
            Diagnostic::from_lsp(&json!({
                "range": {"start": {"line": 0, "character": 10}, "end": {"line": 0, "character": 18}},
                "severity": 1,
                "message": msg,
                "code": code,
                "source": "clang"
            }))
            .unwrap()
        };
        assert!(d("'nope.h' file not found", Some("pp_file_not_found")).is_include_error());
        assert!(d("'nope.h' file not found", None).is_include_error());
        assert!(
            !d(
                "use of undeclared identifier 'x'",
                Some("undeclared_var_use")
            )
            .is_include_error()
        );
        let w = Diagnostic::from_lsp(&json!({
            "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 1}},
            "severity": 2, "message": "unused variable"
        }))
        .unwrap();
        assert_eq!(w.severity, Severity::Warning);
        assert!(!w.is_include_error());
    }
}
