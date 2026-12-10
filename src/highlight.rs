//! Syntax highlighting with tree-sitter (C or C++ grammar) producing byte spans,
//! and conversion of spans + diagnostics into an egui `LayoutJob`.

use std::ops::Range;

use crate::git::FileStatus;
use crate::lang::Lang;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontFamily, FontId};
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
    /// `'c'`: number-coloured in light (Xcode) mode.
    Char,
    Operator,
    Property,
    String,
    Type,
    /// `int`, `void`, `unsigned long`…: keyword-coloured in light (Xcode) mode.
    BuiltinType,
    /// The name in a function definition or prototype.
    Declaration,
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
    ("string.char", Kind::Char),
    ("type", Kind::Type),
    ("type.builtin", Kind::BuiltinType),
    ("function.declaration", Kind::Declaration),
    ("delimiter", Kind::Delimiter),
    ("variable", Kind::Plain),
    // C++ `this`.
    ("variable.builtin", Kind::Keyword),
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
(char_literal) @string.char
(primitive_type) @type.builtin
(sized_type_specifier) @type.builtin
(call_expression function: (identifier) @function)
(function_declarator declarator: (identifier) @function.declaration)
; Literal values are keyword-coloured, NULL too (C11 gets
; true/false as macros from <stdbool.h>, NULL from <stddef.h>).
(null) @keyword
(true) @keyword
(false) @keyword
(null "nullptr") @keyword
"##;

/// More for C++, appended after the C++ grammar's query (which only adds
/// to the C one).
const EXTRA_CPP_QUERY: &str = r##"
(namespace_identifier) @type
(auto) @type.builtin
(call_expression function: (field_expression field: (field_identifier) @function))
(function_declarator declarator: (qualified_identifier name: (identifier) @function.declaration))
(function_declarator declarator: (qualified_identifier name: (qualified_identifier name: (identifier) @function.declaration)))
(call_expression function: (qualified_identifier name: (qualified_identifier name: (identifier) @function)))
(function_declarator declarator: (field_identifier) @function.declaration)
(function_declarator declarator: (destructor_name) @function.declaration)
(function_declarator declarator: (destructor_name (identifier) @function.declaration))
"##;

pub type Span = (Range<usize>, Kind);

/// Font family of the bundled Hack Bold (registered in `App::new`).
pub const BOLD_FAMILY: &str = "mono-bold";

pub struct Highlighter {
    c: HighlightConfiguration,
    cpp: HighlightConfiguration,
    ts: TsHighlighter,
}

fn config(language: tree_sitter::Language, name: &str, query: &str) -> HighlightConfiguration {
    let mut config = HighlightConfiguration::new(language, name, query, "", "")
        .unwrap_or_else(|e| panic!("invalid {name} highlight query: {e}"));
    let names: Vec<&str> = CAPTURES.iter().map(|(name, _)| *name).collect();
    config.configure(&names);
    config
}

impl Highlighter {
    pub fn new() -> Self {
        let c_query = tree_sitter_c::HIGHLIGHT_QUERY;
        Self {
            c: config(
                tree_sitter_c::LANGUAGE.into(),
                "c",
                &format!("{c_query}\n{EXTRA_QUERY}"),
            ),
            // The C++ grammar extends C's; its query only adds to the C one.
            cpp: config(
                tree_sitter_cpp::LANGUAGE.into(),
                "cpp",
                &format!(
                    "{c_query}\n{}\n{EXTRA_QUERY}\n{EXTRA_CPP_QUERY}",
                    tree_sitter_cpp::HIGHLIGHT_QUERY
                ),
            ),
            ts: TsHighlighter::new(),
        }
    }

    /// Non-overlapping, sorted spans covering the highlighted parts of `text`.
    pub fn spans(&mut self, text: &str, lang: Lang) -> Vec<Span> {
        let mut spans = Vec::new();
        let config = match lang {
            Lang::C => &self.c,
            Lang::Cpp => &self.cpp,
        };
        let Ok(events) = self
            .ts
            .highlight(config, text.as_bytes(), None, None, |_| None)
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
    /// Height of an editor row in points (more than the font's own height).
    pub line_height: f32,
    /// Spaces per indentation level (editor setting, lives here for convenience).
    pub tab_width: usize,
    /// Dark or light palette; follows egui's current visuals.
    pub dark: bool,
    pub plain: Color32,
    pub include_error_bg: Color32,
    /// Background of read-only files (editor and tab): a yellow tint.
    pub read_only_bg: Color32,
    /// Background of big files the viewer edits (editor and tab): a blue tint.
    pub big_bg: Color32,
    /// File tree names of ignored files (light: the preprocessor brown).
    pub ignored: Color32,
    /// File tree and tab names by `git status`: modified (blue), added
    /// (green), untracked (red-brown), conflict (red); see [`Self::git_color`].
    pub git: [Color32; 4],
}

impl Theme {
    pub fn new(font: FontId, line_height: f32, tab_width: usize, dark: bool) -> Self {
        let (plain, include_error_bg, read_only_bg, big_bg, ignored) = if dark {
            (
                Color32::from_rgb(0xd4, 0xd4, 0xd4),
                Color32::from_rgba_unmultiplied(0xf1, 0x4c, 0x4c, 0x38),
                Color32::from_rgb(0x2a, 0x26, 0x0e),
                Color32::from_rgb(0x16, 0x1e, 0x2a),
                Color32::from_rgb(0xa8, 0x87, 0x63),
            )
        } else {
            (
                Color32::BLACK,
                Color32::from_rgba_unmultiplied(0xe5, 0x14, 0x00, 0x24),
                Color32::from_rgb(0xfd, 0xf6, 0xd3),
                Color32::from_rgb(0xee, 0xf5, 0xfd),
                Color32::from_rgb(0x64, 0x38, 0x20),
            )
        };
        // IntelliJ's scheme: added green, modified blue, untracked red-brown;
        // conflicts in the error red.
        let rgb = |c: u32| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
        let git = if dark {
            [0x6cb6ff, 0x73c991, 0xd1675a, 0xf14c4c]
        } else {
            [0x1a6fd8, 0x2e7d32, 0xa8402e, 0xe51400]
        }
        .map(rgb);
        Self {
            font,
            line_height,
            tab_width,
            dark,
            plain,
            include_error_bg,
            read_only_bg,
            big_bg,
            ignored,
            git,
        }
    }

    /// Name colour of a file with this `git status`.
    pub fn git_color(&self, status: FileStatus) -> Color32 {
        self.git[match status {
            FileStatus::Modified => 0,
            FileStatus::Added => 1,
            FileStatus::Untracked => 2,
            FileStatus::Conflict => 3,
        }]
    }

    /// Dark: VS Code Dark+. Light: Xcode's Default (Light), with its colours
    /// for SDK ("system") symbols, since we can't tell project symbols apart.
    pub fn color(&self, kind: Kind) -> Color32 {
        let rgb = |dark: u32, light: u32| {
            let c = if self.dark { dark } else { light };
            Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
        };
        match kind {
            Kind::Plain | Kind::Delimiter | Kind::Operator => self.plain,
            Kind::Label => rgb(0xc8c8c8, 0x000000),
            Kind::Comment => rgb(0x6a9955, 0x5d6c79),
            Kind::Constant => rgb(0x4fc1ff, 0x643820),
            Kind::Function => rgb(0xdcdcaa, 0x6c36a9),
            Kind::Declaration => rgb(0xdcdcaa, 0x0f68a0),
            Kind::Keyword => rgb(0x569cd6, 0x9b2393),
            Kind::BuiltinType => rgb(0x4ec9b0, 0x9b2393),
            Kind::Preproc => rgb(0xc586c0, 0x643820),
            Kind::Number => rgb(0xb5cea8, 0x1c00cf),
            Kind::Property => rgb(0x9cdcfe, 0x6c36a9),
            Kind::String => rgb(0xce9178, 0xc41a16),
            Kind::Char => rgb(0xce9178, 0x1c00cf),
            Kind::Type => rgb(0x4ec9b0, 0x3900a0),
        }
    }

    /// Light (Xcode) mode draws keywords and builtin types in bold.
    pub fn font_for(&self, kind: Kind) -> FontId {
        match kind {
            Kind::Keyword | Kind::BuiltinType if !self.dark => {
                FontId::new(self.font.size, FontFamily::Name(BOLD_FAMILY.into()))
            }
            _ => self.font.clone(),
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
                font_id: theme.font_for(kind),
                line_height: Some(theme.line_height),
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
        let text = "#include <stdio.h>\n#define LED 25\n/* hi */\nstatic int f(point_t p) { return printf(\"x\", 'c', 42); }\nbool b = true || false; void *q = NULL;\n";
        let spans = Highlighter::new().spans(text, Lang::C);
        assert_eq!(kind_at(&spans, text, "#include"), Kind::Preproc);
        assert_eq!(kind_at(&spans, text, "<stdio.h>"), Kind::String);
        assert_eq!(kind_at(&spans, text, "#define"), Kind::Preproc);
        assert_eq!(kind_at(&spans, text, "/* hi */"), Kind::Comment);
        assert_eq!(kind_at(&spans, text, "static"), Kind::Keyword);
        assert_eq!(kind_at(&spans, text, "int"), Kind::BuiltinType);
        assert_eq!(kind_at(&spans, text, "f("), Kind::Declaration);
        assert_eq!(kind_at(&spans, text, "point_t"), Kind::Type);
        assert_eq!(kind_at(&spans, text, "printf"), Kind::Function);
        assert_eq!(kind_at(&spans, text, "\"x\""), Kind::String);
        assert_eq!(kind_at(&spans, text, "42"), Kind::Number);
        assert_eq!(kind_at(&spans, text, "'c'"), Kind::Char);
        assert_eq!(kind_at(&spans, text, "true"), Kind::Keyword);
        assert_eq!(kind_at(&spans, text, "false"), Kind::Keyword);
        assert_eq!(kind_at(&spans, text, "NULL"), Kind::Keyword);
        // Spans are sorted and non-overlapping.
        assert!(spans.windows(2).all(|w| w[0].0.end <= w[1].0.start));
    }

    #[test]
    fn highlights_cpp_constructs() {
        let text = "namespace hw {\nclass Led : public Pin {\npublic:\n  auto on() -> void;\n  ~Led();\n};\n}\nvoid hw::Led::blink(int n) { this->on(); std::printf(\"%d\", n); auto p = nullptr; }\n";
        let spans = Highlighter::new().spans(text, Lang::Cpp);
        assert_eq!(kind_at(&spans, text, "namespace"), Kind::Keyword);
        assert_eq!(kind_at(&spans, text, "class"), Kind::Keyword);
        assert_eq!(kind_at(&spans, text, "public"), Kind::Keyword);
        assert_eq!(kind_at(&spans, text, "Led :"), Kind::Type);
        assert_eq!(kind_at(&spans, text, "on()"), Kind::Declaration);
        assert_eq!(kind_at(&spans, text, "blink"), Kind::Declaration);
        assert_eq!(kind_at(&spans, text, "~Led"), Kind::Declaration);
        assert_eq!(kind_at(&spans, text, "Led();"), Kind::Declaration);
        assert_eq!(kind_at(&spans, text, "hw::Led::"), Kind::Type);
        assert_eq!(kind_at(&spans, text, "this"), Kind::Keyword);
        assert_eq!(kind_at(&spans, text, "on();"), Kind::Function);
        assert_eq!(kind_at(&spans, text, "printf"), Kind::Function);
        assert_eq!(kind_at(&spans, text, "nullptr"), Kind::Keyword);
        assert_eq!(kind_at(&spans, text, "auto p"), Kind::BuiltinType);
        assert_eq!(kind_at(&spans, text, "int n"), Kind::BuiltinType);
        assert!(spans.windows(2).all(|w| w[0].0.end <= w[1].0.start));
    }

    #[test]
    fn c_files_keep_the_c_grammar() {
        // C++ keywords are plain names in C.
        let text = "int new = 1;\nint class(int this) { return this; }\nint *p = new int;\n";
        let spans = Highlighter::new().spans(text, Lang::C);
        assert_eq!(kind_at(&spans, text, "new"), Kind::Plain);
        assert_eq!(kind_at(&spans, text, "class"), Kind::Declaration);
        let cpp = Highlighter::new().spans(text, Lang::Cpp);
        assert_eq!(kind_at(&cpp, text, "new int"), Kind::Keyword);
    }

    #[test]
    fn layout_covers_whole_text() {
        let text = "int x; // ø\nfoo();";
        let spans = Highlighter::new().spans(text, Lang::C);
        let theme = Theme {
            font: FontId::monospace(13.0),
            line_height: 18.0,
            tab_width: 4,
            dark: true,
            plain: Color32::WHITE,
            include_error_bg: Color32::RED,
            read_only_bg: Color32::YELLOW,
            big_bg: Color32::BLUE,
            ignored: Color32::BROWN,
            git: [
                Color32::LIGHT_BLUE,
                Color32::GREEN,
                Color32::BROWN,
                Color32::RED,
            ],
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
