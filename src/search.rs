//! Plain, case-sensitive text search: matches in one text (the find bar)
//! and in every project file (the project search modal).
//!
//! There is no index: a Pico project is a few hundred files at most, so a
//! fresh walk (same rules as the file tree) on a background thread takes
//! milliseconds. Open documents are searched in their buffers.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::project::Filter;

/// Files bigger than this are not searched (generated tables etc.).
const MAX_FILE_SIZE: u64 = 1 << 20;
/// The project search stops after this many hits.
pub const MAX_HITS: usize = 2000;
/// Longest line text kept for a hit (the rest is cut around the match).
const MAX_LINE: usize = 200;

/// Byte ranges of every (non-overlapping) occurrence of `query`.
pub fn find_all(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    text.match_indices(query)
        .map(|(i, m)| i..i + m.len())
        .collect()
}

/// Index of the first match starting after `from` (at or before it when
/// `backwards`), wrapping around the ends.
pub fn next_match(matches: &[Range<usize>], from: usize, backwards: bool) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    Some(if backwards {
        matches
            .iter()
            .rposition(|m| m.start < from)
            .unwrap_or(matches.len() - 1)
    } else {
        matches.iter().position(|m| m.start > from).unwrap_or(0)
    })
}

/// `text` with every `query` replaced by `with`, and how many there were.
pub fn replace_all(text: &str, query: &str, with: &str) -> (String, usize) {
    if query.is_empty() {
        return (text.to_owned(), 0);
    }
    (text.replace(query, with), text.matches(query).count())
}

/// One match in a project file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Canonical path.
    pub path: PathBuf,
    /// 0-based line.
    pub line: usize,
    /// Bytes in the file.
    pub range: Range<usize>,
    /// The line (trimmed, maybe cut around the match).
    pub line_text: String,
    /// The match in `line_text`.
    pub col: Range<usize>,
}

/// "1 match", "3 matches"… (`word` + "es"/"s" as English wants).
pub fn count(n: usize, word: &str) -> String {
    let plural = if word.ends_with('h') { "es" } else { "s" };
    format!("{n} {word}{}", if n == 1 { "" } else { plural })
}

/// Number of distinct files among `hits` (they come grouped by file).
pub fn file_count(hits: &[Hit]) -> usize {
    hits.windows(2).filter(|w| w[0].path != w[1].path).count() + usize::from(!hits.is_empty())
}

/// Every occurrence of `query` in the project's text files, files sorted
/// by path. `open` holds the buffers of open documents (canonical path →
/// text), which are searched instead of the file on disk. The bool is true
/// if the result stopped at `limit` hits.
pub fn search_project(
    filter: &Filter,
    query: &str,
    open: &HashMap<PathBuf, String>,
    limit: usize,
) -> (Vec<Hit>, bool) {
    let mut hits = Vec::new();
    if query.is_empty() {
        return (hits, false);
    }
    let mut paths: Vec<PathBuf> = crate::project::walker(filter)
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .map(|e| std::fs::canonicalize(e.path()).unwrap_or_else(|_| e.into_path()))
        .collect();
    paths.sort();
    for path in paths {
        let text = match open.get(&path) {
            Some(text) => text.clone(),
            None => match read_text(&path) {
                Some(text) => text,
                None => continue,
            },
        };
        let mut line = 0;
        let mut counted = 0;
        for range in find_all(&text, query) {
            line += text[counted..range.start].matches('\n').count();
            counted = range.start;
            let (line_text, col) = line_around(&text, &range);
            hits.push(Hit {
                path: path.clone(),
                line,
                range,
                line_text,
                col,
            });
            if hits.len() >= limit {
                return (hits, true);
            }
        }
    }
    (hits, false)
}

/// A file's text, unless it's too big, binary or not UTF-8.
pub fn read_text(path: &Path) -> Option<String> {
    if std::fs::metadata(path).ok()?.len() > MAX_FILE_SIZE {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if crate::document::looks_binary(&bytes) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// The line containing `m`, trimmed and cut to about [`MAX_LINE`] bytes,
/// and where the match is in it.
fn line_around(text: &str, m: &Range<usize>) -> (String, Range<usize>) {
    let start = text[..m.start].rfind('\n').map_or(0, |i| i + 1);
    let end = text[m.start..]
        .find('\n')
        .map_or(text.len(), |i| m.start + i);
    let mut a = start + (text[start..m.start].len() - text[start..m.start].trim_start().len());
    let mut b =
        end - (text[m.end.min(end)..end].len() - text[m.end.min(end)..end].trim_end().len());
    if b - a > MAX_LINE {
        a = a.max(m.start.saturating_sub(MAX_LINE / 3));
        b = b.min((a + MAX_LINE).max(m.end));
        while !text.is_char_boundary(a) {
            a -= 1;
        }
        while !text.is_char_boundary(b) {
            b += 1;
        }
    }
    let col = m.start - a..m.end.min(b) - a;
    (text[a..b].to_owned(), col)
}

/// Replace the one match at `range` in a file on disk, if the file still
/// has `query` there.
pub fn replace_in_file(
    path: &Path,
    range: &Range<usize>,
    query: &str,
    with: &str,
) -> std::io::Result<()> {
    let mut text = read_text(path).ok_or_else(|| std::io::Error::other("not a text file"))?;
    if text.get(range.clone()) != Some(query) {
        return Err(std::io::Error::other("file changed since the search"));
    }
    text.replace_range(range.clone(), with);
    std::fs::write(path, text)
}

/// Replace every `query` in a file on disk; how many were replaced.
pub fn replace_all_in_file(path: &Path, query: &str, with: &str) -> std::io::Result<usize> {
    let text = read_text(path).ok_or_else(|| std::io::Error::other("not a text file"))?;
    let (new, n) = replace_all(&text, query, with);
    if n > 0 {
        std::fs::write(path, new)?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::testutil::TempDir;

    #[test]
    fn finds_and_steps_through_matches() {
        let text = "ab ab ab";
        let m = find_all(text, "ab");
        assert_eq!(m, vec![0..2, 3..5, 6..8]);
        assert!(find_all(text, "").is_empty());
        assert_eq!(find_all("aaaa", "aa"), vec![0..2, 2..4]);
        assert_eq!(next_match(&m, 0, false), Some(1));
        assert_eq!(next_match(&m, 6, false), Some(0), "wraps to the start");
        assert_eq!(next_match(&m, 3, true), Some(0));
        assert_eq!(next_match(&m, 0, true), Some(2), "wraps to the end");
        assert_eq!(next_match(&[], 0, false), None);
        assert_eq!(replace_all(text, "ab", "x"), ("x x x".to_owned(), 3));
        assert_eq!(replace_all(text, "", "x"), (text.to_owned(), 0));
        assert_eq!(count(1, "match"), "1 match");
        assert_eq!(count(3, "match"), "3 matches");
        assert_eq!(count(2, "file"), "2 files");
    }

    #[test]
    fn hit_lines_are_trimmed_and_cut() {
        let text = "one\n    let x = needle;\r\nthree";
        let at = text.find("needle").unwrap();
        let (line, col) = line_around(text, &(at..at + 6));
        assert_eq!(line, "let x = needle;");
        assert_eq!(&line[col], "needle");
        let long = format!("{}needle{}", "a".repeat(500), "b".repeat(500));
        let at = long.find("needle").unwrap();
        let (line, col) = line_around(&long, &(at..at + 6));
        assert!(line.len() <= MAX_LINE + 10, "{}", line.len());
        assert_eq!(&line[col], "needle");
    }

    #[test]
    fn project_search_skips_build_and_binary_and_prefers_buffers() {
        let root = TempDir::new("search");
        root.write("src/a.c", "int needle;\n\nvoid f(void) { needle++; }\n");
        root.write("src/b.h", "nothing here\n");
        root.write("build/gen.c", "int needle;\n");
        root.write("data.bin", "needle\0\0");
        let c = root.write("src/c.c", "old text\n");
        let c = std::fs::canonicalize(c).unwrap();
        let open = HashMap::from([(c.clone(), "unsaved needle\n".to_owned())]);

        let (hits, truncated) = search_project(
            &Filter::new(&root, &Config::default()),
            "needle",
            &open,
            MAX_HITS,
        );
        assert!(!truncated);
        let lines: Vec<(String, usize)> = hits
            .iter()
            .map(|h| {
                (
                    h.path.file_name().unwrap().to_string_lossy().into_owned(),
                    h.line,
                )
            })
            .collect();
        assert_eq!(
            lines,
            [("a.c".into(), 0), ("a.c".into(), 2), ("c.c".into(), 0)]
        );
        assert_eq!(file_count(&hits), 2);
        assert_eq!(hits[2].path, c);
        assert_eq!(&hits[1].line_text[hits[1].col.clone()], "needle");

        let many = "x\n".repeat(MAX_HITS + 5);
        root.write("many.txt", &many);
        let (hits, truncated) = search_project(
            &Filter::new(&root, &Config::default()),
            "x",
            &HashMap::new(),
            MAX_HITS,
        );
        assert!(truncated);
        assert_eq!(hits.len(), MAX_HITS);
    }

    #[test]
    fn replaces_in_files_on_disk() {
        let root = TempDir::new("search-replace");
        let a = root.write("a.c", "foo bar foo\n");
        replace_in_file(&a, &(8..11), "foo", "baz").unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "foo bar baz\n");
        assert!(
            replace_in_file(&a, &(8..11), "foo", "x").is_err(),
            "changed since"
        );
        assert_eq!(replace_all_in_file(&a, "ba", "BA").unwrap(), 2);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "foo BAr BAz\n");
    }
}
