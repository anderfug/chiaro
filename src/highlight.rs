//! Syntax highlighting with tree-sitter (C grammar) producing byte spans,
//! and conversion of spans + diagnostics into an egui `LayoutJob`.

use std::ops::Range;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId};
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter as TsHighlighter};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Plain,
    Comment,
    Constant,
    Function,
    Keyword,
    Preproc,
    Label,
    Number,
    Operator,
    Property,
    String,
    Type,
    Delimiter,
}

/// Capture names we recognise and their colour kind.
const CAPTURES: &[(&str, Kind)] = &[
    ("comment", Kind::Comment),
    ("constant", Kind::Constant),
    ("function", Kind::Function),
    ("keyword", Kind::Keyword),
    ("preproc", Kind::Preproc),
    ("label", Kind::Label),
    ("number", Kind::Number),
    ("operator", Kind::Operator),
    ("property", Kind::Property),
    ("string", Kind::String),
    ("type", Kind::Type),
    ("delimiter", Kind::Delimiter),
    ("variable", Kind::Plain),
];

/// Extra patterns appended after the grammar's own query. When several
/// patterns capture the same node, the innermost (last) capture decides the
/// colour, so these refine the stock query (e.g. preprocessor tokens).
const EXTRA_QUERY: &str = r##"
[
  "#define" "#elif" "#else" "#endif" "#if" "#ifdef" "#ifndef" "#include"
  (preproc_directive)
] @preproc
(system_lib_string) @string
(primitive_type) @type
(sized_type_specifier) @type
(call_expression function: (identifier) @function)
(true) @constant
(false) @constant
(null) @constant
"##;

pub type Span = (Range<usize>, Kind);

pub struct Highlighter {
    config: HighlightConfiguration,
    ts: TsHighlighter,
}

impl Highlighter {
    pub fn new() -> Self {
        let query = format!("{}\n{EXTRA_QUERY}", tree_sitter_c::HIGHLIGHT_QUERY);
        let mut config =
            HighlightConfiguration::new(tree_sitter_c::LANGUAGE.into(), "c", &query, "", "")
                .expect("valid C highlight query");
        let names: Vec<&str> = CAPTURES.iter().map(|(name, _)| *name).collect();
        config.configure(&names);
        Self {
            config,
            ts: TsHighlighter::new(),
        }
    }

    /// Non-overlapping, sorted spans covering the highlighted parts of `text`.
    pub fn spans(&mut self, text: &str) -> Vec<Span> {
        let mut spans = Vec::new();
        let Ok(events) = self
            .ts
            .highlight(&self.config, text.as_bytes(), None, None, |_| None)
        else {
            return spans;
        };
        let mut stack: Vec<Kind> = Vec::new();
        for event in events {
            match event {
                Ok(HighlightEvent::HighlightStart(h)) => {
                    stack.push(CAPTURES.get(h.0).map_or(Kind::Plain, |c| c.1));
                }
                Ok(HighlightEvent::HighlightEnd) => {
                    stack.pop();
                }
                Ok(HighlightEvent::Source { start, end }) => {
                    let kind = stack.last().copied().unwrap_or(Kind::Plain);
                    if kind != Kind::Plain && start < end {
                        match spans.last_mut() {
                            Some((r, k)) if *k == kind && r.end == start => r.end = end,
                            _ => spans.push((start..end, kind)),
                        }
                    }
                }
                Err(_) => break,
            }
        }
        spans
    }
}

pub struct Theme {
    pub font: FontId,
    /// Spaces per indentation level (editor setting, lives here for convenience).
    pub tab_width: usize,
    /// Dark or light palette; follows egui's current visuals.
    pub dark: bool,
    pub plain: Color32,
    pub include_error_bg: Color32,
    /// Background of read-only files (editor and tab): a yellow tint.
    pub read_only_bg: Color32,
}

impl Theme {
    pub fn new(font: FontId, tab_width: usize, dark: bool) -> Self {
        let (plain, include_error_bg, read_only_bg) = if dark {
            (
                Color32::from_rgb(0xd4, 0xd4, 0xd4),
                Color32::from_rgba_unmultiplied(0xf1, 0x4c, 0x4c, 0x38),
                Color32::from_rgb(0x2a, 0x26, 0x0e),
            )
        } else {
            (
                Color32::from_rgb(0x1f, 0x1f, 0x1f),
                Color32::from_rgba_unmultiplied(0xe5, 0x14, 0x00, 0x24),
                Color32::from_rgb(0xfd, 0xf6, 0xd3),
            )
        };
        Self {
            font,
            tab_width,
            dark,
            plain,
            include_error_bg,
            read_only_bg,
        }
    }

    pub fn color(&self, kind: Kind) -> Color32 {
        let rgb = |dark: u32, light: u32| {
            let c = if self.dark { dark } else { light };
            Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
        };
        match kind {
            Kind::Plain | Kind::Delimiter | Kind::Operator => self.plain,
            Kind::Comment => rgb(0x6a9955, 0x008000),
            Kind::Constant => rgb(0x4fc1ff, 0x0070c1),
            Kind::Function => rgb(0xdcdcaa, 0x795e26),
            Kind::Keyword => rgb(0x569cd6, 0x0000ff),
            Kind::Preproc => rgb(0xc586c0, 0xaf00db),
            Kind::Label => rgb(0xc8c8c8, 0x3b3b3b),
            Kind::Number => rgb(0xb5cea8, 0x098658),
            Kind::Property => rgb(0x9cdcfe, 0x001080),
            Kind::String => rgb(0xce9178, 0xa31515),
            Kind::Type => rgb(0x4ec9b0, 0x267f99),
        }
    }
}

/// Build a layout job from highlight spans and byte ranges that should get
/// the include-error background. Both inputs must be sorted.
pub fn layout_job(text: &str, spans: &[Span], tinted: &[Range<usize>], theme: &Theme) -> LayoutJob {
    let mut job = LayoutJob {
        text: text.to_owned(),
        ..Default::default()
    };
    job.wrap.max_width = f32::INFINITY;

    // Collect every boundary where the style may change.
    let mut cuts: Vec<usize> = Vec::with_capacity(spans.len() * 2 + tinted.len() * 2 + 2);
    cuts.push(0);
    cuts.push(text.len());
    for (r, _) in spans {
        cuts.extend([r.start, r.end]);
    }
    for r in tinted {
        cuts.extend([r.start.min(text.len()), r.end.min(text.len())]);
    }
    cuts.sort_unstable();
    cuts.dedup();

    let mut si = 0;
    let mut ti = 0;
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a >= b || !text.is_char_boundary(a) || !text.is_char_boundary(b) {
            continue;
        }
        while si < spans.len() && spans[si].0.end <= a {
            si += 1;
        }
        while ti < tinted.len() && tinted[ti].end <= a {
            ti += 1;
        }
        let kind = match spans.get(si) {
            Some((r, k)) if r.start <= a => *k,
            _ => Kind::Plain,
        };
        let background = match tinted.get(ti) {
            Some(r) if r.start <= a => theme.include_error_bg,
            _ => Color32::TRANSPARENT,
        };
        job.sections.push(egui::text::LayoutSection {
            leading_space: 0.0,
            wrap_indent: 0.0,
            byte_range: egui::text::ByteIndex(a)..egui::text::ByteIndex(b),
            format: TextFormat {
                font_id: theme.font.clone(),
                color: theme.color(kind),
                background,
                ..Default::default()
            },
        });
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_at(spans: &[Span], text: &str, needle: &str) -> Kind {
        let at = text.find(needle).unwrap();
        spans
            .iter()
            .find(|(r, _)| r.contains(&at))
            .map_or(Kind::Plain, |(_, k)| *k)
    }

    #[test]
    fn highlights_c_constructs() {
        let text = "#include <stdio.h>\n#define LED 25\n/* hi */\nstatic int f(void) { return printf(\"x\", 'c', 42); }\n";
        let spans = Highlighter::new().spans(text);
        assert_eq!(kind_at(&spans, text, "#include"), Kind::Preproc);
        assert_eq!(kind_at(&spans, text, "<stdio.h>"), Kind::String);
        assert_eq!(kind_at(&spans, text, "#define"), Kind::Preproc);
        assert_eq!(kind_at(&spans, text, "/* hi */"), Kind::Comment);
        assert_eq!(kind_at(&spans, text, "static"), Kind::Keyword);
        assert_eq!(kind_at(&spans, text, "int"), Kind::Type);
        assert_eq!(kind_at(&spans, text, "printf"), Kind::Function);
        assert_eq!(kind_at(&spans, text, "\"x\""), Kind::String);
        assert_eq!(kind_at(&spans, text, "42"), Kind::Number);
        // Spans are sorted and non-overlapping.
        assert!(spans.windows(2).all(|w| w[0].0.end <= w[1].0.start));
    }

    #[test]
    fn layout_covers_whole_text() {
        let text = "int x; // ø\nfoo();";
        let spans = Highlighter::new().spans(text);
        let theme = Theme {
            font: FontId::monospace(13.0),
            tab_width: 4,
            dark: true,
            plain: Color32::WHITE,
            include_error_bg: Color32::RED,
            read_only_bg: Color32::YELLOW,
        };
        let tinted = vec![std::ops::Range { start: 0, end: 6 }];
        let job = layout_job(text, &spans, &tinted, &theme);
        let mut pos = 0;
        for s in &job.sections {
            assert_eq!(s.byte_range.start.0, pos);
            pos = s.byte_range.end.0;
        }
        assert_eq!(pos, text.len());
        assert_eq!(job.sections[0].format.background, Color32::RED);
        assert_eq!(
            job.sections.last().unwrap().format.background,
            Color32::TRANSPARENT
        );
    }
}
