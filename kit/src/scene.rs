//! A draw list in DIPs, with the origin at the visible window's top-left.
//! The renderer anchors that box to its fixed bottom edge and adds the shadow margin.

pub trait Look: Clone + PartialEq + std::fmt::Debug + 'static {
    type Id: Copy + Eq + std::hash::Hash + std::fmt::Debug;
    type Font: Copy + Eq + std::hash::Hash + std::fmt::Debug;
    type Icon: Copy + Eq + std::hash::Hash + std::fmt::Debug;
    type Image: Copy + Eq + std::hash::Hash + std::fmt::Debug;

    /// True for what is drawn above the window's box.
    fn floats(_id: Self::Id) -> bool {
        false
    }
    /// Embedded font files; empty when only system fonts are used.
    fn font_files() -> &'static [&'static [u8]];
    fn face(font: Self::Font) -> Face;
    /// SVG path data in a 16x16 box.
    fn icon(icon: Self::Icon) -> &'static str;
    fn icon_style(_icon: Self::Icon) -> IconStyle {
        IconStyle::default()
    }
    /// PNG bytes.
    fn image(image: Self::Image) -> &'static [u8];
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct IconStyle {
    pub view_box: (f32, f32),
    pub stroke: f32,
    pub filled: bool,
    pub miter: bool,
}

impl Default for IconStyle {
    fn default() -> Self {
        Self {
            view_box: (16.0, 16.0),
            stroke: 1.5,
            filled: false,
            miter: false,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Face {
    pub family: &'static str,
    /// Heavier weights draw as this one.
    pub max_weight: u16,
    /// Characters taken from another family instead.
    #[allow(clippy::type_complexity)] // Keep the specified font-fallback interface.
    pub fallback: Option<(fn(char) -> bool, &'static str)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

/// Straight (not premultiplied) sRGB, each channel in `[0, 1]`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    /// `Color::hex(0x1F4A31, 1.0)`.
    pub const fn hex(rgb: u32, a: f32) -> Color {
        Color {
            r: ((rgb >> 16) & 0xff) as f32 / 255.0,
            g: ((rgb >> 8) & 0xff) as f32 / 255.0,
            b: (rgb & 0xff) as f32 / 255.0,
            a,
        }
    }
    /// CSS `rgba(r, g, b, a)` with 0–255 channels.
    pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
        Color {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    /// `x` is the left edge of the text.
    Left,
    /// `x` is the centre.
    Center,
    /// `x` is the right edge.
    Right,
}

/// Text width in DIPs. Both the Renderer's implementation and the drawing use tabular figures
/// (OpenType `tnum`) for all text, so digits never shift sideways.
pub trait TextMeasure {
    fn width(&self, text: &str, font: Face, size: f32, weight: u16) -> f32;
}

/// What CSS calls `letter-spacing` (DIPs added after every letter) and `text-decoration`.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct TextStyle {
    pub spacing: f32,
    pub underline: bool,
    pub strike: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Kind<L: Look> {
    /// Filled rectangle. `radius` 0 = square corners; half the size = circle.
    Fill {
        rect: Rect,
        radius: f32,
        color: Color,
    },
    /// Outline drawn inside the rect's edge, like a CSS border.
    Border {
        rect: Rect,
        radius: f32,
        color: Color,
        width: f32,
    },
    /// One line of text. `y` is the top of a line box `line_height` tall. The baseline lies half the line
    /// height plus 0.3806 em below `y`, where CSS puts Microsoft YaHei UI's; it is the same for every
    /// font, so fonts share one baseline on a row.
    Text {
        text: String,
        x: f32,
        y: f32,
        align: Align,
        font: L::Font,
        size: f32,
        weight: u16,
        line_height: f32,
        color: Color,
    },
    /// `Text` with letter spacing, an underline or a line through it.
    Styled {
        text: String,
        x: f32,
        y: f32,
        align: Align,
        font: L::Font,
        size: f32,
        weight: u16,
        line_height: f32,
        color: Color,
        style: TextStyle,
    },
    /// A line through `points`, like an SVG polyline: flat ends, round joins. `dash`: lengths drawn and left out
    /// in turn, like `stroke-dasharray`; `None` or an impossible pair draws it solid.
    Line {
        points: Vec<(f32, f32)>,
        width: f32,
        color: Color,
        dash: Option<(f32, f32)>,
    },
    /// `opacity` in `[0, 1]`.
    Image {
        image: L::Image,
        rect: Rect,
        opacity: f32,
    },
    /// `rotation`: degrees clockwise about the centre of `rect`. A scaled icon is a bigger or smaller rect.
    Icon {
        icon: L::Icon,
        rect: Rect,
        color: Color,
        rotation: f32,
    },
    /// Everything until the matching `PopClip` is clipped to `rect`. `radius` 0 is an axis-aligned clip,
    /// which keeps ClearType; a rounded clip may cost it.
    PushClip {
        rect: Rect,
        radius: f32,
    },
    PopClip,
    /// Shifts by `(dx, dy)`, scales by `scale` about `origin`, and multiplies opacity by `opacity`
    /// for all items until the matching `PopGroup`.
    PushGroup {
        dx: f32,
        dy: f32,
        scale: f32,
        origin: (f32, f32),
        opacity: f32,
    },
    PopGroup,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Item<L: Look> {
    pub id: L::Id,
    pub kind: Kind<L>,
}

/// One frame. Items are in paint order. The Renderer draws the shadow, the 1-DIP outline and the
/// configured rounding around the visible window itself and clips every item to it.
#[derive(Clone, PartialEq, Debug)]
pub struct Scene<L: Look> {
    /// Height of the visible window in DIPs.
    pub height: f32,
    pub items: Vec<Item<L>>,
}

impl<L: Look> Scene<L> {
    /// All items of one element, in paint order.
    pub fn find(&self, id: L::Id) -> impl Iterator<Item = &Item<L>> {
        self.items.iter().filter(move |item| item.id == id)
    }

    /// Rect of the element's first `Fill`, `Border`, `Image` or `Icon` item.
    pub fn rect(&self, id: L::Id) -> Option<Rect> {
        self.find(id).find_map(|item| match item.kind {
            Kind::Fill { rect, .. }
            | Kind::Border { rect, .. }
            | Kind::Image { rect, .. }
            | Kind::Icon { rect, .. } => Some(rect),
            _ => None,
        })
    }
}
