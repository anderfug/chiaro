//! Smart indentation for C: Enter keeps/extends indentation, Tab inserts
//! spaces, `}` snaps to its matching `{`, and a reindent command based on a
//! small C lexer (brace depth, `switch`/`case`, braceless control bodies).
//!
//! All functions are pure: they take the text and a selection in *char*
//! indices (what egui's cursors use) and return the new text and selection.

use crate::diagnostics::{byte_index, char_index};

/// Result of an editing operation. `cursor` is (start, end) in chars; equal
/// values mean a plain cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub text: String,
    pub cursor: (usize, usize),
}

fn newline_str(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn line_start(text: &str, byte: usize) -> usize {
    text[..byte].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, byte: usize) -> usize {
    text[byte..].find('\n').map_or(text.len(), |i| byte + i)
}

fn leading_ws(s: &str) -> &str {
    &s[..s.len() - s.trim_start_matches([' ', '\t']).len()]
}

/// Remove a trailing `// comment` (outside string/char literals) and
/// trailing whitespace.
fn strip_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == b'\\' {
                    i += 1;
                } else if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
                    return line[..i].trim_end();
                }
            }
        }
        i += 1;
    }
    line.trim_end()
}

fn sel_bytes(text: &str, sel: (usize, usize)) -> (usize, usize) {
    let (a, b) = (sel.0.min(sel.1), sel.0.max(sel.1));
    (byte_index(text, a), byte_index(text, b))
}

/// Enter: new line with the current line's indentation, one level more
/// after `{`; between `{` and `}` the brace moves to its own line. After a
/// `{` that ends the line and is still unclosed (the file has more `{` than
/// `}`), the closing `}` is added on the line below.
pub fn newline(text: &str, sel: (usize, usize), tab_width: usize) -> Edit {
    let (s, e) = sel_bytes(text, sel);
    let nl = newline_str(text);
    let before = &text[..s];
    let after = &text[e..];
    let ls = line_start(before, before.len());
    let cur_before = &before[ls..];
    let base = leading_ws(cur_before).to_string();
    let opens = strip_line_comment(cur_before).ends_with('{');

    // Don't leave trailing whitespace on the line being split.
    let kept_before = before.trim_end_matches([' ', '\t']);
    let kept_before = if kept_before.len() < ls {
        &before[..ls]
    } else {
        kept_before
    };
    let moved = after.trim_start_matches([' ', '\t']);
    let rest_blank = moved.is_empty() || moved.starts_with(['\n', '\r']);
    let auto_close = opens && rest_blank && {
        let joined = format!("{before}{after}");
        let open_pos = ls + strip_line_comment(cur_before).len() - 1;
        let scan = scan(&joined);
        let is_code_brace = scan.braces.iter().any(|&(p, c)| p == open_pos && c == '{');
        is_code_brace && brace_balance(&scan) > 0
    };

    let indent = if opens {
        format!("{base}{}", " ".repeat(tab_width))
    } else {
        base.clone()
    };
    let mut out = String::with_capacity(text.len() + indent.len() * 2 + 4);
    out.push_str(kept_before);
    out.push_str(nl);
    out.push_str(&indent);
    let cursor = char_index(&out, out.len());
    if opens && moved.starts_with('}') {
        out.push_str(nl);
        out.push_str(&base);
    } else if auto_close {
        out.push_str(nl);
        out.push_str(&base);
        out.push('}');
    }
    out.push_str(moved);
    Edit {
        text: out,
        cursor: (cursor, cursor),
    }
}

/// Tab: replace the selection with spaces up to the next tab stop.
pub fn tab(text: &str, sel: (usize, usize), tab_width: usize) -> Edit {
    let (s, e) = sel_bytes(text, sel);
    let col = text[line_start(text, s)..s].chars().count();
    let n = tab_width - col % tab_width.max(1);
    let mut out = String::with_capacity(text.len() + n);
    out.push_str(&text[..s]);
    out.push_str(&" ".repeat(n));
    let cursor = char_index(&out, out.len());
    out.push_str(&text[e..]);
    Edit {
        text: out,
        cursor: (cursor, cursor),
    }
}

/// Shift+Tab: remove one indentation level (or one tab) from the cursor's line.
pub fn shift_tab(text: &str, sel: (usize, usize), tab_width: usize) -> Edit {
    let (s, e) = sel_bytes(text, sel);
    let ls = line_start(text, s);
    let line = &text[ls..line_end(text, ls)];
    let remove = if line.starts_with('\t') {
        1
    } else {
        line.len() - line.trim_start_matches(' ').len()
    }
    .min(tab_width.max(1));
    let out = format!("{}{}", &text[..ls], &text[ls + remove..]);
    let map = |b: usize| -> usize {
        if b <= ls {
            b
        } else if b < ls + remove {
            ls
        } else {
            b - remove
        }
    };
    let (ns, ne) = (map(s), map(e));
    Edit {
        cursor: (char_index(&out, ns), char_index(&out, ne)),
        text: out,
    }
}

/// Backspace with only spaces before the cursor: delete back to the previous
/// tab stop, so one Backspace removes one indent level (the mirror of `tab`).
/// `None`: an ordinary Backspace (a selection, column 0, text or a tab before
/// the cursor).
pub fn backspace(text: &str, sel: (usize, usize), tab_width: usize) -> Option<Edit> {
    if sel.0 != sel.1 {
        return None;
    }
    let s = byte_index(text, sel.0);
    let ls = line_start(text, s);
    let before = &text[ls..s];
    if before.is_empty() || before.bytes().any(|b| b != b' ') {
        return None;
    }
    let col = before.len();
    let to = ls + (col - 1) / tab_width.max(1) * tab_width.max(1);
    let out = format!("{}{}", &text[..to], &text[s..]);
    let cursor = char_index(&out, to);
    Some(Edit {
        text: out,
        cursor: (cursor, cursor),
    })
}

/// Ctrl+/: comment out the lines touched by the selection with `// ` at
/// their smallest indentation, or, if every non-blank one already starts
/// with `//`, remove it (and one space after it). Blank lines are left alone.
pub fn toggle_comment(text: &str, sel: (usize, usize)) -> Edit {
    let (s, e) = sel_bytes(text, sel);
    let first = line_start(text, s);
    // A selection ending at the start of a line doesn't include that line.
    let end = if e > s && line_start(text, e) == e {
        e - 1
    } else {
        e
    };
    let mut lines = Vec::new();
    let mut ls = first;
    loop {
        let le = line_end(text, ls);
        lines.push(ls..le);
        if le >= end.max(ls) || le == text.len() {
            break;
        }
        ls = le + 1;
    }
    let body = |r: &std::ops::Range<usize>| text[r.clone()].trim_end_matches('\r');
    let code: Vec<_> = lines
        .iter()
        .filter(|r| !body(r).trim().is_empty())
        .collect();
    let uncomment = !code.is_empty()
        && code
            .iter()
            .all(|r| body(r).trim_start_matches([' ', '\t']).starts_with("//"));
    let indent = code
        .iter()
        .map(|r| leading_ws(body(r)).len())
        .min()
        .unwrap_or(0);

    // (byte position in `text`, bytes removed there, bytes inserted there)
    let mut edits: Vec<(usize, usize, usize)> = Vec::new();
    for r in code {
        let ws = leading_ws(body(r)).len();
        if uncomment {
            let after = &text[r.start + ws + 2..];
            let n = if after.starts_with(' ') { 3 } else { 2 };
            edits.push((r.start + ws, n, 0));
        } else {
            edits.push((r.start + indent, 0, 3));
        }
    }
    let mut out = String::with_capacity(text.len() + edits.len() * 3);
    let mut prev = 0;
    for &(at, removed, inserted) in &edits {
        out.push_str(&text[prev..at]);
        if inserted > 0 {
            out.push_str("// ");
        }
        prev = at + removed;
    }
    out.push_str(&text[prev..]);
    // `stay`: a position right at an insertion stays before it (so a
    // selection starting at a line start covers the new `// `).
    let map = |b: usize, stay: bool| -> usize {
        let mut shift = 0isize;
        for &(at, removed, inserted) in &edits {
            if b < at || (b == at && (inserted == 0 || stay)) {
                break;
            }
            if b < at + removed {
                return (at as isize + shift) as usize;
            }
            shift += inserted as isize - removed as isize;
        }
        (b as isize + shift) as usize
    };
    Edit {
        cursor: (
            char_index(&out, map(s, s < e)),
            char_index(&out, map(e, false)),
        ),
        text: out,
    }
}

/// Open minus close code braces (strings, comments, preprocessor ignored).
fn brace_balance(scan: &Scan) -> isize {
    scan.braces
        .iter()
        .map(|&(_, c)| if c == '{' { 1 } else { -1 })
        .sum()
}

/// Typing `}`: on a line that is blank up to the cursor, take the indent of
/// the line holding the matching `{`. On a blank line right above a lone
/// `}` (e.g. one added by Enter) in a file whose braces already balance,
/// step over that `}` instead of adding a second one.
pub fn close_brace(text: &str, sel: (usize, usize)) -> Edit {
    let (s, e) = sel_bytes(text, sel);
    let without_sel = format!("{}{}", &text[..s], &text[e..]);
    let ls = line_start(&without_sel, s);
    let mut prefix_end = s;
    let mut indent: Option<String> = None;
    if without_sel[ls..s].trim().is_empty() {
        let scan = scan(&without_sel);
        let le = line_end(&without_sel, s);
        if without_sel[s..le].trim().is_empty() && le < without_sel.len() {
            let next_start = le + 1;
            let next_end = line_end(&without_sel, next_start);
            let next = &without_sel[next_start..next_end];
            let close_at = next_start + leading_ws(next).len();
            if next.trim() == "}"
                && brace_balance(&scan) <= 0
                && scan.braces.iter().any(|&(p, c)| p == close_at && c == '}')
            {
                // Drop the blank line; the cursor goes after the existing `}`.
                let mut out = String::with_capacity(without_sel.len());
                out.push_str(&without_sel[..ls]);
                out.push_str(&without_sel[next_start..=close_at]);
                let cursor = char_index(&out, out.len());
                out.push_str(&without_sel[close_at + 1..]);
                return Edit {
                    text: out,
                    cursor: (cursor, cursor),
                };
            }
        }
        let mut stack: Vec<usize> = Vec::new();
        for &(pos, ch) in &scan.braces {
            if pos >= s {
                break;
            }
            if ch == '{' {
                stack.push(pos);
            } else {
                stack.pop();
            }
        }
        if let Some(open) = stack.last() {
            let open_ls = line_start(&without_sel, *open);
            indent = Some(leading_ws(&without_sel[open_ls..]).to_string());
            prefix_end = ls;
        }
    }
    let mut out = String::with_capacity(without_sel.len() + 8);
    out.push_str(&without_sel[..prefix_end]);
    if let Some(ind) = indent {
        out.push_str(&ind);
    }
    out.push('}');
    let cursor = char_index(&out, out.len());
    out.push_str(&without_sel[s..]);
    Edit {
        text: out,
        cursor: (cursor, cursor),
    }
}

// ---------------------------------------------------------------- lexer

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    Code,
    BlockComment,
    PreprocCont,
}

#[derive(Debug, Clone)]
struct LineInfo {
    /// Byte range of the line, without the `\n` (may end with `\r`).
    start: usize,
    end: usize,
    start_state: Start,
    /// Open code braces.
    brace_depth: usize,
    paren_depth: usize,
    /// Innermost open brace is a `switch` body in which a label was seen.
    in_case: bool,
    preproc: bool,
    /// Last character outside comments/strings, if any.
    last_sig: Option<char>,
}

struct Scan {
    lines: Vec<LineInfo>,
    /// Code braces `{`/`}` with their byte positions (not in strings,
    /// comments or preprocessor lines).
    braces: Vec<(usize, char)>,
    /// Every `()[]{}` outside strings and comments (preprocessor lines too).
    brackets: Vec<(usize, u8)>,
}

struct Brace {
    is_switch: bool,
    seen_case: bool,
}

fn scan(text: &str) -> Scan {
    #[derive(PartialEq)]
    enum St {
        Code,
        LineComment,
        BlockComment,
        Str,
        Chr,
    }
    let mut lines = Vec::new();
    let mut braces = Vec::new();
    let mut brackets = Vec::new();
    let mut stack: Vec<Brace> = Vec::new();
    let mut paren = 0usize;
    let mut st = St::Code;
    let mut preproc_cont = false;
    let mut pending_switch = false;

    let mut pos = 0;
    for raw in text.split('\n') {
        let start = pos;
        let end = pos + raw.len();
        pos = end + 1;
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let start_state = if st == St::BlockComment {
            Start::BlockComment
        } else if preproc_cont {
            Start::PreprocCont
        } else {
            Start::Code
        };
        let trimmed = line.trim_start();
        let preproc = preproc_cont || (start_state == Start::Code && trimmed.starts_with('#'));
        let in_case = stack.last().is_some_and(|b| b.is_switch && b.seen_case);
        let info_index = lines.len();
        lines.push(LineInfo {
            start,
            end,
            start_state,
            brace_depth: stack.len(),
            paren_depth: paren,
            in_case,
            preproc,
            last_sig: None,
        });

        // Labels inside a switch body mark the following lines as case bodies.
        if start_state == Start::Code && !preproc {
            let word: String = trimmed
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if (word == "case" || word == "default")
                && let Some(b) = stack.last_mut()
                && b.is_switch
            {
                b.seen_case = true;
            }
        }

        let bytes = line.as_bytes();
        let mut last_sig = None;
        let mut i = 0;
        while i < bytes.len() {
            let c = bytes[i];
            match st {
                St::Code => {
                    let next = bytes.get(i + 1).copied();
                    if c == b'/' && next == Some(b'/') {
                        st = St::LineComment;
                        i += 1;
                    } else if c == b'/' && next == Some(b'*') {
                        st = St::BlockComment;
                        i += 1;
                    } else if c == b'"' {
                        st = St::Str;
                        last_sig = Some('"');
                    } else if c == b'\'' {
                        st = St::Chr;
                        last_sig = Some('\'');
                    } else {
                        if !c.is_ascii_whitespace() {
                            last_sig = Some(c as char);
                        }
                        if b"()[]{}".contains(&c) {
                            brackets.push((start + i, c));
                        }
                        if !preproc {
                            match c {
                                b'{' => {
                                    stack.push(Brace {
                                        is_switch: pending_switch,
                                        seen_case: false,
                                    });
                                    pending_switch = false;
                                    braces.push((start + i, '{'));
                                }
                                b'}' => {
                                    stack.pop();
                                    braces.push((start + i, '}'));
                                }
                                b'(' | b'[' => paren += 1,
                                b')' | b']' => paren = paren.saturating_sub(1),
                                b';' => pending_switch = false,
                                _ if c.is_ascii_alphabetic() || c == b'_' => {
                                    let w_end = bytes[i..]
                                        .iter()
                                        .position(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
                                        .map_or(bytes.len(), |p| i + p);
                                    let word = &line[i..w_end];
                                    let preceded_by_ident = i > 0
                                        && (bytes[i - 1].is_ascii_alphanumeric()
                                            || bytes[i - 1] == b'_');
                                    if word == "switch" && !preceded_by_ident {
                                        pending_switch = true;
                                    }
                                    last_sig = line[i..w_end].chars().last();
                                    i = w_end;
                                    continue;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                St::LineComment => break,
                St::BlockComment => {
                    if c == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        st = St::Code;
                        i += 1;
                    }
                }
                St::Str | St::Chr => {
                    let q = if st == St::Str { b'"' } else { b'\'' };
                    if c == b'\\' {
                        i += 1;
                    } else if c == q {
                        st = St::Code;
                    }
                }
            }
            i += 1;
        }
        // End of line.
        match st {
            St::LineComment | St::Str | St::Chr => st = St::Code, // unterminated: recover
            _ => {}
        }
        preproc_cont = preproc && line.trim_end().ends_with('\\');
        lines[info_index].last_sig = last_sig;
    }
    Scan {
        lines,
        braces,
        brackets,
    }
}

/// The bracket right before the cursor (else right after it) and its match,
/// as byte positions, skipping strings and comments. `None` when there's no
/// bracket there, or no match (unbalanced or crossed with another kind).
pub fn matching_bracket(text: &str, cursor: usize) -> Option<(usize, usize)> {
    let is_bracket = |b: Option<&u8>| b.is_some_and(|b| b"()[]{}".contains(b));
    let bytes = text.as_bytes();
    let before = cursor > 0 && is_bracket(bytes.get(cursor - 1));
    if !before && !is_bracket(bytes.get(cursor)) {
        return None;
    }
    let brackets = scan(text).brackets;
    let at = |pos| brackets.iter().position(|&(p, _)| p == pos);
    let i = before
        .then(|| at(cursor - 1))
        .flatten()
        .or_else(|| at(cursor))?;
    let partner = |c: u8| match c {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        b')' => b'(',
        b']' => b'[',
        _ => b'{',
    };
    let (pos, c) = brackets[i];
    let opens = b"([{".contains(&c);
    let rest: Box<dyn Iterator<Item = &(usize, u8)>> = if opens {
        Box::new(brackets[i + 1..].iter())
    } else {
        Box::new(brackets[..i].iter().rev())
    };
    // Brackets facing the same way as `c` nest; the first unmatched one
    // facing back is the match if it's the right kind.
    let mut stack = Vec::new();
    for &(p, b) in rest {
        if b"([{".contains(&b) == opens {
            stack.push(b);
        } else if let Some(top) = stack.pop() {
            if partner(top) != b {
                return None;
            }
        } else {
            return (b == partner(c)).then_some((pos, p));
        }
    }
    None
}

fn first_word(line: &str) -> &str {
    let t = line.trim_start();
    let end = t
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(t.len());
    &t[..end]
}

fn is_control_header(line: &str) -> bool {
    let t = line.trim_start();
    let t = t.strip_prefix('}').map_or(t, str::trim_start);
    matches!(first_word(t), "if" | "else" | "for" | "while" | "do")
}

/// Reindent the lines touched by the selection (all lines if it is empty).
pub fn reindent(text: &str, sel: (usize, usize), tab_width: usize) -> Edit {
    let (s, e) = sel_bytes(text, sel);
    let scan = scan(text);
    let lines = &scan.lines;
    let line_of = |b: usize| lines.iter().rposition(|l| l.start <= b).unwrap_or(0);
    let (first, last) = if s == e {
        (0, lines.len().saturating_sub(1))
    } else {
        let first = line_of(s);
        let mut last = line_of(e);
        if last > first && lines[last].start == e {
            last -= 1; // selection ends at the start of a line: exclude it
        }
        (first, last)
    };

    let mut out = String::with_capacity(text.len());
    // (old line start, old indent len, new line start, new indent len)
    let mut moves: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(lines.len());
    let mut prev_code: Option<usize> = None;

    for (idx, info) in lines.iter().enumerate() {
        let raw = &text[info.start..info.end];
        let (content, cr) = match raw.strip_suffix('\r') {
            Some(c) => (c, "\r"),
            None => (raw, ""),
        };
        let old_indent = leading_ws(content);
        let body = &content[old_indent.len()..];

        let new_indent: Option<String> = if !(first..=last).contains(&idx) {
            None
        } else if body.is_empty() {
            Some(String::new())
        } else {
            match info.start_state {
                Start::BlockComment | Start::PreprocCont => None,
                Start::Code if info.preproc || info.paren_depth > 0 => None,
                Start::Code => {
                    let starts_close = body.starts_with('}');
                    let is_label = matches!(first_word(body), "case" | "default");
                    let mut level = info.brace_depth;
                    // C++ `public:` sits at the level of its `class`.
                    let word = first_word(body);
                    let is_access = matches!(word, "public" | "private" | "protected")
                        && body[word.len()..].trim_start().starts_with(':');
                    if starts_close || is_access {
                        level = level.saturating_sub(1);
                    }
                    if info.in_case && !starts_close && !is_label {
                        level += 1;
                    }
                    let mut continuation = false;
                    if let Some(p) = prev_code
                        // `{` opens a block, unless it is an initializer element after `,`.
                        && (!body.starts_with('{') || lines[p].last_sig == Some(','))
                    {
                        let prev = &lines[p];
                        let prev_text = &text[prev.start..prev.end];
                        let ends_unit = matches!(prev.last_sig, Some('{' | ';' | '}'));
                        if is_control_header(prev_text) {
                            if !ends_unit {
                                level += 1;
                            }
                        } else if !starts_close
                            && !ends_unit
                            && prev.last_sig != Some(':')
                            && prev.last_sig != Some(',')
                        {
                            // Continuation of a statement (`| x`, `? a : b`):
                            // keep the author's alignment.
                            continuation = true;
                        }
                    }
                    (!continuation).then(|| " ".repeat(level * tab_width))
                }
            }
        };

        let new_line_start = out.len();
        let indent_str = new_indent.as_deref().unwrap_or(old_indent);
        out.push_str(indent_str);
        out.push_str(body);
        out.push_str(cr);
        if idx + 1 < lines.len() {
            out.push('\n');
        }
        moves.push((
            info.start,
            old_indent.len(),
            new_line_start,
            indent_str.len(),
        ));

        if info.start_state == Start::Code && !info.preproc && info.last_sig.is_some() {
            prev_code = Some(idx);
        }
    }

    let map = |b: usize| -> usize {
        let i = moves.iter().rposition(|m| m.0 <= b).unwrap_or(0);
        let (old_ls, old_ind, new_ls, new_ind) = moves[i];
        let off = b - old_ls;
        let new_off = if off < old_ind {
            off.min(new_ind)
        } else {
            off - old_ind + new_ind
        };
        new_ls + new_off
    };
    let (ns, ne) = (map(s), map(e));
    Edit {
        cursor: (char_index(&out, ns), char_index(&out, ne)),
        text: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` marks the cursor (or `[...]` a selection) in test strings.
    fn parse(marked: &str) -> (String, (usize, usize)) {
        if let (Some(a), Some(b)) = (marked.find('['), marked.find(']')) {
            let text = marked.replacen('[', "", 1).replacen(']', "", 1);
            let a_c = marked[..a].chars().count();
            let b_c = marked[..b].chars().count() - 1;
            return (text, (a_c, b_c));
        }
        let at = marked.find('|').expect("cursor marker");
        let c = marked[..at].chars().count();
        (marked.replacen('|', "", 1), (c, c))
    }

    fn render(e: &Edit) -> String {
        let b = byte_index(&e.text, e.cursor.0);
        format!("{}|{}", &e.text[..b], &e.text[b..])
    }

    fn enter(m: &str) -> String {
        let (t, s) = parse(m);
        render(&newline(&t, s, 4))
    }

    #[test]
    fn enter_keeps_and_extends_indent() {
        assert_eq!(enter("    foo();|"), "    foo();\n    |");
        // An unclosed `{` gets its `}`.
        assert_eq!(enter("int main(void) {|"), "int main(void) {\n    |\n}");
        assert_eq!(
            enter("    if (x) { // go|"),
            "    if (x) { // go\n        |\n    }"
        );
        // Already closed further down: no extra `}`.
        assert_eq!(enter("int f(void) {|\n}"), "int f(void) {\n    |\n}");
        // Nested: the outer brace is closed, the new inner one is not.
        assert_eq!(
            enter("void f(void) {\n    if (x) {|\n}"),
            "void f(void) {\n    if (x) {\n        |\n    }\n}"
        );
        // Text after the cursor, a `{` in a comment or macro: no `}` added.
        assert_eq!(enter("a {|b"), "a {\n    |b");
        assert_eq!(enter("/* { */|"), "/* { */\n|");
        assert_eq!(enter("#define X {|"), "#define X {\n    |");
        assert_eq!(enter("int f(void) {|}"), "int f(void) {\n    |\n}");
        assert_eq!(enter("  a(); |  b();"), "  a();\n  |b();");
        // Whitespace-only line keeps no trailing spaces.
        assert_eq!(enter("x\n    |"), "x\n\n    |");
        // A string containing "//" is not a comment.
        assert_eq!(enter("s = \"//\" {|"), "s = \"//\" {\n    |\n}");
        // CRLF files get CRLF.
        assert_eq!(enter("a {|\r\nb"), "a {\r\n    |\r\n}\r\nb");
    }

    fn bs(m: &str) -> Option<String> {
        let (t, s) = parse(m);
        backspace(&t, s, 4).map(|e| render(&e))
    }

    #[test]
    fn backspace_goes_to_the_previous_tab_stop() {
        assert_eq!(
            bs("    foo();\n        |").as_deref(),
            Some("    foo();\n    |")
        );
        assert_eq!(bs("      |foo();").as_deref(), Some("    |foo();"));
        assert_eq!(bs("    |").as_deref(), Some("|"));
        assert_eq!(bs(" |").as_deref(), Some("|"));
        // Spaces after the cursor stay; CRLF is untouched.
        assert_eq!(bs("a\r\n    |  \r\nb").as_deref(), Some("a\r\n|  \r\nb"));
        // Ordinary Backspace: column 0, text or a tab before the cursor, a
        // selection.
        assert_eq!(bs("a\n|b"), None);
        assert_eq!(bs("  a |"), None);
        assert_eq!(bs("\t|"), None);
        assert_eq!(bs("[    ]"), None);
    }

    #[test]
    fn matching_brackets() {
        let m = |marked: &str| {
            let at = marked.find('|').unwrap();
            let text = marked.replace('|', "");
            matching_bracket(&text, at)
        };
        // Before the cursor wins; then after it.
        assert_eq!(m("f(a)|"), Some((3, 1)));
        assert_eq!(m("f|(a)"), Some((1, 3)));
        assert_eq!(m("f(|)"), Some((1, 2)));
        // Nesting, mixed kinds, strings and comments skipped.
        assert_eq!(m("{ a[(1)] |}"), Some((9, 0)));
        assert_eq!(m("|( \")\" /* ) */ ')' )"), Some((0, 18)));
        assert_eq!(m("#define M(x) ((x)|)"), Some((16, 14)));
        // No match: unbalanced, crossed, inside a string, not a bracket.
        assert_eq!(m("f(|"), None);
        assert_eq!(m("([)|]"), None);
        assert_eq!(m("\"(|\" )"), None);
        assert_eq!(m("a|b"), None);
    }

    #[test]
    fn tab_and_shift_tab() {
        let (t, s) = parse("ab|c");
        assert_eq!(render(&tab(&t, s, 4)), "ab  |c");
        let (t, s) = parse("[xyz]");
        assert_eq!(render(&tab(&t, s, 4)), "    |");
        let (t, s) = parse("      fo|o");
        assert_eq!(render(&shift_tab(&t, s, 4)), "  fo|o");
        let (t, s) = parse("\tfo|o");
        assert_eq!(render(&shift_tab(&t, s, 4)), "fo|o");
        let (t, s) = parse("a\n  |b");
        assert_eq!(render(&shift_tab(&t, s, 4)), "a\n|b");
    }

    fn comment(m: &str) -> String {
        let (t, s) = parse(m);
        let e = toggle_comment(&t, s);
        if s.0 == s.1 {
            render(&e)
        } else {
            let (a, b) = (
                byte_index(&e.text, e.cursor.0),
                byte_index(&e.text, e.cursor.1),
            );
            format!("{}[{}]{}", &e.text[..a], &e.text[a..b], &e.text[b..])
        }
    }

    #[test]
    fn toggle_comment_lines() {
        assert_eq!(comment("    fo|o();"), "    // fo|o();");
        assert_eq!(comment("    // fo|o();"), "    fo|o();");
        assert_eq!(comment("    //fo|o();"), "    fo|o();");
        assert_eq!(comment("|"), "|");
        // Several lines: `//` at the smallest indent; blank lines untouched.
        assert_eq!(
            comment("[  a();\n\n    b();\n]c();"),
            "[  // a();\n\n  //   b();\n]c();"
        );
        // Mixed: comments everything; all commented: uncomments.
        assert_eq!(comment("[// a();\nb();]"), "[// // a();\n// b();]");
        assert_eq!(comment("[// a();\n  // b();]"), "[a();\n  b();]");
        // Cursor inside the removed `// ` moves to where it was.
        assert_eq!(comment("/|/ x"), "|x");
        // CRLF lines keep their `\r`.
        assert_eq!(comment("a|\r\nb"), "// a|\r\nb");
        let (t, _) = parse("x|");
        assert_eq!(
            toggle_comment(&toggle_comment(&t, (0, 0)).text, (0, 0)).text,
            t
        );
    }

    #[test]
    fn close_brace_snaps_to_match() {
        let (t, s) = parse("    if (x) {\n        y();\n        |");
        assert_eq!(
            render(&close_brace(&t, s)),
            "    if (x) {\n        y();\n    }|"
        );
        // Braces in strings/comments are ignored when matching.
        let (t, s) = parse("void f(void) {\n    puts(\"}\"); /* { */\n        |");
        assert_eq!(
            render(&close_brace(&t, s)),
            "void f(void) {\n    puts(\"}\"); /* { */\n}|"
        );
        // Typing `}` over an auto-inserted one steps over it...
        let (t, s) = parse("int f(void) {\n    |\n}\nint x;");
        assert_eq!(render(&close_brace(&t, s)), "int f(void) {\n}|\nint x;");
        // ...but not when that `}` is still needed.
        let (t, s) = parse("void f(void) {\n    if (x) {\n        |\n}");
        assert_eq!(
            render(&close_brace(&t, s)),
            "void f(void) {\n    if (x) {\n    }|\n}"
        );
        // Not at the start of a line: plain insert.
        let (t, s) = parse("    x = {1, 2|");
        assert_eq!(render(&close_brace(&t, s)), "    x = {1, 2}|");
    }

    fn reindent_all(src: &str) -> String {
        reindent(src, (0, 0), 4).text
    }

    #[test]
    fn reindent_cpp_class() {
        let messy = "namespace hw {\nclass Led : public Pin {\n  public:\nexplicit Led(int pin) : pin_(pin) {}\nvoid toggle() {\nif (on)\noff();\n}\nprivate:\nint pin_;\n};\n}\n";
        let want = "namespace hw {\n    class Led : public Pin {\n    public:\n        explicit Led(int pin) : pin_(pin) {}\n        void toggle() {\n            if (on)\n                off();\n        }\n    private:\n        int pin_;\n    };\n}\n";
        assert_eq!(reindent_all(messy), want);
        assert_eq!(reindent_all(want), want);
    }

    #[test]
    fn reindent_blocks_switch_and_braceless() {
        let messy = r#"int main(void) {
  int x = 1;
      if (x) {
 x++;
            } else if (x > 2)
  x--;
  else
x = 0;
switch (x) {
case 1:
foo();
  break;
  default: {
bar();
}
}
   
return 0;
}
"#;
        let want = r#"int main(void) {
    int x = 1;
    if (x) {
        x++;
    } else if (x > 2)
        x--;
    else
        x = 0;
    switch (x) {
        case 1:
            foo();
            break;
        default: {
            bar();
        }
    }

    return 0;
}
"#;
        assert_eq!(reindent_all(messy), want);
        // Idempotent.
        assert_eq!(reindent_all(want), want);
    }

    #[test]
    fn reindent_leaves_macros_params_and_comments_alone() {
        let src = r#"#define MAX(a, b) \
      ((a) > (b) ? (a) : (b))
static int f(int a,
             int b) {
      /* note:
       *  aligned
       */
  return MAX(a, b);
}
"#;
        let want = r#"#define MAX(a, b) \
      ((a) > (b) ? (a) : (b))
static int f(int a,
             int b) {
    /* note:
       *  aligned
       */
    return MAX(a, b);
}
"#;
        assert_eq!(reindent_all(src), want);
    }

    #[test]
    fn reindent_lists_and_continuations() {
        let src = r#"static const int n[2][2] = {
{1, 2},
  {3, 4},
};
enum e {
A,
      B,
};
u32 f(const u8 *s) {
  int x = c
          ? 1
          : 2;
  return (u32)s[0]
      | ((u32)s[1] << 8);
}
"#;
        let want = r#"static const int n[2][2] = {
    {1, 2},
    {3, 4},
};
enum e {
    A,
    B,
};
u32 f(const u8 *s) {
    int x = c
          ? 1
          : 2;
    return (u32)s[0]
      | ((u32)s[1] << 8);
}
"#;
        assert_eq!(reindent_all(src), want);
    }

    #[test]
    fn reindent_selection_only_and_cursor_kept() {
        let (t, s) = parse("void f(void) {\n[a();\n  b();\n]  c();\n}\n");
        let e = reindent(&t, s, 4);
        assert_eq!(e.text, "void f(void) {\n    a();\n    b();\n  c();\n}\n");
        let (t, s) = parse("void f(void) {\nfo|o();\n}");
        let e = reindent(&t, s, 4);
        assert_eq!(render(&e), "void f(void) {\n    fo|o();\n}");
    }
}
