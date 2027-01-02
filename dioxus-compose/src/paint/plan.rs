//! The display list turned into a tree of drawing elements.
//!
//! A [`DisplayList`] is flat: absolute rectangles in paint order. Compose draws a tree, in
//! which a child is placed relative to its parent and painted after it, a clip or an alpha
//! applies to a whole subtree, and a scroll container moves what is inside it. [`plan_from`]
//! builds that tree: a [`PlanKind::AbsoluteBox`] for every box that holds something, each
//! child carrying an [`PlanModifier::Offset`] from its container's origin, scroll containers
//! as [`PlanKind::ScrollColumn`] and [`PlanKind::ScrollRow`] around their content, a list whose
//! rows the renderer asks for as a [`PlanKind::LazyColumn`] of [`PlanKind::LazyItem`]s, text runs
//! as [`PlanKind::Text`] children, form fields as [`PlanKind::TextField`],
//! [`PlanKind::Checkbox`], [`PlanKind::RadioButton`] and [`PlanKind::Dropdown`], and the image
//! of an `<img>` as [`PlanKind::Image`].
//!
//! A background colour is a [`PlanModifier::Background`]. A background image or gradient is
//! a [`PlanModifier::BackgroundBrush`] that names a [`Brush`] by its [`BrushId`]; the plan
//! lists every brush it uses once, in [`Plan::brushes`], so a renderer registers each brush
//! once and a node refers to it by id. The id is derived from the brush's content: the
//! same gradient keeps its id from one plan to the next, and a gradient whose stops change
//! gets a new one, which is one change to the background slot of the node that draws it.
//!
//! Images are drawn with the assets an [`ResourceResolver`] names for their URLs. A URL it has
//! no asset for, or any URL when there is no resolver, draws no picture and no brush. An
//! `<img>` with no picture and with alt text draws what Chromium draws for an image it could
//! not load: a [`PlanKind::BrokenImageIcon`] and its alt text as a [`PlanKind::Text`], in a
//! box keyed [`PlanKey::Image`] that clips them to the image.
//!
//! [`diff`] compares two plans node by node and says what a renderer has to change: a
//! modifier set or removed, a node inserted, removed or moved among its siblings.
//!
//! This is plain data. Nothing here is encoded for the boundary yet.
//!
//! ## How boxes are nested
//!
//! Every box would ideally sit inside its nearest ancestor box, so that the ancestor's
//! clip, alpha and scroll position apply to it. Paint order can forbid that: a positioned
//! box is painted after boxes that come later in the tree than its parent, and in a tree a
//! child is painted before its parent's later siblings. So each box, taken in paint order,
//! goes into the nearest ancestor where being painted early changes nothing on screen:
//! where no box already placed after that point in the tree overlaps it. A box that
//! overlaps nothing stays with its parent, whatever its `z-index`; a box that does overlap
//! moves out to an ancestor whose subtree ends where it should be painted. The outermost
//! container, the page, always qualifies.
//!
//! A box moved out of an ancestor that clips it is wrapped in a container that clips it to
//! the same rectangle. A box moved out of a scroll container no longer moves with that
//! container's scroll position; that only happens where the box overlaps something painted
//! between the two, which CSS allows and a tree cannot express.
//!
//! What is inside a row of a lazy list stays in that row, and a row stays in its list,
//! whatever they overlap: the renderer places the rows, so a box beside them would neither
//! move with its row nor go when the row goes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::html::NodeId;
use crate::layout::image::{
    AssetId, ResourceResolver, begin_plan, current_color_asset, inline_svg_asset, mark_drawn,
};
use crate::layout::measure::{SpanRun, TextStyle};
use crate::paint::display_list::{
    AnimatedProperty, Animation, BackgroundImage, BackgroundLayer, CanvasBackground, Corners,
    DisplayList, DisplayListDiff, GradientStop, ImageFallback, InputKind, MarkerSymbol, NodeEntry,
    Outline, PlaneMap, Radius, Rect, Rgba, RunMarker, Sides, TextAlign, TextDecoration, TextRun,
    TileRepeat, Transform2D, Transform3D,
};

/// How close two lengths must be to count as equal, in CSS pixels.
const EPSILON: f32 = 0.01;

/// A tree of drawing elements. Lengths are CSS pixels, which the renderer draws as dp.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The page: a [`PlanKind::AbsoluteBox`] keyed [`PlanKey::Page`] holding every
    /// top-level box. It draws the canvas background, which CSS paints over the whole
    /// canvas rather than over the box of the element that declared it, and it plays the
    /// animations of that element's background colour.
    pub root: PlanNode,
    /// Every brush a [`PlanModifier::BackgroundBrush`] in the tree names, once.
    pub brushes: BTreeMap<BrushId, Brush>,
    /// The transitions the display list says began, by the node they play on. These are
    /// events: they are in the plan built for the layout that started them and in none
    /// after, and [`diff`] reports each as a [`PlanChange::AnimationStarted`] when the
    /// plan it compares to lacks it.
    pub transitions: Vec<(PlanKey, Animation)>,
    /// The element the canvas background was taken from, whose background-colour
    /// animations and transitions play on the page.
    pub(crate) canvas: Option<NodeId>,
    /// Layout revision that built this plan, or `0` when built standalone via `plan_from`.
    pub(crate) revision: u64,
    /// True when [`HtmlDom::plan`] reused the plan from the previous layout because
    /// [`HtmlDom::layout`] skipped recomputing an unchanged document.
    pub(crate) unchanged: bool,
    /// The faces the document declares with `@font-face`, which the bridge builds font
    /// lists against.
    pub(crate) fonts: crate::layout::font_face::DeclaredFonts,
}

impl PartialEq for Plan {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root
            && self.brushes == other.brushes
            && self.transitions == other.transitions
            && self.canvas == other.canvas
    }
}

/// Names a [`Brush`] by its content: two equal brushes have the same id, in this plan and
/// in the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BrushId(pub u64);

/// A paint that is not one colour: a gradient, or an image asset. Gradient geometry is
/// measured from the top-left corner of the tile it fills, so the same gradient on tiles
/// of the same size is one brush.
#[derive(Clone, Debug, PartialEq)]
pub enum Brush {
    LinearGradient {
        start: (f32, f32),
        end: (f32, f32),
        stops: Vec<GradientStop>,
        repeating: bool,
    },
    RadialGradient {
        center: (f32, f32),
        radius_x: f32,
        radius_y: f32,
        stops: Vec<GradientStop>,
        repeating: bool,
    },
    /// An image the application registered.
    Image(AssetId),
}

impl Brush {
    /// The id this brush is named by.
    pub fn id(&self) -> BrushId {
        fn point(hasher: &mut DefaultHasher, (x, y): (f32, f32)) {
            x.to_bits().hash(hasher);
            y.to_bits().hash(hasher);
        }
        fn stops(hasher: &mut DefaultHasher, stops: &[GradientStop]) {
            stops.len().hash(hasher);
            for stop in stops {
                stop.offset.to_bits().hash(hasher);
                stop.color.hash(hasher);
            }
        }
        let mut hasher = DefaultHasher::new();
        match self {
            Brush::LinearGradient {
                start,
                end,
                stops: list,
                repeating,
            } => {
                0u8.hash(&mut hasher);
                point(&mut hasher, *start);
                point(&mut hasher, *end);
                stops(&mut hasher, list);
                repeating.hash(&mut hasher);
            }
            Brush::RadialGradient {
                center,
                radius_x,
                radius_y,
                stops: list,
                repeating,
            } => {
                1u8.hash(&mut hasher);
                point(&mut hasher, *center);
                point(&mut hasher, (*radius_x, *radius_y));
                stops(&mut hasher, list);
                repeating.hash(&mut hasher);
            }
            Brush::Image(asset) => {
                2u8.hash(&mut hasher);
                asset.hash(&mut hasher);
            }
        }
        BrushId(hasher.finish())
    }
}

/// Names a node of a plan across updates.
///
/// Every node comes from one display list entry, so every key but [`PlanKey::Page`] names
/// a DOM node; the variant says which of the elements made for that node it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PlanKey {
    /// The page every top-level box is placed in.
    #[default]
    Page,
    /// The box of a display list entry.
    Node(NodeId),
    /// The `index`th text run of a node's entry.
    Text { node: NodeId, index: usize },
    /// The field drawn for an `<input>`, `<textarea>` or `<select>`.
    Field(NodeId),
    /// The padding box of a box that clips its content and has a border: CSS clips to the
    /// inside of the border, Compose clips to a node's own bounds, so the content goes into
    /// a node of the padding box's size.
    ClipContent(NodeId),
    /// The vertical scroll viewport of a scroll container, or the lazy list it is.
    ScrollColumn(NodeId),
    /// The horizontal scroll viewport of a scroll container.
    ScrollRow(NodeId),
    /// The content a scroll container scrolls.
    ScrollContent(NodeId),
    /// A clip a box inherits from an ancestor it could not be nested inside.
    InheritedClip(NodeId),
    /// The image of an `<img>`: the picture, or the box its broken-image icon and alt text
    /// are clipped to when there is no picture to draw.
    Image(NodeId),
    /// The `outline` of a box: a border-only box around the border box, placed beside the
    /// box (or inside it, when the box is transformed) so that it can draw outside the
    /// box's bounds.
    Outline(NodeId),
    /// The broken-image icon of an `<img>` with no picture, drawn beside its alt text.
    BrokenImageIcon(NodeId),

    /// The list marker of a list item when it is a shape (`disc`, `circle`, `square`): a
    /// box rounded into a circle, or square, filled or outlined in the item's colour.
    Marker(NodeId),
}

impl PlanKey {
    /// The DOM node this key belongs to; `None` for the page.
    pub fn node(&self) -> Option<NodeId> {
        match *self {
            PlanKey::Page => None,
            PlanKey::Node(node)
            | PlanKey::Text { node, .. }
            | PlanKey::Field(node)
            | PlanKey::ClipContent(node)
            | PlanKey::ScrollColumn(node)
            | PlanKey::ScrollRow(node)
            | PlanKey::ScrollContent(node)
            | PlanKey::InheritedClip(node)
            | PlanKey::Image(node)
            | PlanKey::BrokenImageIcon(node)
            | PlanKey::Outline(node)
            | PlanKey::Marker(node) => Some(node),
        }
    }
}

/// One drawing element and what is inside it.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanNode {
    pub key: PlanKey,
    pub kind: PlanKind,
    /// In a fixed order: offset, size, transform, alpha, shape, shadows, background,
    /// background brushes, border, clip.
    pub modifiers: Vec<PlanModifier>,
    /// The `@keyframes` animations a renderer plays on the node for as long as they are
    /// listed. Each plays on the node's own value of the property it names, over the
    /// node's modifiers.
    pub animations: Vec<Animation>,
    /// The resolved CSS `color` of an element container, used when a `color` animation plays
    /// on the container so inheriting text children follow it.
    pub color: Option<Rgba>,
    /// Back to front.
    pub children: Vec<PlanNode>,
}

/// What a plan node is.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum PlanKind {
    /// Places each child at its own [`PlanModifier::Offset`]; children do not affect each
    /// other's place or size. Later children are drawn on top.
    #[default]
    AbsoluteBox,
    /// A box with nothing inside: background, border, shadow.
    Box,
    /// A run of text. Line breaks and glyph positions are the renderer's.
    Text(PlanText),
    /// An image.
    Image(PlanImage),
    /// The icon Chromium draws for an image it could not load, 16 by 16: a picture with a
    /// tear across it. The renderer draws it as a `Canvas`.
    BrokenImageIcon,
    /// Scrolls its one child vertically. The renderer owns the scroll position.
    ScrollColumn,
    /// Scrolls its one child horizontally. The renderer owns the scroll position.
    ScrollRow,
    /// Scrolls a list of `count` rows vertically and asks for the rows it needs. Its
    /// children are the [`PlanKind::LazyItem`]s of the rows last asked for, in order. The
    /// renderer owns the scroll position, and places each row under the one before it.
    LazyColumn { count: usize },
    /// One row of a [`PlanKind::LazyColumn`]: an [`PlanKind::AbsoluteBox`] that is known to
    /// the list by `key`, so the list keeps its place when rows are added above it.
    LazyItem { key: String },
    /// An uncontrolled text field: the renderer owns its text once the user edits it.
    TextField(PlanTextField),
    /// `<input type="checkbox">`.
    Checkbox { checked: bool },
    /// `<input type="radio">`.
    RadioButton { selected: bool },
    /// `<select>`: Compose-rust's `Dropdown`, one choice out of a list. The renderer owns
    /// the choice once the user makes one.
    Dropdown(PlanDropdown),
}

impl PlanKind {
    fn same_variant(&self, other: &PlanKind) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

/// The text of a [`PlanKind::Text`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlanText {
    /// The element the text belongs to: the innermost element that holds all of it, which
    /// may be an inline element (a link, an emphasis) inside the box the run is drawn in.
    /// A click on the run is a click on this element.
    pub owner: NodeId,
    pub text: String,
    pub style: TextStyle,
    pub color: Rgba,
    /// The lines drawn through or under the text.
    pub decoration: TextDecoration,
    /// How lines sit in the node's width. With [`TextAlign::Justify`] and `soft_wrap`, the
    /// node's width is the width the lines are stretched to, every line but the last.
    pub align: TextAlign,
    /// Whether lines wrap at the node's width. A run laid out as one unconstrained line
    /// does not.
    pub soft_wrap: bool,
    /// `Some(width)` when `text-overflow: ellipsis` cuts the text: lines that reach past
    /// `width` end in an ellipsis in the place of what is cut. The renderer draws it; the
    /// Host does not shape the ellipsis.
    pub ellipsis: Option<f32>,
    /// Whether the text is a list marker, or starts with one.
    pub marker: RunMarker,
    /// The runs of `text` that differ in weight, slant, lines, colour or font family, with
    /// their colours resolved. Empty for text in one style; the bridge then sends the text
    /// as one run, and otherwise as the text and its spans together.
    pub spans: Vec<SpanRun>,
}

/// The image of a [`PlanKind::Image`]. The node is the `<img>` element's content box.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanImage {
    /// The URL, as the display list records it.
    pub source: String,
    /// What the application's [`ResourceResolver`] named for the URL.
    pub asset: AssetId,
    /// Where the image is drawn, from the node's top-left corner, with `object-fit` and
    /// `object-position` applied. The image is stretched to exactly this rectangle. When it
    /// reaches outside the node, the node also has a [`PlanModifier::Clip`].
    pub draw: Rect,
}

/// The choices of a [`PlanKind::Dropdown`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlanDropdown {
    /// What each option shows, in order.
    pub options: Vec<String>,
    /// The option the Host chose; `None` when there are no options.
    pub selected: Option<usize>,
    pub style: TextStyle,
    pub color: Rgba,
}

/// The field of a [`PlanKind::TextField`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlanTextField {
    /// A text-like kind: never `Checkbox`, `Radio` or `Select`, which have kinds of their
    /// own.
    pub input: InputKind,
    /// The value the Host set.
    pub value: String,
    pub placeholder: Option<String>,
    pub style: TextStyle,
    pub color: Rgba,
    /// `<textarea>`.
    pub multiline: bool,
}

/// One side of a [`PlanModifier::BorderEach`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BorderSide {
    pub width: f32,
    pub color: Rgba,
}

/// Something applied to a plan node.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanModifier {
    /// Where the node goes, from its container's origin.
    Offset {
        x: f32,
        y: f32,
    },
    /// The node's size, whatever its container would allow.
    RequiredSize {
        width: f32,
        height: f32,
    },
    /// Draws the node, and everything inside it, through a 2D matrix about a point of the
    /// node. The node keeps the place and size layout gave it: this moves how it is drawn,
    /// and where a pointer lands on it, and nothing else.
    Transform(Transform2D),
    /// Draws the node, and everything inside it, through a 4x4 matrix about a point of the
    /// node, perspective included. Like [`PlanModifier::Transform`] it changes how the node
    /// is drawn and where a pointer lands on it, and it takes that modifier's slot: a node
    /// has one or the other.
    Transform3D(Transform3D),
    /// The width a text run is laid out in. Its height is the renderer's.
    Width(f32),
    /// Applies to the node and everything inside it as one group: the group is composed
    /// first and faded once.
    Alpha(f32),
    /// Rounds every corner by the same radius.
    Shape {
        radius: f32,
    },
    /// Rounds each corner by its own radius.
    CornerEach(Corners<f32>),
    /// Draws the node's rounded corners as a continuous curve instead of an arc, by this
    /// smoothing from 0 to 1. Follows the radii it smooths.
    CornerCurve(f32),
    /// One outer shadow, in the node's shape. A box with several shadows has several, in
    /// CSS order: the first is drawn on top.
    Shadow {
        x: f32,
        y: f32,
        blur: f32,
        spread: f32,
        color: Rgba,
    },
    Background(Rgba),
    /// One background image or gradient, drawn over the background colour. A box with
    /// several has several, back to front (the reverse of CSS's order).
    BackgroundBrush {
        brush: BrushId,
        /// Nothing of the brush is drawn outside this, from the node's top-left corner.
        area: Rect,
        /// Where one tile of the brush goes, from the node's top-left corner.
        tile: Rect,
        repeat_x: TileRepeat,
        repeat_y: TileRepeat,
    },
    /// The same width and colour on all four sides.
    Border {
        width: f32,
        color: Rgba,
    },
    /// A width and colour per side, when they are not all the same.
    BorderEach(Sides<BorderSide>),
    /// Clips the node's content to its bounds, in its shape when it has one.
    Clip,
}

/// Which modifier of a node a change is about. A node has at most one modifier per slot;
/// shadows are told apart by their place among the node's shadows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModifierSlot {
    Offset,
    RequiredSize,
    Transform,
    Width,
    Alpha,
    Shape,
    CornerEach,
    CornerCurve,
    Shadow(usize),
    Background,
    /// Told apart by their place among the node's brushes, back to front.
    BackgroundBrush(usize),
    Border,
    BorderEach,
    Clip,
}

/// What a renderer changes to turn one plan into the next.
///
/// [`diff`] lists removals first, then walks the new tree: for a container, the new order
/// of the children it kept, then its insertions by ascending index, so that applying them
/// in the order given yields the new children list.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanChange {
    /// The node and everything inside it are gone.
    Removed { key: PlanKey },
    /// The children `parent` kept, in their new order. Children inserted in this update are
    /// not listed.
    Reordered {
        parent: PlanKey,
        order: Vec<PlanKey>,
    },
    /// A new node, with everything inside it, at `index` in its parent's new children.
    Inserted {
        parent: PlanKey,
        index: usize,
        node: PlanNode,
    },
    /// The node's kind carries new data (a text run's text or style, a field's value).
    KindChanged { key: PlanKey, kind: PlanKind },
    /// The modifier in `slot` is new or has a new value.
    ModifierSet {
        key: PlanKey,
        slot: ModifierSlot,
        modifier: PlanModifier,
    },
    /// The node no longer has a modifier in `slot`.
    ModifierRemoved { key: PlanKey, slot: ModifierSlot },
    /// The `@keyframes` animations on the node are now these: a renderer starts the ones it
    /// is not playing and stops the ones that are no longer listed.
    AnimationsChanged {
        key: PlanKey,
        animations: Vec<Animation>,
    },
    /// A transition began on the node.
    AnimationStarted { key: PlanKey, animation: Animation },
}

/// Which colour of a node is being resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColourUse {
    Background,
    Border,
    Shadow,
    Text,
    Field,
}

/// Decides how each colour of the plan is expressed.
///
/// This is where a colour that came from a theme variable can be replaced by the colour
/// role it stands for, so it follows the theme without the page being laid out again. The
/// display list carries only the computed colour, so a resolver that maps variables needs
/// to be told which variable a node's colour came from; [`LiteralColours`], the default,
/// keeps every colour as it is.
pub trait ColourResolver {
    fn resolve(&mut self, node: NodeId, used_for: ColourUse, colour: Rgba) -> Rgba;

    /// Whether every colour resolves to itself, in this plan and every later one, as
    /// [`LiteralColours`] resolves them. Only then can [`IncrementalPlan`] keep the colours of
    /// the boxes it does not place again; with any other resolver it plans from scratch.
    fn is_literal(&self) -> bool {
        false
    }
}

/// Keeps every colour literal.
#[derive(Clone, Copy, Debug, Default)]
pub struct LiteralColours;

impl ColourResolver for LiteralColours {
    fn resolve(&mut self, _node: NodeId, _used_for: ColourUse, colour: Rgba) -> Rgba {
        colour
    }

    fn is_literal(&self) -> bool {
        true
    }
}

impl Plan {
    /// The brushes this plan uses that `previous` did not: the ones a renderer has not
    /// registered yet. The other way round, `previous.brushes_not_in(self)`, they are the
    /// ones it can release.
    pub fn brushes_not_in(&self, previous: &Plan) -> Vec<(BrushId, &Brush)> {
        self.brushes
            .iter()
            .filter(|(id, _)| !previous.brushes.contains_key(id))
            .map(|(id, brush)| (*id, brush))
            .collect()
    }

    /// The node under `key`, anywhere in the tree.
    pub fn find(&self, key: PlanKey) -> Option<&PlanNode> {
        find_in(&self.root, key)
    }

    /// The node `key` is a child of; `None` for the page or a key not in the plan.
    pub fn parent_of(&self, key: PlanKey) -> Option<&PlanNode> {
        parent_in(&self.root, key)
    }

    /// Every node, parents before children, back to front.
    pub fn nodes(&self) -> Vec<&PlanNode> {
        let mut out = Vec::new();
        collect_nodes(&self.root, &mut out);
        out
    }
}

impl PlanNode {
    /// The modifier in `slot`, if the node has one.
    pub fn modifier(&self, slot: ModifierSlot) -> Option<&PlanModifier> {
        slots(&self.modifiers)
            .into_iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, modifier)| modifier)
    }

    /// The node's [`PlanModifier::Offset`], `(0, 0)` when it has none.
    pub fn offset(&self) -> (f32, f32) {
        match self.modifier(ModifierSlot::Offset) {
            Some(PlanModifier::Offset { x, y }) => (*x, *y),
            _ => (0.0, 0.0),
        }
    }
}

fn find_in(node: &PlanNode, key: PlanKey) -> Option<&PlanNode> {
    if node.key == key {
        return Some(node);
    }
    node.children.iter().find_map(|child| find_in(child, key))
}

fn parent_in(node: &PlanNode, key: PlanKey) -> Option<&PlanNode> {
    if node.children.iter().any(|child| child.key == key) {
        return Some(node);
    }
    node.children.iter().find_map(|child| parent_in(child, key))
}

fn collect_nodes<'a>(node: &'a PlanNode, out: &mut Vec<&'a PlanNode>) {
    out.push(node);
    for child in &node.children {
        collect_nodes(child, out);
    }
}

/// Builds the plan for a display list, with colours kept literal and no images.
pub fn plan_from(list: &DisplayList) -> Plan {
    plan_from_with(list, &mut LiteralColours)
}

/// Builds the plan for a display list, expressing colours through `colours`. No image
/// draws: see [`plan_from_images`].
pub fn plan_from_with(list: &DisplayList, colours: &mut dyn ColourResolver) -> Plan {
    plan_from_images(list, colours, None)
}

/// Builds the plan for a display list, expressing colours through `colours` and drawing
/// each image with the asset `images` names for its URL. Without `images`, or for a URL it
/// names no asset for, an image draws nothing.
pub fn plan_from_images(
    list: &DisplayList,
    colours: &mut dyn ColourResolver,
    images: Option<&mut dyn ResourceResolver>,
) -> Plan {
    // Reborrowed so all three share the builder's one lifetime: a `&mut dyn` is invariant,
    // so the resolvers' own lifetimes cannot simply be shortened in place.
    let images = images.map(|images| -> &mut dyn ResourceResolver { &mut *images });
    begin_plan();
    Builder::new(list, &mut *colours, images).build().0
}

/// Plans display list after display list, making each plan from the last one in time that
/// follows what changed between the two lists rather than the size of the page.
///
/// [`IncrementalPlan::update`] takes the next list and what changed in it
/// ([`DisplayList::diff_from`] the list planned last) and places again only the entries
/// whose plan nodes can have changed: the changed entries; the entries a changed transform
/// moves; the entries placed into a node whose origin, clip or opacity changed. It checks
/// that every entry whose container could have changed (one whose subtree bounds changed,
/// or a later one whose subtree overlaps something drawn somewhere new) still goes where it
/// went. Then [`IncrementalPlan::changes`] lists what changed node by node, as [`diff`] of
/// the two plans would, without comparing the rest.
///
/// When that cannot be shown, the list is planned from scratch, as [`plan_from_images`]
/// plans it, and [`PlanStats::rebuilt`] says why: there is no plan yet; entries were added,
/// removed, reordered or moved to another parent; the canvas background changed; a box
/// gained or lost a transform; a box goes into another container or is drawn with other
/// nodes than before; the colour resolver is not [`LiteralColours`]; or the change reaches
/// more than about a quarter of the entries, where planning from scratch costs no more.
///
/// The plan is the one a from-scratch build makes, node for node, and the changes are the
/// ones [`diff`] reports, in the same order. One difference: an image resolver is asked
/// only about the entries placed again, so a resolver whose answer for a URL changes
/// without the display list changing is seen only once the plan is rebuilt
/// ([`IncrementalPlan::rebuild`]).
#[derive(Default)]
pub struct IncrementalPlan {
    kept: Option<Kept>,
    plan: Option<Plan>,
    pending: Pending,
    stats: PlanStats,
}

/// What [`IncrementalPlan::changes`] has to report.
#[derive(Default)]
enum Pending {
    /// Nothing: no plan, the first one, or the changes were already taken.
    #[default]
    Nothing,
    /// The plan was built from scratch; this was the one before it.
    Rebuilt(Box<Plan>),
    /// The plan was updated in place: these nodes were made again, and these were the
    /// transitions of the plan before.
    Patched {
        touched: Vec<Touched>,
        transitions: Vec<(PlanKey, Animation)>,
    },
}

/// A plan node made again in place, with what it was before.
struct Touched {
    preorder: usize,
    path: Vec<usize>,
    kind: PlanKind,
    modifiers: Vec<PlanModifier>,
    animations: Vec<Animation>,
}

impl IncrementalPlan {
    pub fn new() -> Self {
        Self::default()
    }

    /// The plan of the list given last, `None` before the first.
    pub fn plan(&self) -> Option<&Plan> {
        self.plan.as_ref()
    }

    /// The plan of the list given last, to change what the planner does not keep track of
    /// (its revision and fonts).
    pub(crate) fn plan_mut(&mut self) -> Option<&mut Plan> {
        self.plan.as_mut()
    }

    /// What making the last plan took.
    pub fn stats(&self) -> PlanStats {
        self.stats
    }

    /// Plans `list` from scratch.
    pub fn rebuild(
        &mut self,
        list: &DisplayList,
        colours: &mut dyn ColourResolver,
        images: Option<&mut dyn ResourceResolver>,
    ) {
        self.rebuild_because(list, colours, images, "a rebuild was asked for");
    }

    /// Plans `list`, which differs from the list planned last by `list_diff`
    /// ([`DisplayList::diff_from`] that list), from the last plan where it can.
    pub fn update(
        &mut self,
        list: &DisplayList,
        list_diff: &DisplayListDiff,
        colours: &mut dyn ColourResolver,
        mut images: Option<&mut dyn ResourceResolver>,
    ) {
        let reborrowed = images.as_deref_mut();
        if let Err(reason) = self.try_update(list, list_diff, &mut *colours, reborrowed) {
            self.rebuild_because(list, colours, images, reason);
        }
    }

    /// What changed from the plan before the last [`update`](Self::update) or
    /// [`rebuild`](Self::rebuild) to the plan now: [`diff`] of the two. `None` when there
    /// was no plan before, or when the changes were already taken.
    pub fn changes(&mut self) -> Option<Vec<PlanChange>> {
        let plan = self.plan.as_ref()?;
        match std::mem::take(&mut self.pending) {
            Pending::Nothing => None,
            Pending::Rebuilt(previous) => Some(diff(&previous, plan)),
            Pending::Patched {
                touched,
                transitions,
            } => {
                let mut changes = Vec::new();
                for node in &touched {
                    node_changes(
                        &node.kind,
                        &node.animations,
                        &node.modifiers,
                        node_at(&plan.root, &node.path),
                        &mut changes,
                    );
                }
                for (key, animation) in &plan.transitions {
                    let already = transitions
                        .iter()
                        .any(|(other_key, other)| other_key == key && other == animation);
                    if !already && self.has_key(*key) {
                        changes.push(PlanChange::AnimationStarted {
                            key: *key,
                            animation: animation.clone(),
                        });
                    }
                }
                Some(changes)
            }
        }
    }

    /// Whether the plan has a node keyed `key`.
    fn has_key(&self, key: PlanKey) -> bool {
        match (key, self.kept.as_ref()) {
            (PlanKey::Page, _) => true,
            (PlanKey::Node(node), Some(kept)) => kept.by_node.contains_key(&node),
            _ => self
                .plan
                .as_ref()
                .is_some_and(|plan| plan.find(key).is_some()),
        }
    }

    fn rebuild_because(
        &mut self,
        list: &DisplayList,
        colours: &mut dyn ColourResolver,
        images: Option<&mut dyn ResourceResolver>,
        reason: &'static str,
    ) {
        let images = images.map(|images| -> &mut dyn ResourceResolver { &mut *images });
        begin_plan();
        let (plan, kept) = Builder::new(list, &mut *colours, images).build();
        self.stats = PlanStats {
            rebuilt: Some(reason),
            entries_placed: list.entries.len(),
            slots_placed: kept.slots.len(),
            ..PlanStats::default()
        };
        self.kept = Some(kept);
        self.pending = match self.plan.replace(plan) {
            Some(previous) => Pending::Rebuilt(Box::new(previous)),
            None => Pending::Nothing,
        };
    }

    fn try_update(
        &mut self,
        list: &DisplayList,
        list_diff: &DisplayListDiff,
        colours: &mut dyn ColourResolver,
        images: Option<&mut (dyn ResourceResolver + '_)>,
    ) -> Result<(), &'static str> {
        if self.plan.is_none() {
            return Err("there was no plan to update");
        }
        if !colours.is_literal() {
            return Err("the colour resolver may answer differently from one plan to the next");
        }
        let Some(kept) = self.kept.take() else {
            return Err("there was no plan to update");
        };
        if !kept.simple {
            return Err("a node has two entries or is its own ancestor");
        }
        if list.entries.len() != kept.ranges.len()
            || list_diff.order.is_some()
            || !list_diff.removed.is_empty()
        {
            return Err("entries were added, removed or reordered");
        }
        if list_diff.canvas.is_some() {
            return Err("the canvas background changed");
        }
        let mut changed = Vec::with_capacity(list_diff.changed.len());
        for entry in &list_diff.changed {
            let Some(&index) = kept.by_node.get(&entry.node) else {
                return Err("entries were added");
            };
            let now = &list.entries[index];
            if now.node != entry.node {
                return Err("entries were reordered");
            }
            if now.parent.and_then(|id| kept.by_node.get(&id).copied()) != kept.parents[index] {
                return Err("an entry moved to another parent");
            }
            if now.is_transformed() != kept.maps[index].is_some() {
                return Err("a box gained or lost a transform");
            }
            changed.push(index);
        }
        changed.sort_unstable();
        changed.dedup();
        let budget = list.entries.len() / 4 + 16;
        if changed.len() > budget {
            return Err("most of the page changed");
        }

        let mut stats = PlanStats::default();
        // A new round of the tinted images drawn. The entries not placed again draw theirs
        // without asking for them, so they are marked drawn here, or a new colour could let
        // one of them go; an entry placed again marks the ones it stops drawing as not drawn.
        begin_plan();
        for &id in kept.asset_uses.keys() {
            mark_drawn(id, true);
        }
        let images = images.map(|images| -> &mut dyn ResourceResolver { &mut *images });
        let mut builder = Builder::resume(kept, list, &mut *colours, images);
        let placed = builder.update(&changed, budget, &mut stats)?;
        let transitions = builder.transitions_of();
        let kept = builder.k;

        let canvas_placed = list.canvas.as_ref().is_some_and(|canvas| {
            placed
                .iter()
                .any(|&index| list.entries[index].node == canvas.source)
        });
        let mut slots: Vec<usize> = placed
            .iter()
            .flat_map(|&index| {
                let (start, end) = kept.ranges[index];
                start..end
            })
            .collect();
        if canvas_placed {
            slots.push(0);
        }
        let plan = self.plan.as_mut().expect("checked above");
        let mut found = Vec::with_capacity(slots.len());
        for slot in slots {
            let path = kept.path_of(slot);
            let kind = kept.finished_kind(slot);
            if !node_at(&plan.root, &path).kind.same_variant(&kind) {
                return Err("a box became another kind of element");
            }
            found.push((slot, path, kind));
        }
        let mut touched = Vec::with_capacity(found.len());
        for (slot, path, kind) in found {
            let source = &kept.slots[slot];
            let node = node_at_mut(&mut plan.root, &path);
            let animations = kept.animated.get(&source.key).cloned().unwrap_or_default();
            touched.push(Touched {
                preorder: kept.preorder[slot],
                kind: std::mem::replace(&mut node.kind, kind),
                modifiers: std::mem::replace(&mut node.modifiers, source.modifiers.clone()),
                animations: std::mem::replace(&mut node.animations, animations),
                path,
            });
            node.color = source.color;
        }
        touched.sort_by_key(|node| node.preorder);
        let transitions = std::mem::replace(&mut plan.transitions, transitions);
        if plan.brushes != kept.brushes {
            plan.brushes.clone_from(&kept.brushes);
        }
        self.kept = Some(kept);
        self.stats = stats;
        self.pending = Pending::Patched {
            touched,
            transitions,
        };
        Ok(())
    }
}

/// The node at `path` below `root`.
fn node_at<'p>(root: &'p PlanNode, path: &[usize]) -> &'p PlanNode {
    path.iter().fold(root, |node, &index| &node.children[index])
}

fn node_at_mut<'p>(root: &'p mut PlanNode, path: &[usize]) -> &'p mut PlanNode {
    path.iter()
        .fold(root, |node, &index| &mut node.children[index])
}

/// A plan node while the tree is being built: children are indices into the arena.
#[derive(Default)]
struct Slot {
    key: PlanKey,
    kind: PlanKind,
    modifiers: Vec<PlanModifier>,
    children: Vec<usize>,
    parent: Option<usize>,
    /// Index of this slot inside `parent.children`.
    index_in_parent: usize,
    /// What a child placed in this node is measured from, in document coordinates.
    origin: (f32, f32),
    /// The clip this node imposes on what is placed in it, in document coordinates.
    clip: Option<Rect>,
    /// The accumulated opacity of what is placed in it.
    opacity: f32,
    /// The resolved CSS `color` of an element box, for `color` animations on containers.
    color: Option<Rgba>,
    /// What the node itself draws, for the overlap test; `None` for containers that draw
    /// nothing.
    drawn: Option<Rect>,
    /// Holds `drawn` of this slot and of every slot inside its subtree. A plan updated in
    /// place only ever grows it, so it can be larger than their union: it only serves to
    /// skip a subtree that cannot overlap.
    subtree_drawn: Option<Extent>,
    /// The display list entry whose placement made this slot, [`NO_OWNER`] for the page.
    owner: usize,
}

/// The owner of the page's slot, which no entry made.
const NO_OWNER: usize = usize::MAX;

/// A rectangle by its four edges. The union of several is the same whatever order they are
/// taken in, which a rectangle kept as origin and size is not, once its width has been
/// rounded; a plan updated in place takes unions in another order than a plan built from
/// scratch and has to reach the same answer.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Extent {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Extent {
    fn of(rect: &Rect) -> Self {
        Extent {
            left: rect.x,
            top: rect.y,
            right: rect.right(),
            bottom: rect.bottom(),
        }
    }

    fn union(a: Option<Extent>, b: Option<Extent>) -> Option<Extent> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Extent {
                left: a.left.min(b.left),
                top: a.top.min(b.top),
                right: a.right.max(b.right),
                bottom: a.bottom.max(b.bottom),
            }),
            (a, None) => a,
            (None, b) => b,
        }
    }
}

/// Whether `rect` and `extent` share more than [`EPSILON`] of width and of height, measured
/// as [`Rect::intersect`] measures two rectangles. Touching edges do not count.
fn overlaps_extent(rect: &Rect, extent: &Extent) -> bool {
    let width = (rect.right().min(extent.right) - rect.x.max(extent.left)).max(0.0);
    let height = (rect.bottom().min(extent.bottom) - rect.y.max(extent.top)).max(0.0);
    width > EPSILON && height > EPSILON
}

/// [`overlaps_extent`] for two extents. Never false where a rectangle inside `a` overlaps
/// `b`, so it can rule out everything inside `a` at once.
fn extents_overlap(a: &Extent, b: &Extent) -> bool {
    let width = (a.right.min(b.right) - a.left.max(b.left)).max(0.0);
    let height = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0.0);
    width > EPSILON && height > EPSILON
}

/// Whether a parent's extent `parent`, which held a part `old` that is now `new`, is the
/// union of its old value and `new`: true unless the part shrank on a side where it was
/// the parent's edge, in which case the parent has to be measured from all its parts again.
fn keeps_edges(old: Option<Extent>, new: Option<Extent>, parent: Option<Extent>) -> bool {
    let Some(old) = old else {
        return true;
    };
    let Some(parent) = parent else {
        return false;
    };
    match new {
        None => {
            old.left != parent.left
                && old.top != parent.top
                && old.right != parent.right
                && old.bottom != parent.bottom
        }
        Some(new) => {
            (new.left <= old.left || old.left != parent.left)
                && (new.top <= old.top || old.top != parent.top)
                && (new.right >= old.right || old.right != parent.right)
                && (new.bottom >= old.bottom || old.bottom != parent.bottom)
        }
    }
}

/// What a build keeps so that the next plan can be made by placing again only what
/// changed: the arena, where each entry went and what that depended on.
struct Kept {
    brushes: BTreeMap<BrushId, Brush>,
    /// How many boxes (and the page) name each brush.
    brush_uses: HashMap<BrushId, usize>,
    /// Per entry: the brushes its boxes name.
    entry_brushes: Vec<Vec<BrushId>>,
    /// Per entry: the image assets it draws.
    entry_assets: Vec<Vec<AssetId>>,
    /// How many entries draw each image asset.
    asset_uses: HashMap<AssetId, usize>,
    by_node: HashMap<NodeId, usize>,
    /// Per entry: the entry of its parent, when the parent has one.
    parents: Vec<Option<usize>>,
    /// Per entry: the entries it is the parent of, in paint order.
    children: Vec<Vec<usize>>,
    /// The entries whose parent has no entry.
    roots: Vec<usize>,
    /// Whether every node has one entry and no node is its own ancestor. A list where that
    /// does not hold is always planned from scratch.
    simple: bool,
    /// Per entry: what it and every box inside it draw.
    subtree: Vec<Option<Extent>>,
    /// What each entry draws, in document coordinates, with every transform around it
    /// applied.
    drawn: Vec<Option<Rect>>,
    /// Per entry: its own transform as a map of document coordinates.
    maps: Vec<Option<PlaneMap>>,
    /// Per entry: its transform and every one around it, see [`world_matrices`].
    worlds: Vec<Option<PlaneMap>>,
    /// Whether any entry is transformed. Without one, no entry has a world matrix.
    any_transformed: bool,
    slots: Vec<Slot>,
    /// Per entry: the slot it was placed in, before any clip it inherits.
    containers: Vec<usize>,
    /// Per entry: the slots its placement made, which follow each other in the arena.
    ranges: Vec<(usize, usize)>,
    /// Per placed entry: the slot its descendants go into.
    content: HashMap<NodeId, usize>,
    /// The animations of the nodes that have any, by plan key.
    animated: HashMap<PlanKey, Vec<Animation>>,
    /// The boxes that are the place of a Compose widget. They stay containers while empty,
    /// because the renderer hangs the widget tree under them.
    widget_places: HashSet<PlanKey>,
    /// Per slot: its place in the plan read depth first, the order [`diff`] reports in.
    preorder: Vec<usize>,
}

impl Kept {
    /// The kind a slot's plan node has: a box with nothing inside it has no children to
    /// place.
    fn finished_kind(&self, slot: usize) -> PlanKind {
        let source = &self.slots[slot];
        match (&source.key, &source.kind) {
            (key @ PlanKey::Node(_), PlanKind::AbsoluteBox)
                if source.children.is_empty() && !self.widget_places.contains(key) =>
            {
                PlanKind::Box
            }
            (_, kind) => kind.clone(),
        }
    }

    /// The child indices that lead from the page to the plan node of `slot`.
    fn path_of(&self, slot: usize) -> Vec<usize> {
        let mut path = Vec::new();
        let mut at = slot;
        while let Some(parent) = self.slots[at].parent {
            path.push(self.slots[at].index_in_parent);
            at = parent;
        }
        path.reverse();
        path
    }

    /// The extent of an entry's subtree, from its own drawing and its children's extents.
    fn whole_subtree(&self, index: usize) -> Option<Extent> {
        self.children[index].iter().fold(
            self.drawn[index].as_ref().map(Extent::of),
            |extent, &child| Extent::union(extent, self.subtree[child]),
        )
    }
}

/// Each slot's place in the tree read depth first.
fn preorder(slots: &[Slot]) -> Vec<usize> {
    let mut order = vec![0; slots.len()];
    let mut next = 0;
    let mut stack = vec![0];
    while let Some(slot) = stack.pop() {
        order[slot] = next;
        next += 1;
        stack.extend(slots[slot].children.iter().rev());
    }
    order
}

/// The map that carries a point of `index`'s untransformed layout to where it is drawn, as
/// [`world_matrices`] makes it, from each entry's own map and its parent.
fn world_of(
    maps: &[Option<PlaneMap>],
    parents: &[Option<usize>],
    index: usize,
) -> Option<PlaneMap> {
    let mut chain = vec![index];
    let mut at = parents[index];
    while let Some(parent) = at {
        chain.push(parent);
        at = parents[parent];
    }
    let mut world = PlaneMap::IDENTITY;
    let mut any = false;
    for &above in chain.iter().rev() {
        if let Some(map) = maps[above] {
            world = world.times(&map);
            any = true;
        }
    }
    any.then_some(world)
}

/// What an entry draws, in document coordinates, through `world`.
fn drawn_in(entry: &NodeEntry, world: Option<&PlaneMap>) -> Option<Rect> {
    let bounds = drawn_bounds(entry)?;
    Some(match world {
        Some(world) => world.bounds(&bounds),
        None => bounds,
    })
}

struct Builder<'a> {
    entries: &'a [NodeEntry],
    canvas: Option<&'a CanvasBackground>,
    colours: &'a mut dyn ColourResolver,
    images: Option<&'a mut dyn ResourceResolver>,
    transitions: &'a [crate::paint::display_list::TransitionStart],
    k: Kept,
    /// The entry being placed, which owns the slots made meanwhile.
    placing: usize,
    /// The brushes named while placing it.
    named: Vec<BrushId>,
    /// The image assets drawn while placing it.
    assets: Vec<AssetId>,
    /// Set while an entry is placed again over the slots it made before.
    replay: Option<Replay>,
}

/// An entry placed again over the slots it made before.
struct Replay {
    /// The next of its slots.
    cursor: usize,
    /// One past its last slot.
    end: usize,
    /// Set when it made a slot the old ones do not match: another key, another parent or
    /// another kind of element.
    mismatch: bool,
    /// Its slots whose origin, clip or opacity changed, which whatever is placed in them
    /// reads.
    moved: Vec<usize>,
    /// What its slots drew before and draw now, wherever that changed.
    redrawn: Vec<Rect>,
}

/// What [`IncrementalPlan`] did to make its last plan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlanStats {
    /// Why the plan was built from scratch, `None` when it was updated in place.
    pub rebuilt: Option<&'static str>,
    /// Entries whose container was worked out again, to see that it had not changed.
    pub entries_checked: usize,
    /// Entries placed again: every entry, when the plan was built from scratch.
    pub entries_placed: usize,
    /// Plan nodes made again.
    pub slots_placed: usize,
    /// Entries looked at to find the boxes whose container a box drawn somewhere new can
    /// change.
    pub entries_visited: usize,
}

impl<'a> Builder<'a> {
    fn new(
        list: &'a DisplayList,
        colours: &'a mut dyn ColourResolver,
        images: Option<&'a mut dyn ResourceResolver>,
    ) -> Self {
        let entries = &list.entries[..];
        let by_node: HashMap<NodeId, usize> = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.node, index))
            .collect();
        let mut simple = by_node.len() == entries.len();
        let parents: Vec<Option<usize>> = entries
            .iter()
            .map(|entry| entry.parent.and_then(|id| by_node.get(&id).copied()))
            .collect();
        let maps: Vec<Option<PlaneMap>> = entries.iter().map(NodeEntry::drawn_map).collect();
        let any_transformed = entries.iter().any(NodeEntry::is_transformed);
        let worlds = world_matrices(entries, &by_node);
        let drawn: Vec<Option<Rect>> = entries
            .iter()
            .zip(&worlds)
            .map(|(entry, world)| drawn_in(entry, world.as_ref()))
            .collect();
        let mut subtree: Vec<Option<Extent>> = drawn
            .iter()
            .map(|rect| rect.as_ref().map(Extent::of))
            .collect();
        for (index, entry) in entries.iter().enumerate() {
            let own = subtree[index];
            let mut seen = HashSet::from([entry.node]);
            let mut parent = entry.parent;
            while let Some(id) = parent {
                if !seen.insert(id) {
                    simple = false;
                    break;
                }
                let Some(&at) = by_node.get(&id) else {
                    break;
                };
                if own.is_some() {
                    subtree[at] = Extent::union(subtree[at], own);
                }
                parent = entries[at].parent;
            }
        }
        let mut children = vec![Vec::new(); entries.len()];
        let mut roots = Vec::new();
        for (index, parent) in parents.iter().enumerate() {
            match parent {
                Some(parent) => children[*parent].push(index),
                None => roots.push(index),
            }
        }
        let page = Slot {
            key: PlanKey::Page,
            kind: PlanKind::AbsoluteBox,
            modifiers: Vec::new(),
            children: Vec::new(),
            parent: None,
            index_in_parent: 0,
            origin: (0.0, 0.0),
            clip: None,
            opacity: 1.0,
            color: None,
            drawn: None,
            subtree_drawn: None,
            owner: NO_OWNER,
        };
        Builder {
            entries,
            canvas: list.canvas.as_ref(),
            colours,
            images,
            transitions: &list.transitions,
            k: Kept {
                brushes: BTreeMap::new(),
                brush_uses: HashMap::new(),
                entry_brushes: Vec::with_capacity(entries.len()),
                entry_assets: Vec::with_capacity(entries.len()),
                asset_uses: HashMap::new(),
                by_node,
                parents,
                children,
                roots,
                simple,
                subtree,
                drawn,
                maps,
                worlds,
                any_transformed,
                slots: vec![page],
                containers: Vec::with_capacity(entries.len()),
                ranges: Vec::with_capacity(entries.len()),
                content: HashMap::new(),
                animated: HashMap::new(),
                widget_places: HashSet::new(),
                preorder: Vec::new(),
            },
            placing: NO_OWNER,
            named: Vec::new(),
            assets: Vec::new(),
            replay: None,
        }
    }

    /// A builder over `list` that starts from what the build of an earlier list kept.
    fn resume(
        k: Kept,
        list: &'a DisplayList,
        colours: &'a mut dyn ColourResolver,
        images: Option<&'a mut dyn ResourceResolver>,
    ) -> Self {
        Builder {
            entries: &list.entries[..],
            canvas: list.canvas.as_ref(),
            colours,
            images,
            transitions: &list.transitions,
            k,
            placing: NO_OWNER,
            named: Vec::new(),
            assets: Vec::new(),
            replay: None,
        }
    }

    fn build(mut self) -> (Plan, Kept) {
        if let Some(canvas) = self.canvas {
            let mut modifiers = Vec::new();
            self.paint_background(
                canvas.source,
                (0.0, 0.0),
                canvas.background,
                &canvas.backgrounds,
                &mut modifiers,
            );
            self.k.slots[0].modifiers = modifiers;
            for id in std::mem::take(&mut self.named) {
                *self.k.brush_uses.entry(id).or_default() += 1;
            }
        }
        for index in 0..self.entries.len() {
            self.place(index);
        }
        let root = self.finish(0);
        self.k.preorder = preorder(&self.k.slots);
        let plan = Plan {
            root,
            brushes: self.k.brushes.clone(),
            transitions: self.transitions_of(),
            canvas: self.canvas.map(|canvas| canvas.source),
            revision: 0,
            unchanged: false,
            fonts: Default::default(),
        };
        (plan, self.k)
    }

    /// The transitions the list says began, by the plan node each plays on.
    fn transitions_of(&self) -> Vec<(PlanKey, Animation)> {
        self.transitions
            .iter()
            .map(|start| {
                (
                    self.animated_on(start.node, &start.animation),
                    start.animation.clone(),
                )
            })
            .collect()
    }

    fn push(&mut self, parent: usize, slot: Slot) -> usize {
        if self.replay.is_some() {
            return self.push_again(parent, slot);
        }
        let index = self.k.slots.len();
        let index_in_parent = self.k.slots[parent].children.len();
        let own_drawn = slot.drawn.as_ref().map(Extent::of);
        self.k.slots.push(Slot {
            parent: Some(parent),
            index_in_parent,
            subtree_drawn: own_drawn,
            owner: self.placing,
            ..slot
        });
        self.k.slots[parent].children.push(index);
        self.grow(parent, own_drawn);
        index
    }

    /// Widens `subtree_drawn` of `from` and every slot around it to hold `drawn`.
    fn grow(&mut self, from: usize, drawn: Option<Extent>) {
        if drawn.is_none() {
            return;
        }
        let mut at = Some(from);
        while let Some(slot) = at {
            self.k.slots[slot].subtree_drawn =
                Extent::union(self.k.slots[slot].subtree_drawn, drawn);
            at = self.k.slots[slot].parent;
        }
    }

    /// [`Builder::push`] while an entry is placed again: `slot` is written over the next of
    /// the slots the entry made before, which must be the same node in the same parent.
    fn push_again(&mut self, parent: usize, slot: Slot) -> usize {
        let Some(replay) = self.replay.as_mut() else {
            unreachable!("only called while an entry is placed again");
        };
        let at = replay.cursor;
        replay.cursor += 1;
        let fits = !replay.mismatch && at < replay.end && {
            let old = &self.k.slots[at];
            old.key == slot.key && old.parent == Some(parent) && old.kind.same_variant(&slot.kind)
        };
        if !fits {
            // The plan is built from scratch instead; any slot will do for what follows.
            replay.mismatch = true;
            return parent;
        }
        let old = &mut self.k.slots[at];
        if old.origin != slot.origin || old.clip != slot.clip || old.opacity != slot.opacity {
            replay.moved.push(at);
        }
        if old.drawn != slot.drawn {
            replay.redrawn.extend(old.drawn);
            replay.redrawn.extend(slot.drawn);
        }
        let drawn = slot.drawn.as_ref().map(Extent::of);
        old.kind = slot.kind;
        old.modifiers = slot.modifiers;
        old.origin = slot.origin;
        old.clip = slot.clip;
        old.opacity = slot.opacity;
        old.color = slot.color;
        old.drawn = slot.drawn;
        self.grow(at, drawn);
        at
    }

    /// The container an entry goes into: the slot of the nearest ancestor where it can be
    /// drawn early without covering or being covered by anything drawn in between.
    ///
    /// `before` is for a plan that is checked rather than built, where every entry is
    /// already placed: the first slot `index` made, so that only the ancestors and the
    /// slots placed before it count, as they did when it was placed.
    fn container_for(&self, index: usize, before: Option<usize>) -> usize {
        let entry = &self.entries[index];
        let bounds = self.k.subtree[index];
        let limit = before.unwrap_or(usize::MAX);
        let mut seen = HashSet::from([entry.node]);
        let mut parent = entry.parent;
        while let Some(id) = parent {
            if !seen.insert(id) {
                break;
            }
            // Everything inside a transformed box is drawn through its transform, so it stays
            // inside the box whatever it overlaps. A lazy list and its rows hold theirs too.
            if let Some(&container) = self.k.content.get(&id)
                && before.is_none_or(|_| self.k.by_node.get(&id).is_some_and(|&at| at < index))
                && (self.holds_contents(id) || !self.drawn_after(container, bounds, limit))
            {
                return container;
            }
            parent = self
                .k
                .by_node
                .get(&id)
                .and_then(|&at| self.entries[at].parent);
        }
        0
    }

    /// Whether every box inside `node` has to stay inside it.
    fn holds_contents(&self, node: NodeId) -> bool {
        self.k.by_node.get(&node).is_some_and(|&at| {
            let entry = &self.entries[at];
            entry.is_transformed()
                || entry.lazy_item.is_some()
                || entry.scroll.is_some_and(|scroll| scroll.lazy.is_some())
        })
    }

    /// Whether anything placed after the end of `container`'s subtree, in tree order,
    /// overlaps `bounds`. Those are the boxes a child appended to `container` would be
    /// drawn underneath. Only slots before `limit` count: a node's children are in the
    /// order they were made, so the rest of them come after it.
    fn drawn_after(&self, container: usize, bounds: Option<Extent>, limit: usize) -> bool {
        let Some(bounds) = bounds else {
            return false;
        };
        let mut at = container;
        while let Some(parent) = self.k.slots[at].parent {
            let siblings = &self.k.slots[parent].children;
            let position = self.k.slots[at].index_in_parent;
            for &later in &siblings[position + 1..] {
                if later >= limit {
                    break;
                }
                if self.subtree_overlaps(later, &bounds, limit) {
                    return true;
                }
            }
            at = parent;
        }
        false
    }

    fn subtree_overlaps(&self, slot: usize, bounds: &Extent, limit: usize) -> bool {
        let source = &self.k.slots[slot];
        if !source
            .subtree_drawn
            .is_some_and(|sub| extents_overlap(&sub, bounds))
        {
            return false;
        }
        if source
            .drawn
            .is_some_and(|drawn| overlaps_extent(&drawn, bounds))
        {
            return true;
        }
        source
            .children
            .iter()
            .take_while(|&&child| child < limit)
            .any(|&child| self.subtree_overlaps(child, bounds, limit))
    }

    fn place(&mut self, index: usize) {
        let start = self.k.slots.len();
        let container = self.container_for(index, None);
        self.placing = index;
        self.place_in(index, container);
        self.k.containers.push(container);
        self.k.ranges.push((start, self.k.slots.len()));
        let named = std::mem::take(&mut self.named);
        for &id in &named {
            *self.k.brush_uses.entry(id).or_default() += 1;
        }
        self.k.entry_brushes.push(named);
        let assets = std::mem::take(&mut self.assets);
        for &id in &assets {
            *self.k.asset_uses.entry(id).or_default() += 1;
        }
        self.k.entry_assets.push(assets);
    }

    /// Brings the kept plan up to date with a list in which only the entries `changed` (in
    /// paint order) differ from the list it was built from, and nodes, parents and paint
    /// order are the same. Returns the entries placed again, in paint order, or why the
    /// plan has to be built from scratch instead.
    ///
    /// What an entry's slots are depends on the entry, on the container it goes into and on
    /// what that container's slot says (origin, clip, opacity), and on its drawn bounds.
    /// Which container it goes into depends on the bounds of its subtree, on its ancestors,
    /// and on the slots placed before it that are drawn after the candidates. So, besides
    /// the changed entries, this places again every entry whose drawn bounds a changed
    /// transform moved and every entry placed into a slot whose origin, clip or opacity
    /// changed; and it works out the container again for every entry whose subtree bounds
    /// changed and every later entry whose subtree overlaps what a slot drew before or
    /// draws now. Any container that comes out different, and any entry whose slots come
    /// out different in number, key, parent or kind, means the tree has another shape, and
    /// the plan is built from scratch.
    fn update(
        &mut self,
        changed: &[usize],
        budget: usize,
        stats: &mut PlanStats,
    ) -> Result<Vec<usize>, &'static str> {
        let entries = self.entries;
        let mut again: BTreeSet<usize> = changed.iter().copied().collect();
        if self.k.any_transformed {
            let mut stack = Vec::new();
            for &index in changed {
                let map = entries[index].drawn_map();
                if map != self.k.maps[index] {
                    self.k.maps[index] = map;
                    stack.push(index);
                }
            }
            let mut seen = HashSet::new();
            while let Some(index) = stack.pop() {
                if !seen.insert(index) {
                    continue;
                }
                if seen.len() > budget {
                    return Err(
                        "a transform moved more of the page than is worth updating in place",
                    );
                }
                self.k.worlds[index] = world_of(&self.k.maps, &self.k.parents, index);
                again.insert(index);
                stack.extend(self.k.children[index].iter().copied());
            }
        }
        let mut check: BTreeSet<usize> = changed.iter().copied().collect();
        for &index in &again {
            let drawn = drawn_in(&entries[index], self.k.worlds[index].as_ref());
            if drawn != self.k.drawn[index] {
                self.k.drawn[index] = drawn;
                self.refresh_subtree(index, &mut check);
            }
        }
        let mut queue: BTreeSet<usize> = check.union(&again).copied().collect();
        let mut placed = Vec::new();
        let mut work = 0;
        while let Some(index) = queue.pop_first() {
            work += 1;
            if work > budget {
                return Err("the change reaches more of the page than is worth updating in place");
            }
            if check.contains(&index) {
                stats.entries_checked += 1;
                let start = self.k.ranges[index].0;
                if self.container_for(index, Some(start)) != self.k.containers[index] {
                    return Err("a box goes into another container");
                }
            }
            if !again.contains(&index) {
                continue;
            }
            let replay = self.place_again(index)?;
            let (start, end) = self.k.ranges[index];
            stats.entries_placed += 1;
            stats.slots_placed += end - start;
            for &slot in &replay.moved {
                for &child in &self.k.slots[slot].children {
                    let owner = self.k.slots[child].owner;
                    if owner != index && owner != NO_OWNER && again.insert(owner) {
                        queue.insert(owner);
                    }
                }
            }
            for rect in &replay.redrawn {
                for hit in self.entries_over(rect, index, stats) {
                    if check.insert(hit) {
                        queue.insert(hit);
                    }
                }
            }
            placed.push(index);
        }
        Ok(placed)
    }

    /// Places entry `index` again into the container it went into before, over the slots
    /// it made then.
    fn place_again(&mut self, index: usize) -> Result<Replay, &'static str> {
        let entries = self.entries;
        let entry = &entries[index];
        let key = PlanKey::Node(entry.node);
        self.k.widget_places.remove(&key);
        self.k.animated.remove(&key);
        if self
            .canvas
            .is_some_and(|canvas| canvas.source == entry.node)
        {
            self.k.animated.remove(&PlanKey::Page);
        }
        let (start, end) = self.k.ranges[index];
        self.replay = Some(Replay {
            cursor: start,
            end,
            mismatch: false,
            moved: Vec::new(),
            redrawn: Vec::new(),
        });
        self.placing = index;
        // An asset no other entry draws is no longer drawn unless this entry draws it again,
        // which marks it drawn once more.
        for id in std::mem::take(&mut self.k.entry_assets[index]) {
            if let Some(uses) = self.k.asset_uses.get_mut(&id) {
                *uses -= 1;
                if *uses == 0 {
                    self.k.asset_uses.remove(&id);
                    mark_drawn(id, false);
                }
            }
        }
        let container = self.k.containers[index];
        self.place_in(index, container);
        let assets = std::mem::take(&mut self.assets);
        for &id in &assets {
            *self.k.asset_uses.entry(id).or_default() += 1;
        }
        self.k.entry_assets[index] = assets;
        let replay = self.replay.take().expect("set above");
        if replay.mismatch || replay.cursor != end {
            return Err("a box is drawn with other parts than before");
        }
        let named = std::mem::take(&mut self.named);
        for &id in &named {
            *self.k.brush_uses.entry(id).or_default() += 1;
        }
        for id in std::mem::replace(&mut self.k.entry_brushes[index], named) {
            if let Some(uses) = self.k.brush_uses.get_mut(&id) {
                *uses -= 1;
                if *uses == 0 {
                    self.k.brush_uses.remove(&id);
                    self.k.brushes.remove(&id);
                }
            }
        }
        Ok(replay)
    }

    /// Sets the subtree extent of `index` from its parts and carries the change up to its
    /// ancestors, adding each entry whose extent changed to `check`.
    fn refresh_subtree(&mut self, index: usize, check: &mut BTreeSet<usize>) {
        let mut at = index;
        let mut fresh = self.k.whole_subtree(index);
        loop {
            let old = self.k.subtree[at];
            if fresh == old {
                return;
            }
            self.k.subtree[at] = fresh;
            check.insert(at);
            let Some(parent) = self.k.parents[at] else {
                return;
            };
            let before = self.k.subtree[parent];
            fresh = if keeps_edges(old, fresh, before) {
                Extent::union(before, fresh)
            } else {
                self.k.whole_subtree(parent)
            };
            at = parent;
        }
    }

    /// The entries after `after` in paint order whose subtree overlaps `rect`. An entry's
    /// subtree holds its children's, so a subtree that misses `rect` is passed over whole.
    fn entries_over(&self, rect: &Rect, after: usize, stats: &mut PlanStats) -> Vec<usize> {
        let mut hits = Vec::new();
        let mut stack: Vec<usize> = self.k.roots.clone();
        while let Some(at) = stack.pop() {
            stats.entries_visited += 1;
            let Some(extent) = self.k.subtree[at] else {
                continue;
            };
            if !overlaps_extent(rect, &extent) {
                continue;
            }
            if at > after {
                hits.push(at);
            }
            stack.extend(self.k.children[at].iter().copied());
        }
        hits
    }

    fn place_in(&mut self, index: usize, container: usize) {
        let entries = self.entries;
        let entry = &entries[index];
        let mut container = container;

        // The box of a row in the lazy list it was placed in. The list is never anything but
        // the rows' direct parent, and it clips them itself.
        let lazy_item = entry
            .lazy_item
            .as_ref()
            .filter(|_| matches!(self.k.slots[container].kind, PlanKind::LazyColumn { .. }));

        // The clip this entry's ancestors impose, where its container does not already.
        let inherited = entry.clip.filter(|clip| {
            lazy_item.is_none()
                && !self.k.slots[container]
                    .clip
                    .is_some_and(|provided| same_rect(&provided, clip))
        });
        if let Some(clip) = inherited {
            let (ox, oy) = self.k.slots[container].origin;
            let opacity = self.k.slots[container].opacity;
            container = self.push(
                container,
                Slot {
                    key: PlanKey::InheritedClip(entry.node),
                    kind: PlanKind::AbsoluteBox,
                    modifiers: vec![
                        PlanModifier::Offset {
                            x: clip.x - ox,
                            y: clip.y - oy,
                        },
                        PlanModifier::RequiredSize {
                            width: clip.width,
                            height: clip.height,
                        },
                        PlanModifier::Clip,
                    ],
                    children: Vec::new(),
                    parent: None,
                    origin: (clip.x, clip.y),
                    clip: Some(clip),
                    opacity,
                    drawn: None,
                    ..Slot::default()
                },
            );
        }

        let (ox, oy) = self.k.slots[container].origin;
        let provided_opacity = self.k.slots[container].opacity;
        let provided_clip = self.k.slots[container].clip;
        let rect = entry.rect;

        let mut modifiers = vec![
            PlanModifier::Offset {
                x: rect.x - ox,
                // The list puts a row under the one before it.
                y: if lazy_item.is_some() {
                    0.0
                } else {
                    rect.y - oy
                },
            },
            PlanModifier::RequiredSize {
                width: rect.width,
                height: rect.height,
            },
        ];
        if let Some(transform) = &entry.transform {
            modifiers.push(PlanModifier::Transform(transform.clone()));
        } else if let Some(transform) = &entry.transform_3d {
            modifiers.push(PlanModifier::Transform3D(transform.clone()));
        }
        // The entry's opacity includes every ancestor's; the container already applies
        // the part that belongs to them.
        if provided_opacity > 0.0 {
            let own = entry.opacity / provided_opacity;
            if own < 1.0 - 1e-4 {
                modifiers.push(PlanModifier::Alpha(own.max(0.0)));
            }
        }
        if entry.visible {
            self.decorate(entry, &mut modifiers);
        }

        let border = entry.border.map(|border| border.widths);
        let has_border = border.is_some_and(|widths| {
            widths.top > 0.0 || widths.right > 0.0 || widths.bottom > 0.0 || widths.left > 0.0
        });
        let own_clip = entry.clips_children && entry.scroll.is_none() && !has_border;
        if own_clip {
            modifiers.push(PlanModifier::Clip);
        }

        let node_color = Some(
            self.colours
                .resolve(entry.node, ColourUse::Text, entry.color),
        );
        let node = self.push(
            container,
            Slot {
                key: PlanKey::Node(entry.node),
                kind: match lazy_item {
                    Some(item) => PlanKind::LazyItem {
                        key: item.key.clone(),
                    },
                    None => PlanKind::AbsoluteBox,
                },
                modifiers,
                children: Vec::new(),
                parent: None,
                origin: (rect.x, rect.y),
                clip: if own_clip {
                    Some(intersect(provided_clip, rect))
                } else {
                    provided_clip
                },
                opacity: entry.opacity,
                color: node_color,
                drawn: self.k.drawn[index],
                ..Slot::default()
            },
        );
        if entry.widget {
            self.k.widget_places.insert(PlanKey::Node(entry.node));
        }
        for animation in &entry.animations {
            let key = self.animated_on(entry.node, animation);
            self.k
                .animated
                .entry(key)
                .or_default()
                .push(animation.clone());
        }

        if let (Some(outline), Some(area)) = (entry.outline, outline_area(entry)) {
            // The outline is drawn over the box and everything inside it, outside the box's
            // bounds. Beside the box in its container, it is not clipped by the box, and
            // it is drawn after everything inside the box. A transformed box carries it
            // inside, so that it moves with the box.
            let (target, origin, alpha) = if entry.is_transformed() {
                (node, (rect.x, rect.y), 1.0)
            } else if provided_opacity > 0.0 {
                (container, (ox, oy), entry.opacity / provided_opacity)
            } else {
                (container, (ox, oy), 1.0)
            };
            let mut outline_modifiers = vec![
                PlanModifier::Offset {
                    x: area.x - origin.0,
                    y: area.y - origin.1,
                },
                PlanModifier::RequiredSize {
                    width: area.width,
                    height: area.height,
                },
            ];
            if alpha < 1.0 - 1e-4 {
                outline_modifiers.push(PlanModifier::Alpha(alpha.max(0.0)));
            }
            if let Some(radii) = entry.radii {
                push_shape(
                    &mut outline_modifiers,
                    outline_radii(&radii, &outline),
                    entry.corner_shape,
                );
            }
            outline_modifiers.push(PlanModifier::Border {
                width: outline.width,
                color: self
                    .colours
                    .resolve(entry.node, ColourUse::Border, outline.color),
            });
            self.push(
                target,
                Slot {
                    key: PlanKey::Outline(entry.node),
                    kind: PlanKind::Box,
                    modifiers: outline_modifiers,
                    children: Vec::new(),
                    parent: None,
                    origin: (area.x, area.y),
                    clip: provided_clip,
                    opacity: entry.opacity,
                    drawn: Some(area),
                    ..Slot::default()
                },
            );
        }

        let content = if let Some(scroll) = entry.scroll {
            let viewport = scroll.viewport;
            let content_width = scroll.content_width.max(viewport.width);
            let content_height = scroll.content_height.max(viewport.height);
            let clip = Some(intersect(provided_clip, viewport));
            // The outermost viewport is the padding box, and CSS clips a scroll container's
            // content to that box with its corners rounded: the border radii less the
            // adjoining border widths, as `overflow: hidden` does. A row inside a column is
            // as tall as the content and scrolls with it, so it is clipped by the column's
            // rounded corners and has none of its own.
            let rounded = entry
                .radii
                .map(|radii| inner_radii(&radii, &border.unwrap_or_default()));
            let viewport_slot =
                |key: PlanKey, width: f32, height: f32, offset: (f32, f32), outermost: bool| {
                    let mut modifiers = vec![
                        PlanModifier::Offset {
                            x: offset.0,
                            y: offset.1,
                        },
                        PlanModifier::RequiredSize { width, height },
                    ];
                    if let (true, Some(corners)) = (outermost, rounded) {
                        push_shape(&mut modifiers, corners, entry.corner_shape);
                    }
                    modifiers.push(PlanModifier::Clip);
                    Slot {
                        key,
                        kind: match (key, scroll.lazy) {
                            (PlanKey::ScrollRow(_), _) => PlanKind::ScrollRow,
                            (_, Some(count)) => PlanKind::LazyColumn { count },
                            (_, None) => PlanKind::ScrollColumn,
                        },
                        modifiers,
                        children: Vec::new(),
                        parent: None,
                        origin: (viewport.x, viewport.y),
                        clip,
                        opacity: entry.opacity,
                        drawn: None,
                        ..Slot::default()
                    }
                };
            let inset = (viewport.x - rect.x, viewport.y - rect.y);
            // The rows go straight into the list, which scrolls down only.
            let lazy = scroll.vertical && scroll.lazy.is_some();
            let mut outer = node;
            if scroll.vertical {
                outer = self.push(
                    outer,
                    viewport_slot(
                        PlanKey::ScrollColumn(entry.node),
                        viewport.width,
                        viewport.height,
                        inset,
                        true,
                    ),
                );
            }
            if scroll.horizontal && !lazy {
                // Inside a vertical scroll, the row is as tall as the content it scrolls
                // sideways, so that the column has that height to scroll through.
                let (height, offset) = if scroll.vertical {
                    (content_height, (0.0, 0.0))
                } else {
                    (viewport.height, inset)
                };
                outer = self.push(
                    outer,
                    viewport_slot(
                        PlanKey::ScrollRow(entry.node),
                        viewport.width,
                        height,
                        offset,
                        !scroll.vertical,
                    ),
                );
            }
            if lazy {
                outer
            } else {
                self.push(
                    outer,
                    Slot {
                        key: PlanKey::ScrollContent(entry.node),
                        kind: PlanKind::AbsoluteBox,
                        modifiers: vec![
                            PlanModifier::Offset { x: 0.0, y: 0.0 },
                            PlanModifier::RequiredSize {
                                width: content_width,
                                height: content_height,
                            },
                        ],
                        children: Vec::new(),
                        parent: None,
                        origin: (viewport.x, viewport.y),
                        clip,
                        opacity: entry.opacity,
                        drawn: None,
                        ..Slot::default()
                    },
                )
            }
        } else if entry.clips_children && has_border {
            let widths = border.unwrap_or_default();
            let padding = rect.inset(&widths);
            let mut modifiers = vec![
                PlanModifier::Offset {
                    x: widths.left,
                    y: widths.top,
                },
                PlanModifier::RequiredSize {
                    width: padding.width,
                    height: padding.height,
                },
            ];
            if let Some(radii) = entry.radii {
                push_shape(
                    &mut modifiers,
                    inner_radii(&radii, &widths),
                    entry.corner_shape,
                );
            }
            modifiers.push(PlanModifier::Clip);
            self.push(
                node,
                Slot {
                    key: PlanKey::ClipContent(entry.node),
                    kind: PlanKind::AbsoluteBox,
                    modifiers,
                    children: Vec::new(),
                    parent: None,
                    origin: (padding.x, padding.y),
                    clip: Some(intersect(provided_clip, padding)),
                    opacity: entry.opacity,
                    drawn: None,
                    ..Slot::default()
                },
            )
        } else {
            node
        };

        self.add_marker(entry, content);
        // A field draws its own text; text laid out inside it would be drawn twice.
        if entry.input.is_none() {
            self.add_texts(entry, content);
        }
        self.add_field(entry, content);
        self.add_image(entry, content);
        self.k.content.insert(entry.node, content);
    }

    /// The plan node an animation of `node` plays on: the node's own, except for the
    /// background colour of the element the canvas background came from, which the page
    /// draws.
    fn animated_on(&self, node: NodeId, animation: &Animation) -> PlanKey {
        match self.canvas {
            Some(canvas)
                if canvas.source == node
                    && animation.property == AnimatedProperty::BackgroundColor =>
            {
                PlanKey::Page
            }
            _ => PlanKey::Node(node),
        }
    }

    fn decorate(&mut self, entry: &NodeEntry, modifiers: &mut Vec<PlanModifier>) {
        let node = entry.node;
        if let Some(radii) = entry.radii {
            push_shape(
                modifiers,
                Corners {
                    top_left: one_radius(radii.top_left),
                    top_right: one_radius(radii.top_right),
                    bottom_right: one_radius(radii.bottom_right),
                    bottom_left: one_radius(radii.bottom_left),
                },
                entry.corner_shape,
            );
        }
        for shadow in entry.shadows.iter().filter(|shadow| !shadow.inset) {
            modifiers.push(PlanModifier::Shadow {
                x: shadow.offset_x,
                y: shadow.offset_y,
                blur: shadow.blur,
                spread: shadow.spread,
                color: self.colours.resolve(node, ColourUse::Shadow, shadow.color),
            });
        }
        self.paint_background(
            node,
            (entry.rect.x, entry.rect.y),
            entry.background,
            &entry.backgrounds,
            modifiers,
        );
        if let Some(border) = entry.border {
            let mut side = |width: f32, color: Rgba| BorderSide {
                width,
                color: self.colours.resolve(node, ColourUse::Border, color),
            };
            let sides = Sides {
                top: side(border.widths.top, border.colors.top),
                right: side(border.widths.right, border.colors.right),
                bottom: side(border.widths.bottom, border.colors.bottom),
                left: side(border.widths.left, border.colors.left),
            };
            let all = [sides.top, sides.right, sides.bottom, sides.left];
            if all.iter().all(|side| side.width <= 0.0) {
                // Nothing to draw.
            } else if all
                .iter()
                .all(|side| close(side.width, sides.top.width) && side.color == sides.top.color)
            {
                modifiers.push(PlanModifier::Border {
                    width: sides.top.width,
                    color: sides.top.color,
                });
            } else {
                modifiers.push(PlanModifier::BorderEach(sides));
            }
        }
    }

    /// The background colour and the background layers of a box, as modifiers: the colour,
    /// then each layer from the bottom up, measured from `origin`, the top-left corner of
    /// the node that draws them. `node` is the element whose colours they are.
    fn paint_background(
        &mut self,
        node: NodeId,
        origin: (f32, f32),
        background: Option<Rgba>,
        layers: &[BackgroundLayer],
        modifiers: &mut Vec<PlanModifier>,
    ) {
        if let Some(background) = background {
            modifiers.push(PlanModifier::Background(self.colours.resolve(
                node,
                ColourUse::Background,
                background,
            )));
        }
        let relative = |rect: Rect| {
            Rect::new(
                rect.x - origin.0,
                rect.y - origin.1,
                rect.width,
                rect.height,
            )
        };
        // CSS lists the top layer first; a renderer draws modifiers back to front.
        for layer in layers.iter().rev() {
            let brush = match &layer.image {
                BackgroundImage::Url(url) => {
                    match self.images.as_mut().and_then(|images| images.resolve(url)) {
                        Some(asset) => Brush::Image(asset),
                        None => continue,
                    }
                }
                BackgroundImage::Linear(gradient) => Brush::LinearGradient {
                    start: gradient.start,
                    end: gradient.end,
                    stops: self.stops(node, &gradient.stops),
                    repeating: gradient.repeating,
                },
                BackgroundImage::Radial(gradient) => Brush::RadialGradient {
                    center: gradient.center,
                    radius_x: gradient.radius_x,
                    radius_y: gradient.radius_y,
                    stops: self.stops(node, &gradient.stops),
                    repeating: gradient.repeating,
                },
            };
            let id = brush.id();
            self.k.brushes.entry(id).or_insert(brush);
            self.named.push(id);
            modifiers.push(PlanModifier::BackgroundBrush {
                brush: id,
                area: relative(layer.area),
                tile: relative(layer.tile),
                repeat_x: layer.repeat_x,
                repeat_y: layer.repeat_y,
            });
        }
    }

    /// Gradient stops with their colours expressed through the colour resolver.
    fn stops(&mut self, node: NodeId, stops: &[GradientStop]) -> Vec<GradientStop> {
        stops
            .iter()
            .map(|stop| GradientStop {
                offset: stop.offset,
                color: self
                    .colours
                    .resolve(node, ColourUse::Background, stop.color),
            })
            .collect()
    }

    /// The image of an `<img>`, when the resolver names an asset for it, and its broken-image
    /// icon and alt text when it names none and the image has alt text to show. An inline
    /// `<svg>` is drawn from its own markup, with no resolver.
    fn add_image(&mut self, entry: &NodeEntry, content: usize) {
        let Some(image) = entry.image.as_ref() else {
            return;
        };
        // An SVG the resolver hands over as source is drawn in the element's `color` wherever
        // it says `currentColor`; any other image is the asset the resolver names.
        let asset = match image.inline_svg.as_deref() {
            Some(markup) => Some(inline_svg_asset(markup, image.color)),
            None => self.images.as_mut().and_then(|images| {
                images
                    .svg(&image.source)
                    .and_then(|svg| current_color_asset(svg, image.color))
                    .or_else(|| images.resolve(&image.source))
            }),
        };
        if let Some(asset) = asset {
            self.assets.push(asset);
        }
        let Some(asset) = asset else {
            if let Some(fallback) = image.fallback.as_ref() {
                self.add_image_fallback(entry.node, image.content_rect, fallback, content);
            }
            return;
        };
        let (ox, oy) = self.k.slots[content].origin;
        let clip = self.k.slots[content].clip;
        let opacity = self.k.slots[content].opacity;
        let bounds = image.content_rect;
        let draw = Rect::new(
            image.image_rect.x - bounds.x,
            image.image_rect.y - bounds.y,
            image.image_rect.width,
            image.image_rect.height,
        );
        let mut modifiers = vec![
            PlanModifier::Offset {
                x: bounds.x - ox,
                y: bounds.y - oy,
            },
            PlanModifier::RequiredSize {
                width: bounds.width,
                height: bounds.height,
            },
        ];
        let spills = draw.x < -EPSILON
            || draw.y < -EPSILON
            || draw.right() > bounds.width + EPSILON
            || draw.bottom() > bounds.height + EPSILON;
        if spills {
            modifiers.push(PlanModifier::Clip);
        }
        self.push(
            content,
            Slot {
                key: PlanKey::Image(entry.node),
                kind: PlanKind::Image(PlanImage {
                    source: image.source.clone(),
                    asset,
                    draw,
                }),
                modifiers,
                children: Vec::new(),
                parent: None,
                origin: (bounds.x, bounds.y),
                clip,
                opacity,
                drawn: None,
                ..Slot::default()
            },
        );
    }

    /// The marker of a list item drawn as a shape. A disc is a box rounded by half its size
    /// and filled, a square a filled box. A circle is Chromium's 1px line centred on the
    /// shape's edge: a box half a pixel larger on every side with a 1px border, which a
    /// renderer draws inside the box's bounds.
    fn add_marker(&mut self, entry: &NodeEntry, content: usize) {
        let Some(marker) = entry.marker else {
            return;
        };
        let (ox, oy) = self.k.slots[content].origin;
        let clip = self.k.slots[content].clip;
        let opacity = self.k.slots[content].opacity;
        let color = self
            .colours
            .resolve(marker.owner, ColourUse::Text, marker.color);
        let bounds = match marker.symbol {
            MarkerSymbol::Circle => Rect::new(
                marker.rect.x - 0.5,
                marker.rect.y - 0.5,
                marker.rect.width + 1.0,
                marker.rect.height + 1.0,
            ),
            MarkerSymbol::Disc | MarkerSymbol::Square => marker.rect,
        };
        let mut modifiers = vec![
            PlanModifier::Offset {
                x: bounds.x - ox,
                y: bounds.y - oy,
            },
            PlanModifier::RequiredSize {
                width: bounds.width,
                height: bounds.height,
            },
        ];
        match marker.symbol {
            MarkerSymbol::Disc => {
                modifiers.push(PlanModifier::Shape {
                    radius: bounds.width.min(bounds.height) / 2.0,
                });
                modifiers.push(PlanModifier::Background(color));
            }
            MarkerSymbol::Circle => {
                modifiers.push(PlanModifier::Shape {
                    radius: bounds.width.min(bounds.height) / 2.0,
                });
                modifiers.push(PlanModifier::Border { width: 1.0, color });
            }
            MarkerSymbol::Square => modifiers.push(PlanModifier::Background(color)),
        }
        self.push(
            content,
            Slot {
                key: PlanKey::Marker(entry.node),
                kind: PlanKind::Box,
                modifiers,
                children: Vec::new(),
                parent: None,
                origin: (bounds.x, bounds.y),
                clip,
                opacity,
                drawn: None,
                ..Slot::default()
            },
        );
    }

    /// The broken-image icon and alt text of an `<img>` the resolver names no asset for, in a
    /// box of the image's content box that clips them, as Chromium clips them to the image.
    fn add_image_fallback(
        &mut self,
        node: NodeId,
        bounds: Rect,
        fallback: &ImageFallback,
        content: usize,
    ) {
        let (ox, oy) = self.k.slots[content].origin;
        let clip = self.k.slots[content].clip;
        let opacity = self.k.slots[content].opacity;
        let holder = self.push(
            content,
            Slot {
                key: PlanKey::Image(node),
                kind: PlanKind::AbsoluteBox,
                modifiers: vec![
                    PlanModifier::Offset {
                        x: bounds.x - ox,
                        y: bounds.y - oy,
                    },
                    PlanModifier::RequiredSize {
                        width: bounds.width,
                        height: bounds.height,
                    },
                    PlanModifier::Clip,
                ],
                children: Vec::new(),
                parent: None,
                origin: (bounds.x, bounds.y),
                clip: Some(intersect(clip, bounds)),
                opacity,
                drawn: None,
                ..Slot::default()
            },
        );
        let icon = fallback.icon;
        self.push(
            holder,
            Slot {
                key: PlanKey::BrokenImageIcon(node),
                kind: PlanKind::BrokenImageIcon,
                modifiers: vec![
                    PlanModifier::Offset {
                        x: icon.x - bounds.x,
                        y: icon.y - bounds.y,
                    },
                    PlanModifier::RequiredSize {
                        width: icon.width,
                        height: icon.height,
                    },
                ],
                children: Vec::new(),
                parent: None,
                origin: (icon.x, icon.y),
                clip: Some(intersect(clip, bounds)),
                opacity,
                drawn: None,
                ..Slot::default()
            },
        );
        self.add_text(node, 0, &fallback.text, holder);
    }

    fn add_texts(&mut self, entry: &NodeEntry, content: usize) {
        for (index, run) in entry.texts.iter().enumerate() {
            self.add_text(entry.node, index, run, content);
        }
    }

    /// The `index`th text run of `node`, placed in `content`.
    fn add_text(&mut self, node: NodeId, index: usize, run: &TextRun, content: usize) {
        let (ox, oy) = self.k.slots[content].origin;
        let clip = self.k.slots[content].clip;
        let opacity = self.k.slots[content].opacity;
        let color = self.colours.resolve(run.owner, ColourUse::Text, run.color);
        let spans: Vec<SpanRun> = run
            .spans
            .iter()
            .map(|span| SpanRun {
                color: span.color.map(|colour| {
                    self.colours
                        .resolve(span.owner.unwrap_or(run.owner), ColourUse::Text, colour)
                }),
                ..span.clone()
            })
            .collect();
        let soft_wrap =
            run.wrap_width.is_some() && (run.line_count > 1 || run.align == TextAlign::Justify);
        // Wrapped text is given the width its lines were broken at, not the width of its
        // widest line. A word too long for that width (`overflow-wrap: normal`) makes the
        // widest line wider, and the renderer, given that wider width, would fit the
        // following words onto the long word's line where CSS starts a new one. At the
        // break width the renderer keeps the long word whole and lets it overflow the node,
        // and the lines after it break where the measurer broke them.
        let width = match run.wrap_width {
            Some(wrap) if soft_wrap && wrap < run.rect.width => wrap,
            _ => run.rect.width,
        };
        self.push(
            content,
            Slot {
                key: PlanKey::Text { node, index },
                kind: PlanKind::Text(PlanText {
                    owner: run.owner,
                    text: run.text.clone(),
                    style: run.style.clone(),
                    color,
                    decoration: run.decoration,
                    align: run.align,
                    soft_wrap,
                    ellipsis: run.ellipsis,
                    marker: run.marker,
                    spans,
                }),
                modifiers: vec![
                    PlanModifier::Offset {
                        x: run.rect.x - ox,
                        y: run.rect.y - oy,
                    },
                    // Text cut with an ellipsis is as wide as the cut: the renderer ends a
                    // line that does not fit the width it is given in an ellipsis.
                    PlanModifier::Width(run.ellipsis.map_or(width, |cut| cut.min(width))),
                ],
                children: Vec::new(),
                parent: None,
                origin: (run.rect.x, run.rect.y),
                clip,
                opacity,
                drawn: None,
                ..Slot::default()
            },
        );
    }

    fn add_field(&mut self, entry: &NodeEntry, content: usize) {
        let Some(input) = entry.input.as_ref() else {
            return;
        };
        let (ox, oy) = self.k.slots[content].origin;
        let clip = self.k.slots[content].clip;
        let opacity = self.k.slots[content].opacity;
        let field = input.content_rect;
        let kind = match &input.kind {
            InputKind::Checkbox { checked } => PlanKind::Checkbox { checked: *checked },
            InputKind::Radio { checked } => PlanKind::RadioButton { selected: *checked },
            InputKind::Select { options, selected } => PlanKind::Dropdown(PlanDropdown {
                options: options.clone(),
                selected: *selected,
                style: input.style.clone(),
                color: self
                    .colours
                    .resolve(entry.node, ColourUse::Field, input.color),
            }),
            kind => PlanKind::TextField(PlanTextField {
                input: kind.clone(),
                value: input.value.clone(),
                placeholder: input.placeholder.clone(),
                style: input.style.clone(),
                color: self
                    .colours
                    .resolve(entry.node, ColourUse::Field, input.color),
                multiline: matches!(kind, InputKind::TextArea),
            }),
        };
        self.push(
            content,
            Slot {
                key: PlanKey::Field(entry.node),
                kind,
                modifiers: vec![
                    PlanModifier::Offset {
                        x: field.x - ox,
                        y: field.y - oy,
                    },
                    PlanModifier::RequiredSize {
                        width: field.width,
                        height: field.height,
                    },
                ],
                children: Vec::new(),
                parent: None,
                origin: (field.x, field.y),
                clip,
                opacity,
                drawn: None,
                ..Slot::default()
            },
        );
    }

    fn finish(&self, slot: usize) -> PlanNode {
        let source = &self.k.slots[slot];
        let children: Vec<PlanNode> = source
            .children
            .iter()
            .map(|&child| self.finish(child))
            .collect();
        PlanNode {
            key: source.key,
            kind: self.k.finished_kind(slot),
            modifiers: source.modifiers.clone(),
            animations: self
                .k
                .animated
                .get(&source.key)
                .cloned()
                .unwrap_or_default(),
            color: source.color,
            children,
        }
    }
}

/// A corner's single radius. Compose's rounded shapes take one radius per corner; an
/// elliptical CSS corner is drawn with the smaller of its two.
fn one_radius(radius: Radius) -> f32 {
    if radius.is_zero() {
        0.0
    } else {
        radius.x.min(radius.y)
    }
}

/// The box an outline's line fills the border of: the border box grown by the outline's
/// offset and width on every side, so the line sits `offset` outside the border box. A
/// negative offset shrinks it. `None` when the box has no outline or nothing is left.
fn outline_area(entry: &NodeEntry) -> Option<Rect> {
    let outline = entry.outline?;
    if !entry.visible || outline.width <= 0.0 {
        return None;
    }
    let grow = outline.offset + outline.width;
    let rect = entry.rect;
    let area = Rect::new(
        rect.x - grow,
        rect.y - grow,
        rect.width + 2.0 * grow,
        rect.height + 2.0 * grow,
    );
    (area.width > 0.0 && area.height > 0.0).then_some(area)
}

/// The corner radii of an outline's outer edge: the border radii grown by the offset and
/// the width, so the outline follows the shape of the border. A square corner stays
/// square.
fn outline_radii(radii: &Corners<Radius>, outline: &Outline) -> Corners<f32> {
    let grow = outline.offset + outline.width;
    let outer = |radius: Radius| {
        if radius.is_zero() {
            0.0
        } else {
            (radius.x.min(radius.y) + grow).max(0.0)
        }
    };
    Corners {
        top_left: outer(radii.top_left),
        top_right: outer(radii.top_right),
        bottom_right: outer(radii.bottom_right),
        bottom_left: outer(radii.bottom_left),
    }
}

/// The radii of the padding box's corners: the outer radii less the adjoining borders.
fn inner_radii(radii: &Corners<Radius>, widths: &Sides<f32>) -> Corners<f32> {
    let inner = |radius: Radius, horizontal: f32, vertical: f32| {
        if radius.is_zero() {
            0.0
        } else {
            (radius.x - horizontal).min(radius.y - vertical).max(0.0)
        }
    };
    Corners {
        top_left: inner(radii.top_left, widths.left, widths.top),
        top_right: inner(radii.top_right, widths.right, widths.top),
        bottom_right: inner(radii.bottom_right, widths.right, widths.bottom),
        bottom_left: inner(radii.bottom_left, widths.left, widths.bottom),
    }
}

/// One radius when every corner has it, a radius per corner otherwise, nothing when all
/// corners are square. Corners of a `corner-shape` squarer than `round` go with the curve
/// that draws them.
fn push_shape(modifiers: &mut Vec<PlanModifier>, corners: Corners<f32>, corner_shape: f32) {
    let (scale, smoothing) = superellipse_arc(corner_shape);
    let corners = Corners {
        top_left: corners.top_left * scale,
        top_right: corners.top_right * scale,
        bottom_right: corners.bottom_right * scale,
        bottom_left: corners.bottom_left * scale,
    };
    let all = [
        corners.top_left,
        corners.top_right,
        corners.bottom_right,
        corners.bottom_left,
    ];
    if all.iter().all(|radius| *radius <= 0.0) {
        return;
    }
    if all.iter().all(|radius| close(*radius, corners.top_left)) {
        modifiers.push(PlanModifier::Shape {
            radius: corners.top_left,
        });
    } else {
        modifiers.push(PlanModifier::CornerEach(corners));
    }
    if smoothing > 0.0 {
        modifiers.push(PlanModifier::CornerCurve(smoothing));
    }
}

/// How the renderer draws a CSS corner of `superellipse(k)`, `k` at least 1: what the CSS
/// radius is multiplied by, and the smoothing.
///
/// A CSS corner bends within the radius along each side, and a squarer shape comes closer
/// to the corner's tip on the diagonal. The renderer's curve is an arc whose ends run on
/// along the sides by the smoothing. So the arc is the one that passes the diagonal where
/// the CSS curve does, and the smoothing is what makes its ends reach as far as the CSS
/// radius, up to the renderer's limit of 1.
fn superellipse_arc(k: f32) -> (f32, f32) {
    if k <= 1.0 {
        return (1.0, 0.0);
    }
    let depth = |k: f32| 1.0 - 0.5_f32.powf(0.5_f32.powf(k));
    let scale = depth(k) / depth(1.0);
    (scale, (1.0 / scale - 1.0).min(1.0))
}

/// What an entry draws by itself, clipped by its ancestors: its box, its outer shadows,
/// its text and its field. A box that takes presses counts as drawn, because the renderer
/// hands a press to the box on top of the others whether or not anything is painted in it.
/// `None` when it draws nothing and takes no press.
fn drawn_bounds(entry: &NodeEntry) -> Option<Rect> {
    if !entry.visible {
        return None;
    }
    let mut bounds = None;
    let decorated =
        entry.background.is_some() || entry.border.is_some() || !entry.backgrounds.is_empty();
    if decorated || (entry.takes_press && entry.pointer_events) {
        bounds = union(bounds, Some(entry.rect));
    }
    bounds = union(bounds, outline_area(entry));
    for shadow in entry.shadows.iter().filter(|shadow| !shadow.inset) {
        let reach = shadow.blur.max(0.0) + shadow.spread;
        let rect = entry.rect;
        bounds = union(
            bounds,
            Some(Rect::new(
                rect.x + shadow.offset_x - reach,
                rect.y + shadow.offset_y - reach,
                rect.width + 2.0 * reach,
                rect.height + 2.0 * reach,
            )),
        );
    }
    for run in &entry.texts {
        bounds = union(bounds, Some(run.rect));
    }
    if let Some(marker) = &entry.marker {
        // A circle's line reaches half a pixel past the shape's rectangle.
        let rect = marker.rect;
        bounds = union(
            bounds,
            Some(Rect::new(
                rect.x - 0.5,
                rect.y - 0.5,
                rect.width + 1.0,
                rect.height + 1.0,
            )),
        );
    }
    if entry.input.is_some() {
        bounds = union(bounds, Some(entry.rect));
    }
    // Whether the image is drawn depends on the resolver; counting it either way only
    // makes the nesting more careful.
    if let Some(image) = &entry.image {
        bounds = union(bounds, Some(image.content_rect));
    }
    match (bounds, entry.clip) {
        (Some(bounds), Some(clip)) => {
            let clipped = bounds.intersect(&clip);
            (clipped.width > 0.0 && clipped.height > 0.0).then_some(clipped)
        }
        (bounds, _) => bounds,
    }
}

/// For each entry, the map that carries a point of the untransformed layout to where it
/// is drawn: the transforms of the entry and of every box around it, outermost applied
/// last. `None` for an entry nothing transforms.
fn world_matrices(
    entries: &[NodeEntry],
    by_node: &HashMap<NodeId, usize>,
) -> Vec<Option<PlaneMap>> {
    if !entries.iter().any(NodeEntry::is_transformed) {
        return vec![None; entries.len()];
    }
    entries
        .iter()
        .map(|entry| {
            let mut chain = vec![entry];
            let mut seen = HashSet::from([entry.node]);
            let mut parent = entry.parent;
            while let Some(id) = parent {
                if !seen.insert(id) {
                    break;
                }
                let Some(&at) = by_node.get(&id) else {
                    break;
                };
                chain.push(&entries[at]);
                parent = entries[at].parent;
            }
            let mut world = PlaneMap::IDENTITY;
            let mut any = false;
            // From the outermost box in: each box's own transform applies first to what is
            // inside it, so the outer ones multiply on the left.
            for above in chain.iter().rev() {
                if let Some(map) = above.drawn_map() {
                    world = world.times(&map);
                    any = true;
                }
            }
            any.then_some(world)
        })
        .collect()
}

fn union(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    match (a, b) {
        (Some(a), Some(b)) => {
            let x = a.x.min(b.x);
            let y = a.y.min(b.y);
            Some(Rect::new(
                x,
                y,
                a.right().max(b.right()) - x,
                a.bottom().max(b.bottom()) - y,
            ))
        }
        (a, None) => a,
        (None, b) => b,
    }
}

fn intersect(clip: Option<Rect>, rect: Rect) -> Rect {
    match clip {
        Some(clip) => clip.intersect(&rect),
        None => rect,
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < EPSILON
}

fn same_rect(a: &Rect, b: &Rect) -> bool {
    close(a.x, b.x) && close(a.y, b.y) && close(a.width, b.width) && close(a.height, b.height)
}

/// The modifiers of a node by slot.
fn slots(modifiers: &[PlanModifier]) -> Vec<(ModifierSlot, &PlanModifier)> {
    let mut shadows = 0;
    let mut brushes = 0;
    modifiers
        .iter()
        .map(|modifier| {
            let slot = match modifier {
                PlanModifier::Offset { .. } => ModifierSlot::Offset,
                PlanModifier::RequiredSize { .. } => ModifierSlot::RequiredSize,
                PlanModifier::Transform(_) | PlanModifier::Transform3D(_) => {
                    ModifierSlot::Transform
                }
                PlanModifier::Width(_) => ModifierSlot::Width,
                PlanModifier::Alpha(_) => ModifierSlot::Alpha,
                PlanModifier::Shape { .. } => ModifierSlot::Shape,
                PlanModifier::CornerEach(_) => ModifierSlot::CornerEach,
                PlanModifier::CornerCurve(_) => ModifierSlot::CornerCurve,
                PlanModifier::Shadow { .. } => {
                    shadows += 1;
                    ModifierSlot::Shadow(shadows - 1)
                }
                PlanModifier::Background(_) => ModifierSlot::Background,
                PlanModifier::BackgroundBrush { .. } => {
                    brushes += 1;
                    ModifierSlot::BackgroundBrush(brushes - 1)
                }
                PlanModifier::Border { .. } => ModifierSlot::Border,
                PlanModifier::BorderEach(_) => ModifierSlot::BorderEach,
                PlanModifier::Clip => ModifierSlot::Clip,
            };
            (slot, modifier)
        })
        .collect()
}

/// A plan node with its parent's key.
struct Indexed<'a> {
    parent: Option<PlanKey>,
    node: &'a PlanNode,
}

fn index_plan<'a>(
    node: &'a PlanNode,
    parent: Option<PlanKey>,
    out: &mut HashMap<PlanKey, Indexed<'a>>,
    order: &mut Vec<PlanKey>,
) {
    out.insert(node.key, Indexed { parent, node });
    order.push(node.key);
    for child in &node.children {
        index_plan(child, Some(node.key), out, order);
    }
}

/// What changed from `previous` to `next`, node by node.
///
/// A node is kept when the same key is under the same parent, that parent is kept, and the
/// node is still the same kind of element; then only its kind's data and the modifiers
/// that differ are reported, one change per modifier. A node that is new, that moved to
/// another parent, or that became another kind of element is reported removed (where it
/// was) and inserted (where it is), with everything inside it.
pub fn diff(previous: &Plan, next: &Plan) -> Vec<PlanChange> {
    if next.unchanged && previous.revision != 0 && previous.revision == next.revision {
        return Vec::new();
    }
    let mut old = HashMap::new();
    let mut old_order = Vec::new();
    index_plan(&previous.root, None, &mut old, &mut old_order);
    let mut new = HashMap::new();
    let mut new_order = Vec::new();
    index_plan(&next.root, None, &mut new, &mut new_order);

    let mut kept: HashMap<PlanKey, bool> = HashMap::new();
    for &key in &new_order {
        is_kept(key, &old, &new, &mut kept);
    }

    let mut changes = Vec::new();
    for &key in &old_order {
        let still_here = kept.get(&key).copied().unwrap_or(false);
        let parent_kept = old[&key]
            .parent
            .is_none_or(|parent| kept.get(&parent).copied().unwrap_or(false));
        if !still_here && parent_kept {
            changes.push(PlanChange::Removed { key });
        }
    }

    if kept.get(&next.root.key).copied().unwrap_or(false) {
        diff_node(&next.root, &old, &kept, &mut changes);
    } else {
        // A different root: nothing carries over.
        changes.push(PlanChange::Inserted {
            parent: next.root.key,
            index: 0,
            node: next.root.clone(),
        });
    }
    for (key, animation) in &next.transitions {
        let already = previous
            .transitions
            .iter()
            .any(|(other_key, other)| other_key == key && other == animation);
        if !already && new.contains_key(key) {
            changes.push(PlanChange::AnimationStarted {
                key: *key,
                animation: animation.clone(),
            });
        }
    }
    changes
}

fn is_kept(
    key: PlanKey,
    old: &HashMap<PlanKey, Indexed<'_>>,
    new: &HashMap<PlanKey, Indexed<'_>>,
    kept: &mut HashMap<PlanKey, bool>,
) -> bool {
    if let Some(&known) = kept.get(&key) {
        return known;
    }
    let (Some(before), Some(after)) = (old.get(&key), new.get(&key)) else {
        kept.insert(key, false);
        return false;
    };
    let result = before.parent == after.parent
        && before.node.kind.same_variant(&after.node.kind)
        && after
            .parent
            .is_none_or(|parent| is_kept(parent, old, new, kept));
    kept.insert(key, result);
    result
}

fn diff_node(
    node: &PlanNode,
    old: &HashMap<PlanKey, Indexed<'_>>,
    kept: &HashMap<PlanKey, bool>,
    changes: &mut Vec<PlanChange>,
) {
    let before = old[&node.key].node;
    node_changes(
        &before.kind,
        &before.animations,
        &before.modifiers,
        node,
        changes,
    );

    let stays = |key: &PlanKey| kept.get(key).copied().unwrap_or(false);
    let survivors: Vec<PlanKey> = node
        .children
        .iter()
        .map(|child| child.key)
        .filter(stays)
        .collect();
    let previous_survivors: Vec<PlanKey> = before
        .children
        .iter()
        .map(|child| child.key)
        .filter(stays)
        .collect();
    if survivors != previous_survivors {
        changes.push(PlanChange::Reordered {
            parent: node.key,
            order: survivors,
        });
    }

    for (index, child) in node.children.iter().enumerate() {
        if stays(&child.key) {
            diff_node(child, old, kept, changes);
        } else {
            changes.push(PlanChange::Inserted {
                parent: node.key,
                index,
                node: child.clone(),
            });
        }
    }
}

/// What changed in one node kept from one plan to the next, apart from its children: its
/// kind's data, its animations and its modifiers, one change per modifier slot.
fn node_changes(
    kind: &PlanKind,
    animations: &[Animation],
    modifiers: &[PlanModifier],
    node: &PlanNode,
    changes: &mut Vec<PlanChange>,
) {
    if *kind != node.kind {
        changes.push(PlanChange::KindChanged {
            key: node.key,
            kind: node.kind.clone(),
        });
    }

    if animations != node.animations.as_slice() {
        changes.push(PlanChange::AnimationsChanged {
            key: node.key,
            animations: node.animations.clone(),
        });
    }

    let old_slots = slots(modifiers);
    let new_slots = slots(&node.modifiers);
    for (slot, _) in &old_slots {
        if !new_slots.iter().any(|(s, _)| s == slot) {
            changes.push(PlanChange::ModifierRemoved {
                key: node.key,
                slot: *slot,
            });
        }
    }
    for (slot, modifier) in &new_slots {
        let unchanged = old_slots
            .iter()
            .any(|(s, previous)| s == slot && *previous == *modifier);
        if !unchanged {
            changes.push(PlanChange::ModifierSet {
                key: node.key,
                slot: *slot,
                modifier: (*modifier).clone(),
            });
        }
    }
}
