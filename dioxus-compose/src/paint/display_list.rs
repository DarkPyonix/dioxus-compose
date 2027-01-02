//! The neutral display list: what a laid-out HTML document asks a renderer to draw.
//!
//! It names no CSS property and no selector. Every position is resolved to an absolute
//! rectangle in CSS pixels, every colour to RGBA, every length to a number. A renderer can
//! draw it without knowing that the source was HTML.
//!
//! Entries are keyed by blitz-dom node id and listed in paint order, back to front.

use std::collections::{HashMap, HashSet};

use crate::html::NodeId;
use crate::layout::measure::{SpanRun, TextMetrics, TextStyle};

/// An 8-bit sRGB colour with straight (not premultiplied) alpha.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn is_transparent(&self) -> bool {
        self.a == 0
    }
}

/// An axis-aligned rectangle in CSS pixels, in document coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Whether the point lies inside, counting the left and top edges but not the right
    /// and bottom ones, so two touching boxes never both contain a point.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// The overlap of two rectangles; empty (zero width or height) when they do not meet.
    pub fn intersect(&self, other: &Rect) -> Rect {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
    }

    /// The rectangle moved inwards by the given amounts on each side.
    pub fn inset(&self, sides: &Sides<f32>) -> Rect {
        Rect::new(
            self.x + sides.left,
            self.y + sides.top,
            (self.width - sides.left - sides.right).max(0.0),
            (self.height - sides.top - sides.bottom).max(0.0),
        )
    }
}

/// One value per side of a box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sides<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

/// One value per corner of a box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Corners<T> {
    pub top_left: T,
    pub top_right: T,
    pub bottom_right: T,
    pub bottom_left: T,
}

/// An elliptical corner radius: horizontal and vertical, in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Radius {
    pub x: f32,
    pub y: f32,
}

impl Radius {
    pub fn is_zero(&self) -> bool {
        self.x <= 0.0 || self.y <= 0.0
    }
}

/// How a border side is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BorderLine {
    #[default]
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
    /// `none` or `hidden`. Such a side has zero width, so it only appears when another
    /// side is drawn.
    None,
}

/// The four border sides of a box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    /// Widths in CSS pixels.
    pub widths: Sides<f32>,
    pub colors: Sides<Rgba>,
    pub lines: Sides<BorderLine>,
}

/// An `outline`: a line drawn around the border box, outside it, that takes no room in
/// layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline {
    /// Width in CSS pixels.
    pub width: f32,
    /// `outline-offset`: the gap between the border box and the inner edge of the line.
    /// Negative moves the line inside the border box.
    pub offset: f32,
    pub color: Rgba,
    pub line: BorderLine,
}

/// One `box-shadow` layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxShadow {
    pub color: Rgba,
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur: f32,
    pub spread: f32,
    pub inset: bool,
}

/// A box whose content scrolls (`overflow: scroll` or `auto`).
///
/// The scroll position belongs to the renderer. Every entry inside the container is
/// positioned as if it were scrolled to the origin; the renderer moves the content.
///
/// The content size is measured from the boxes laid out inside the container: from the
/// padding box's origin to the furthest edge any of them (or their text) reaches, plus the
/// container's own padding on the far side, as a browser lets you scroll past the last
/// item to the padding. A box that clips its own content counts with its border box only,
/// and a `position: fixed` box does not count, since it does not move with the content.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollContainer {
    /// The visible area: the padding box.
    pub viewport: Rect,
    /// Size of the scrollable content, measured from the padding box's origin.
    pub content_width: f32,
    pub content_height: f32,
    /// Whether each axis scrolls. An axis with `overflow: hidden` or `clip` clips without
    /// scrolling.
    pub horizontal: bool,
    pub vertical: bool,
    /// The number of rows in the whole list when the container is a
    /// [`LazyRows`](crate::html::LazyRows). Only the rows the renderer asked for are inside
    /// it, laid out from its top, so the content size is that of those rows.
    pub lazy: Option<usize>,
}

/// One row of a [`LazyRows`](crate::html::LazyRows) in the display list.
#[derive(Clone, Debug, PartialEq)]
pub struct LazyItem {
    /// The row's place in the whole list.
    pub index: usize,
    /// What the row is known by when its place changes.
    pub key: String,
}

/// Horizontal alignment of lines inside their box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Start,
    End,
    Left,
    Right,
    Center,
    Justify,
}

/// The lines `text-decoration-line` draws through or under a run of text.
///
/// The property is not inherited, but a box's decoration is drawn across the text of its
/// in-flow descendants, so a run carries every line set on its element or on a box it sits
/// in. `overline` is not here: nothing draws it yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextDecoration {
    pub underline: bool,
    pub line_through: bool,
}

/// A run of text and where it goes.
#[derive(Clone, Debug, PartialEq)]
pub struct TextRun {
    /// The element the text belongs to: the innermost element that holds all of it. A
    /// pointer over this run is routed to this node.
    pub owner: NodeId,
    /// The text's own box: the lines' extent, not the element's.
    pub rect: Rect,
    /// The text with white space collapsed as CSS does; `\n` is a forced break. Text sized
    /// by the [`TextMeasurer`](crate::html::TextMeasurer) also has its `text-transform` applied,
    /// so it is the string the measurer was asked about.
    pub text: String,
    pub style: TextStyle,
    pub color: Rgba,
    /// The lines drawn through or under the text.
    pub decoration: TextDecoration,
    pub align: TextAlign,
    /// The width the lines were broken at. `None` means the text is one line that was not
    /// constrained; the renderer draws it without wrapping.
    pub wrap_width: Option<f32>,
    pub line_count: u32,
    /// Distance from `rect.y` to the first baseline.
    pub baseline: f32,
    /// `Some(width)` when `text-overflow: ellipsis` applies and the text is wider than the
    /// box it sits in: the renderer cuts each line that reaches past `width` (the content
    /// width of the box, from the left edge of the text's box) and draws an ellipsis in the
    /// place of what it cut. `None` when the text fits, or the box does not clip.
    pub ellipsis: Option<f32>,
    /// Whether this run is a list marker, or starts with one.
    pub marker: RunMarker,
    /// The stretches of `text` that differ from the rest of it in weight, slant, lines,
    /// colour or font family, in byte ranges of `text`. Empty for text in one style. When
    /// it is not empty, `text` is a whole inline formatting context (a paragraph with a
    /// bold phrase in it), and `style`, `color` and `decoration` are those of the element
    /// that holds it; the renderer measures and draws the context as one text.
    pub spans: Vec<SpanRun>,
}

impl TextRun {
    /// The DOM element at `(px, py)` inside this run: the owner of the interactive span
    /// covering that position, or [`TextRun::owner`] when no span claims it.
    pub(crate) fn hit_owner(&self, px: f32, py: f32) -> NodeId {
        if !self.spans.iter().any(|span| span.owner.is_some()) {
            return self.owner;
        }
        let Some(byte_at) = self.byte_offset_at(px, py) else {
            return self.owner;
        };
        self.spans
            .iter()
            .find(|span| span.owner.is_some() && byte_at >= span.start && byte_at < span.end)
            .and_then(|span| span.owner)
            .unwrap_or(self.owner)
    }

    fn byte_offset_at(&self, px: f32, py: f32) -> Option<usize> {
        if self.text.is_empty() || self.rect.width <= 0.0 || self.rect.height <= 0.0 {
            return None;
        }
        let total_lines = self.line_count.max(1) as usize;
        let line_height = self.rect.height / total_lines as f32;
        let line_idx =
            (((py - self.rect.y) / line_height).floor().max(0.0) as usize).min(total_lines - 1);
        let frac_x = ((px - self.rect.x) / self.rect.width).clamp(0.0, 1.0);

        if total_lines > 1 && self.text.contains('\n') {
            let mut lines = Vec::new();
            let mut start = 0;
            for part in self.text.split('\n') {
                lines.push((start, part));
                start += part.len() + 1;
            }
            if lines.len() == total_lines {
                let (line_start, slice) = lines[line_idx];
                let count = slice.chars().count();
                if count == 0 {
                    return Some(line_start);
                }
                let char_idx = ((frac_x * count as f32).floor() as usize).min(count - 1);
                let rel = slice
                    .char_indices()
                    .nth(char_idx)
                    .map(|(byte, _)| byte)
                    .unwrap_or(0);
                return Some(line_start + rel);
            }
        }

        let total_chars = self.text.chars().count();
        if total_chars == 0 {
            return None;
        }
        let char_idx = if total_lines == 1 {
            ((frac_x * total_chars as f32).floor() as usize).min(total_chars - 1)
        } else {
            let line_frac = (line_idx as f32 + frac_x) / total_lines as f32;
            ((line_frac * total_chars as f32).floor() as usize).min(total_chars - 1)
        };
        self.text.char_indices().nth(char_idx).map(|(byte, _)| byte)
    }
}

/// How a [`TextRun`] relates to the list marker of a `display: list-item` element.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunMarker {
    /// Ordinary text.
    #[default]
    None,
    /// The run is the marker itself, drawn outside the item's box (`list-style-position:
    /// outside`) or alone at its start (an item with no text of its own). Its `rect` is
    /// where the marker goes, and `owner` is the list item.
    Marker,
    /// The text starts with an inside marker (`list-style-position: inside`): the first
    /// `len` bytes of `text` are the marker and the space after it, which are part of the
    /// first line like any other text.
    Prefix { len: usize },
}

/// A list marker drawn as a shape: what `list-style-type: disc`, `circle` and `square`
/// draw.
///
/// Chromium paints these three as shapes sized from the item's font, not as characters of
/// it. The shape is a third of the font's ascent across (5px for a 16px font), placed in
/// the marker box before the item and level with the middle of its lowercase letters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkerShape {
    /// The list item the marker belongs to.
    pub owner: NodeId,
    pub symbol: MarkerSymbol,
    /// The shape's bounds. The line of a [`MarkerSymbol::Circle`] is 1px wide and centred
    /// on this rectangle's edge, as Chromium strokes it.
    pub rect: Rect,
    /// The item's `color`, which the marker takes.
    pub color: Rgba,
}

/// Which shape a [`MarkerShape`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerSymbol {
    /// A filled circle.
    Disc,
    /// The outline of a circle, 1px wide.
    Circle,
    /// A filled square.
    Square,
}

/// What kind of form field an `<input>`, `<textarea>` or `<select>` is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputKind {
    Text,
    Password,
    Email,
    Number,
    Search,
    Tel,
    Url,
    Checkbox {
        checked: bool,
    },
    Radio {
        checked: bool,
    },
    TextArea,
    /// A `<select>`: one choice out of a list.
    Select {
        /// What each `<option>` shows (its `label`, or its text), in document order, those
        /// inside an `<optgroup>` included.
        options: Vec<String>,
        /// The option chosen: the one whose value is the select's `value`, else the last
        /// one marked `selected`, else the first. `None` when there are no options.
        selected: Option<usize>,
    },
    /// Any other `type`, by name.
    Other(String),
}

/// A form field to be drawn by the renderer's own text field.
#[derive(Clone, Debug, PartialEq)]
pub struct InputField {
    pub kind: InputKind,
    /// The value as the Host last set it. The renderer owns the field's text while the user
    /// edits it, so this is the starting value, not a mirror of every keystroke. For a
    /// `<select>`, the chosen option's value.
    pub value: String,
    pub placeholder: Option<String>,
    /// The content box, where the text goes.
    pub content_rect: Rect,
    pub style: TextStyle,
    pub color: Rgba,
}

/// A colour at a point along a gradient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    /// Where the colour sits, as a fraction of the gradient line (linear) or of the
    /// horizontal radius (radial). Already in order, never decreasing; it may lie outside
    /// `0..=1` when the CSS put it there.
    pub offset: f32,
    pub color: Rgba,
}

/// A `linear-gradient()` or `repeating-linear-gradient()`, resolved against the tile it
/// fills.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearGradient {
    /// The direction in degrees, clockwise from pointing up, as CSS measures it. Keywords
    /// (`to right`, `to top left`) are already turned into the angle they mean for this
    /// tile's size.
    pub angle: f32,
    /// Where the gradient line starts and ends, from the tile's top-left corner. The
    /// line is as long as CSS makes it: the corners of the tile lie on the lines through
    /// its ends perpendicular to it.
    pub start: (f32, f32),
    pub end: (f32, f32),
    pub stops: Vec<GradientStop>,
    /// The stops repeat along the line beyond the last one.
    pub repeating: bool,
}

/// A `radial-gradient()` or `repeating-radial-gradient()`, resolved against the tile it
/// fills.
#[derive(Clone, Debug, PartialEq)]
pub struct RadialGradient {
    /// `circle` rather than `ellipse`. A circle's two radii are equal.
    pub circle: bool,
    /// The centre, from the tile's top-left corner.
    pub center: (f32, f32),
    /// The ending shape's radii. Extent keywords (`closest-side`, `farthest-corner`) are
    /// already resolved for this tile and centre.
    pub radius_x: f32,
    pub radius_y: f32,
    pub stops: Vec<GradientStop>,
    pub repeating: bool,
}

/// What one background layer draws.
#[derive(Clone, Debug, PartialEq)]
pub enum BackgroundImage {
    /// An image named by URL: as written, resolved against the document's base URL when
    /// there is one. Loading it is the application's business.
    Url(String),
    Linear(LinearGradient),
    Radial(RadialGradient),
}

/// How a background tile repeats along one axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TileRepeat {
    /// One tile, where `tile` says.
    NoRepeat,
    /// Tiles edge to edge in both directions from `tile`, as far as the painting area
    /// reaches. `round` arrives as this, with the tile already resized to fit a whole number
    /// of times.
    Repeat,
    /// `space`: tiles from the start of the positioning area with `gap` between them, as
    /// many whole tiles as fit.
    Space { gap: f32 },
}

/// One layer of a box's background, resolved to rectangles.
#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundLayer {
    pub image: BackgroundImage,
    /// The painting area (`background-clip`): nothing of the layer is drawn outside it.
    pub area: Rect,
    /// Where one tile goes (`background-origin`, `background-size` and
    /// `background-position` applied). Gradient geometry is measured from its top-left
    /// corner.
    pub tile: Rect,
    pub repeat_x: TileRepeat,
    pub repeat_y: TileRepeat,
}

/// `object-fit`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ObjectFit {
    #[default]
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

/// The image an `<img>` element, or an inline `<svg>`, shows.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplacedImage {
    /// The `src`: as written, resolved against the document's base URL when there is one.
    /// Empty for an inline `<svg>`, which carries its picture in
    /// [`inline_svg`](Self::inline_svg).
    pub source: String,
    /// The markup of an inline `<svg>` element and everything inside it, with the SVG
    /// namespace on the root and every `currentColor` written as the colour of the element
    /// that uses it. It is drawn in place of `source`. `None` for an `<img>`.
    pub inline_svg: Option<String>,
    pub alt: Option<String>,
    /// The content box, which the image is clipped to.
    pub content_rect: Rect,
    /// Where the image is drawn, with `object-fit` and `object-position` applied. It can
    /// reach outside the content box (`cover`, or `none` on a large image); what lies
    /// outside is not drawn. Without a natural size it is the content box.
    pub image_rect: Rect,
    pub fit: ObjectFit,
    /// What the application's [`ResourceResolver`](crate::html::ResourceResolver) answered for the
    /// image's natural size during layout, if anything.
    pub natural_size: Option<(f32, f32)>,
    /// The element's computed CSS `color`, which `currentColor` in an SVG image takes.
    pub color: Rgba,
    /// What the element shows when the plan has no picture to draw for it: present for an
    /// image with no natural size and a non-empty `alt`.
    pub fallback: Option<ImageFallback>,
}

/// What an `<img>` shows in the place of an image it cannot draw, the way Chromium draws an
/// image it could not load: the broken-image icon at the start of the content box and the
/// alt text beside it. Text that does not fit beside the icon goes below it, wrapped at the
/// content box's width, and the content box clips both.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageFallback {
    /// Where the broken-image icon is drawn, 16 by 16.
    pub icon: Rect,
    /// The alt text and where it goes. Its owner is the `<img>`.
    pub text: TextRun,
}

/// A 2D affine matrix in CSS's order: a point `(x, y)` goes to
/// `(a * x + c * y + e, b * x + d * y + f)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix2D {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Matrix2D {
    pub const IDENTITY: Matrix2D = Matrix2D {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    pub const fn translation(x: f32, y: f32) -> Self {
        Matrix2D {
            e: x,
            f: y,
            ..Matrix2D::IDENTITY
        }
    }

    pub const fn scaling(x: f32, y: f32) -> Self {
        Matrix2D {
            a: x,
            d: y,
            ..Matrix2D::IDENTITY
        }
    }

    /// A clockwise rotation (the y axis points down), as CSS `rotate()` turns.
    pub fn rotation(radians: f32) -> Self {
        let (sin, cos) = radians.sin_cos();
        Matrix2D {
            a: cos,
            b: sin,
            c: -sin,
            d: cos,
            e: 0.0,
            f: 0.0,
        }
    }

    /// `skew(ax, ay)`: each angle in radians.
    pub fn skew(x_radians: f32, y_radians: f32) -> Self {
        Matrix2D {
            a: 1.0,
            b: y_radians.tan(),
            c: x_radians.tan(),
            d: 1.0,
            e: 0.0,
            f: 0.0,
        }
    }

    /// `self` times `rhs`: `rhs` is applied to a point first, then `self`. This is how a
    /// CSS transform list composes, `transform: A B` being `A * B`.
    pub fn times(&self, rhs: &Matrix2D) -> Matrix2D {
        Matrix2D {
            a: self.a * rhs.a + self.c * rhs.b,
            b: self.b * rhs.a + self.d * rhs.b,
            c: self.a * rhs.c + self.c * rhs.d,
            d: self.b * rhs.c + self.d * rhs.d,
            e: self.a * rhs.e + self.c * rhs.f + self.e,
            f: self.b * rhs.e + self.d * rhs.f + self.f,
        }
    }

    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    pub fn determinant(&self) -> f32 {
        self.a * self.d - self.b * self.c
    }

    /// The matrix that undoes this one; `None` when it flattens the plane (a scale by
    /// zero), which has no inverse.
    pub fn inverse(&self) -> Option<Matrix2D> {
        let det = self.determinant();
        if det.abs() < 1e-12 || !det.is_finite() {
            return None;
        }
        let a = self.d / det;
        let b = -self.b / det;
        let c = -self.c / det;
        let d = self.a / det;
        Some(Matrix2D {
            a,
            b,
            c,
            d,
            e: -(a * self.e + c * self.f),
            f: -(b * self.e + d * self.f),
        })
    }

    /// Whether the matrix leaves every point where it is.
    pub fn is_identity(&self) -> bool {
        self.is_translation() && self.e.abs() < 1e-6 && self.f.abs() < 1e-6
    }

    /// Whether the matrix only moves points, without turning, scaling or skewing them.
    pub fn is_translation(&self) -> bool {
        (self.a - 1.0).abs() < 1e-6
            && self.b.abs() < 1e-6
            && self.c.abs() < 1e-6
            && (self.d - 1.0).abs() < 1e-6
    }

    /// Each component moved `progress` of the way to `other`'s.
    pub fn lerp(&self, other: &Matrix2D, progress: f32) -> Matrix2D {
        let mix = |from: f32, to: f32| from + (to - from) * progress;
        Matrix2D {
            a: mix(self.a, other.a),
            b: mix(self.b, other.b),
            c: mix(self.c, other.c),
            d: mix(self.d, other.d),
            e: mix(self.e, other.e),
            f: mix(self.f, other.f),
        }
    }
}

/// One function of a CSS transform list, resolved to numbers: lengths in CSS pixels and
/// angles in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransformFunction {
    Translate(f32, f32),
    /// Clockwise, as CSS turns. Not reduced to a turn: `rotate(450deg)` is a quarter turn
    /// more than one full one, which an animation from `rotate(0deg)` plays.
    Rotate(f32),
    Scale(f32, f32),
    /// `skew(x, y)`.
    Skew(f32, f32),
    Matrix(Matrix2D),
}

impl TransformFunction {
    /// The matrix of the function.
    pub fn matrix(&self) -> Matrix2D {
        match *self {
            TransformFunction::Translate(x, y) => Matrix2D::translation(x, y),
            TransformFunction::Rotate(radians) => Matrix2D::rotation(radians),
            TransformFunction::Scale(x, y) => Matrix2D::scaling(x, y),
            TransformFunction::Skew(x, y) => Matrix2D::skew(x, y),
            TransformFunction::Matrix(matrix) => matrix,
        }
    }
}

/// A box's 2D `transform`: the matrix the CSS transform list multiplies out to, the list
/// itself, and the point the matrix is applied about (`transform-origin`).
///
/// The origin is measured from the box's own top-left corner, in CSS pixels. A transform
/// moves how a box is drawn and nothing else: its [`NodeEntry::rect`] stays where layout
/// put it, and so does every box inside it, which the transform carries along.
///
/// The list is kept because a matrix cannot say how far something turned, and an animation
/// needs that: `rotate(0deg)` and `rotate(360deg)` are the same matrix, and an animation
/// from one to the other is a full turn. A renderer interpolates two transforms
/// function by function when their lists have the same kinds of function in the same order,
/// as CSS does, and between their matrices otherwise.
#[derive(Clone, Debug, PartialEq)]
pub struct Transform2D {
    /// The product of the functions, in list order.
    pub matrix: Matrix2D,
    pub origin: (f32, f32),
    pub functions: Vec<TransformFunction>,
}

impl Transform2D {
    /// The transform of `functions` about `origin`.
    pub fn new(functions: Vec<TransformFunction>, origin: (f32, f32)) -> Self {
        let matrix = functions
            .iter()
            .fold(Matrix2D::IDENTITY, |total, function| {
                total.times(&function.matrix())
            });
        Transform2D {
            matrix,
            origin,
            functions,
        }
    }

    /// The transform that moves nothing.
    pub fn identity(origin: (f32, f32)) -> Self {
        Transform2D::new(Vec::new(), origin)
    }

    /// The matrix about the origin, in the coordinates of the box's own top-left corner:
    /// move the origin to `(0, 0)`, apply the matrix, move it back.
    pub fn about_origin(&self) -> Matrix2D {
        Matrix2D::translation(self.origin.0, self.origin.1)
            .times(&self.matrix)
            .times(&Matrix2D::translation(-self.origin.0, -self.origin.1))
    }

    /// The transform as a map of document coordinates, for the box whose untransformed
    /// border box is `rect`.
    pub fn in_document(&self, rect: &Rect) -> Matrix2D {
        Matrix2D::translation(rect.x, rect.y)
            .times(&self.about_origin())
            .times(&Matrix2D::translation(-rect.x, -rect.y))
    }

    /// Where the four corners of `rect` (top-left, top-right, bottom-right, bottom-left)
    /// are drawn.
    pub fn corners(&self, rect: &Rect) -> [(f32, f32); 4] {
        let map = self.in_document(rect);
        [
            map.apply(rect.x, rect.y),
            map.apply(rect.right(), rect.y),
            map.apply(rect.right(), rect.bottom()),
            map.apply(rect.x, rect.bottom()),
        ]
    }

    /// The smallest axis-aligned rectangle that holds the drawn `rect`.
    pub fn bounds(&self, rect: &Rect) -> Rect {
        bounds_of(&self.corners(rect))
    }
}

/// The smallest axis-aligned rectangle that holds all of `points`.
pub(crate) fn bounds_of(points: &[(f32, f32); 4]) -> Rect {
    let mut min = points[0];
    let mut max = points[0];
    for &(x, y) in &points[1..] {
        min = (min.0.min(x), min.1.min(y));
        max = (max.0.max(x), max.1.max(y));
    }
    Rect::new(min.0, min.1, max.0 - min.0, max.1 - min.1)
}

/// A 4x4 matrix in the order of CSS `matrix3d()`: column-major, so the element in `row` of
/// `column` is `self.0[4 * column + row]`. A point `(x, y, z, 1)` goes to `M * (x, y, z,
/// 1)`, and where it is drawn is the first two results divided by the fourth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix3D(pub [f32; 16]);

impl Matrix3D {
    pub const IDENTITY: Matrix3D = Matrix3D([
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);

    pub const fn translation(x: f32, y: f32, z: f32) -> Self {
        Matrix3D([
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, x, y, z, 1.0,
        ])
    }

    pub const fn scaling(x: f32, y: f32, z: f32) -> Self {
        Matrix3D([
            x, 0.0, 0.0, 0.0, 0.0, y, 0.0, 0.0, 0.0, 0.0, z, 0.0, 0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// `rotate3d(x, y, z, angle)`: a turn of `radians` about the axis `(x, y, z)`, which
    /// need not be a unit vector. An axis of no length turns nothing.
    pub fn rotation(x: f32, y: f32, z: f32, radians: f32) -> Self {
        let length = (x * x + y * y + z * z).sqrt();
        if length == 0.0 || !length.is_finite() {
            return Matrix3D::IDENTITY;
        }
        let (x, y, z) = (x / length, y / length, z / length);
        let (half_sin, half_cos) = (radians / 2.0).sin_cos();
        let sc = half_sin * half_cos;
        let sq = half_sin * half_sin;
        Matrix3D([
            1.0 - 2.0 * (y * y + z * z) * sq,
            2.0 * (x * y * sq + z * sc),
            2.0 * (x * z * sq - y * sc),
            0.0,
            2.0 * (x * y * sq - z * sc),
            1.0 - 2.0 * (x * x + z * z) * sq,
            2.0 * (y * z * sq + x * sc),
            0.0,
            2.0 * (x * z * sq + y * sc),
            2.0 * (y * z * sq - x * sc),
            1.0 - 2.0 * (x * x + y * y) * sq,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
        ])
    }

    /// `perspective(depth)`: the viewer is `depth` CSS pixels in front of the plane. CSS
    /// takes a depth under one pixel as one pixel, and a depth that is not finite
    /// (`perspective(none)`) as no perspective.
    pub fn perspective(depth: f32) -> Self {
        if !depth.is_finite() {
            return Matrix3D::IDENTITY;
        }
        let mut matrix = Matrix3D::IDENTITY;
        matrix.0[11] = -1.0 / depth.max(1.0);
        matrix
    }

    /// The 2D matrix as a 4x4 one that leaves z alone.
    pub const fn from_2d(matrix: &Matrix2D) -> Self {
        Matrix3D([
            matrix.a, matrix.b, 0.0, 0.0, matrix.c, matrix.d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
            matrix.e, matrix.f, 0.0, 1.0,
        ])
    }

    /// `self` times `rhs`: `rhs` is applied to a point first, then `self`, which is how a
    /// CSS transform list composes.
    pub fn times(&self, rhs: &Matrix3D) -> Matrix3D {
        let mut out = [0.0f32; 16];
        for column in 0..4 {
            for row in 0..4 {
                let mut sum = 0.0;
                for k in 0..4 {
                    sum += self.0[4 * k + row] * rhs.0[4 * column + k];
                }
                out[4 * column + row] = sum;
            }
        }
        Matrix3D(out)
    }

    pub fn determinant(&self) -> f32 {
        let at = |row: usize, column: usize| self.0[4 * column + row];
        let s0 = at(0, 0) * at(1, 1) - at(1, 0) * at(0, 1);
        let s1 = at(0, 0) * at(1, 2) - at(1, 0) * at(0, 2);
        let s2 = at(0, 0) * at(1, 3) - at(1, 0) * at(0, 3);
        let s3 = at(0, 1) * at(1, 2) - at(1, 1) * at(0, 2);
        let s4 = at(0, 1) * at(1, 3) - at(1, 1) * at(0, 3);
        let s5 = at(0, 2) * at(1, 3) - at(1, 2) * at(0, 3);
        let c5 = at(2, 2) * at(3, 3) - at(3, 2) * at(2, 3);
        let c4 = at(2, 1) * at(3, 3) - at(3, 1) * at(2, 3);
        let c3 = at(2, 1) * at(3, 2) - at(3, 1) * at(2, 2);
        let c2 = at(2, 0) * at(3, 3) - at(3, 0) * at(2, 3);
        let c1 = at(2, 0) * at(3, 2) - at(3, 0) * at(2, 2);
        let c0 = at(2, 0) * at(3, 1) - at(3, 0) * at(2, 1);
        s0 * c5 - s1 * c4 + s2 * c3 + s3 * c2 - s4 * c1 + s5 * c0
    }

    /// What the matrix does to the plane z = 0, which is all a flat box has: the nine
    /// entries that do not involve z.
    pub fn plane(&self) -> PlaneMap {
        let m = &self.0;
        PlaneMap {
            rows: [
                [m[0], m[4], m[12]],
                [m[1], m[5], m[13]],
                [m[3], m[7], m[15]],
            ],
        }
    }

    /// Whether the matrix turns the back of a flat box towards the viewer: the box's
    /// normal, carried through the matrix, points away. A matrix with no inverse shows
    /// neither face, so this is false for it.
    pub fn shows_back(&self) -> bool {
        // The z of the transformed normal is the cofactor of the z diagonal entry over the
        // determinant, and that cofactor is the determinant of the plane map. Only the
        // sign matters, so the two are multiplied instead of divided.
        self.plane().determinant() * self.determinant() < 0.0
    }

    /// Each component moved `progress` of the way to `other`'s.
    pub fn lerp(&self, other: &Matrix3D, progress: f32) -> Matrix3D {
        let mut out = self.0;
        for (value, to) in out.iter_mut().zip(other.0.iter()) {
            *value += (*to - *value) * progress;
        }
        Matrix3D(out)
    }
}

/// How a transform carries the points of a flat box to where they are drawn: a 2D affine
/// matrix, or a 3D one with its perspective, seen as a map of the plane.
///
/// A point `(x, y)` goes to `(rows[0] . p, rows[1] . p) / (rows[2] . p)` with `p = (x, y,
/// 1)`. The divisor is how far in front of the viewer the point is, as a share of the
/// perspective depth: a point where it is not positive is behind the viewer and is drawn
/// nowhere.
///
/// A box without `transform-style: preserve-3d` is drawn flat into its parent's plane, so
/// the maps of nested boxes multiply like matrices do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaneMap {
    pub rows: [[f32; 3]; 3],
}

impl PlaneMap {
    pub const IDENTITY: PlaneMap = PlaneMap {
        rows: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    };

    pub const fn translation(x: f32, y: f32) -> Self {
        PlaneMap {
            rows: [[1.0, 0.0, x], [0.0, 1.0, y], [0.0, 0.0, 1.0]],
        }
    }

    /// `self` times `rhs`: `rhs` is applied to a point first, then `self`.
    pub fn times(&self, rhs: &PlaneMap) -> PlaneMap {
        let mut rows = [[0.0f32; 3]; 3];
        for (row, out) in rows.iter_mut().enumerate() {
            for (column, value) in out.iter_mut().enumerate() {
                *value = (0..3)
                    .map(|k| self.rows[row][k] * rhs.rows[k][column])
                    .sum();
            }
        }
        PlaneMap { rows }
    }

    /// Where the point is drawn; `None` for a point behind the viewer.
    pub fn apply(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let [a, b, c] = self.rows;
        let w = c[0] * x + c[1] * y + c[2];
        if w.is_nan() || w <= 1e-6 {
            return None;
        }
        Some((
            (a[0] * x + a[1] * y + a[2]) / w,
            (b[0] * x + b[1] * y + b[2]) / w,
        ))
    }

    pub fn determinant(&self) -> f32 {
        let [a, b, c] = self.rows;
        a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0])
    }

    /// The map that undoes this one; `None` when it flattens the plane to a line or a
    /// point (a scale by zero, a box seen edge on), which has no inverse.
    ///
    /// The inverse keeps the sign of the divisor: applied to a point of the screen, it
    /// answers `None` where the plane behind that point is behind the viewer.
    pub fn inverse(&self) -> Option<PlaneMap> {
        let det = self.determinant();
        if det.abs() < 1e-12 || !det.is_finite() {
            return None;
        }
        let [a, b, c] = self.rows;
        Some(PlaneMap {
            rows: [
                [
                    (b[1] * c[2] - b[2] * c[1]) / det,
                    (a[2] * c[1] - a[1] * c[2]) / det,
                    (a[1] * b[2] - a[2] * b[1]) / det,
                ],
                [
                    (b[2] * c[0] - b[0] * c[2]) / det,
                    (a[0] * c[2] - a[2] * c[0]) / det,
                    (a[2] * b[0] - a[0] * b[2]) / det,
                ],
                [
                    (b[0] * c[1] - b[1] * c[0]) / det,
                    (a[1] * c[0] - a[0] * c[1]) / det,
                    (a[0] * b[1] - a[1] * b[0]) / det,
                ],
            ],
        })
    }

    /// Where the four corners of `rect` (top-left, top-right, bottom-right, bottom-left)
    /// are drawn; `None` when one of them is behind the viewer.
    pub fn corners(&self, rect: &Rect) -> Option<[(f32, f32); 4]> {
        Some([
            self.apply(rect.x, rect.y)?,
            self.apply(rect.right(), rect.y)?,
            self.apply(rect.right(), rect.bottom())?,
            self.apply(rect.x, rect.bottom())?,
        ])
    }

    /// The smallest axis-aligned rectangle that holds the drawn `rect`. A rectangle that
    /// reaches behind the viewer has no bounds, so it is answered with one far larger than
    /// any page.
    pub fn bounds(&self, rect: &Rect) -> Rect {
        const FAR: f32 = 1.0e7;
        match self.corners(rect) {
            Some(corners) => bounds_of(&corners),
            None => Rect::new(-FAR, -FAR, 2.0 * FAR, 2.0 * FAR),
        }
    }
}

impl From<Matrix2D> for PlaneMap {
    fn from(matrix: Matrix2D) -> Self {
        PlaneMap {
            rows: [
                [matrix.a, matrix.c, matrix.e],
                [matrix.b, matrix.d, matrix.f],
                [0.0, 0.0, 1.0],
            ],
        }
    }
}

/// A box's 3D `transform`: the one matrix its `translate`, `rotate`, `scale` and
/// `transform` multiply out to, 2D functions included, and the point it is applied about
/// (`transform-origin`).
///
/// A `perspective()` in the list is inside the matrix. The origin is measured from the
/// box's own top-left corner, in CSS pixels, and lies in the box's plane: a depth given to
/// `transform-origin` is folded into the matrix. Like a 2D transform, it moves how the box
/// and everything inside it is drawn, and nothing about layout.
///
/// The function list is kept beside the matrix for the reason [`Transform2D`] keeps its
/// own: an animation needs to know how far something turned, which a matrix cannot say.
/// `matrix` is `outer * product * inner`, where `product` is the functions multiplied out
/// in list order. `inner` and `outer` are what the box's context adds around its own
/// functions: a depth in `transform-origin` (moved to zero before, back after) and the
/// parent's `perspective` (in front).
#[derive(Clone, Debug, PartialEq)]
pub struct Transform3D {
    pub matrix: Matrix3D,
    pub origin: (f32, f32),
    /// `backface-visibility: hidden`: the box is not drawn, and takes no pointer, while
    /// its back is turned to the viewer.
    pub backface_hidden: bool,
    /// The transform's functions, 2D ones as their 3D forms, in list order.
    pub functions: Vec<TransformFunction3D>,
    pub outer: Matrix3D,
    pub inner: Matrix3D,
}

/// One function of a transform list in its 3D form, resolved to numbers: lengths in CSS
/// pixels and angles in radians. A 2D function is the 3D function it is a case of, so
/// `rotate(a)` is a turn about the z axis and `translate(x, y)` a move with no depth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransformFunction3D {
    Translate(f32, f32, f32),
    /// `rotate3d(x, y, z, angle)`: the axis as written, which need not be a unit vector,
    /// and the angle, not reduced to a turn.
    Rotate(f32, f32, f32, f32),
    Scale(f32, f32, f32),
    /// `skew(x, y)`.
    Skew(f32, f32),
    /// `perspective(depth)`; a depth that is not finite is `perspective(none)`.
    Perspective(f32),
    Matrix(Matrix3D),
}

impl TransformFunction3D {
    /// The matrix of the function.
    pub fn matrix(&self) -> Matrix3D {
        match *self {
            TransformFunction3D::Translate(x, y, z) => Matrix3D::translation(x, y, z),
            TransformFunction3D::Rotate(x, y, z, radians) => Matrix3D::rotation(x, y, z, radians),
            TransformFunction3D::Scale(x, y, z) => Matrix3D::scaling(x, y, z),
            TransformFunction3D::Skew(x, y) => Matrix3D::from_2d(&Matrix2D::skew(x, y)),
            TransformFunction3D::Perspective(depth) => Matrix3D::perspective(depth),
            TransformFunction3D::Matrix(matrix) => matrix,
        }
    }

    /// The 3D form of a 2D function.
    pub fn from_2d(function: &TransformFunction) -> Self {
        match *function {
            TransformFunction::Translate(x, y) => TransformFunction3D::Translate(x, y, 0.0),
            TransformFunction::Rotate(radians) => {
                TransformFunction3D::Rotate(0.0, 0.0, 1.0, radians)
            }
            TransformFunction::Scale(x, y) => TransformFunction3D::Scale(x, y, 1.0),
            TransformFunction::Skew(x, y) => TransformFunction3D::Skew(x, y),
            TransformFunction::Matrix(matrix) => {
                TransformFunction3D::Matrix(Matrix3D::from_2d(&matrix))
            }
        }
    }
}

/// The functions multiplied out in list order.
pub(crate) fn product_3d(functions: &[TransformFunction3D]) -> Matrix3D {
    functions
        .iter()
        .fold(Matrix3D::IDENTITY, |total, function| {
            total.times(&function.matrix())
        })
}

impl Transform3D {
    /// The transform of `functions` about `origin`, inside `outer` and `inner` (see
    /// [`Transform3D`]).
    pub fn wrapped(
        functions: Vec<TransformFunction3D>,
        origin: (f32, f32),
        outer: Matrix3D,
        inner: Matrix3D,
        backface_hidden: bool,
    ) -> Self {
        let matrix = outer.times(&product_3d(&functions)).times(&inner);
        Transform3D {
            matrix,
            origin,
            backface_hidden,
            functions,
            outer,
            inner,
        }
    }

    /// The transform of `functions` about `origin`, whose `transform-origin` lies `depth`
    /// CSS pixels in front of the box's plane. No parent perspective is in it.
    pub fn new(
        functions: Vec<TransformFunction3D>,
        origin: (f32, f32),
        depth: f32,
        backface_hidden: bool,
    ) -> Self {
        let (outer, inner) = if depth != 0.0 {
            (
                Matrix3D::translation(0.0, 0.0, depth),
                Matrix3D::translation(0.0, 0.0, -depth),
            )
        } else {
            (Matrix3D::IDENTITY, Matrix3D::IDENTITY)
        };
        Transform3D::wrapped(functions, origin, outer, inner, backface_hidden)
    }

    /// A 2D transform as a 3D one, for a box whose motion passes through a 3D transform
    /// and so carries even its flat transforms as 4x4 matrices.
    pub fn from_2d(transform: &Transform2D, depth: f32, backface_hidden: bool) -> Self {
        Transform3D::new(
            transform
                .functions
                .iter()
                .map(TransformFunction3D::from_2d)
                .collect(),
            transform.origin,
            depth,
            backface_hidden,
        )
    }

    /// The matrix about the origin, in the coordinates of the box's own top-left corner.
    pub fn about_origin(&self) -> Matrix3D {
        Matrix3D::translation(self.origin.0, self.origin.1, 0.0)
            .times(&self.matrix)
            .times(&Matrix3D::translation(-self.origin.0, -self.origin.1, 0.0))
    }

    /// The transform as a map of document coordinates, for the box whose untransformed
    /// border box is `rect`.
    pub fn in_document(&self, rect: &Rect) -> PlaneMap {
        PlaneMap::translation(rect.x, rect.y)
            .times(&self.about_origin().plane())
            .times(&PlaneMap::translation(-rect.x, -rect.y))
    }

    /// Where the four corners of `rect` (top-left, top-right, bottom-right, bottom-left)
    /// are drawn; `None` when one of them is behind the viewer.
    pub fn corners(&self, rect: &Rect) -> Option<[(f32, f32); 4]> {
        self.in_document(rect).corners(rect)
    }

    /// Whether the box's back is turned to the viewer.
    pub fn faces_away(&self) -> bool {
        self.matrix.shows_back()
    }

    /// Whether the box is left undrawn: its back is turned and `backface-visibility` is
    /// `hidden`.
    pub fn is_hidden(&self) -> bool {
        self.backface_hidden && self.faces_away()
    }
}

/// A property a renderer can play an animation of by itself, because its value changes
/// nothing about layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnimatedProperty {
    /// A box's own `opacity` (not multiplied by its ancestors').
    Opacity,
    Transform,
    Color,
    BackgroundColor,
}

/// A value of an [`AnimatedProperty`].
#[derive(Clone, Debug, PartialEq)]
pub enum AnimatedValue {
    Opacity(f32),
    Transform(Transform2D),
    /// A keyframe of a motion of `transform` that passes through a 3D transform. Every
    /// keyframe of such a motion is one of these, its 2D ones included, and the box it
    /// plays on carries its transform as [`NodeEntry::transform_3d`] while the motion is
    /// declared, because a renderer plays it as a 4x4 matrix on that.
    Transform3D(Transform3D),
    Colour(Rgba),
}

/// A value at a point of the animation, `offset` being 0 at its start and 1 at its end.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    pub offset: f32,
    pub value: AnimatedValue,
}

/// Where a `steps()` easing jumps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPosition {
    JumpStart,
    JumpEnd,
    JumpNone,
    JumpBoth,
}

/// A CSS timing function.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Easing {
    Linear,
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
    CubicBezier(f32, f32, f32, f32),
    Steps { count: u32, position: StepPosition },
}

/// `animation-iteration-count`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Iterations {
    Count(f32),
    Infinite,
}

/// `animation-direction`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayDirection {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

/// `animation-fill-mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillMode {
    None,
    Forwards,
    Backwards,
    Both,
}

/// One property's animation, described for a renderer to play by itself: where it goes,
/// how long it takes, and how it repeats. Times are in seconds.
///
/// A CSS `transition` is one of these with two keyframes, one iteration and a backwards
/// fill. An `@keyframes` animation is one per property it changes, with the keyframes
/// that name that property.
#[derive(Clone, Debug, PartialEq)]
pub struct Animation {
    pub property: AnimatedProperty,
    /// At least two, by ascending offset, the first at 0 and the last at 1.
    pub keyframes: Vec<Keyframe>,
    pub duration: f32,
    pub delay: f32,
    pub easing: Easing,
    pub iterations: Iterations,
    pub direction: PlayDirection,
    pub fill: FillMode,
    /// `animation-play-state: paused`.
    pub paused: bool,
    /// The `@keyframes` name; `None` for a transition.
    pub name: Option<String>,
}

impl Animation {
    /// The value the animation starts from.
    pub fn start(&self) -> AnimatedValue {
        self.keyframes[0].value.clone()
    }

    /// The value the animation ends at.
    pub fn end(&self) -> AnimatedValue {
        self.keyframes[self.keyframes.len() - 1].value.clone()
    }

    /// How long the animation runs from its start, delay included; `None` when it never
    /// ends.
    pub fn total_duration(&self) -> Option<f32> {
        match self.iterations {
            Iterations::Infinite => None,
            Iterations::Count(count) => Some(self.delay + self.duration * count),
        }
    }
}

/// A `transition` that began with this layout. Unlike [`NodeEntry::animations`], which
/// stay for as long as the style that makes them does, a transition is an event: it is in
/// the list for the layout that started it and in none after.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionStart {
    pub node: NodeId,
    pub animation: Animation,
}

/// A motion of `transform` that is not played. Nothing is listed as one now: a motion
/// that passes through a 3D transform is played as 4x4 matrices
/// ([`AnimatedValue::Transform3D`]). The type stays so that code reading
/// [`DisplayList::skipped_transforms`] keeps compiling.
#[derive(Clone, Debug, PartialEq)]
pub struct SkippedTransform {
    pub node: NodeId,
    pub tag: String,
    /// The motion as CSS writes it: the `@keyframes` block, or the transition.
    pub transform: String,
}

/// An element with `transform-style: preserve-3d`. Its children do not share a 3D space:
/// each is drawn flat into the element's plane, as with `transform-style: flat`.
#[derive(Clone, Debug, PartialEq)]
pub struct FlattenedSpace {
    pub node: NodeId,
    pub tag: String,
}

/// Everything one node contributes to the picture.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeEntry {
    pub node: NodeId,
    /// The element's tag name, empty for an anonymous box blitz-dom made to hold text.
    pub tag: String,
    /// The box is the place of a Compose widget, which the renderer fills in with a tree of
    /// its own. The plan keeps it a container even though the page puts nothing in it.
    pub widget: bool,
    /// The border box.
    pub rect: Rect,
    /// `visibility: hidden` boxes keep their place in the list but draw nothing and are not
    /// hit.
    pub visible: bool,
    pub background: Option<Rgba>,
    /// `background-image` layers in CSS order: the first is drawn on top, and all of them
    /// over the background colour.
    pub backgrounds: Vec<BackgroundLayer>,
    pub border: Option<Border>,
    /// `None` when the box has no visible `outline`.
    pub outline: Option<Outline>,
    /// Whether the box can be the target of a pointer: `pointer-events` is anything but
    /// `none`. A box that is not skips the hit test, and boxes inside it that set
    /// `pointer-events: auto` are still hit.
    pub pointer_events: bool,
    /// Whether the page does something with a press on the box: it takes clicks, or listens
    /// for the pointer. The renderer gives such a box the presses over it whether or not it
    /// draws anything, so it keeps its place in the order like a box that does.
    pub takes_press: bool,
    /// `None` when every corner is square. Radii are already reduced the way CSS reduces
    /// radii that would overlap.
    pub radii: Option<Corners<Radius>>,
    /// The `K` of CSS `corner-shape: superellipse(K)` that the rounded corners are drawn
    /// with: 1 is `round`, a plain arc, and a larger one is squarer. Always finite and at
    /// least 1, because a shape that is drawn as `round` is written down as one, and a
    /// `square` corner has no radius.
    pub corner_shape: f32,
    pub shadows: Vec<BoxShadow>,
    /// The clip ancestors impose on this box (the intersection of every clipping
    /// ancestor's padding box), or `None` when nothing clips it.
    pub clip: Option<Rect>,
    /// Whether this box clips its own descendants to its padding box (`overflow` other than
    /// `visible`).
    pub clips_children: bool,
    /// The product of this box's `opacity` and every ancestor's.
    pub opacity: f32,
    /// The box's computed CSS `color`, or the rest value of a running `color` `@keyframes`
    /// animation.
    pub color: Rgba,
    /// The box's 2D `transform`, which also carries every box inside it. `None` for no
    /// transform, and for one that only moves the box: a translation is folded into
    /// [`NodeEntry::rect`] (unless an animation or transition of `transform` is declared,
    /// which keeps it here so a renderer can play it).
    pub transform: Option<Transform2D>,
    /// The box's 3D `transform`, which also carries every box inside it: a transform with
    /// a rotation about x or y, a move or scale in depth, a `perspective()` or a
    /// `matrix3d()` that is not flat. A box has this or [`NodeEntry::transform`], never
    /// both.
    pub transform_3d: Option<Transform3D>,
    /// The box's transform functions as CSS writes them, each in its 3D form, when the box
    /// has no 3D transform and its flat one left some out: a 3D function whose arguments
    /// leave it flat (`rotateX(0deg)`) has no 2D form. A transition from here to a 3D
    /// transform reads them to tell how far the box turns, since `rotateX(0deg)` and
    /// `rotateX(360deg)` are the same matrix. Kept only for a box that declares a motion of
    /// `transform`; `None` otherwise, and when nothing was left out.
    pub transform_functions_3d: Option<Vec<TransformFunction3D>>,
    /// The animations of `@keyframes` this box is running that a renderer plays by itself.
    /// While one is listed, the entry's own value for the property it animates is the value
    /// the animation starts from, and the renderer replaces it as the animation plays.
    pub animations: Vec<Animation>,
    /// Present when this box scrolls its content.
    pub scroll: Option<ScrollContainer>,
    /// Present when this box holds one row of a list whose rows the renderer asks for.
    pub lazy_item: Option<LazyItem>,
    /// The nearest scrolling ancestor, whose scroll position moves this box.
    pub scroll_parent: Option<NodeId>,
    /// The nearest ancestor box, listed under the id its own entry has. Paint order alone
    /// does not say which box sits inside which (a positioned box can be painted after
    /// boxes that are not its ancestors), and a renderer that nests boxes needs to know.
    pub parent: Option<NodeId>,
    pub texts: Vec<TextRun>,
    /// The list marker, when it is drawn as a shape (`disc`, `circle`, `square`). A marker
    /// of any other type is one of [`NodeEntry::texts`].
    pub marker: Option<MarkerShape>,
    pub input: Option<InputField>,
    /// Present for an `<img>` with a `src`.
    pub image: Option<ReplacedImage>,
}

/// The background of the canvas the document is drawn on.
///
/// CSS takes it from the root element, or from `<body>` when the root's background colour
/// is transparent and it has no image, and paints it over the whole canvas rather than over
/// the box it was declared on. The element it came from does not paint it again: its
/// entry's `background` and `backgrounds` are empty.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasBackground {
    /// The element the background was declared on, `<html>` or `<body>`, under the id its
    /// entry has. An animation of its background colour plays on the canvas.
    pub source: NodeId,
    /// What the canvas covers: the viewport, and the whole document where it reaches
    /// further. A renderer whose page is larger still paints the background over all of it.
    pub area: Rect,
    pub background: Option<Rgba>,
    /// The `background-image` layers, top first. Each is sized and placed against the
    /// root element's box, as CSS places them even when they came from `<body>`, and its
    /// painting area is the canvas.
    pub backgrounds: Vec<BackgroundLayer>,
}

/// A laid-out document, back to front.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayList {
    /// The canvas background, `None` when neither the root nor `<body>` has one and the
    /// canvas is transparent.
    pub canvas: Option<CanvasBackground>,
    pub entries: Vec<NodeEntry>,
    /// The transitions this layout started, for a renderer to play.
    pub transitions: Vec<TransitionStart>,
    /// The motions of `transform` this layout does not play. Always empty: a motion
    /// through a 3D transform is played as matrices.
    pub skipped_transforms: Vec<SkippedTransform>,
    /// The elements whose `transform-style: preserve-3d` is drawn flat.
    pub flattened_spaces: Vec<FlattenedSpace>,
}

impl NodeEntry {
    /// Whether the box is drawn through a transform, 2D or 3D.
    pub fn is_transformed(&self) -> bool {
        self.transform.is_some() || self.transform_3d.is_some()
    }

    /// The box inside the border, which is where a box that cuts its content cuts it.
    pub fn padding_box(&self) -> Rect {
        match &self.border {
            Some(border) => self.rect.inset(&border.widths),
            None => self.rect,
        }
    }

    /// The box's transform as a map of document coordinates, `None` when it has none.
    pub fn drawn_map(&self) -> Option<PlaneMap> {
        match (&self.transform, &self.transform_3d) {
            (Some(transform), _) => Some(transform.in_document(&self.rect).into()),
            (None, Some(transform)) => Some(transform.in_document(&self.rect)),
            (None, None) => None,
        }
    }

    /// Whether the box and everything in it is left undrawn because its back is turned to
    /// the viewer and `backface-visibility` is `hidden`.
    pub fn is_turned_away(&self) -> bool {
        self.transform_3d
            .as_ref()
            .is_some_and(Transform3D::is_hidden)
    }
}

/// What changed between two display lists.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayListDiff {
    /// Entries that are new or whose content changed, in the new paint order.
    pub changed: Vec<NodeEntry>,
    /// Nodes that no longer draw anything.
    pub removed: Vec<NodeId>,
    /// The full paint order, present only when it changed (a node was added or removed, or
    /// two nodes swapped).
    pub order: Option<Vec<NodeId>>,
    /// The transitions the new layout started. These are events, so they are listed
    /// whether or not an entry changed with them.
    pub transitions: Vec<TransitionStart>,
    /// Present only when the canvas background changed: the new one, which is `None` when
    /// the canvas is now transparent.
    pub canvas: Option<Option<CanvasBackground>>,
}

impl DisplayListDiff {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty()
            && self.removed.is_empty()
            && self.order.is_none()
            && self.transitions.is_empty()
            && self.canvas.is_none()
    }
}

impl DisplayList {
    pub fn get(&self, node: NodeId) -> Option<&NodeEntry> {
        self.entries.iter().find(|entry| entry.node == node)
    }

    /// The background colour drawn for a box: its entry's, or the canvas's when the box is
    /// the element the canvas background was taken from.
    pub fn background_of(&self, entry: &NodeEntry) -> Option<Rgba> {
        match &self.canvas {
            Some(canvas) if canvas.source == entry.node => canvas.background,
            _ => entry.background,
        }
    }

    /// The `opacity` of the box itself: [`NodeEntry::opacity`] with its ancestors' taken
    /// out.
    pub fn own_opacity(&self, entry: &NodeEntry) -> f32 {
        let above = entry
            .parent
            .and_then(|parent| self.get(parent))
            .map_or(1.0, |parent| parent.opacity);
        if above > 0.0 {
            entry.opacity / above
        } else {
            entry.opacity
        }
    }

    /// The paint order as node ids.
    pub fn order(&self) -> Vec<NodeId> {
        self.entries.iter().map(|entry| entry.node).collect()
    }

    /// Only what differs from `previous`: entries that are new or changed, nodes that
    /// disappeared, and the order when it moved.
    pub fn diff_from(&self, previous: &DisplayList) -> DisplayListDiff {
        let old: HashMap<NodeId, &NodeEntry> = previous
            .entries
            .iter()
            .map(|entry| (entry.node, entry))
            .collect();
        let present: HashSet<NodeId> = self.entries.iter().map(|entry| entry.node).collect();
        let changed = self
            .entries
            .iter()
            .filter(|entry| old.get(&entry.node).is_none_or(|before| *before != *entry))
            .cloned()
            .collect();
        let removed = previous
            .entries
            .iter()
            .map(|entry| entry.node)
            .filter(|node| !present.contains(node))
            .collect();
        let order = self.order();
        let order = (order != previous.order()).then_some(order);
        DisplayListDiff {
            changed,
            removed,
            order,
            transitions: self.transitions.clone(),
            canvas: (self.canvas != previous.canvas).then(|| self.canvas.clone()),
        }
    }

    /// The node drawn on top at a point in document coordinates, or `None` over empty
    /// canvas.
    ///
    /// Over text this is the element that owns the text (a `<span>` inside a paragraph),
    /// otherwise the topmost visible box. A transformed box is hit where it is drawn, not
    /// where layout put it, and so is everything inside it. Scroll positions are taken as
    /// zero; see [`DisplayList::hit_test_scrolled`].
    pub fn hit_test(&self, x: f32, y: f32) -> Option<NodeId> {
        self.hit_test_scrolled(x, y, |_| (0.0, 0.0))
    }

    /// Like [`DisplayList::hit_test`], for a renderer that has scrolled containers.
    /// `scroll_offset` gives each scroll container's current offset (how far its content has
    /// moved up and left), keyed by the container's node id.
    pub fn hit_test_scrolled(
        &self,
        x: f32,
        y: f32,
        scroll_offset: impl Fn(NodeId) -> (f32, f32),
    ) -> Option<NodeId> {
        let by_node: HashMap<NodeId, &NodeEntry> = self
            .entries
            .iter()
            .map(|entry| (entry.node, entry))
            .collect();
        let transformed = self.entries.iter().any(NodeEntry::is_transformed);
        // Total scroll applied to content inside `container`, through every scrolling
        // ancestor up the chain.
        let accumulated = |mut container: Option<NodeId>| {
            let (mut dx, mut dy) = (0.0f32, 0.0f32);
            while let Some(id) = container {
                let (sx, sy) = scroll_offset(id);
                dx += sx;
                dy += sy;
                container = by_node.get(&id).and_then(|entry| entry.scroll_parent);
            }
            (dx, dy)
        };
        for entry in self.entries.iter().rev() {
            if !entry.visible || !entry.pointer_events {
                continue;
            }
            // The point in the coordinates `entry` was laid out in.
            let laid_out = |entry: &NodeEntry| {
                if transformed {
                    unproject(&by_node, entry, (x, y), &scroll_offset)
                } else {
                    let (dx, dy) = accumulated(entry.scroll_parent);
                    Some((x + dx, y + dy))
                }
            };
            let Some((px, py)) = laid_out(entry) else {
                continue;
            };
            if !entry.rect.contains(px, py) {
                continue;
            }
            // Each box around this one that cuts its content cuts at its own padding box,
            // which moves with every scrolled container around it and not with its own
            // scroll. `clip` is all of them together where they were laid out, so it only
            // says whether there is any: a fixed box has none, whatever it is inside.
            let mut inside = true;
            let mut within = entry;
            while within.clip.is_some()
                && let Some(&around) = within.parent.and_then(|parent| by_node.get(&parent))
            {
                if around.clips_children
                    && !laid_out(around)
                        .is_some_and(|(px, py)| around.padding_box().contains(px, py))
                {
                    inside = false;
                    break;
                }
                within = around;
            }
            if !inside {
                continue;
            }
            if let Some(run) = entry.texts.iter().find(|run| run.rect.contains(px, py)) {
                return Some(run.hit_owner(px, py));
            }
            return Some(entry.node);
        }
        None
    }

    /// Where a point of the screen falls in the coordinates `node` was laid out in: the
    /// point with the `transform` of the box and of every box around it taken off. For a
    /// box nothing transforms this is the point itself. Scroll positions are taken as
    /// zero. `None` for a node not in the list, for a point inside a box that a transform
    /// has flattened (`scale(0)`), which has no layout position, for a point where a 3D
    /// transform puts the box behind the viewer, and inside a box that is not drawn
    /// because its hidden back face is turned to the viewer.
    pub fn local_point(&self, node: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        let by_node: HashMap<NodeId, &NodeEntry> = self
            .entries
            .iter()
            .map(|entry| (entry.node, entry))
            .collect();
        let entry: &NodeEntry = by_node.get(&node)?;
        unproject(&by_node, entry, (x, y), &|_: NodeId| (0.0, 0.0))
    }

    /// Where the point `(x, y)`, given in the coordinates `node` was laid out in, is
    /// drawn: the opposite of [`DisplayList::local_point`]. `None` for a node not in the
    /// list and for a point a 3D transform puts behind the viewer. Scroll positions are
    /// taken as zero; see [`DisplayList::project_scrolled`].
    pub fn project(&self, node: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        self.project_scrolled(node, x, y, |_| (0.0, 0.0))
    }

    /// Like [`DisplayList::project`], for a renderer that has scrolled containers: what is
    /// inside one is drawn that much further up and left. `scroll_offset` is the one
    /// [`DisplayList::hit_test_scrolled`] takes, so a point projected from a visible box is
    /// a point that finds it.
    pub fn project_scrolled(
        &self,
        node: NodeId,
        x: f32,
        y: f32,
        scroll_offset: impl Fn(NodeId) -> (f32, f32),
    ) -> Option<(f32, f32)> {
        let by_node: HashMap<NodeId, &NodeEntry> = self
            .entries
            .iter()
            .map(|entry| (entry.node, entry))
            .collect();
        let entry = *by_node.get(&node)?;
        if !self.entries.iter().any(NodeEntry::is_transformed) {
            let mut point = (x, y);
            let mut container = entry.scroll_parent;
            while let Some(id) = container {
                let (sx, sy) = scroll_offset(id);
                point = (point.0 - sx, point.1 - sy);
                container = by_node.get(&id).and_then(|entry| entry.scroll_parent);
            }
            return Some(point);
        }
        let mut current = Some(entry);
        let mut point = (x, y);
        let mut seen = HashSet::new();
        while let Some(entry) = current {
            if !seen.insert(entry.node) {
                break;
            }
            // The content of a box moves with its scroll position, the box itself does not.
            if entry.node != node && entry.scroll.is_some() {
                let (sx, sy) = scroll_offset(entry.node);
                point = (point.0 - sx, point.1 - sy);
            }
            if let Some(map) = entry.drawn_map() {
                point = map.apply(point.0, point.1)?;
            }
            current = entry
                .parent
                .and_then(|parent| by_node.get(&parent).copied());
        }
        Some(point)
    }
}

/// The boxes from the outermost down to `entry`, following `parent`.
fn ancestry<'a>(
    by_node: &HashMap<NodeId, &'a NodeEntry>,
    entry: &'a NodeEntry,
) -> Vec<&'a NodeEntry> {
    let mut chain = vec![entry];
    let mut seen = HashSet::from([entry.node]);
    let mut parent = entry.parent;
    while let Some(id) = parent {
        if !seen.insert(id) {
            break;
        }
        let Some(&above) = by_node.get(&id) else {
            break;
        };
        chain.push(above);
        parent = above.parent;
    }
    chain.reverse();
    chain
}

/// Takes the transforms and scroll offsets of the boxes around `entry`, and its own
/// transform, off a point of the screen. Returns the point in the coordinates `entry` was
/// laid out in. `None` when a transform on the way cannot be undone.
fn unproject<'a>(
    by_node: &HashMap<NodeId, &'a NodeEntry>,
    entry: &'a NodeEntry,
    point: (f32, f32),
    scroll_offset: &impl Fn(NodeId) -> (f32, f32),
) -> Option<(f32, f32)> {
    let chain = ancestry(by_node, entry);
    let mut current = point;
    for (index, above) in chain.iter().enumerate() {
        let is_entry = index + 1 == chain.len();
        if above.is_turned_away() {
            return None;
        }
        if let Some(map) = above.drawn_map() {
            current = map.inverse()?.apply(current.0, current.1)?;
        }
        if !is_entry && above.scroll.is_some() {
            let (sx, sy) = scroll_offset(above.node);
            current = (current.0 + sx, current.1 + sy);
        }
    }
    Some(current)
}

/// A text run measured during layout, before it is placed in the display list.
#[derive(Clone, Debug)]
pub(crate) struct MeasuredText {
    pub owner: NodeId,
    pub text: String,
    pub style: TextStyle,
    pub color: Rgba,
    pub decoration: TextDecoration,
    pub align: TextAlign,
    pub metrics: TextMetrics,
    pub wrap_width: Option<f32>,
    /// Bytes at the start of `text` that are an inside list marker.
    pub marker_prefix: usize,
    /// Runs of `text` that differ from the rest of it; empty for text in one style.
    pub spans: Vec<SpanRun>,
}

/// The marker of a list item that is drawn on its own, measured during layout.
#[derive(Clone, Debug)]
pub(crate) struct MeasuredMarker {
    /// The marker's text without the space that follows it, measured in the item's font.
    pub text: MeasuredText,
    /// The width of a space in that font: the room between an outside marker and the item.
    pub gap: f32,
    /// Whether the marker is inside the item's box rather than before it.
    pub inside: bool,
    /// The shape drawn in the place of the text, for `disc`, `circle` and `square`.
    pub symbol: Option<MarkerSymbol>,
    /// The ascent of the item's font, rounded to a whole pixel as Chromium rounds it. The
    /// size and place of a shape come from it.
    pub ascent: f32,
    /// The marker is the start of the item's own text (an inside marker of an item with
    /// text), so it draws no run of its own. Only a shape marker is kept in that case: the
    /// shape is drawn over the place its character keeps in the text.
    pub in_text: bool,
}

/// Everything the layout pass measured, for the display list to place.
#[derive(Debug, Default)]
pub(crate) struct MeasuredTexts {
    /// The text of each inline formatting context the measurer sized, keyed by its node.
    pub texts: HashMap<NodeId, MeasuredText>,
    /// The list markers drawn as runs of their own, keyed by the list item's node.
    pub markers: HashMap<NodeId, MeasuredMarker>,
    /// The alt text of each `<img>` drawn as a broken image, keyed by the `<img>`.
    pub alts: HashMap<NodeId, MeasuredAlt>,
}

/// The alt text of an `<img>` drawn as a broken image, measured during layout.
#[derive(Clone, Debug)]
pub(crate) struct MeasuredAlt {
    pub text: MeasuredText,
    /// Where the text starts, from the top left of the image's content box: after the icon
    /// when it fits beside it, below the icon when it does not.
    pub x: f32,
    pub y: f32,
}
