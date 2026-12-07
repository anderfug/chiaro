//! File tree icons, painted with shapes (the emoji font's are tilted and
//! sit at uneven heights).

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};
use std::path::Path;

/// Width and height of an icon.
pub const ICON_SIZE: f32 = 16.0;

/// What a tree item's icon shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Folder,
    /// CMakeLists.txt, *.cmake, Makefiles: a gear.
    Build,
    C,
    Cpp,
    Header,
    Other,
}

impl Icon {
    pub fn of(path: &Path, is_dir: bool) -> Self {
        if is_dir {
            return Self::Folder;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if matches!(
            name,
            "CMakeLists.txt" | "Makefile" | "makefile" | "GNUmakefile"
        ) {
            return Self::Build;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("c") => Self::C,
            Some("cpp" | "cc" | "cxx" | "c++") => Self::Cpp,
            Some("h" | "hpp" | "hh" | "hxx" | "inc") => Self::Header,
            Some("cmake" | "mk") => Self::Build,
            _ => Self::Other,
        }
    }

    fn color(self, dark: bool) -> Color32 {
        let rgb = |d: [u8; 3], l: [u8; 3]| {
            let [r, g, b] = if dark { d } else { l };
            Color32::from_rgb(r, g, b)
        };
        // From the editor's palettes (`highlight::Theme::color`): dark is
        // VS Code Dark+, light is Xcode's Default (Light).
        match self {
            // Dark: VS Code's folder colour; light: grey.
            Self::Folder => rgb([0xDC, 0xB6, 0x7A], [0x86, 0x86, 0x8B]),
            // Dark: grey; light: comment grey.
            Self::Build => rgb([0xA0, 0xA6, 0xB0], [0x5D, 0x6C, 0x79]),
            // Dark: keyword blue; light: declaration blue.
            Self::C => rgb([0x56, 0x9C, 0xD6], [0x0F, 0x68, 0xA0]),
            // Dark: type teal; light: declaration blue, like C.
            Self::Cpp => rgb([0x4E, 0xC9, 0xB0], [0x0F, 0x68, 0xA0]),
            // Dark: near preprocessor purple; light: function purple.
            Self::Header => rgb([0xB1, 0x80, 0xD7], [0x6C, 0x36, 0xA9]),
            Self::Other => rgb([0x9D, 0x9D, 0x9D], [0x8A, 0x8A, 0x8E]),
        }
    }

    /// Lay the icon out as an `ICON_SIZE` square in `ui`, as tall as a
    /// widget row (for icons next to labels, outside the file tree).
    pub fn show(self, ui: &mut egui::Ui, dark: bool) {
        let height = ui.spacing().interact_size.y;
        let (rect, _) = ui.allocate_exact_size(vec2(ICON_SIZE, height), egui::Sense::hover());
        let square = Rect::from_center_size(rect.center(), vec2(ICON_SIZE, ICON_SIZE));
        self.paint(ui.painter(), square, dark, None);
    }

    /// Paint the icon centred in `rect` (about one text line square), in
    /// its own colour or in `color`.
    pub fn paint(self, painter: &Painter, rect: Rect, dark: bool, color: Option<Color32>) {
        let col = color.unwrap_or_else(|| self.color(dark));
        let fill = col.gamma_multiply(0.3);
        let s = rect.width().min(rect.height());
        let c = rect.center();
        let stroke = Stroke::new((s / 12.0).max(1.0), col);
        match self {
            Self::Folder => {
                let (l, r) = (c.x - 0.45 * s, c.x + 0.45 * s);
                let (t, b) = (c.y - 0.34 * s, c.y + 0.34 * s);
                let tab = t + 0.16 * s;
                let outline = vec![
                    pos2(l, t),
                    pos2(l + 0.34 * s, t),
                    pos2(l + 0.46 * s, tab),
                    pos2(r, tab),
                    pos2(r, b),
                    pos2(l, b),
                ];
                painter.rect_filled(Rect::from_min_max(pos2(l, tab), pos2(r, b)), 0.0, fill);
                painter.add(Shape::convex_polygon(
                    outline[..3].iter().copied().chain([pos2(l, tab)]).collect(),
                    fill,
                    Stroke::NONE,
                ));
                painter.add(Shape::closed_line(outline, stroke));
            }
            Self::Build => {
                painter.circle_stroke(c, 0.24 * s, Stroke::new(0.14 * s, col));
                for i in 0..8 {
                    let a = i as f32 * std::f32::consts::TAU / 8.0;
                    let d = vec2(a.cos(), a.sin());
                    painter.line_segment(
                        [c + d * 0.28 * s, c + d * 0.45 * s],
                        Stroke::new(0.15 * s, col),
                    );
                }
            }
            _ => page(painter, c, s, col, fill, stroke),
        }
    }
}

/// A page with a folded top-right corner.
fn page(painter: &Painter, c: Pos2, s: f32, col: Color32, fill: Color32, stroke: Stroke) {
    let (l, r) = (c.x - 0.34 * s, c.x + 0.34 * s);
    let (t, b) = (c.y - 0.44 * s, c.y + 0.44 * s);
    let f = 0.26 * s;
    let outline = vec![
        pos2(l, t),
        pos2(r - f, t),
        pos2(r, t + f),
        pos2(r, b),
        pos2(l, b),
    ];
    painter.add(Shape::convex_polygon(outline, fill, stroke));
    painter.add(Shape::line(
        vec![pos2(r - f, t), pos2(r - f, t + f), pos2(r, t + f)],
        Stroke::new(stroke.width, col),
    ));
}

/// The disclosure triangle of a folder row, centred in `rect`.
pub fn paint_arrow(painter: &Painter, rect: Rect, open: bool, color: Color32) {
    let c = rect.center();
    let h = 0.18 * rect.height().min(rect.width() * 2.0);
    let points = if open {
        vec![
            pos2(c.x - h, c.y - h * 0.6),
            pos2(c.x + h, c.y - h * 0.6),
            pos2(c.x, c.y + h * 0.7),
        ]
    } else {
        vec![
            pos2(c.x - h * 0.6, c.y - h),
            pos2(c.x + h * 0.7, c.y),
            pos2(c.x - h * 0.6, c.y + h),
        ]
    };
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}
