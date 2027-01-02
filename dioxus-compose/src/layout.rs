//! The layout pass: Taffy over blitz-dom's styled tree, with text sizes from a
//! caller-supplied [`TextMeasurer`].
//!
//! blitz-dom lays itself out by implementing Taffy's tree traits on `LayoutPassState`, a
//! wrapper around `BaseDocument` (`layout/mod.rs`), and measures every inline formatting
//! context with Parley inside that implementation (`layout/inline`). There is no hook for
//! another measurer. What it does make public is every piece the traits need: each node's
//! layout children, cache and layout fields, the inline-root flag, the hoisted out-of-flow
//! lists, and `LayoutPassState` itself for the subtrees handed back to it.
//!
//! blitz-dom keeps no Taffy style on its nodes: it reads stylo's computed values through
//! stylo_taffy whenever Taffy asks. This pass converts each node's computed values into a
//! Taffy style of its own once per pass ([`taffy_style`]) and keeps them in a table, because
//! it writes sizes it measured (a widget's size, an intrinsic keyword's width) into them.
//!
//! So this module implements the same traits on a wrapper around the document. Block, flex
//! and grid containers run Taffy's own algorithms over the wrapper, exactly as blitz-dom
//! does. An inline formatting context whose text is all in one font, with no inline boxes
//! and no inline element that pads or borders its text, is sized by the measurer, generated
//! content (`::before` and `::after`) included. Everything else (tables, replaced elements,
//! form controls, inline contexts that mix fonts or embed boxes) is handed back to
//! blitz-dom's own implementation for that subtree, so it keeps working, measured by Parley.
//!
//! Taffy has no intrinsic size keywords for `min-width` and `max-width`, and stylo_taffy turns
//! them into `auto`. Taffy 0.16 does read them in `width`, but [`taffy_style`] turns those into
//! `auto` too, so that every keyword is measured the same way: before a container is laid
//! out, the children that use them are measured and the result is written into their Taffy
//! styles as a length.
//!
//! A `<select>` is sized here as a control of its own: as wide as its widest option plus
//! room for the dropdown's indicator, one line tall. Its options are not laid out.
//!
//! A `<button>` that is not a flex or grid container has its content centred top to bottom
//! in its content box, where Chromium centres the anonymous box it lays a button's content
//! out in (see [`centres_content`]).
//!
//! Taffy 0.16 hands every absolutely positioned or fixed box to its containing block, and
//! the box's location is relative to that block. The rest of the crate reads a box's location
//! relative to its layout parent, so once the tree is laid out every such location is
//! rewritten to be relative to the layout parent. A fixed box belongs to the viewport: the
//! Taffy styles here never let an element claim one, so Taffy places it against the root,
//! and it is sized and placed again against the viewport, its location kept in viewport
//! coordinates (see [`is_fixed`]).
//!
//! The pieces the pass and the display list both read live under it: the text measurer
//! ([`measure`]), the conversions from stylo's computed values ([`convert`]), backgrounds
//! and replaced images ([`background`]), and the image lookup ([`image`]).

pub(crate) mod background;
pub(crate) mod convert;
mod flex_intrinsic;
pub(crate) mod font_face;
pub(crate) mod image;
pub(crate) mod inline_spans;
pub(crate) mod list;
pub(crate) mod measure;
pub(crate) mod renderer_measure;

use std::cell::Ref;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use blitz_dom::{
    Atom, BaseDocument, LayoutPassState, LocalName, Node, NodeData, dom_node_id, taffy_node_id,
};
use style::properties::ComputedValues;
use style::properties::generated::longhands::position::computed_value::T as Position;
use style::servo_arc::Arc as ServoArc;
use style::values::computed::length_percentage::CalcLengthPercentage;
use style::values::computed::{
    Display as StyloDisplay, Length, LengthPercentage, MaxSize as StyloMaxSize, Size as StyloSize,
};
use taffy::{
    AvailableSpace, BoxSizing, Cache, CacheTree, CalcHandle, DetailedGridInfo, DetailedLayoutInfo,
    Dimension, Display, FlexDirection, Layout, LayoutBlockContainer, LayoutContainingBlock,
    LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    LengthPercentageAuto, Line, MaybeResolve, NodeId, Point, Rect, RequestedAxis, ResolveOrZero,
    RoundTree, RunMode, Size, SizingMode, Style, TraversePartialTree, TraverseTree,
    compute_block_layout, compute_cached_layout, compute_flexbox_layout, compute_grid_layout,
    compute_leaf_layout, compute_oof_layout, compute_root_layout, round_layout,
};

/// A node of the blitz-dom document, as the rest of the crate names it.
type DomId = crate::html::NodeId;

use crate::dom::form;
use crate::layout::image::{BROKEN_IMAGE_ICON, fallback_alt, img_src};
use crate::paint::display_list::{
    MeasuredAlt, MeasuredMarker, MeasuredText, MeasuredTexts, Rgba, TextAlign, TextDecoration,
};
use measure::{
    SpanRun, TextLineHeight, TextMeasureRequest, TextMeasurer, TextMetrics, TextStyle,
    TextWhiteSpace, WidthConstraint,
};

/// The room a `<select>` keeps beside its widest option for the dropdown's indicator, in
/// CSS pixels: the size of the arrow icon a Compose dropdown shows.
pub(crate) const SELECT_INDICATOR_WIDTH: f32 = 24.0;

/// Whether a box is `position: fixed`. Its layout location is then in viewport
/// coordinates, not its parent's.
pub(crate) fn is_fixed(node: &Node) -> bool {
    node.primary_styles()
        .is_some_and(|style| style.slow_clone_position() == Position::Fixed)
}

/// Whether a box is `position: sticky`. Its CSS insets clamp its painted position against
/// the nearest scroll container rather than shifting its normal-flow layout position.
pub(crate) fn is_sticky(node: &Node) -> bool {
    node.primary_styles()
        .is_some_and(|style| style.slow_clone_position() == Position::Sticky)
}

/// The Taffy styles of a document, one for each node that has computed values, as
/// [`taffy_styles`] converts them. A pass reads them through [`PassStyles`], which keeps
/// the sizes it measures beside them.
pub(crate) type TaffyStyles = HashMap<DomId, Style<Atom>, BuildHasherDefault<IdHasher>>;

/// Hashes a node id with one multiply. Taffy reads a node's style many times while it lays
/// the node out, and every read is a lookup in [`TaffyStyles`]; the standard library's
/// SipHash, made to resist hostile keys, costs more than the rest of the lookup, and node
/// ids are not chosen by anyone. The multiply spreads the slot index into the high bits,
/// which the table's probing reads.
#[derive(Default)]
pub(crate) struct IdHasher(u64);

/// The odd constant FxHash multiplies by.
const ID_HASH_MULTIPLIER: u64 = 0x517c_c1b7_2722_0a95;

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(ID_HASH_MULTIPLIER);
    }
}

/// The Taffy styles one pass lays out with: the converted styles, borrowed, and the styles
/// of the few nodes the pass writes sizes into, copied on their first write. A pass leaves
/// the converted table as it found it, so the next pass starts from it without a copy.
pub(crate) struct PassStyles<'s> {
    base: &'s TaffyStyles,
    written: TaffyStyles,
}

impl<'s> PassStyles<'s> {
    fn new(base: &'s TaffyStyles) -> Self {
        Self {
            base,
            written: TaffyStyles::default(),
        }
    }

    fn get(&self, id: &DomId) -> Option<&Style<Atom>> {
        self.view().get(id)
    }

    /// The style of `id` to write into, when it has one.
    fn get_mut(&mut self, id: &DomId) -> Option<&mut Style<Atom>> {
        if !self.written.contains_key(id) {
            let style = self.base.get(id)?.clone();
            self.written.insert(*id, style);
        }
        self.written.get_mut(id)
    }

    fn view(&self) -> StylesView<'_> {
        StylesView {
            base: self.base,
            written: &self.written,
        }
    }
}

/// Read access to a pass's styles: a written style where there is one, else the converted.
#[derive(Clone, Copy)]
pub(crate) struct StylesView<'s> {
    base: &'s TaffyStyles,
    written: &'s TaffyStyles,
}

impl<'s> StylesView<'s> {
    fn get(&self, id: &DomId) -> Option<&'s Style<Atom>> {
        // Most passes write few styles or none, so the second table is skipped when empty.
        if self.written.is_empty() {
            return self.base.get(id);
        }
        self.written.get(id).or_else(|| self.base.get(id))
    }
}

/// The Taffy style of a node, converted from its computed values the way the layout pass
/// reads it. `None` for a node with no computed values (text, comments).
///
/// Two things differ from what stylo_taffy gives:
/// - an intrinsic size keyword in `width` or `height` (`min-content`, `max-content`,
///   `fit-content`, `stretch`) is `auto`, as stylo_taffy 0.2 read it, because the pass
///   measures those boxes itself and writes the answer in as a length;
/// - `position: sticky` is `relative`, as stylo_taffy 0.2 read it. Its insets are cleared
///   by [`clear_sticky_insets`] and applied when the display list is built.
pub(crate) fn taffy_style(node: &Node) -> Option<Style<Atom>> {
    let computed = node.primary_styles()?;
    let mut style = stylo_taffy::to_taffy_style(&computed);
    if style.size.width.is_sizing_keyword() {
        style.size.width = Dimension::auto();
    }
    if style.size.height.is_sizing_keyword() {
        style.size.height = Dimension::auto();
    }
    if style.position == taffy::Position::Sticky {
        style.position = taffy::Position::Relative;
    }
    Some(style)
}

/// The Taffy style of every node that has computed values, in the document or laid out
/// as part of it (anonymous blocks and pseudo-elements are not in the DOM).
fn taffy_styles(doc: &BaseDocument) -> TaffyStyles {
    doc.tree()
        .iter()
        .filter(|(_, node)| node.flags.is_in_document() || node.layout_parent.get().is_some())
        .filter_map(|(id, node)| Some((id, taffy_style(node)?)))
        .collect()
}

/// The display a node is laid out with, as Taffy names it, read from its computed values.
/// `None` for a node with none.
fn taffy_display(node: &Node) -> Option<Display> {
    node.primary_styles()
        .map(|style| stylo_taffy::convert::display(style.slow_clone_display()))
}

/// Clears Taffy's relative insets on `position: sticky` boxes before layout so they sit at
/// their normal-flow positions; their CSS insets are applied when clamping against the
/// scroll viewport during display list construction.
fn clear_sticky_insets(doc: &BaseDocument, styles: &mut PassStyles<'_>) {
    for (id, node) in doc.tree().iter() {
        if !is_sticky(node) {
            continue;
        }
        if let Some(style) = styles.get_mut(&id) {
            style.inset = Rect {
                left: LengthPercentageAuto::auto(),
                right: LengthPercentageAuto::auto(),
                top: LengthPercentageAuto::auto(),
                bottom: LengthPercentageAuto::auto(),
            };
        }
    }
}

/// Whether `id` is a replaced element or a form control, whose `auto` width is its own
/// size (from its attributes, its image or the widget it stands for) rather than the
/// width of anything it contains.
fn is_replaced(doc: &BaseDocument, id: DomId) -> bool {
    let Some(node) = doc.get_node(id) else {
        return false;
    };
    let Some(element) = node.element_data() else {
        return false;
    };
    matches!(
        &*element.name.local,
        "img" | "input" | "textarea" | "select" | "canvas" | "svg" | "video" | "iframe"
    ) || widget_token(node).is_some()
}

/// Whether `node` is a `<button>` whose content is centred top to bottom in its content
/// box, as Chromium centres the anonymous box it lays a button's content out in. A button
/// that is a flex or grid container lays its children out as one, with no such box, so it
/// is not.
pub(crate) fn centres_content(node: &Node) -> bool {
    matches!(&node.data, NodeData::Element(element) if &*element.name.local == "button")
        && matches!(
            taffy_display(node),
            Some(Display::Block | Display::FlowRoot)
        )
}

/// How far a centring button's content moves down: half the room its content box has
/// beyond the content, and nothing when the content fills it or overflows it.
pub(crate) fn button_content_offset(inner_height: f32, content_height: f32) -> f32 {
    ((inner_height - content_height) / 2.0).max(0.0)
}

/// The height of the lines of an inline formatting context blitz-dom laid out with
/// Parley, in CSS pixels, or `None` when `node` holds none.
pub(crate) fn inline_content_height(node: &Node) -> Option<f32> {
    if !node.flags.is_inline_root() {
        return None;
    }
    let layout = &node.element_data()?.inline_layout_data.as_ref()?.layout;
    Some(layout.height() / layout.scale())
}

/// Resolves a CSS `calc()` that Taffy carries as an opaque handle to stylo's value.
pub(crate) fn resolve_calc_value(calc: CalcHandle, basis: f32) -> f32 {
    // Taffy only hands back handles that stylo_taffy made when it converted a computed
    // `calc()`, and the computed style that owns the value outlives the layout pass.
    let calc = unsafe { &*(calc.ptr() as *const CalcLengthPercentage) };
    calc.resolve(Length::new(basis)).px()
}

/// The cache of a node that takes part in layout, or `None` for one that does not (text,
/// comments) or that layout has never written to.
fn cache_of(node: &Node) -> Option<&Cache> {
    node.try_layout_data().map(|data| &data.cache)
}

/// Forgets every size cached for `node`, without allocating layout state for a node that
/// has none.
fn clear_cache(node: &mut Node) {
    node.clear_layout_cache();
}

/// How much of the document one layout touched: a count of nodes, not of time, so a test
/// can tell work that follows a change from work that follows the size of the page. Only
/// with the `frame-phases` feature; without it nothing is counted.
#[cfg(feature = "frame-phases")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutWork {
    /// Nodes whose styles were resolved again or flushed to the layout tree. A resolve of
    /// the whole document counts every node in it.
    pub styled: usize,
    /// Nodes Taffy laid out without a cached answer, counted once for each time.
    pub laid_out: usize,
}

#[cfg(feature = "frame-phases")]
thread_local! {
    static WORK: std::cell::Cell<LayoutWork> = const {
        std::cell::Cell::new(LayoutWork { styled: 0, laid_out: 0 })
    };
}

/// Starts counting a layout's work from nothing.
#[cfg(feature = "frame-phases")]
pub(crate) fn reset_work() {
    WORK.with(|work| work.set(LayoutWork::default()));
}

/// The work counted since [`reset_work`].
#[cfg(feature = "frame-phases")]
pub(crate) fn work() -> LayoutWork {
    WORK.with(std::cell::Cell::get)
}

/// Counts `nodes` restyled. The count is only taken with the `frame-phases` feature, and
/// `nodes` is only computed then.
macro_rules! note_styled {
    ($nodes:expr) => {
        #[cfg(feature = "frame-phases")]
        {
            let nodes: usize = $nodes;
            WORK.with(|work| {
                let mut counted = work.get();
                counted.styled += nodes;
                work.set(counted);
            });
        }
    };
}

#[cfg(feature = "frame-phases")]
fn note_laid_out() {
    WORK.with(|work| {
        let mut counted = work.get();
        counted.laid_out += 1;
        work.set(counted);
    });
}

#[cfg(feature = "frame-phases")]
fn nodes_in_document(doc: &BaseDocument) -> usize {
    doc.tree()
        .iter()
        .filter(|(_, node)| node.flags.is_in_document())
        .count()
}

/// State kept between incremental layout passes on an [`HtmlDom`](crate::html::HtmlDom).
#[derive(Default)]
pub(crate) struct LayoutState {
    pub(crate) initialized: bool,
    pub(crate) texts: MeasuredTexts,
    pub(crate) styles: TaffyStyles,
    /// The computed values each node had at the last pass. They are compared by address,
    /// so the values themselves are kept: an address alone could be handed to a new
    /// value once the old one is freed, and a changed style would then read as unchanged.
    pub(crate) computed_ptrs: HashMap<DomId, ServoArc<ComputedValues>>,
    pub(crate) text_styles:
        HashMap<DomId, (TextStyle, TextWhiteSpace, TextAlign, Rgba, TextDecoration)>,
    pub(crate) display_modes: HashMap<DomId, StyloDisplay>,
    pub(crate) positions: HashMap<DomId, Position>,
    pub(crate) viewport: Option<(u32, u32, u32)>,
    /// The nodes whose computed values the last [`resolve_styles_incremental`] found
    /// changed, compared value by value rather than by the identity of the values.
    pub(crate) restyled: Vec<DomId>,
    /// Those of `restyled` whose text style, colour or text decoration changed: the ones
    /// whose change can reach the text the boxes inside them draw without restyling them.
    pub(crate) text_restyled: Vec<DomId>,
    /// Whether the last [`resolve_styles_incremental`] built the layout boxes again.
    pub(crate) boxes_rebuilt: bool,
}

impl LayoutState {
    pub(crate) fn invalidate_all(&mut self) {
        self.initialized = false;
        self.texts.texts.clear();
        self.texts.markers.clear();
        self.texts.alts.clear();
        self.styles.clear();
        self.computed_ptrs.clear();
        self.text_styles.clear();
        self.display_modes.clear();
        self.positions.clear();
        self.viewport = None;
    }

    pub(crate) fn forget(&mut self, id: DomId) {
        self.texts.texts.remove(&id);
        self.texts.markers.remove(&id);
        self.texts.alts.remove(&id);
        self.styles.remove(&id);
        self.computed_ptrs.remove(&id);
        self.text_styles.remove(&id);
        self.display_modes.remove(&id);
        self.positions.remove(&id);
    }
}

/// Turns on the stylo preferences the HTML path needs beyond the ones blitz-dom sets.
///
/// `@custom-media` is off by default, and with it off stylo drops the rule when it parses
/// the sheet and fails to parse a `@media` query that names a custom condition, so every
/// rule inside one is lost, `@font-face` included. The preference is read while a sheet is
/// parsed, so this runs before a document parses any. It is process-wide, like the ones
/// blitz-dom sets, and only ever turns a feature on.
pub(crate) fn enable_style_preferences() {
    style_config::set_pref!("layout.css.custom-media.enabled", true);
}

/// Runs stylo's cascade and blitz-dom's box construction: everything layout reads before
/// [`run_layout`] lays the document out.
///
/// blitz-dom 0.3 makes the steps of `BaseDocument::resolve_at_frame_time` between the
/// cascade and its own layout private (device changes, damage propagation, background
/// images, the paint tree, clearing damage), so the whole of it runs. With the `patched-blitz` feature the
/// workspace's blitz-dom patch lets it leave its own layout pass out, which
/// [`run_layout`] would only lay over; without it that pass runs too, and costs a full
/// layout of the document every frame.
///
/// `now` is the time in seconds that CSS transitions and animations are resolved at. A
/// transition or animation starts at the time of the resolve that first sees it, and a
/// document resolved at 0 every time never moves past its first values.
pub(crate) fn resolve_styles(doc: &mut BaseDocument, now: f64) {
    note_styled!(nodes_in_document(doc));
    resolve_document(doc, now);
}

/// The resolve itself, without counting it. Stylo restyles only the elements a change or a
/// running animation reached, and blitz-dom rebuilds boxes only below damaged nodes, so
/// [`resolve_styles_incremental`] counts the nodes whose computed values came back new
/// rather than the whole document.
fn resolve_document(doc: &mut BaseDocument, now: f64) {
    #[cfg(feature = "patched-blitz")]
    doc.set_skip_layout_in_resolve(true);
    set_document_time(doc, now);
    doc.resolve_at_frame_time();
}

/// Puts the document's animation clock at `now` seconds since its time origin.
///
/// blitz-dom keeps a frame time that only moves forward through `set_frame_time`, but this
/// crate resolves some frames ahead of the clock (past the end of the transitions it
/// describes, and a thousandth of a second on to see whether layout moves) and then goes
/// back to the frame's own time. `rebase_clock` takes the document to an earlier time:
/// it moves the time origin back by the time already elapsed and saturates at zero, so on a
/// document whose origin is zero, as every document here is, the clock reads `now` after
/// it.
fn set_document_time(doc: &mut BaseDocument, now: f64) {
    let elapsed = std::time::Duration::from_secs_f64(now.max(0.0));
    let at = doc.time_origin() + elapsed;
    if at >= doc.frame_time() {
        doc.set_frame_time(at);
    } else {
        doc.rebase_clock(at);
    }
}

#[cfg(not(feature = "patched-blitz"))]
/// What the last pass left on a node: its cache, its unrounded layout, the out-of-flow
/// boxes it is the containing block of, and its own containing block.
struct SavedLayout {
    cache: Cache,
    layout: Layout,
    hoisted: Vec<DomId>,
    containing_block: Option<DomId>,
}

#[cfg(not(feature = "patched-blitz"))]
/// What the last pass left on every node that takes part in layout, so that what blitz-dom's
/// own layout in `resolve` writes over it can be put back.
fn save_layouts(doc: &BaseDocument) -> HashMap<DomId, SavedLayout> {
    doc.tree()
        .iter()
        .filter(|(_, node)| node.flags.is_in_document() || node.layout_parent.get().is_some())
        .filter_map(|(id, node)| {
            let data = node.try_layout_data()?;
            Some((
                id,
                SavedLayout {
                    cache: data.cache.clone(),
                    layout: data.unrounded_layout,
                    hoisted: node.hoisted_children.borrow().iter().copied().collect(),
                    containing_block: node.oof_containing_block.get(),
                },
            ))
        })
        .collect()
}

/// Resolves styles incrementally against `state`.
///
/// blitz-dom 0.3 reconstructs boxes only below the nodes a mutation or a restyle damaged, so
/// the cascade and box construction run through `BaseDocument::resolve` (see
/// [`resolve_styles`]). What this adds is the set of nodes whose Taffy caches and measured
/// text are no longer good: the dirty nodes, the nodes whose `display`, `position`, Taffy
/// style or text-shaping properties changed, everything below the dirty subtrees, and their
/// ancestors. Every other node gets back the cache and layout it had after the last pass,
/// which blitz-dom's own layout inside `resolve` may have written over.
///
/// `dirty_children_nodes`, `dirty_style_nodes` and `non_inherited_style_nodes` say which
/// nodes the page touched; blitz-dom 0.2 needed their unchanged children parked out of the
/// tree around the cascade and construction, which 0.3 no longer does.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_styles_incremental(
    doc: &mut BaseDocument,
    now: f64,
    tree_dirty: bool,
    dirty_nodes: &HashSet<DomId>,
    dirty_children_nodes: &HashSet<DomId>,
    dirty_style_nodes: &HashSet<DomId>,
    non_inherited_style_nodes: &HashSet<DomId>,
    state: &mut LayoutState,
) -> HashSet<DomId> {
    let _ = (tree_dirty, non_inherited_style_nodes);
    // A control whose disabled state changes takes a snapshot before the cascade reads it.
    // `resolve_stylist` runs the same update again; running it here as well keeps the
    // order the page has always seen.
    #[cfg(feature = "patched-blitz")]
    doc.update_form_control_states();

    // Without the workspace's patch, blitz-dom's own layout inside `resolve` writes over the
    // caches and layouts the last pass left, so they are saved here and put back below.
    // With it, `resolve` lays nothing out and only clears the caches of the nodes it
    // damaged, which are recomputed to the same values; nothing needs saving.
    #[cfg(not(feature = "patched-blitz"))]
    let saved_layouts = if state.initialized {
        save_layouts(doc)
    } else {
        HashMap::new()
    };

    resolve_document(doc, now);

    let mut box_style_changed_nodes = HashSet::new();
    let mut text_style_changed_nodes = HashSet::new();
    // The nodes in the document whose computed values are new this frame. Only their Taffy
    // styles can have changed: the conversion reads nothing but the computed values.
    let mut restyled: HashSet<DomId> = HashSet::new();
    // Of those, the ones whose values differ from the ones they had: stylo hands out new
    // computed values for elements a change did not reach, and only a real change can
    // reach what the display list draws.
    let mut value_restyled: Vec<DomId> = Vec::new();
    // Whether blitz-dom built boxes again below some node this frame: the tree changed, or
    // a `display`, `position` or text-shaping property did.
    let mut boxes_rebuilt = !state.initialized || tree_dirty;
    for (id, node) in doc.tree().iter() {
        if !node.flags.is_in_document() {
            continue;
        }
        let Some(primary) = node.primary_styles() else {
            continue;
        };
        let held: ServoArc<ComputedValues> = (*primary).clone();
        if state.initialized
            && state
                .computed_ptrs
                .get(&id)
                .is_some_and(|kept| ServoArc::ptr_eq(kept, &held))
        {
            continue;
        }
        // Stylo hands out new computed values for elements a change did not reach (a class
        // change can restyle much of the document to the values it had), so whether the
        // values themselves changed is decided by comparing them.
        let values_changed = !state.initialized
            || state
                .computed_ptrs
                .get(&id)
                .is_none_or(|kept| !same_computed_values(kept, &held));
        if values_changed {
            value_restyled.push(id);
        }
        state.computed_ptrs.insert(id, held);
        restyled.insert(id);

        let disp = primary.slow_clone_display();
        let pos = primary.slow_clone_position();
        if state.display_modes.insert(id, disp) != Some(disp) {
            if state.initialized {
                box_style_changed_nodes.insert(id);
            }
            boxes_rebuilt = true;
        }
        if state.positions.insert(id, pos) != Some(pos) {
            if state.initialized {
                box_style_changed_nodes.insert(id);
            }
            boxes_rebuilt = true;
        }
        let ts = (
            convert::text_style(&primary),
            convert::white_space(&primary),
            convert::text_align(&primary),
            convert::text_color(&primary),
            convert::text_decoration(doc, id),
        );
        if state.text_styles.get(&id) != Some(&ts) {
            if state.initialized {
                text_style_changed_nodes.insert(id);
                if state
                    .text_styles
                    .get(&id)
                    .is_some_and(|prev| prev.0 != ts.0 || prev.1 != ts.1)
                {
                    boxes_rebuilt = true;
                }
            }
            state.text_styles.insert(id, ts);
        }
    }

    note_styled!(if boxes_rebuilt {
        nodes_in_document(doc)
    } else {
        restyled.len()
    });

    // Box construction may have made new anonymous blocks and pseudo-elements, which are
    // not in the document, so their computed values are compared here by address as well.
    // A node whose computed values are the ones it had keeps the Taffy style it had.
    let mut style_changed_nodes = HashSet::new();
    let mut outside: Vec<(DomId, ServoArc<ComputedValues>)> = Vec::new();
    for (id, node) in doc.tree().iter() {
        let in_document = node.flags.is_in_document();
        if !in_document && node.layout_parent.get().is_none() {
            continue;
        }
        // A node that lost its computed values (under `display: none`) has no Taffy style,
        // as a table converted from scratch would not have one for it.
        if node.primary_styles().is_none() {
            if state.styles.remove(&id).is_some() {
                style_changed_nodes.insert(id);
            }
            continue;
        }
        if state.styles.contains_key(&id) {
            if in_document {
                if !restyled.contains(&id) {
                    continue;
                }
            } else if let Some(primary) = node.primary_styles()
                && state
                    .computed_ptrs
                    .get(&id)
                    .is_some_and(|kept| ServoArc::ptr_eq(kept, &*primary))
            {
                continue;
            }
        }
        if !in_document && let Some(primary) = node.primary_styles() {
            outside.push((id, (*primary).clone()));
        }
        let Some(style) = taffy_style(node) else {
            continue;
        };
        if state.styles.get(&id) != Some(&style) {
            state.styles.insert(id, style);
            style_changed_nodes.insert(id);
        }
    }
    state.computed_ptrs.extend(outside);

    // Build the set of nodes whose own layout cache must be invalidated:
    // dirty_nodes, dirty_children_nodes, nodes inside a dirty subtree, nodes whose Taffy,
    // box, text, or embedded-widget style changed, and all ancestors of those nodes.
    let mut invalidated = HashSet::new();
    let mut seeds = dirty_nodes.clone();
    seeds.extend(dirty_children_nodes.iter().copied());
    seeds.extend(box_style_changed_nodes.iter().copied());
    seeds.extend(style_changed_nodes.iter().copied());
    seeds.extend(text_style_changed_nodes.iter().copied());
    for &id in dirty_style_nodes {
        if doc.get_node(id).is_some_and(|n| widget_token(n).is_some()) {
            seeds.insert(id);
        }
    }

    // Include descendants of any seed in `dirty_nodes`, `box_style_changed_nodes` or
    // `text_style_changed_nodes`: a changed `display` or `position` rebuilds the boxes below.
    let mut stack: Vec<DomId> = dirty_nodes
        .iter()
        .chain(box_style_changed_nodes.iter())
        .chain(text_style_changed_nodes.iter())
        .copied()
        .collect();
    while let Some(id) = stack.pop() {
        if invalidated.insert(id)
            && let Some(node) = doc.get_node(id)
        {
            stack.extend(node.children.iter().copied());
            if let Some(layout_children) = node.layout_children.borrow().as_ref() {
                stack.extend(layout_children.iter().copied());
            }
        }
    }

    // Include all seeds and their DOM / layout ancestors up to root.
    for seed in seeds {
        let mut cur = Some(seed);
        while let Some(id) = cur {
            invalidated.insert(id);
            if let Some(node) = doc.get_node(id) {
                if let Some(el) = node.element_data()
                    && matches!(
                        el.name.local.as_ref(),
                        "ol" | "ul" | "table" | "thead" | "tbody" | "tfoot" | "tr"
                    )
                {
                    let mut sub: Vec<DomId> = node.children.iter().copied().collect();
                    while let Some(sub_id) = sub.pop() {
                        if invalidated.insert(sub_id)
                            && let Some(sub_node) = doc.get_node(sub_id)
                        {
                            sub.extend(sub_node.children.iter().copied());
                        }
                    }
                }
                cur = node.layout_parent.get().or(node.parent);
            } else {
                cur = None;
            }
        }
    }

    // A node blitz-dom made during this construction (an anonymous block, a pseudo-element)
    // has no saved layout: its cache is cleared below with the invalidated ones. With the
    // patch nothing is saved, and such a node is one no pass has laid out yet.
    let fresh: Vec<DomId> = doc
        .tree()
        .iter()
        .filter(|(id, node)| {
            #[cfg(not(feature = "patched-blitz"))]
            let unseen = !saved_layouts.contains_key(id);
            #[cfg(feature = "patched-blitz")]
            let unseen = {
                let _ = id;
                node.try_layout_data().is_none()
            };
            (node.flags.is_in_document() || node.layout_parent.get().is_some()) && unseen
        })
        .map(|(id, _)| id)
        .collect();
    if state.initialized {
        invalidated.extend(fresh);
        #[cfg(not(feature = "patched-blitz"))]
        for (id, saved) in saved_layouts {
            if invalidated.contains(&id) {
                continue;
            }
            if let Some(node) = doc.get_node_mut(id)
                && node.try_layout_data().is_some()
            {
                *node.cache_mut() = saved.cache;
                *node.unrounded_layout_mut() = saved.layout;
                *node.hoisted_children.borrow_mut() = saved.hoisted.into_iter().collect();
                node.oof_containing_block.set(saved.containing_block);
            }
        }
    }

    for &id in &invalidated {
        state.texts.texts.remove(&id);
    }
    state.restyled = value_restyled;
    state.text_restyled = text_style_changed_nodes.iter().copied().collect();
    state.boxes_rebuilt = boxes_rebuilt;
    state.initialized = true;
    invalidated
}

/// Whether two computed styles hold the same values, style struct by style struct. Every
/// struct stylo's servo build computes is compared, so no property can change unseen.
fn same_computed_values(
    a: &style::properties::ComputedValues,
    b: &style::properties::ComputedValues,
) -> bool {
    a.get_background() == b.get_background()
        && a.get_border() == b.get_border()
        && a.get_box() == b.get_box()
        && a.get_column() == b.get_column()
        && a.get_counters() == b.get_counters()
        && a.get_effects() == b.get_effects()
        && a.get_font() == b.get_font()
        && a.get_inherited_box() == b.get_inherited_box()
        && a.get_inherited_svg() == b.get_inherited_svg()
        && a.get_inherited_table() == b.get_inherited_table()
        && a.get_inherited_text() == b.get_inherited_text()
        && a.get_inherited_ui() == b.get_inherited_ui()
        && a.get_list() == b.get_list()
        && a.get_margin() == b.get_margin()
        && a.get_outline() == b.get_outline()
        && a.get_padding() == b.get_padding()
        && a.get_position() == b.get_position()
        && a.get_svg() == b.get_svg()
        && a.get_table() == b.get_table()
        && a.get_text() == b.get_text()
        && a.get_ui() == b.get_ui()
}

/// Counts `nodes` styled by a pass outside this module, for the work counters the
/// `frame-phases` feature keeps.
pub(crate) fn note_styled_nodes(nodes: usize) {
    #[cfg(not(feature = "frame-phases"))]
    let _ = nodes;
    note_styled!(nodes);
}

/// Lays the document out at its current viewport. Returns the text measured on the way,
/// keyed by the inline formatting context that holds it, and the list markers that are
/// drawn on their own.
pub(crate) fn run_layout(doc: &mut BaseDocument, measurer: &mut dyn TextMeasurer) -> MeasuredTexts {
    let mut laid_out = run_layout_pass(doc, measurer, None, None);
    // A measurer that answers from outside the pass (the renderer) is given the questions
    // the pass asked, all at once, and the page is laid out again with its answers. The
    // answers are kept, so the second pass asks nothing new unless a width moved.
    for _ in 0..MAX_SETTLE_PASSES {
        if !measurer.settle() {
            break;
        }
        laid_out = run_layout_pass(doc, measurer, None, None);
    }
    laid_out
}

/// Incremental counterpart to [`run_layout`] that preserves Taffy caches and measured text
/// runs on clean subtrees.
pub(crate) fn run_layout_incremental(
    doc: &mut BaseDocument,
    measurer: &mut dyn TextMeasurer,
    state: &mut LayoutState,
    invalidated: &HashSet<DomId>,
) {
    let viewport = doc.viewport();
    let vp_key = (
        viewport.window_size.0,
        viewport.window_size.1,
        viewport.scale().to_bits(),
    );
    let vp_changed = state.viewport != Some(vp_key);
    state.viewport = Some(vp_key);

    if !vp_changed && invalidated.is_empty() {
        return;
    }

    let filter = if vp_changed { None } else { Some(invalidated) };
    let mut laid_out = run_layout_pass(doc, measurer, filter, Some(&state.styles));
    for _ in 0..MAX_SETTLE_PASSES {
        if !measurer.settle() {
            break;
        }
        laid_out = run_layout_pass(doc, measurer, filter, Some(&state.styles));
    }
    for (id, measured) in laid_out.texts {
        state.texts.texts.insert(id, measured);
    }
    state.texts.markers = laid_out.markers;
    state.texts.alts = laid_out.alts;
    // Prune any text entries for nodes that are no longer in the document.
    state
        .texts
        .texts
        .retain(|&id, _| doc.get_node(id).is_some());
    state.styles.retain(|&id, _| doc.get_node(id).is_some());
    state
        .computed_ptrs
        .retain(|&id, _| doc.get_node(id).is_some());
    state
        .text_styles
        .retain(|&id, _| doc.get_node(id).is_some());
    state
        .display_modes
        .retain(|&id, _| doc.get_node(id).is_some());
    state.positions.retain(|&id, _| doc.get_node(id).is_some());
}

/// How many times a layout is repeated with the answers the measurer learned from the last
/// pass. Answers are cached, so a page settles after one or two.
const MAX_SETTLE_PASSES: usize = 3;

/// `base` is the Taffy style of every node as [`taffy_styles`] would convert it, when the
/// caller keeps such a table up to date (the incremental path); otherwise it is converted
/// here.
fn run_layout_pass(
    doc: &mut BaseDocument,
    measurer: &mut dyn TextMeasurer,
    invalidated: Option<&HashSet<DomId>>,
    base: Option<&TaffyStyles>,
) -> MeasuredTexts {
    // No size blitz-dom measured with Parley may answer for a node this pass measures.
    match invalidated {
        Some(dirty) => {
            for &id in dirty {
                if let Some(node) = doc.get_node_mut(id) {
                    clear_cache(node);
                }
            }
        }
        None => {
            let ids: Vec<DomId> = doc.tree().iter().map(|(id, _)| id).collect();
            for id in ids {
                if let Some(node) = doc.get_node_mut(id) {
                    clear_cache(node);
                }
            }
        }
    }

    let viewport = doc.viewport();
    let scale = viewport.scale();
    let width = viewport.window_size.0 as f32 / scale;
    let height = viewport.window_size.1 as f32 / scale;
    let root = taffy_node_id(doc.root_element().id);
    let converted;
    let base = match base {
        Some(base) => base,
        None => {
            converted = taffy_styles(doc);
            &converted
        }
    };
    let mut styles = PassStyles::new(base);
    size_selects_in_lines(doc, &mut styles, measurer);
    size_widgets(doc, &mut styles);
    size_image_fallbacks(doc, &mut styles, measurer);
    clear_sticky_insets(doc, &mut styles);

    let mut texts = HashMap::new();
    let mut tree = MeasuredTree {
        doc: &mut *doc,
        base: styles.base,
        written: &mut styles.written,
        default_style: Style::DEFAULT,
        measurer: &mut *measurer,
        texts: &mut texts,
    };
    compute_root_layout(
        &mut tree,
        root,
        Size {
            width: AvailableSpace::Definite(width),
            height: AvailableSpace::Definite(height),
        },
    );
    tree.place_fixed_boxes(root, Size { width, height });
    round_layout(&mut tree, root);
    tree.rebase_out_of_flow_locations(root);
    let markers = measure_markers(doc, styles.view(), measurer, &texts);
    let alts = measure_alts(doc, styles.view(), measurer);
    MeasuredTexts {
        texts,
        markers,
        alts,
    }
}

/// The attribute that marks an element as the place of a Compose widget.
pub(crate) const WIDGET_ATTRIBUTE: &str = "data-compose-widget";

/// The attribute that marks an element as a list whose rows the renderer asks for, with the
/// number of rows in the whole list.
pub(crate) const LAZY_ROWS_ATTRIBUTE: &str = "data-compose-lazy-rows";

/// The attributes of the box around one row of such a list: the row's place in the whole
/// list, and the name it keeps when its place changes.
pub(crate) const LAZY_INDEX_ATTRIBUTE: &str = "data-compose-lazy-index";
pub(crate) const LAZY_KEY_ATTRIBUTE: &str = "data-compose-lazy-key";

fn widget_attr_name() -> LocalName {
    thread_local! {
        static NAME: LocalName = LocalName::from(WIDGET_ATTRIBUTE);
    }
    NAME.with(Clone::clone)
}

/// The token of the widget an element stands for, if it is the place of one.
pub(crate) fn widget_token(node: &Node) -> Option<u32> {
    node.attr(widget_attr_name())?.parse().ok()
}

/// Gives each widget's place the size the renderer measured for it.
///
/// A widget is a box whose content blitz-dom knows nothing about, so its intrinsic size
/// is the renderer's. It goes into the Taffy style as a length, on each axis the page left
/// `auto`, before the tree is laid out. Written there rather than answered from a leaf
/// callback, because an inline formatting context that holds the box is laid out by
/// blitz-dom, which reads the box's size from its style. A widget the renderer has not
/// measured yet keeps its `auto` size, and the page is laid out again once it has.
fn size_widgets(doc: &mut BaseDocument, styles: &mut PassStyles<'_>) {
    let widget_ids: Vec<(DomId, u32)> = doc
        .tree()
        .iter()
        .filter(|(_, node)| node.flags.is_in_document())
        .filter_map(|(id, node)| Some((id, widget_token(node)?)))
        .collect();
    for (id, token) in widget_ids {
        if let Some(style) = styles.get(&id) {
            crate::html_widget::note_auto_axes(
                token,
                (
                    style.size.width == Dimension::auto(),
                    style.size.height == Dimension::auto(),
                ),
            );
        }
        let Some((width, height)) = crate::html_widget::size_of(token, id) else {
            continue;
        };
        let Some(style) = styles.get_mut(&id) else {
            continue;
        };
        let padding = style.padding.resolve_or_zero(None, resolve_calc_value);
        let border = style.border.resolve_or_zero(None, resolve_calc_value);
        let (extra_x, extra_y) = match style.box_sizing {
            BoxSizing::BorderBox => (
                padding.left + padding.right + border.left + border.right,
                padding.top + padding.bottom + border.top + border.bottom,
            ),
            BoxSizing::ContentBox => (0.0, 0.0),
        };
        if style.size.width == Dimension::auto() {
            style.size.width = Dimension::length(width + extra_x);
        }
        if style.size.height == Dimension::auto() {
            style.size.height = Dimension::length(height + extra_y);
        }
        if let Some(node) = doc.get_node_mut(id) {
            clear_cache(node);
        }
    }
}

/// How far past the room beside the icon the alt text may reach and still be laid out on
/// the icon's line. Layout rounds box edges to whole pixels, so a box sized to the icon and
/// the text can come out a fraction narrower than the two.
const ALT_FIT_SLOP: f32 = 1.0;

/// A size the stylesheet gives an `<img>`, as the Taffy dimension blitz-dom writes for it.
/// `None` for one this cannot write back (`calc()`, the intrinsic keywords), which is left
/// as whatever is in the Taffy style already.
fn css_dimension(size: &StyloSize) -> Option<Dimension> {
    match size {
        StyloSize::Auto => Some(Dimension::auto()),
        StyloSize::LengthPercentage(length) => {
            let length = &length.0;
            if let Some(px) = length.to_length() {
                Some(Dimension::length(px.px()))
            } else {
                length
                    .to_percentage()
                    .map(|percentage| Dimension::percent(percentage.0))
            }
        }
        _ => None,
    }
}

/// The size a `width` or `height` attribute gives an `<img>`, read as HTML reads a
/// dimension attribute: a number, then `%` for a percentage, and anything after that
/// ignored (`40`, `40px`, `50%`). `None` when the value does not start with a number.
fn attribute_dimension(value: &str) -> Option<Dimension> {
    let value = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let digits = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    let mut end = digits;
    if let Some(fraction) = value[digits..].strip_prefix('.') {
        let places = fraction
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(fraction.len());
        if places > 0 {
            end = digits + 1 + places;
        }
    }
    if digits == 0 {
        return None;
    }
    let number: f32 = value[..end].parse().ok()?;
    Some(if value[end..].starts_with('%') {
        Dimension::percent(number / 100.0)
    } else {
        Dimension::length(number)
    })
}

/// How the alt text of a broken image sits in a content box `width` wide: on the icon's
/// line when it fits beside the icon, below the icon wrapped at `width` when it does not.
/// Returns the text's offset from the content box, its metrics and the width it was wrapped
/// at.
fn place_alt(
    measurer: &mut dyn TextMeasurer,
    text: &str,
    style: &TextStyle,
    width: Option<f32>,
) -> ((f32, f32), TextMetrics, Option<f32>) {
    let line = measurer.measure(&TextMeasureRequest {
        text,
        style,
        width: WidthConstraint::MaxContent,
        white_space: TextWhiteSpace::NOWRAP,
    });
    match width {
        Some(width) if BROKEN_IMAGE_ICON + line.width > width + ALT_FIT_SLOP => {
            let wrapped = measurer.measure(&TextMeasureRequest {
                text,
                style,
                width: WidthConstraint::AtMost(width.max(0.0)),
                white_space: TextWhiteSpace::NORMAL,
            });
            ((0.0, BROKEN_IMAGE_ICON), wrapped, Some(width.max(0.0)))
        }
        _ => ((BROKEN_IMAGE_ICON, 0.0), line, None),
    }
}

/// Sizes every `<img>` that is drawn as a broken image by the icon and alt text it shows,
/// as Chromium does, and gives every other `<img>` back the size its stylesheet says.
///
/// An image with no natural size and a non-empty `alt` is not a picture but a box of text:
/// on each axis its CSS leaves `auto` it is as wide as the icon and the text beside it and
/// as tall as the line, or as the icon and the lines below it when the text does not fit
/// beside the icon. An image that stays `display: inline` is a run of text, which CSS gives
/// no width or height, so Chromium sets both back to `auto` and so does this. The size goes
/// into the Taffy style as a length, as [`size_widgets`] does, and is taken off again once
/// the image has a natural size or stands for nothing.
fn size_image_fallbacks(
    doc: &mut BaseDocument,
    styles: &mut PassStyles<'_>,
    measurer: &mut dyn TextMeasurer,
) {
    let images: Vec<DomId> = doc
        .tree()
        .iter()
        .filter(|(_, node)| node.flags.is_in_document() && img_src(node).is_some())
        .map(|(id, _)| id)
        .collect();
    for id in images {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        let Some(computed) = node.primary_styles() else {
            continue;
        };
        let position = computed.get_position();
        let css = Size {
            width: css_dimension(&position.width),
            height: css_dimension(&position.height),
        };
        let inline = computed.slow_clone_display() == StyloDisplay::Inline;
        let text_style = convert::text_style(&computed);
        drop(computed);

        let target = match fallback_alt(node) {
            None => css,
            Some(alt) => {
                let Some(style) = styles.get(&id) else {
                    continue;
                };
                let padding = style.padding.resolve_or_zero(None, resolve_calc_value);
                let border = style.border.resolve_or_zero(None, resolve_calc_value);
                let (extra_x, extra_y) = match style.box_sizing {
                    BoxSizing::BorderBox => (
                        padding.left + padding.right + border.left + border.right,
                        padding.top + padding.bottom + border.top + border.bottom,
                    ),
                    BoxSizing::ContentBox => (0.0, 0.0),
                };
                // The axes the stylesheet sizes, as Taffy dimensions; `None` for `auto`. The
                // `width` and `height` attributes size an axis the stylesheet leaves `auto`:
                // blitz-dom reads them when it sizes a replaced element rather than mapping
                // them to CSS, and a size written here would override them.
                let given = |dimension: Option<Dimension>, attribute: &str| match dimension {
                    _ if inline => None,
                    Some(dimension) if dimension.is_auto() => node
                        .element_data()
                        .and_then(|element| element.attr(local(attribute)))
                        .and_then(attribute_dimension)
                        .map(Some),
                    Some(dimension) => Some(Some(dimension)),
                    None => Some(None),
                };
                let given_width = given(css.width, "width");
                let given_height = given(css.height, "height");
                // The content width the text is laid out in, when it is known before layout.
                let content_width = match given_width {
                    Some(Some(dimension)) => dimension
                        .into_option()
                        .map(|width| (width - extra_x).max(0.0)),
                    Some(None) => None,
                    None => {
                        let line = measurer.measure(&TextMeasureRequest {
                            text: &alt,
                            style: &text_style,
                            width: WidthConstraint::MaxContent,
                            white_space: TextWhiteSpace::NOWRAP,
                        });
                        Some(BROKEN_IMAGE_ICON + line.width)
                    }
                };
                let ((_, y), metrics, _) = place_alt(measurer, &alt, &text_style, content_width);
                let content_height = (y + metrics.height).max(BROKEN_IMAGE_ICON);
                Size {
                    width: match given_width {
                        Some(dimension) => dimension,
                        None => content_width.map(|width| Dimension::length(width + extra_x)),
                    },
                    height: match given_height {
                        Some(dimension) => dimension,
                        None => Some(Dimension::length(content_height + extra_y)),
                    },
                }
            }
        };

        let Some(style) = styles.get_mut(&id) else {
            continue;
        };
        let mut changed = false;
        if let Some(width) = target.width
            && style.size.width != width
        {
            style.size.width = width;
            changed = true;
        }
        if let Some(height) = target.height
            && style.size.height != height
        {
            style.size.height = height;
            changed = true;
        }
        if changed && let Some(node) = doc.get_node_mut(id) {
            clear_cache(node);
        }
    }
}

/// Lays out the alt text of every `<img>` drawn as a broken image in the content box layout
/// gave it.
fn measure_alts(
    doc: &BaseDocument,
    styles: StylesView<'_>,
    measurer: &mut dyn TextMeasurer,
) -> HashMap<DomId, MeasuredAlt> {
    let mut alts = HashMap::new();
    for (id, node) in doc.tree().iter() {
        if !node.flags.is_in_document()
            || styles
                .get(&id)
                .is_none_or(|style| style.display == Display::None)
        {
            continue;
        }
        let Some(alt) = fallback_alt(node) else {
            continue;
        };
        let Some((style, color)) = node
            .primary_styles()
            .map(|style| (convert::text_style(&style), convert::text_color(&style)))
        else {
            continue;
        };
        let layout = node.final_layout();
        let content_width = (layout.size.width
            - layout.padding.left
            - layout.padding.right
            - layout.border.left
            - layout.border.right)
            .max(0.0);
        let ((x, y), metrics, wrap_width) = place_alt(measurer, &alt, &style, Some(content_width));
        alts.insert(
            id,
            MeasuredAlt {
                text: MeasuredText {
                    owner: id,
                    text: alt,
                    style,
                    color,
                    align: TextAlign::Start,
                    decoration: TextDecoration::default(),
                    metrics,
                    wrap_width,
                    marker_prefix: 0,
                    spans: Vec::new(),
                },
                x,
                y,
            },
        );
    }
    alts
}

/// Measures the list markers that are drawn on their own: the marker of every item whose
/// `list-style-position` is `outside`, and an inside marker of an item that has no inline
/// text to put it in front of. An inside marker of an item with text is the start of that
/// text (see [`prepare_inline`]); it is kept here only when it is a shape, which is drawn
/// over the place its character keeps in the text.
fn measure_markers(
    doc: &BaseDocument,
    styles: StylesView<'_>,
    measurer: &mut dyn TextMeasurer,
    texts: &HashMap<DomId, MeasuredText>,
) -> HashMap<DomId, MeasuredMarker> {
    let mut markers = HashMap::new();
    for (id, node) in doc.tree().iter() {
        if !node.flags.is_in_document() {
            continue;
        }
        if node.element_data().is_none()
            || styles
                .get(&id)
                .is_none_or(|style| style.display == Display::None)
        {
            continue;
        }
        let Some(marker) = list::marker(doc, id) else {
            continue;
        };
        let in_text = marker.inside && (texts.contains_key(&id) || node.flags.is_inline_root());
        // Only a text the measurer sized carries the marker the shape stands in for.
        if in_text && (marker.symbol.is_none() || !texts.contains_key(&id)) {
            continue;
        }
        let Some((style, color)) = node
            .primary_styles()
            .map(|style| (convert::text_style(&style), convert::text_color(&style)))
        else {
            continue;
        };
        let mut measure = |text: &str| {
            measurer.measure(&TextMeasureRequest {
                text,
                style: &style,
                width: WidthConstraint::MaxContent,
                white_space: TextWhiteSpace::NOWRAP,
            })
        };
        let metrics = measure(&marker.text);
        // The width of a space, as the difference one makes between two words.
        let gap = (measure("a b").width - measure("ab").width).max(0.0);
        // The font's ascent: where the first baseline falls in a line of the font's own
        // height, with no leading around it.
        let ascent = if marker.symbol.is_some() {
            let normal = TextStyle {
                line_height: TextLineHeight::Normal,
                ..style.clone()
            };
            measurer
                .measure(&TextMeasureRequest {
                    text: &marker.text,
                    style: &normal,
                    width: WidthConstraint::MaxContent,
                    white_space: TextWhiteSpace::NOWRAP,
                })
                .first_baseline
                .round()
        } else {
            0.0
        };
        markers.insert(
            id,
            MeasuredMarker {
                text: MeasuredText {
                    owner: id,
                    text: marker.text,
                    style: style.clone(),
                    color,
                    align: TextAlign::Start,
                    decoration: TextDecoration::default(),
                    metrics,
                    wrap_width: None,
                    marker_prefix: 0,
                    spans: Vec::new(),
                },
                gap,
                inside: marker.inside,
                symbol: marker.symbol,
                ascent,
                in_text,
            },
        );
    }
    markers
}

/// Text in an inline formatting context that the measurer can size on its own.
#[derive(Clone, Debug)]
struct PreparedText {
    owner: DomId,
    /// As drawn: white space collapsed and `text-transform` applied.
    text: String,
    style: TextStyle,
    color: Rgba,
    decoration: TextDecoration,
    align: TextAlign,
    white_space: TextWhiteSpace,
    /// Bytes at the start of `text` that are an inside list marker.
    marker_prefix: usize,
    /// Where the text differs from its own style: a bold phrase, a link. In bytes of `text`.
    spans: Vec<SpanRun>,
}

enum Route {
    Hidden,
    /// A `<select>`, sized from its options.
    Select,
    /// Lay this subtree out with blitz-dom's own implementation.
    Blitz,
    /// A box sized by its Taffy style alone, with no content: a broken `<img>` whose size
    /// [`size_image_fallbacks`] wrote, which blitz-dom would size from its computed values.
    Leaf,
    /// An inline formatting context sized by the measurer. `None` when it holds no text.
    Measured(Option<PreparedText>),
    Block,
    Flex,
    Grid,
}

struct MeasuredTree<'a> {
    doc: &'a mut BaseDocument,
    /// The Taffy style of every node, as [`taffy_styles`] made them.
    base: &'a TaffyStyles,
    /// The styles of the nodes this pass has written sizes into, which stand in for theirs
    /// in `base`.
    written: &'a mut TaffyStyles,
    /// The style of a node with no computed values, which Taffy never lays out.
    default_style: Style<Atom>,
    measurer: &'a mut dyn TextMeasurer,
    texts: &'a mut HashMap<DomId, MeasuredText>,
}

impl MeasuredTree<'_> {
    fn node(&self, id: NodeId) -> &Node {
        self.doc
            .get_node(dom_node_id(id))
            .expect("Taffy only visits nodes the document lists as layout children")
    }

    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        self.doc
            .get_node_mut(dom_node_id(id))
            .expect("Taffy only visits nodes the document lists as layout children")
    }

    /// The Taffy style the pass lays `id` out with.
    pub(super) fn style(&self, id: NodeId) -> &Style<Atom> {
        self.style_of(dom_node_id(id))
    }

    fn style_of(&self, id: DomId) -> &Style<Atom> {
        let written = if self.written.is_empty() {
            None
        } else {
            self.written.get(&id)
        };
        written
            .or_else(|| self.base.get(&id))
            .unwrap_or(&self.default_style)
    }

    /// The Taffy style of `id`, to write a measured size into. A node with no style of its
    /// own (which Taffy never lays out) is given the default one.
    fn style_mut(&mut self, id: NodeId) -> &mut Style<Atom> {
        let id = dom_node_id(id);
        let base = self.base;
        self.written
            .entry(id)
            .or_insert_with(|| base.get(&id).cloned().unwrap_or_default())
    }

    fn display_of(&self, id: DomId) -> Display {
        self.style_of(id).display
    }

    fn route(&self, id: DomId) -> Route {
        let Some(node) = self.doc.get_node(id) else {
            return Route::Hidden;
        };
        match &node.data {
            NodeData::Document(_) => Route::Block,
            NodeData::Element(element) | NodeData::AnonymousBlock(element) => {
                let tag: &str = &element.name.local;
                if tag == "select" && matches!(node.data, NodeData::Element(_)) {
                    return match self.display_of(id) {
                        Display::None => Route::Hidden,
                        _ => Route::Select,
                    };
                }
                if tag == "img"
                    && matches!(node.data, NodeData::Element(_))
                    && fallback_alt(node).is_some()
                {
                    return match self.display_of(id) {
                        Display::None => Route::Hidden,
                        _ => Route::Leaf,
                    };
                }
                // Replaced elements and form controls: blitz-dom sizes them from their
                // attributes and image data, with no text measurement to replace.
                if matches!(tag, "textarea" | "input" | "img" | "canvas" | "svg")
                    || node.flags.is_table_root()
                {
                    return Route::Blitz;
                }
                if node.flags.is_inline_root() {
                    return match prepare_inline(&*self.doc, id) {
                        Some(prepared) => Route::Measured(prepared),
                        None => Route::Blitz,
                    };
                }
                match self.display_of(id) {
                    Display::Block | Display::FlowRoot => Route::Block,
                    Display::Flex => Route::Flex,
                    Display::Grid => Route::Grid,
                    Display::None => Route::Hidden,
                }
            }
            _ => Route::Hidden,
        }
    }

    /// A `<select>` as one box: its content is as wide as the widest option's label plus
    /// [`SELECT_INDICATOR_WIDTH`], and as tall as one line of it.
    fn compute_select(&mut self, id: DomId, inputs: LayoutInput) -> LayoutOutput {
        let style = self.style_of(id).clone();
        let content = select_content_size(&*self.doc, id, &mut *self.measurer);
        compute_leaf_layout(inputs, &style, resolve_calc_value, |_, _| content)
    }

    /// Sizes embedded inline boxes (buttons, images, inline-blocks, selects, widgets) inside
    /// an inline formatting context before blitz-dom lays out the line, so their children and
    /// text runs are measured by this tree and recorded in measured texts.
    ///
    /// blitz-dom 0.3 reads an inline box's style from stylo, not from the Taffy styles this
    /// pass writes sizes into, so the sizes reach its line only through the layout cache the
    /// two share: each box is laid out here with exactly the inputs blitz-dom's inline layout
    /// (`compute_inline_layout_inner` and `inline_box_inputs` in its `layout/inline/layout.rs`)
    /// then asks for, and blitz-dom's request hits the entry this left.
    fn pre_measure_inline_boxes(&mut self, node_id: NodeId, inputs: LayoutInput) {
        let id = dom_node_id(node_id);
        let Some(node) = self.doc.get_node(id) else {
            return;
        };
        if !node.flags.is_inline_root() {
            return;
        }
        let Some(element) = node.element_data() else {
            return;
        };
        let Some(layout) = element.inline_layout_data.as_ref() else {
            return;
        };
        let boxes: Vec<DomId> = layout
            .layout
            .inline_boxes()
            .map(|ibox| DomId::from_u64(ibox.id))
            .collect();
        if boxes.is_empty() {
            return;
        }
        let is_anonymous = node.is_anonymous();
        let Some(child_inputs) = inline_child_inputs(&blitz_style(node), inputs, is_anonymous)
        else {
            return;
        };
        for box_id in boxes {
            let Some(box_node) = self.doc.get_node(box_id) else {
                continue;
            };
            let Some(computed) = box_node.primary_styles() else {
                continue;
            };
            let floated = computed.slow_clone_float() != style::values::computed::Float::None;
            let box_style = stylo_taffy::to_taffy_style(&computed);
            drop(computed);
            if box_style.position.is_out_of_flow() || floated {
                continue;
            }
            let margin = box_style
                .margin
                .resolve_or_zero(inputs.parent_size, resolve_calc_value);
            let box_inputs = inline_box_inputs(box_style.size.width, margin, child_inputs);
            #[cfg(feature = "patched-blitz")]
            self.compute_child_layout(taffy_node_id(box_id), box_inputs);
            // Without the workspace's patch, blitz-dom measures a box on a line with a
            // measuring request, and Taffy's cache keeps only the size of a measurement: the
            // entry left here would come back without the box's baseline, and the line would
            // grow by its descent. So a box with a baseline is left for blitz-dom to measure
            // itself, with every cache under it, as it does when it lays the line out alone.
            // Slower, but the line comes out right. The patch lays boxes out in full instead,
            // which the cache keeps whole.
            #[cfg(not(feature = "patched-blitz"))]
            {
                let output = self.compute_child_layout(taffy_node_id(box_id), box_inputs);
                if inputs.run_mode == RunMode::ComputeSize
                    && (output.baselines.first.is_some() || output.baselines.last.is_some())
                {
                    self.clear_subtree_caches(box_id);
                }
            }
        }
    }

    /// Forgets every size cached for `root` and everything laid out under it.
    #[cfg(not(feature = "patched-blitz"))]
    fn clear_subtree_caches(&mut self, root: DomId) {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(node) = self.doc.get_node_mut(id) else {
                continue;
            };
            clear_cache(node);
            if let Some(children) = node.layout_children.borrow().as_ref() {
                stack.extend(children.iter().copied());
            }
            stack.extend(node.children.iter().copied());
            stack.extend(node.before());
            stack.extend(node.after());
        }
    }

    /// Measures every inline formatting context inside a table that blitz-dom laid out on
    /// its own, at the content width the table gave its box.
    ///
    /// blitz-dom's `TableTreeWrapper` walks a table's cells through `BaseDocument` rather
    /// than this tree, so `compute_measured` never sees them. On targets where Parley has no
    /// system fonts (`wasm32-unknown-unknown`), blitz-dom shapes zero glyph runs for those
    /// cells and the display list would have no text to draw. Measuring each inline root in
    /// the table subtree after the table's final pass records its `MeasuredText` with the
    /// caller's [`TextMeasurer`], at the cell's settled content width.
    fn measure_table_texts(&mut self, table_id: DomId) {
        let mut stack = vec![table_id];
        while let Some(id) = stack.pop() {
            let Some(node) = self.doc.get_node(id) else {
                continue;
            };
            if self.display_of(id) == Display::None {
                continue;
            }
            if id != table_id && node.flags.is_table_root() {
                continue;
            }
            let children: Vec<DomId> = node.children.iter().copied().collect();
            if node.flags.is_inline_root() {
                let layout = *node.unrounded_layout();
                let content_width = (layout.size.width
                    - layout.padding.left
                    - layout.padding.right
                    - layout.border.left
                    - layout.border.right)
                    .max(0.0);
                if let Some(Some(prepared)) = prepare_inline(&*self.doc, id) {
                    let constraint = if !prepared.white_space.wrap {
                        WidthConstraint::MaxContent
                    } else {
                        WidthConstraint::AtMost(content_width)
                    };
                    let mut metrics = self.measurer.measure_spans(
                        &TextMeasureRequest {
                            text: &prepared.text,
                            style: &prepared.style,
                            width: constraint,
                            white_space: prepared.white_space,
                        },
                        &prepared.spans,
                    );
                    if let (TextAlign::Justify, WidthConstraint::AtMost(width)) =
                        (prepared.align, constraint)
                        && metrics.line_count > 1
                        && !prepared.text.contains('\n')
                    {
                        metrics.width = metrics.width.max(width);
                    }
                    let wrap_width = match constraint {
                        WidthConstraint::AtMost(width) => Some(width),
                        WidthConstraint::MinContent => Some(metrics.width),
                        WidthConstraint::MaxContent => None,
                    };
                    self.texts.insert(
                        id,
                        MeasuredText {
                            owner: prepared.owner,
                            text: prepared.text,
                            style: prepared.style,
                            color: prepared.color,
                            decoration: prepared.decoration,
                            align: prepared.align,
                            metrics,
                            wrap_width,
                            marker_prefix: prepared.marker_prefix,
                            spans: prepared.spans,
                        },
                    );
                }
            }
            stack.extend(children);
        }
    }

    /// Rewrites the final location of every absolutely positioned box under `root` to be
    /// relative to its layout parent, as every other box's is. Runs after [`round_layout`].
    ///
    /// Taffy 0.16 lays an out-of-flow box out from its containing block, and its location
    /// (unrounded and final) is relative to that block's border box. The display list and
    /// the rest of the crate add up final locations along layout parents, so the final
    /// location is moved into the parent's coordinates here: the containing block's place on
    /// the page, plus the location, less the parent's place on the page. The unrounded
    /// layout keeps Taffy's meaning, so a cached layout is not rewritten twice. A fixed box
    /// keeps its location, which is in viewport coordinates (no element claims a fixed box
    /// here, so its containing block is the root).
    fn rebase_out_of_flow_locations(&mut self, root: NodeId) {
        let root = dom_node_id(root);
        // Each box's border-box origin on the page, before it is rewritten.
        let mut origins: HashMap<DomId, Point<f32>> = HashMap::new();
        let mut stack: Vec<(DomId, Point<f32>)> = vec![(root, Point { x: 0.0, y: 0.0 })];
        let mut rewrites: Vec<(DomId, Point<f32>)> = Vec::new();
        while let Some((id, parent_origin)) = stack.pop() {
            let Some(node) = self.doc.get_node(id) else {
                continue;
            };
            let Some(layout) = node.try_layout_data().map(|data| data.final_layout) else {
                continue;
            };
            let style = self.style_of(id);
            let out_of_flow = style.display != Display::None && style.position.is_out_of_flow();
            let containing_block = node
                .oof_containing_block
                .get()
                .filter(|_| out_of_flow && !is_fixed(node));
            let origin = if out_of_flow && is_fixed(node) {
                Point {
                    x: layout.location.x,
                    y: layout.location.y,
                }
            } else if let Some(block) = containing_block {
                let block_origin = origins
                    .get(&block)
                    .copied()
                    .unwrap_or(Point { x: 0.0, y: 0.0 });
                let origin = Point {
                    x: block_origin.x + layout.location.x,
                    y: block_origin.y + layout.location.y,
                };
                rewrites.push((
                    id,
                    Point {
                        x: origin.x - parent_origin.x,
                        y: origin.y - parent_origin.y,
                    },
                ));
                origin
            } else {
                Point {
                    x: parent_origin.x + layout.location.x,
                    y: parent_origin.y + layout.location.y,
                }
            };
            origins.insert(id, origin);
            if let Some(children) = node.layout_children.borrow().as_ref() {
                for &child in children.iter().rev() {
                    stack.push((child, origin));
                }
            }
        }
        for (id, location) in rewrites {
            if let Some(node) = self.doc.get_node_mut(id) {
                node.final_layout_mut().location = location;
            }
        }
    }

    /// Sizes and places every `position: fixed` box under `root` against the viewport,
    /// outer boxes before the boxes inside them. A fixed box's location is written in
    /// viewport coordinates.
    ///
    /// The insets, sizes, margins, padding and borders resolve against the viewport, as
    /// they do against any containing block, by the rules Taffy applies to absolutely
    /// positioned boxes. On an axis where both insets are `auto` the box stays where it
    /// would have been in flow (its static position). Taffy 0.16 positions a fixed box
    /// itself, against the root, so its location already is that static position in
    /// viewport coordinates (without the `transform` of any ancestor) and is kept.
    fn place_fixed_boxes(&mut self, root: NodeId, viewport: Size<f32>) {
        let mut fixed = Vec::new();
        let styles = StylesView {
            base: self.base,
            written: &*self.written,
        };
        collect_fixed(&*self.doc, styles, dom_node_id(root), &mut fixed);
        for id in fixed {
            self.place_fixed(taffy_node_id(id), viewport, Point { x: 0.0, y: 0.0 });
        }
    }

    fn place_fixed(&mut self, node: NodeId, viewport: Size<f32>, static_origin: Point<f32>) {
        let calc = resolve_calc_value;
        let style = self.style(node).clone();
        let current = *self.node(node).unrounded_layout();
        let (width, height) = (viewport.width, viewport.height);

        let left = style.inset.left.resolve_to_option(width, calc);
        let right = style.inset.right.resolve_to_option(width, calc);
        let top = style.inset.top.resolve_to_option(height, calc);
        let bottom = style.inset.bottom.resolve_to_option(height, calc);
        // Margins and padding resolve against the containing block's width on both axes.
        let margin = Rect {
            left: style.margin.left.resolve_to_option(width, calc),
            right: style.margin.right.resolve_to_option(width, calc),
            top: style.margin.top.resolve_to_option(width, calc),
            bottom: style.margin.bottom.resolve_to_option(width, calc),
        };
        let padding = style.padding.resolve_or_zero(Some(width), calc);
        let border = style.border.resolve_or_zero(Some(width), calc);
        let insets_x = padding.left + padding.right + border.left + border.right;
        let insets_y = padding.top + padding.bottom + border.top + border.bottom;
        let (adjust_x, adjust_y) = match style.box_sizing {
            BoxSizing::ContentBox => (insets_x, insets_y),
            BoxSizing::BorderBox => (0.0, 0.0),
        };

        let resolve = |dimension: Dimension, basis: f32, adjust: f32| {
            MaybeResolve::<Option<f32>, Option<f32>>::maybe_resolve(dimension, Some(basis), calc)
                .map(|length| length + adjust)
        };
        let min_width = resolve(style.min_size.width.into(), width, adjust_x)
            .unwrap_or(0.0)
            .max(insets_x);
        let min_height = resolve(style.min_size.height.into(), height, adjust_y)
            .unwrap_or(0.0)
            .max(insets_y);
        let max_width = resolve(style.max_size.width.into(), width, adjust_x);
        let max_height = resolve(style.max_size.height.into(), height, adjust_y);
        let clamp = |value: f32, min: f32, max: Option<f32>| {
            max.map_or(value, |max| value.min(max)).max(min)
        };

        let mut known = Size {
            width: resolve(style.size.width, width, adjust_x)
                .map(|value| clamp(value, min_width, max_width)),
            height: resolve(style.size.height, height, adjust_y)
                .map(|value| clamp(value, min_height, max_height)),
        };
        if let (None, Some(left), Some(right)) = (known.width, left, right) {
            let stretched =
                width - margin.left.unwrap_or(0.0) - margin.right.unwrap_or(0.0) - left - right;
            known.width = Some(clamp(stretched.max(0.0), min_width, max_width));
        }
        if let (None, Some(top), Some(bottom)) = (known.height, top, bottom) {
            let stretched =
                height - margin.top.unwrap_or(0.0) - margin.bottom.unwrap_or(0.0) - top - bottom;
            known.height = Some(clamp(stretched.max(0.0), min_height, max_height));
        }
        if let Some(ratio) = style.aspect_ratio {
            match (known.width, known.height) {
                (Some(known_width), None) => known.height = Some(known_width / ratio),
                (None, Some(known_height)) => known.width = Some(known_height * ratio),
                _ => {}
            }
        }

        let parent_size = Size {
            width: Some(width),
            height: Some(height),
        };
        let available_space = Size {
            width: AvailableSpace::Definite(clamp(width, min_width, max_width)),
            height: AvailableSpace::Definite(clamp(height, min_height, max_height)),
        };
        let measured = if known.width.is_none() || known.height.is_none() {
            self.compute_child_layout(
                node,
                LayoutInput {
                    run_mode: RunMode::ComputeSize,
                    sizing_mode: SizingMode::ContentSize,
                    axis: RequestedAxis::Both,
                    known_dimensions: known,
                    known_dimensions_are_definite: DEFINITE,
                    parent_size,
                    available_space,
                    vertical_margins_are_collapsible: Line::FALSE,
                },
            )
            .size
        } else {
            Size::ZERO
        };
        let size = Size {
            width: clamp(known.width.unwrap_or(measured.width), min_width, max_width),
            height: clamp(
                known.height.unwrap_or(measured.height),
                min_height,
                max_height,
            ),
        };
        let output = self.compute_child_layout(
            node,
            LayoutInput {
                run_mode: RunMode::PerformLayout,
                sizing_mode: SizingMode::ContentSize,
                axis: RequestedAxis::Both,
                known_dimensions: size.map(Some),
                known_dimensions_are_definite: DEFINITE,
                parent_size,
                available_space,
                vertical_margins_are_collapsible: Line::FALSE,
            },
        );

        // `auto` margins share what is left between two set insets; otherwise they are
        // zero.
        let resolve_margins = |start: Option<f32>,
                               end: Option<f32>,
                               inset_start: Option<f32>,
                               inset_end: Option<f32>,
                               room: f32,
                               extent: f32| {
            match (inset_start, inset_end) {
                (Some(inset_start), Some(inset_end)) => {
                    let free = room
                        - inset_start
                        - inset_end
                        - extent
                        - start.unwrap_or(0.0)
                        - end.unwrap_or(0.0);
                    match (start, end) {
                        (None, None) if free >= 0.0 => (free / 2.0, free / 2.0),
                        (None, None) => (0.0, free),
                        (None, Some(end)) => (free, end),
                        (Some(start), None) => (start, free),
                        (Some(start), Some(end)) => (start, end),
                    }
                }
                _ => (start.unwrap_or(0.0), end.unwrap_or(0.0)),
            }
        };
        let (margin_left, margin_right) =
            resolve_margins(margin.left, margin.right, left, right, width, size.width);
        let (margin_top, margin_bottom) =
            resolve_margins(margin.top, margin.bottom, top, bottom, height, size.height);

        let location = Point {
            x: match (left, right) {
                (Some(left), _) => left + margin_left,
                (None, Some(right)) => width - right - size.width - margin_right,
                // Taffy's location already holds the static position and the margin.
                (None, None) => static_origin.x + current.location.x,
            },
            y: match (top, bottom) {
                (Some(top), _) => top + margin_top,
                (None, Some(bottom)) => height - bottom - size.height - margin_bottom,
                (None, None) => static_origin.y + current.location.y,
            },
        };

        *self.node_mut(node).unrounded_layout_mut() = Layout {
            location,
            size,
            scrollable_overflow_rect: output.scrollable_overflow_rect,
            padding,
            border,
            margin: Rect {
                left: margin_left,
                right: margin_right,
                top: margin_top,
                bottom: margin_bottom,
            },
            ..current
        };
    }

    fn compute_measured(
        &mut self,
        id: DomId,
        prepared: Option<PreparedText>,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let style = self.style_of(id).clone();
        let Some(prepared) = prepared else {
            return compute_leaf_layout(inputs, &style, resolve_calc_value, |_, _| Size::ZERO);
        };

        // Padding and borders resolve against the containing block's width, as
        // compute_leaf_layout resolves them.
        let padding = style
            .padding
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let border = style
            .border
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let horizontal_insets = padding.left + padding.right + border.left + border.right;
        let top_inset = padding.top + border.top;

        let measurer = &mut *self.measurer;
        let mut measured = None;
        let mut output =
            compute_leaf_layout(inputs, &style, resolve_calc_value, |_known, available| {
                // A width the parent has already fixed (a stretched block, a flex item
                // after flexing) is the width the lines must fit in.
                let known_width = inputs
                    .known_dimensions
                    .width
                    .map(|width| (width - horizontal_insets).max(0.0));
                let constraint = match known_width {
                    // `nowrap` and `pre` text is one line however much room there is, and
                    // its min-content width is that line's width too.
                    _ if !prepared.white_space.wrap => WidthConstraint::MaxContent,
                    Some(width) => WidthConstraint::AtMost(width),
                    None => match available.width {
                        AvailableSpace::Definite(width) => WidthConstraint::AtMost(width.max(0.0)),
                        AvailableSpace::MinContent => WidthConstraint::MinContent,
                        AvailableSpace::MaxContent => WidthConstraint::MaxContent,
                    },
                };
                let mut metrics = measurer.measure_spans(
                    &TextMeasureRequest {
                        text: &prepared.text,
                        style: &prepared.style,
                        width: constraint,
                        white_space: prepared.white_space,
                    },
                    &prepared.spans,
                );
                // `text-align: justify` stretches every line that ends in a soft wrap to the
                // full width, so when the text takes more than one line the widest line is
                // the width it wrapped at. A forced break (`\n`) ends a line that is not
                // stretched, and the lines before it are not known here, so text with one
                // keeps the measurer's width.
                if let (TextAlign::Justify, WidthConstraint::AtMost(width)) =
                    (prepared.align, constraint)
                    && metrics.line_count > 1
                    && !prepared.text.contains('\n')
                {
                    metrics.width = metrics.width.max(width);
                }
                measured = Some((metrics, constraint));
                Size {
                    width: known_width.unwrap_or(metrics.width),
                    height: metrics.height,
                }
            });

        if let Some((metrics, constraint)) = measured {
            output.baselines.first = Some(top_inset + metrics.first_baseline);
            // Only the final pass places text; the sizing passes before it ask about widths
            // the box does not end up with.
            if inputs.run_mode == RunMode::PerformLayout {
                let wrap_width = match constraint {
                    WidthConstraint::AtMost(width) => Some(width),
                    WidthConstraint::MinContent => Some(metrics.width),
                    WidthConstraint::MaxContent => None,
                };
                self.texts.insert(
                    id,
                    MeasuredText {
                        owner: prepared.owner,
                        text: prepared.text,
                        style: prepared.style,
                        color: prepared.color,
                        decoration: prepared.decoration,
                        align: prepared.align,
                        metrics,
                        wrap_width,
                        marker_prefix: prepared.marker_prefix,
                        spans: prepared.spans,
                    },
                );
            }
        }
        output
    }

    /// Moves the content of a `<button>` down to the middle of its content box.
    ///
    /// Chromium lays a button's content out in an anonymous box and centres that box top to
    /// bottom in the button's content box; `text-align: center` from the user-agent sheet
    /// centres it across. Here the content stays where the button's own layout put it, at
    /// the top, and its in-flow children move down by half the room left over. Text the
    /// button holds directly is not a child: it is drawn from the content box, and the
    /// display list moves it by the same amount ([`button_content_offset`]). Content
    /// taller than the box stays at the top, as Chromium keeps it.
    ///
    /// Absolutely positioned children are placed against the button's padding box, not the
    /// anonymous box, so they do not move.
    fn centre_button_content(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        output: &LayoutOutput,
    ) {
        let id = dom_node_id(node_id);
        let node = self.node(node_id);
        if !centres_content(node) {
            return;
        }
        let style = self.style(node_id);
        let padding = style
            .padding
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let border = style
            .border
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let top = padding.top + border.top;
        let inner = output.size.height - top - padding.bottom - border.bottom;

        let in_flow: Vec<DomId> = self
            .child_ids(node_id)
            .map(dom_node_id)
            .filter(|&child| {
                self.doc.get_node(child).is_some()
                    && !self.style_of(child).position.is_out_of_flow()
            })
            .collect();
        let content = if let Some(text) = self.texts.get(&id) {
            text.metrics.height
        } else if inline_content_height(node).is_some() {
            // Lines blitz-dom laid out itself are centred already: blitz-dom 0.3 gives a
            // button's inline formatting context `align-content: safe center`
            // (stylo_taffy's `align_content` for `IS_BUTTON`) and places the boxes on its
            // lines that far down. Moving them again would put them twice as low.
            return;
        } else {
            let bottom = in_flow
                .iter()
                .filter_map(|&child| self.doc.get_node(child))
                .filter_map(|child| child.try_layout_data())
                .map(|data| {
                    let layout = &data.unrounded_layout;
                    layout.location.y + layout.size.height + layout.margin.bottom
                })
                .fold(None, |bottom: Option<f32>, edge| {
                    Some(bottom.map_or(edge, |bottom| bottom.max(edge)))
                });
            match bottom {
                Some(bottom) => bottom - top,
                None => return,
            }
        };
        let offset = button_content_offset(inner, content);
        if offset <= 0.0 {
            return;
        }
        for child in in_flow {
            if let Some(child) = self.doc.get_node_mut(child) {
                child.unrounded_layout_mut().location.y += offset;
            }
        }
    }

    /// Writes the intrinsic width keywords of `parent`'s children into their Taffy styles.
    ///
    /// stylo_taffy reads `min-width` and `max-width` of `min-content`, `max-content` and
    /// `fit-content` as `auto`, because Taffy has no such limits, and [`taffy_style`] reads
    /// them in `width` as `auto` too, so all of them are measured here. A
    /// VS Code editor tab is `width: 120px; min-width: fit-content`: read as `auto`, a tab
    /// whose label needs more than 120px is cut to 120px, and every tab after it lands too
    /// far left. So each child that uses one is measured here with its own size properties
    /// ignored, and the answer goes into its style as a length before the parent's
    /// algorithm reads it.
    fn resolve_intrinsic_widths(&mut self, parent: NodeId, inputs: LayoutInput) {
        let child_count = self.child_count(parent);
        if child_count == 0 {
            return;
        }

        // The children's containing block: the parent's content box, as far as it is known.
        let parent_style = self.style(parent);
        let padding = parent_style
            .padding
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let border = parent_style
            .border
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let horizontal = padding.left + padding.right + border.left + border.right;
        let vertical = padding.top + padding.bottom + border.top + border.bottom;
        let inner_width = inputs
            .known_dimensions
            .width
            .or(match inputs.available_space.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            })
            .map(|width| (width - horizontal).max(0.0));
        let inner_height = inputs
            .known_dimensions
            .height
            .map(|height| (height - vertical).max(0.0));
        let inner = Size {
            width: inner_width,
            height: inner_height,
        };

        // The padding box of `parent`, which Taffy places its absolutely positioned
        // children in.
        let padding_box_width = inputs
            .known_dimensions
            .width
            .or(match inputs.available_space.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            })
            .map(|width| (width - border.left - border.right).max(0.0));
        let viewport = self.doc.viewport();
        let viewport_width = viewport.window_size.0 as f32 / viewport.scale();

        for index in 0..child_count {
            let child_id = self.get_child_id(parent, index);
            let child = self.node(child_id);
            // An absolutely positioned box is sized against its containing block, not the
            // parent's content box: the parent's padding box, or the viewport for a fixed
            // box.
            let out_of_flow = self.style(child_id).position.is_out_of_flow().then(|| {
                if is_fixed(child) {
                    Some(viewport_width)
                } else {
                    padding_box_width
                }
            });
            let containing_width = match out_of_flow {
                Some(area) => area,
                None => inner_width,
            };
            let Some(keywords) =
                intrinsic_widths(&*self.doc, dom_node_id(child_id), containing_width)
            else {
                continue;
            };
            if self.style(child_id).display == Display::None {
                continue;
            }

            // A box whose only keyword is the shrink-to-fit width of an absolutely
            // positioned box keeps its cache. Taffy asks such a box for its size only with
            // a known width, so the min- and max-content sizes measured here are cached
            // under keys nothing else writes, and the next pass reuses them instead of
            // measuring every positioned box's text again. A box with a written `width`,
            // `min-width` or `max-width` keyword is measured afresh, because an in-flow
            // box is asked for its content sizes under those same keys.
            let keep_cache =
                keywords.shrink_to_fit && keywords.min.is_none() && keywords.max.is_none();
            // Forget what an earlier pass wrote, and any size cached under it, so the
            // measurement is of the contents alone.
            {
                let style = self.style_mut(child_id);
                if keywords.width.is_some() {
                    style.size.width = Dimension::auto();
                }
                if keywords.min.is_some() {
                    style.min_size.width = LengthPercentageAuto::auto();
                }
                if keywords.max.is_some() {
                    style.max_size.width = LengthPercentageAuto::auto();
                }
            }
            if !keep_cache {
                clear_cache(self.node_mut(child_id));
            }

            let needs_min = [keywords.width, keywords.min, keywords.max]
                .into_iter()
                .flatten()
                .any(|keyword| !matches!(keyword, IntrinsicWidth::MaxContent));
            let min_content = if needs_min {
                self.content_width(child_id, inner, AvailableSpace::MinContent)
            } else {
                0.0
            };
            let max_content = self.content_width(child_id, inner, AvailableSpace::MaxContent);
            // The measurement above asked for the contents' size; the next request for this
            // child is for its own, which the cache must not answer with this one.
            if !keep_cache {
                clear_cache(self.node_mut(child_id));
            }

            let style = self.style(child_id);
            let margin = style
                .margin
                .resolve_or_zero(containing_width, resolve_calc_value);
            // The room a `fit-content` box may stretch into: the containing block less the
            // box's own margins, and for an absolutely positioned box less its `left` and
            // `right` too. Under a min- or max-content constraint there is no such room, and
            // fit-content is the size that constraint asks for.
            let stretch = containing_width.map(|width| {
                let insets = match out_of_flow {
                    Some(_) => {
                        style
                            .inset
                            .left
                            .resolve_to_option(width, resolve_calc_value)
                            .unwrap_or(0.0)
                            + style
                                .inset
                                .right
                                .resolve_to_option(width, resolve_calc_value)
                                .unwrap_or(0.0)
                    }
                    None => 0.0,
                };
                (width - margin.left - margin.right - insets).max(0.0)
            });
            let fit = |limit: Option<f32>| match limit.or(stretch) {
                Some(room) => max_content.min(room.max(min_content)),
                None => match inputs.available_space.width {
                    AvailableSpace::MinContent => min_content,
                    _ => max_content,
                },
            };
            let border_box = |keyword: IntrinsicWidth| match keyword {
                IntrinsicWidth::MinContent => min_content,
                IntrinsicWidth::MaxContent => max_content,
                IntrinsicWidth::FitContent(limit) => fit(limit),
            };
            // Taffy measured the border box. A `box-sizing: content-box` style length is the
            // content box, and Taffy adds the padding and border back to it.
            let content_box_adjustment = match style.box_sizing {
                BoxSizing::BorderBox => 0.0,
                BoxSizing::ContentBox => {
                    let padding = style
                        .padding
                        .resolve_or_zero(containing_width, resolve_calc_value);
                    let border = style
                        .border
                        .resolve_or_zero(containing_width, resolve_calc_value);
                    padding.left + padding.right + border.left + border.right
                }
            };
            let length =
                |keyword: IntrinsicWidth| (border_box(keyword) - content_box_adjustment).max(0.0);
            let width = keywords.width.map(length);
            let min = keywords.min.map(length);
            let max = keywords.max.map(length);

            let style = self.style_mut(child_id);
            if let Some(width) = width {
                style.size.width = Dimension::length(width);
            }
            if let Some(min) = min {
                style.min_size.width = LengthPercentageAuto::length(min);
            }
            if let Some(max) = max {
                style.max_size.width = LengthPercentageAuto::length(max);
            }
        }
    }

    /// Gives the children of `parent` that use `min-content`, `max-content` or
    /// `fit-content` in `height`, `min-height` or `max-height` the height of their
    /// contents, as Chromium does for a block box.
    ///
    /// Taffy reads those keywords as `auto`. In `height` that is already the content
    /// height, except where `auto` stretches: a flex row or grid stretches its item to the
    /// line, and an absolutely positioned box with both `top` and `bottom` fills the room
    /// between them. A keyword is a definite request for the content height, so such a box
    /// is placed at the start instead of stretched. In `min-height` and `max-height`, `auto`
    /// means no limit, so the content height is measured here and written as a length.
    /// Runs after [`Self::resolve_intrinsic_widths`], so a keyword width is already known.
    fn resolve_intrinsic_heights(&mut self, parent: NodeId, inputs: LayoutInput) {
        let child_count = self.child_count(parent);
        if child_count == 0 {
            return;
        }
        let parent_style = self.style(parent);
        let parent_display = parent_style.display;
        let row = matches!(
            parent_style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        );
        let align_items = parent_style.align_items;
        let padding = parent_style
            .padding
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let border = parent_style
            .border
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let outer_width = inputs
            .known_dimensions
            .width
            .or(match inputs.available_space.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
        let inner_width = outer_width.map(|width| {
            (width - padding.left - padding.right - border.left - border.right).max(0.0)
        });
        let padding_box_width =
            outer_width.map(|width| (width - border.left - border.right).max(0.0));
        let viewport = self.doc.viewport();
        let viewport_width = viewport.window_size.0 as f32 / viewport.scale();

        for index in 0..child_count {
            let child_id = self.get_child_id(parent, index);
            let Some(keywords) = intrinsic_heights(&*self.doc, dom_node_id(child_id)) else {
                continue;
            };
            let child = self.node(child_id);
            let child_style = self.style(child_id);
            if child_style.display == Display::None {
                continue;
            }
            let absolute = child_style.position.is_out_of_flow();
            let containing_width = if absolute {
                if is_fixed(child) {
                    Some(viewport_width)
                } else {
                    padding_box_width
                }
            } else {
                inner_width
            };

            if keywords.height {
                let style = self.style_mut(child_id);
                if absolute {
                    // Over-constrained: the box keeps its content height and sits at `top`.
                    if !style.inset.top.is_auto() {
                        style.inset.bottom = taffy::LengthPercentageAuto::auto();
                    }
                } else {
                    // `normal` stretches a flex or grid item, as the absent value did.
                    let stretches = |align: taffy::AlignItems| {
                        matches!(
                            align.keyword,
                            taffy::AlignItemsKeyword::Stretch | taffy::AlignItemsKeyword::Normal
                        )
                    };
                    let start = match parent_display {
                        Display::Flex if row => Some(taffy::AlignItems::FLEX_START),
                        Display::Grid => Some(taffy::AlignItems::START),
                        _ => None,
                    };
                    if let Some(start) = start
                        && style.align_self.map_or(stretches(align_items), stretches)
                    {
                        style.align_self = Some(start);
                    }
                }
            }

            if !(keywords.min || keywords.max) {
                continue;
            }
            // Measure the contents with every height property set aside, then put `height`
            // back: only the keyword limits are replaced.
            let height = {
                let style = self.style_mut(child_id);
                let height = style.size.height;
                style.size.height = Dimension::auto();
                if keywords.min {
                    style.min_size.height = LengthPercentageAuto::auto();
                }
                if keywords.max {
                    style.max_size.height = LengthPercentageAuto::auto();
                }
                height
            };
            clear_cache(self.node_mut(child_id));
            let content = self.content_height(
                child_id,
                Size {
                    width: containing_width,
                    height: None,
                },
                match containing_width {
                    Some(width) => AvailableSpace::Definite(width),
                    None => inputs.available_space.width,
                },
            );
            clear_cache(self.node_mut(child_id));

            let style = self.style(child_id);
            let content_box_adjustment = match style.box_sizing {
                BoxSizing::BorderBox => 0.0,
                BoxSizing::ContentBox => {
                    let padding = style
                        .padding
                        .resolve_or_zero(containing_width, resolve_calc_value);
                    let border = style
                        .border
                        .resolve_or_zero(containing_width, resolve_calc_value);
                    padding.top + padding.bottom + border.top + border.bottom
                }
            };
            let length = LengthPercentageAuto::length((content - content_box_adjustment).max(0.0));
            let style = self.style_mut(child_id);
            style.size.height = height;
            if keywords.min {
                style.min_size.height = length;
            }
            if keywords.max {
                style.max_size.height = length;
            }
        }
    }

    /// The border-box height of `child`'s contents at the width it would take in
    /// `available_width`, its own `height`, `min-height` and `max-height` ignored by the
    /// caller.
    fn content_height(
        &mut self,
        child: NodeId,
        parent_size: Size<Option<f32>>,
        available_width: AvailableSpace,
    ) -> f32 {
        self.compute_child_layout(
            child,
            LayoutInput {
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::InherentSize,
                axis: RequestedAxis::Vertical,
                known_dimensions: Size::NONE,
                known_dimensions_are_definite: DEFINITE,
                parent_size,
                available_space: Size {
                    width: available_width,
                    height: AvailableSpace::MaxContent,
                },
                vertical_margins_are_collapsible: Line::FALSE,
            },
        )
        .size
        .height
    }

    /// The border-box width of `child`'s contents under `space`, its own `width`,
    /// `min-width` and `max-width` ignored.
    fn content_width(
        &mut self,
        child: NodeId,
        parent_size: Size<Option<f32>>,
        space: AvailableSpace,
    ) -> f32 {
        self.compute_child_layout(
            child,
            LayoutInput {
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::ContentSize,
                axis: RequestedAxis::Horizontal,
                known_dimensions: Size::NONE,
                known_dimensions_are_definite: DEFINITE,
                parent_size,
                available_space: Size {
                    width: space,
                    height: AvailableSpace::MaxContent,
                },
                vertical_margins_are_collapsible: Line::FALSE,
            },
        )
        .size
        .width
    }
}

/// An intrinsic size keyword in `width`, `min-width` or `max-width`.
// The variants are named after the CSS keywords min-content, max-content and fit-content.
#[allow(clippy::enum_variant_names)]
#[derive(Clone, Copy, Debug)]
enum IntrinsicWidth {
    MinContent,
    MaxContent,
    /// `fit-content`, or `fit-content(<length-percentage>)` with its limit resolved.
    FitContent(Option<f32>),
}

/// The intrinsic keywords one box uses for its width.
#[derive(Clone, Copy, Debug)]
struct IntrinsicWidths {
    /// The width is `auto` on an absolutely positioned box, read as `fit-content`.
    shrink_to_fit: bool,
    width: Option<IntrinsicWidth>,
    min: Option<IntrinsicWidth>,
    max: Option<IntrinsicWidth>,
}

/// Which of a box's height properties use an intrinsic size keyword.
#[derive(Clone, Copy, Debug)]
struct IntrinsicHeights {
    height: bool,
    min: bool,
    max: bool,
}

/// Reads a box's intrinsic height keywords from its computed style. `None` when it uses
/// none. For a block box every one of them, `fit-content()` included, is the content
/// height, so which keyword it was does not matter. A replaced element's `auto` height is
/// its own size, so its keywords are left as Taffy reads them.
fn intrinsic_heights(doc: &BaseDocument, id: DomId) -> Option<IntrinsicHeights> {
    let style = doc.get_node(id)?.primary_styles()?;
    let position = style.get_position();
    let size = |value: &StyloSize| {
        matches!(
            value,
            StyloSize::MinContent
                | StyloSize::MaxContent
                | StyloSize::FitContent
                | StyloSize::FitContentFunction(_)
        )
    };
    let max_size = |value: &StyloMaxSize| {
        matches!(
            value,
            StyloMaxSize::MinContent
                | StyloMaxSize::MaxContent
                | StyloMaxSize::FitContent
                | StyloMaxSize::FitContentFunction(_)
        )
    };
    let heights = IntrinsicHeights {
        height: size(&position.height),
        min: size(&position.min_height),
        max: max_size(&position.max_height),
    };
    drop(style);
    ((heights.height || heights.min || heights.max) && !is_replaced(doc, id)).then_some(heights)
}

/// Reads a box's intrinsic width keywords from its computed style. `None` when it uses
/// none. A `fit-content()` percentage resolves against `containing_width`; with no
/// containing width to resolve against it is read as plain `fit-content`.
fn intrinsic_widths(
    doc: &BaseDocument,
    id: DomId,
    containing_width: Option<f32>,
) -> Option<IntrinsicWidths> {
    let style = doc.get_node(id)?.primary_styles()?;
    let position = style.get_position();
    let limit = |length: &LengthPercentage| {
        if length.has_percentage() && containing_width.is_none() {
            None
        } else {
            Some(
                length
                    .resolve(Length::new(containing_width.unwrap_or(0.0)))
                    .px(),
            )
        }
    };
    let size = |value: &StyloSize| match value {
        StyloSize::MinContent => Some(IntrinsicWidth::MinContent),
        StyloSize::MaxContent => Some(IntrinsicWidth::MaxContent),
        StyloSize::FitContent => Some(IntrinsicWidth::FitContent(None)),
        StyloSize::FitContentFunction(length) => Some(IntrinsicWidth::FitContent(limit(&length.0))),
        _ => None,
    };
    let max_size = |value: &StyloMaxSize| match value {
        StyloMaxSize::MinContent => Some(IntrinsicWidth::MinContent),
        StyloMaxSize::MaxContent => Some(IntrinsicWidth::MaxContent),
        StyloMaxSize::FitContent => Some(IntrinsicWidth::FitContent(None)),
        StyloMaxSize::FitContentFunction(length) => {
            Some(IntrinsicWidth::FitContent(limit(&length.0)))
        }
        _ => None,
    };
    // An absolutely positioned box whose `width` is `auto` and whose `left` or `right`
    // is too is shrink-to-fit: `fit-content` against the room its insets leave. A
    // replaced element's auto width is its own size, which Taffy already gives it.
    let shrink_to_fit = matches!(
        style.get_box().position,
        Position::Absolute | Position::Fixed
    ) && matches!(position.width, StyloSize::Auto)
        && (position.left.is_auto() || position.right.is_auto())
        && !is_replaced(doc, id);
    let widths = IntrinsicWidths {
        shrink_to_fit,
        width: if shrink_to_fit {
            Some(IntrinsicWidth::FitContent(None))
        } else {
            size(&position.width)
        },
        min: size(&position.min_width),
        max: max_size(&position.max_width),
    };
    (widths.width.is_some() || widths.min.is_some() || widths.max.is_some()).then_some(widths)
}

/// Decides whether the inline formatting context rooted at `root` can be sized by the
/// measurer alone, and gathers what the measurer needs.
///
/// `None` means it cannot, and the context is laid out by blitz-dom with Parley instead:
/// - it embeds inline boxes (an `inline-block`, an `<img>`, an `<input>`);
/// - an inline element inside it has padding, a border or a margin on its left or right,
///   which moves the text after it along the line;
/// - its text is not all in one style: the pieces differ in font, colour, the lines drawn
///   across them, `text-transform`, whether they may wrap, or how words break. The measurer is
///   asked about one run of text in one font and the display list draws it as one run in one
///   colour, so a context that mixes them stays with Parley, which shapes each piece in its
///   own style.
///
/// Inline elements that only wrap text (a `<span>` or an `<a>` around a label, in the same
/// font) do not stop the measurer: the text is measured as one run, and the run's owner is
/// the innermost element holding all of it.
fn prepare_inline(doc: &BaseDocument, root: DomId) -> Option<Option<PreparedText>> {
    let node = doc.get_node(root)?;
    let element = node.element_data()?;
    let layout = element.inline_layout_data.as_ref()?;
    // Every box inside the context counts: an in-flow inline box, and also a float or an
    // absolutely positioned box, which blitz-dom keeps out of Parley's inline boxes.
    if layout.boxes_in_document_order().next().is_some() {
        return None;
    }

    let mut content = InlineContent::default();
    collect_inline_content(doc, root, &mut content);
    if content.spaced {
        return None;
    }
    let holders = std::mem::take(&mut content.holders);
    let Some(&first) = holders.first() else {
        return Some(None);
    };
    let owner = common_ancestor(doc, root, &holders);
    let handled = |holder: DomId| {
        LISTENING.with(|listening| listening.borrow().contains(&holder))
            || doc.get_node(holder).is_some_and(|node| {
                node.element_data()
                    .is_some_and(|element| &*element.name.local == "a")
                    && node.attr(local("href")).is_some()
            })
    };
    let interactive_owner = |holder: DomId| -> Option<DomId> {
        let mut current = Some(holder);
        while let Some(id) = current {
            if id == owner || id == root {
                return None;
            }
            if handled(id) {
                return Some(id);
            }
            current = doc.get_node(id).and_then(|node| node.parent);
        }
        None
    };
    let has_interactive_span = holders
        .iter()
        .any(|&holder| interactive_owner(holder).is_some());

    let styled = |id: DomId| {
        doc.get_node(id)
            .and_then(|node| node.primary_styles())
            .map(|style| inline_spans::Held {
                style: convert::text_style(&style),
                color: convert::text_color(&style),
                transform: convert::text_transform(&style),
                white_space: convert::white_space(&style),
                decoration: convert::text_decoration(doc, id),
            })
    };
    let mut helds: HashMap<DomId, inline_spans::Held> = HashMap::new();
    for &holder in &holders {
        helds.insert(holder, styled(holder)?);
    }
    // All the text in one style: the measurer is asked about one run, drawn in the style of
    // the element that holds it. Text of several styles is one run with spans, when every
    // difference is one a span can carry.
    let uniform = holders[1..].iter().all(|holder| {
        let (one, other) = (&helds[&first], &helds[holder]);
        one.style == other.style
            && one.color == other.color
            && one.transform == other.transform
            && one.white_space.wrap == other.white_space.wrap
            && one.decoration == other.decoration
    });
    let root_style = node.primary_styles()?;
    let base = if uniform {
        helds[&first].clone()
    } else {
        // Text that is not in one style is set in the style of the element that holds all
        // of it. Plain text inside inherits it, and an element inside only changes the part
        // it wraps.
        inline_spans::Held {
            style: convert::text_style(&root_style),
            color: convert::text_color(&root_style),
            transform: convert::text_transform(&root_style),
            white_space: convert::white_space(&root_style),
            decoration: convert::text_decoration(doc, root),
        }
    };
    let inline_spans::Held {
        mut style,
        color,
        transform,
        white_space,
        decoration,
    } = base.clone();
    // The root's own line height is the least every line takes (its strut), whatever the
    // text inside sets, as blitz-dom floors each span's line height by it.
    if let (TextLineHeight::Px(text_line), TextLineHeight::Px(root_line)) = (
        style.line_height,
        convert::text_style(&root_style).line_height,
    ) && root_line > text_line
    {
        style.line_height = TextLineHeight::Px(root_line);
    }

    // blitz-dom puts a marker that sits inside the item at the start of the item's text.
    // It is replaced by the marker worked out in `list`, which numbers `reversed`, `start`
    // and `value` as HTML does.
    let blitz_prefix = list::blitz_inside_prefix(element);
    let own_text = layout
        .text
        .strip_prefix(blitz_prefix.as_str())
        .unwrap_or(&layout.text);
    let collapses = convert::collapses_white_space(&root_style);
    // Collapsible white space at the start and end of a line is removed (CSS Text 3,
    // 4.1.2). Only ASCII white space collapses; a no-break space stays.
    let (lead, kept) = if collapses {
        let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}');
        let trimmed = own_text.trim_matches(is_space);
        let lead = own_text.len() - own_text.trim_start_matches(is_space).len();
        (lead, trimmed)
    } else {
        (0, own_text)
    };
    let text = kept.to_string();
    if text.is_empty() {
        return Some(None);
    }
    // The marker is not transformed with the text, so it is put in front afterwards.
    let inside_marker = list::marker(doc, root).filter(|marker| marker.inside);
    let marker_prefix = inside_marker
        .as_ref()
        .map_or_else(String::new, |marker| format!("{} ", marker.text));

    let (body, spans) = if uniform && !has_interactive_span {
        (convert::transform_text(&text, transform), Vec::new())
    } else {
        let known = |holder: DomId| helds.contains_key(&holder);
        // blitz-dom 0.3 builds its text with `text-transform` already applied (0.2 left it
        // to painting), so each piece is matched in the case its element draws it in. The
        // transforms below are then no-ops on letters already transformed.
        let pieces: Vec<inline_spans::Piece> = content
            .pieces
            .iter()
            .map(|piece| inline_spans::Piece {
                holder: piece.holder,
                raw: convert::transform_text(
                    &piece.raw,
                    helds
                        .get(&piece.holder)
                        .map_or(base.transform, |held| held.transform),
                ),
            })
            .collect();
        let Some(segments) = inline_spans::align(own_text, &pieces, collapses, &known) else {
            warn_unspanned(
                doc,
                root,
                "holds text that could not be matched to the elements that wrote it",
            );
            return None;
        };
        let segments = inline_spans::clip(segments, lead..lead + text.len());
        match inline_spans::build(
            &text,
            &segments,
            &helds,
            &base,
            marker_prefix.len(),
            &interactive_owner,
        ) {
            Ok(built) => built,
            Err(reason) => {
                warn_unspanned(doc, root, reason);
                return None;
            }
        }
    };

    // A `disc`, `circle` or `square` marker is drawn as a shape (see `paint::build`), over
    // the place its character keeps at the start of the line. The character keeps that
    // place, as Chromium keeps the marker's box, but is not drawn.
    let spans = match inside_marker {
        Some(marker) if marker.symbol.is_some() => {
            let mut hidden = vec![SpanRun {
                start: 0,
                end: marker.text.len(),
                bold: false,
                italic: false,
                underline: false,
                line_through: false,
                color: Some(Rgba::new(0, 0, 0, 0)),
                font_family: None,
                font_size: None,
                font_weight: None,
                letter_spacing: None,
                line_height: None,
                owner: None,
            }];
            hidden.extend(spans);
            hidden
        }
        _ => spans,
    };

    Some(Some(PreparedText {
        owner,
        text: format!("{marker_prefix}{body}"),
        style,
        color,
        decoration,
        align: convert::text_align(&root_style),
        white_space,
        marker_prefix: marker_prefix.len(),
        spans,
    }))
}

thread_local! {
    /// The nodes the page has event listeners on, set by the document before it lays out.
    /// Inline elements in this set keep their own span owner inside a single spanned text
    /// run so clicks and hit-testing route to them.
    static LISTENING: std::cell::RefCell<HashSet<DomId>> = std::cell::RefCell::new(HashSet::new());
}

/// Tells the layout which nodes have event listeners.
pub(crate) fn set_listening(nodes: HashSet<DomId>) {
    LISTENING.with(|listening| *listening.borrow_mut() = nodes);
}

/// Says on stderr, once for each element and reason, that an inline formatting context
/// stays with the fallback shaper because its text changes something a span cannot carry.
/// The text is then laid out and drawn piece by piece, so it will not line up with how the
/// renderer shapes a whole line.
fn warn_unspanned(doc: &BaseDocument, root: DomId, reason: &'static str) {
    use std::cell::RefCell;
    thread_local! {
        static WARNED: RefCell<HashSet<(DomId, &'static str)>> = RefCell::new(HashSet::new());
    }
    if !WARNED.with(|warned| warned.borrow_mut().insert((root, reason))) {
        return;
    }
    let tag = doc
        .get_node(root)
        .and_then(|node| node.element_data())
        .map_or("(anonymous)", |element| &*element.name.local);
    eprintln!(
        "dioxus-compose: <{tag}> (node {root}) {reason}. A line of text can vary in bold, \
         italic, underline, line-through, colour and font family; anything else in it is \
         laid out and drawn by the fallback shaper, one piece at a time."
    );
}

/// The content size of a `<select>`: as wide as its widest option's label plus
/// [`SELECT_INDICATOR_WIDTH`], as tall as one line of it.
fn select_content_size(
    doc: &BaseDocument,
    id: DomId,
    measurer: &mut dyn TextMeasurer,
) -> Size<f32> {
    let Some(text_style) = doc
        .get_node(id)
        .and_then(|node| node.primary_styles())
        .map(|computed| convert::text_style(&computed))
    else {
        return Size::ZERO;
    };
    let mut labels: Vec<String> = form::select_options(doc, id)
        .into_iter()
        .map(|option| option.label)
        .collect();
    if labels.is_empty() {
        // An empty select is still a line tall.
        labels.push(" ".to_string());
    }
    let mut size = Size::ZERO;
    for label in &labels {
        let metrics = measurer.measure(&TextMeasureRequest {
            text: label,
            style: &text_style,
            width: WidthConstraint::MaxContent,
            white_space: TextWhiteSpace::NOWRAP,
        });
        size.width = f32::max(size.width, metrics.width);
        size.height = f32::max(size.height, metrics.height);
    }
    size.width += SELECT_INDICATOR_WIDTH;
    size
}

/// Gives every `<select>` that sits in a line of text its size as a length in its Taffy
/// style, where its CSS leaves the size `auto`.
///
/// A line of text that embeds a box is laid out by blitz-dom, which sizes the boxes on the
/// line itself and knows nothing of a `<select>`: with its options not drawn, it would find
/// the select empty and make it zero wide. A select in a block, flex or grid container is
/// sized by [`MeasuredTree::compute_select`] instead and is left alone.
fn size_selects_in_lines(
    doc: &mut BaseDocument,
    styles: &mut PassStyles<'_>,
    measurer: &mut dyn TextMeasurer,
) {
    let selects: Vec<DomId> = doc
        .tree()
        .iter()
        .filter(|(_, node)| node.flags.is_in_document() && form::tag(node) == Some("select"))
        .map(|(id, _)| id)
        .collect();
    for id in selects {
        let in_line = doc
            .get_node(id)
            .and_then(|node| node.layout_parent.get())
            .and_then(|parent| doc.get_node(parent))
            .is_some_and(|parent| parent.flags.is_inline_root());
        if !in_line {
            continue;
        }
        let Some((auto_width, auto_height)) = doc
            .get_node(id)
            .and_then(|node| node.primary_styles())
            .map(|style| {
                let position = style.get_position();
                (
                    matches!(position.width, StyloSize::Auto),
                    matches!(position.height, StyloSize::Auto),
                )
            })
        else {
            continue;
        };
        let content = select_content_size(doc, id, measurer);
        let Some(style) = styles.get_mut(&id) else {
            continue;
        };
        // A `border-box` length includes the padding and border; they resolve against a
        // containing block this pass does not know yet, so only lengths count.
        let padding = style.padding.resolve_or_zero(None, resolve_calc_value);
        let border = style.border.resolve_or_zero(None, resolve_calc_value);
        let (extra_x, extra_y) = match style.box_sizing {
            BoxSizing::BorderBox => (
                padding.left + padding.right + border.left + border.right,
                padding.top + padding.bottom + border.top + border.bottom,
            ),
            BoxSizing::ContentBox => (0.0, 0.0),
        };
        if auto_width {
            style.size.width = Dimension::length(content.width + extra_x);
        }
        if auto_height {
            style.size.height = Dimension::length(content.height + extra_y);
        }
        if let Some(node) = doc.get_node_mut(id) {
            clear_cache(node);
        }
    }
}

/// The `position: fixed` boxes below `id` in the layout tree, in tree order, so that a fixed
/// box comes before the fixed boxes inside it.
fn collect_fixed(doc: &BaseDocument, styles: StylesView<'_>, id: DomId, out: &mut Vec<DomId>) {
    let Some(node) = doc.get_node(id) else {
        return;
    };
    let children: Vec<DomId> = node
        .layout_children
        .borrow()
        .as_ref()
        .map(|children| children.iter().copied().collect())
        .unwrap_or_default();
    for child in children {
        let Some(child_node) = doc.get_node(child) else {
            continue;
        };
        if styles
            .get(&child)
            .is_none_or(|style| style.display == Display::None)
        {
            continue;
        }
        if is_fixed(child_node) {
            out.push(child);
        }
        collect_fixed(doc, styles, child, out);
    }
}

/// What an inline formatting context holds, as far as the measurer is concerned.
#[derive(Default)]
struct InlineContent {
    /// The nodes whose children include a text node that is not only white space.
    holders: Vec<DomId>,
    /// Every text node of the context in document order, white space included, with the
    /// node that holds it. The ranges of the context's text that belong to each element are
    /// worked out from these.
    pieces: Vec<inline_spans::Piece>,
    /// Whether an inline element inside takes room beside its text.
    spaced: bool,
}

/// Walks the inline formatting context rooted at `id`: its text, the inline elements around
/// it, and the boxes `::before` and `::after` generate, whose `content` text is text of the
/// context like any other (a glyph in an icon font included).
fn collect_inline_content(doc: &BaseDocument, id: DomId, content: &mut InlineContent) {
    let Some(node) = doc.get_node(id) else {
        return;
    };
    let children = node
        .before()
        .into_iter()
        .chain(node.children.iter().copied())
        .chain(node.after());
    for child_id in children {
        let Some(child) = doc.get_node(child_id) else {
            continue;
        };
        match &child.data {
            NodeData::Text(text) => {
                // The text node's own parent, not `id`: when the context is an anonymous
                // block blitz-dom made around loose text, the parent is the real element,
                // whose id survives the next layout. The text blitz-dom creates for a
                // pseudo-element's `content` has no parent, and belongs to the pseudo-element.
                let holder = child.parent.unwrap_or(id);
                if !text.content.trim().is_empty() && !content.holders.contains(&holder) {
                    content.holders.push(holder);
                }
                content.pieces.push(inline_spans::Piece {
                    holder,
                    raw: text.content.to_string(),
                });
            }
            // An element, or the anonymous box blitz-dom makes for a `::before` or `::after`
            // (only pseudo-elements are reachable through `before`, `children` and `after`;
            // the anonymous blocks around loose text are layout children only).
            NodeData::Element(_) | NodeData::AnonymousBlock(_) => {
                let Some(style) = child.primary_styles() else {
                    continue;
                };
                let display = style.slow_clone_display();
                if display.is_none() {
                    continue;
                }
                if !display.is_contents() && convert::has_inline_spacing(&style) {
                    content.spaced = true;
                }
                drop(style);
                collect_inline_content(doc, child_id, content);
            }
            _ => {}
        }
    }
}

/// The innermost node that contains every holder. The walk stops at `root`, or goes on to
/// the document when the holders sit outside it (loose text in an anonymous block).
fn common_ancestor(doc: &BaseDocument, root: DomId, holders: &[DomId]) -> DomId {
    let chain = |id: DomId| {
        let mut chain = vec![id];
        let mut current = id;
        while current != root {
            match doc.get_node(current).and_then(|node| node.parent) {
                Some(parent) => {
                    chain.push(parent);
                    current = parent;
                }
                None => break,
            }
        }
        chain.reverse();
        chain
    };
    let mut common = chain(holders[0]);
    for &holder in &holders[1..] {
        let other = chain(holder);
        let shared = common
            .iter()
            .zip(other.iter())
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(shared);
    }
    common.last().copied().unwrap_or(root)
}

pub(crate) struct LayoutChildren<'a> {
    items: Ref<'a, [DomId]>,
    index: usize,
}

impl Iterator for LayoutChildren<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        let id = self.items.get(self.index).copied()?;
        self.index += 1;
        Some(taffy_node_id(id))
    }
}

/// Every `LayoutInput` this pass makes itself treats its known sizes as definite.
const DEFINITE: Size<bool> = Size {
    width: true,
    height: true,
};

impl TraversePartialTree for MeasuredTree<'_> {
    type ChildIter<'a>
        = LayoutChildren<'a>
    where
        Self: 'a;

    fn child_ids(&self, node_id: NodeId) -> Self::ChildIter<'_> {
        let children = self.node(node_id).layout_children.borrow();
        LayoutChildren {
            items: Ref::map(children, |children| children.as_deref().unwrap_or(&[])),
            index: 0,
        }
    }

    fn child_count(&self, node_id: NodeId) -> usize {
        self.node(node_id)
            .layout_children
            .borrow()
            .as_ref()
            .map_or(0, |children| children.len())
    }

    fn get_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        let id = self
            .node(node_id)
            .layout_children
            .borrow()
            .as_ref()
            .expect("Taffy asks for a child by index only after counting the node's children")
            [index];
        taffy_node_id(id)
    }
}

impl TraverseTree for MeasuredTree<'_> {}

impl LayoutPartialTree for MeasuredTree<'_> {
    type CoreContainerStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    type CustomIdent = Atom;

    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        self.style(node_id)
    }

    fn resolve_calc_value(&self, calc: CalcHandle, basis: f32) -> f32 {
        resolve_calc_value(calc, basis)
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        *self.node_mut(node_id).unrounded_layout_mut() = *layout;
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            #[cfg(feature = "frame-phases")]
            note_laid_out();
            let id = dom_node_id(node_id);
            let route = tree.route(id);
            // blitz-dom's own implementation lays out the out-of-flow boxes its subtree
            // contains itself; every other route leaves them to the pass below.
            let delegated = matches!(route, Route::Blitz);
            let mut output = match route {
                Route::Hidden => LayoutOutput::HIDDEN,
                Route::Select => tree.compute_select(id, inputs),
                Route::Leaf => {
                    let style = tree.style_of(id).clone();
                    compute_leaf_layout(inputs, &style, resolve_calc_value, |_, _| Size::ZERO)
                }
                Route::Blitz => {
                    tree.pre_measure_inline_boxes(node_id, inputs);
                    let output = {
                        let mut blitz = LayoutPassState::new(&mut *tree.doc);
                        <LayoutPassState<'_> as LayoutPartialTree>::compute_child_layout(
                            &mut blitz, node_id, inputs,
                        )
                    };
                    if inputs.run_mode == RunMode::PerformLayout
                        && tree
                            .doc
                            .get_node(id)
                            .is_some_and(|node| node.flags.is_table_root())
                    {
                        tree.measure_table_texts(id);
                    }
                    output
                }
                Route::Measured(prepared) => tree.compute_measured(id, prepared, inputs),
                Route::Block => {
                    tree.resolve_intrinsic_widths(node_id, inputs);
                    tree.resolve_intrinsic_heights(node_id, inputs);
                    compute_block_layout(tree, node_id, inputs, None)
                }
                Route::Flex => {
                    tree.resolve_intrinsic_widths(node_id, inputs);
                    tree.resolve_intrinsic_heights(node_id, inputs);
                    // Taffy's block layout offers every child `MinContent` as its available
                    // height. For a column flex container that is its main axis, and a
                    // wrapping one would break after every item. A box's block-axis
                    // min-content and max-content sizes are the same, and the main size of
                    // a column container is indefinite there, so it must not wrap.
                    let mut inputs = inputs;
                    let column = matches!(
                        tree.style(node_id).flex_direction,
                        FlexDirection::Column | FlexDirection::ColumnReverse
                    );
                    if column && inputs.available_space.height == AvailableSpace::MinContent {
                        inputs.available_space.height = AvailableSpace::MaxContent;
                    }
                    // Taffy loses some items' contributions when it sums a row's
                    // content width; that sum is made here instead.
                    if let Some(width) = tree.row_flex_intrinsic_width(node_id, inputs) {
                        inputs.known_dimensions.width = Some(width);
                    }
                    // Taffy 0.9 dropped the main-axis gaps of a line whose free space went to
                    // `auto` margins, and the pass used to put them back. Taffy 0.16 keeps
                    // them (`distribute_remaining_free_space` offsets every item by the gap
                    // whether or not auto margins took the free space), so nothing is moved.
                    compute_flexbox_layout(tree, node_id, inputs)
                }
                Route::Grid => {
                    tree.resolve_intrinsic_widths(node_id, inputs);
                    tree.resolve_intrinsic_heights(node_id, inputs);
                    compute_grid_layout(tree, node_id, inputs)
                }
            };
            // Only the final pass places children; the sizing passes before it do not.
            if inputs.run_mode == RunMode::PerformLayout {
                tree.centre_button_content(node_id, inputs, &output);
                // Taffy 0.16 leaves the out-of-flow boxes a container holds to whoever runs
                // its algorithm: the ones this node is the containing block for are laid out
                // here, and the rest go on up in `output`.
                if !delegated {
                    compute_oof_layout(tree, node_id, &mut output);
                }
            }
            output
        })
    }
}

impl LayoutContainingBlock for MeasuredTree<'_> {
    type OofItemStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    fn get_oof_item_style(&self, node_id: NodeId) -> Self::OofItemStyle<'_> {
        self.style(node_id)
    }

    fn clear_hoisted_children(&mut self, node_id: NodeId) {
        let block = dom_node_id(node_id);
        let hoisted: Vec<DomId> = self
            .node(node_id)
            .hoisted_children
            .borrow_mut()
            .drain(..)
            .collect();
        for id in hoisted {
            // A box which has since been claimed by another containing block keeps pointing
            // at that one.
            if let Some(node) = self.doc.get_node(id)
                && node.oof_containing_block.get() == Some(block)
            {
                node.oof_containing_block.set(None);
            }
        }
    }

    fn add_hoisted_children(&mut self, node_id: NodeId, hoisted: &[NodeId]) {
        let block = dom_node_id(node_id);
        self.node(node_id)
            .hoisted_children
            .borrow_mut()
            .extend(hoisted.iter().copied().map(dom_node_id));
        for &id in hoisted {
            self.node(id).oof_containing_block.set(Some(block));
        }
    }

    fn get_detailed_layout_info(&self, node_id: NodeId) -> &DetailedLayoutInfo<Atom> {
        self.node(node_id)
            .element_data()
            .map(|element| &element.detailed_layout_info)
            .unwrap_or(&DetailedLayoutInfo::None)
    }
}

impl CacheTree for MeasuredTree<'_> {
    fn cache_get(&self, node_id: NodeId, inputs: &LayoutInput) -> Option<LayoutOutput> {
        cache_of(self.node(node_id))?.get(inputs)
    }

    fn cache_store(&mut self, node_id: NodeId, inputs: &LayoutInput, layout_output: LayoutOutput) {
        self.node_mut(node_id)
            .cache_mut()
            .store(inputs, layout_output);
    }

    fn cache_clear(&mut self, node_id: NodeId) {
        clear_cache(self.node_mut(node_id));
    }
}

impl LayoutBlockContainer for MeasuredTree<'_> {
    type BlockContainerStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    type BlockItemStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    fn get_block_container_style(&self, node_id: NodeId) -> Self::BlockContainerStyle<'_> {
        self.style(node_id)
    }

    fn get_block_child_style(&self, child_node_id: NodeId) -> Self::BlockItemStyle<'_> {
        self.style(child_node_id)
    }
}

impl LayoutFlexboxContainer for MeasuredTree<'_> {
    type FlexboxContainerStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    type FlexboxItemStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        self.style(node_id)
    }

    fn get_flexbox_child_style(&self, child_node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        self.style(child_node_id)
    }
}

impl LayoutGridContainer for MeasuredTree<'_> {
    type GridContainerStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    type GridItemStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        self.style(node_id)
    }

    fn get_grid_child_style(&self, child_node_id: NodeId) -> Self::GridItemStyle<'_> {
        self.style(child_node_id)
    }

    fn set_detailed_grid_info(
        &mut self,
        node_id: NodeId,
        detailed_grid_info: DetailedGridInfo<Atom>,
    ) {
        if let Some(element) = self.node_mut(node_id).element_data_mut() {
            element.detailed_layout_info = DetailedLayoutInfo::Grid(Box::new(detailed_grid_info));
        }
    }
}

impl RoundTree for MeasuredTree<'_> {
    fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
        self.node(node_id)
            .try_layout_data()
            .map_or_else(Layout::new, |data| data.unrounded_layout)
    }

    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        *self.node_mut(node_id).final_layout_mut() = *layout;
    }

    fn is_out_of_flow(&self, node_id: NodeId) -> bool {
        let style = self.style(node_id);
        style.display != Display::None
            && style.position.is_out_of_flow()
            && self.node(node_id).oof_containing_block.get().is_some()
    }

    fn hoisted_child_count(&self, node_id: NodeId) -> usize {
        self.node(node_id).hoisted_children.borrow().len()
    }

    fn get_hoisted_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        taffy_node_id(self.node(node_id).hoisted_children.borrow()[index])
    }
}

/// A tag name for comparisons that do not go through markup5ever's static atom macros.
pub(crate) fn local(name: &str) -> LocalName {
    LocalName::from(name)
}

/// The Taffy style blitz-dom lays `node` out with: stylo's computed values as stylo_taffy
/// converts them, before this pass writes anything into its own copy. A node without
/// computed values gets the default style.
fn blitz_style(node: &Node) -> Style<Atom> {
    node.primary_styles()
        .map(|style| stylo_taffy::to_taffy_style(&style))
        .unwrap_or_default()
}

/// The inputs blitz-dom's inline layout gives the boxes on the lines of an inline root laid
/// out with `inputs`: its content box as available space, every box sized as itself, and no
/// margin collapsing. A copy of the start of `compute_inline_layout_inner` in blitz-dom's
/// `layout/inline/layout.rs`, which this must follow for the layout cache to be shared.
/// `None` when the root would collapse through as an empty box.
fn inline_child_inputs(
    style: &Style<Atom>,
    inputs: LayoutInput,
    is_anonymous: bool,
) -> Option<LayoutInput> {
    use taffy::MaybeMath as _;
    let LayoutInput {
        known_dimensions,
        parent_size,
        available_space,
        sizing_mode,
        ..
    } = inputs;
    let padding = style
        .padding
        .resolve_or_zero(parent_size.width, resolve_calc_value);
    let border = style
        .border
        .resolve_or_zero(parent_size.width, resolve_calc_value);
    let container_pb = padding + border;
    let box_sizing_adjustment = if style.box_sizing == BoxSizing::ContentBox {
        container_pb.sum_axes()
    } else {
        Size::ZERO
    };
    let gutter = |overflow: taffy::Overflow| match overflow {
        taffy::Overflow::Scroll => style.scrollbar_width,
        _ => 0.0,
    };
    let mut content_box_inset = container_pb;
    content_box_inset.right += gutter(style.overflow.y);
    content_box_inset.bottom += gutter(style.overflow.x);

    let (node_size, node_min_size, node_max_size) = match sizing_mode {
        SizingMode::ContentSize => (known_dimensions, Size::NONE, Size::NONE),
        SizingMode::InherentSize => {
            let aspect_ratio = style.aspect_ratio;
            let style_size = style
                .size
                .maybe_resolve(parent_size, resolve_calc_value)
                .maybe_apply_aspect_ratio(aspect_ratio)
                .maybe_add(box_sizing_adjustment);
            let style_min_size = style
                .min_size
                .maybe_resolve(parent_size, resolve_calc_value)
                .maybe_apply_aspect_ratio(aspect_ratio)
                .maybe_add(box_sizing_adjustment);
            let style_max_size = style
                .max_size
                .maybe_resolve(parent_size, resolve_calc_value)
                .maybe_add(box_sizing_adjustment);
            let node_size =
                known_dimensions.or(style_size.maybe_clamp(style_min_size, style_max_size));
            (node_size, style_min_size, style_max_size)
        }
    };

    let available_space = Size {
        width: known_dimensions
            .width
            .map(AvailableSpace::from)
            .unwrap_or(available_space.width)
            .maybe_set(known_dimensions.width)
            .maybe_set(node_size.width)
            .map_definite_value(|size| {
                (size.maybe_clamp(node_min_size.width, node_max_size.width)
                    - content_box_inset.horizontal_axis_sum())
                .max(0.0)
            }),
        height: known_dimensions
            .height
            .map(AvailableSpace::from)
            .unwrap_or(available_space.height)
            .maybe_set(known_dimensions.height)
            .maybe_set(node_size.height)
            .map_definite_value(|size| {
                (size.maybe_clamp(node_min_size.height, node_max_size.height)
                    - content_box_inset.vertical_axis_sum())
                .max(0.0)
            }),
    };
    Some(LayoutInput {
        known_dimensions: Size::NONE,
        available_space,
        sizing_mode: SizingMode::InherentSize,
        parent_size: Size {
            width: available_space.width.into_option(),
            height: if is_anonymous {
                parent_size.height
            } else {
                available_space.height.into_option()
            },
        },
        vertical_margins_are_collapsible: Line::FALSE,
        ..inputs
    })
}

/// The inputs blitz-dom lays an atomic inline box out with: the line's inputs less the box's
/// margins, with a sizing keyword on its `width` resolved, as a full layout. A copy of
/// `inline_box_inputs` in blitz-dom's `layout/inline/layout.rs` (with the workspace's patch,
/// which lays the box out in full even when the line is only measured, so that the cached
/// result keeps the box's baseline), which this must follow for the layout cache to be
/// shared.
fn inline_box_inputs(
    width_style: Dimension,
    margin: Rect<f32>,
    child_inputs: LayoutInput,
) -> LayoutInput {
    use taffy::CompactLength;
    use taffy::MaybeMath as _;
    let mut inputs = child_inputs;
    #[cfg(feature = "patched-blitz")]
    {
        inputs.run_mode = RunMode::PerformLayout;
        inputs.axis = RequestedAxis::Both;
    }
    inputs.available_space = inputs
        .available_space
        .maybe_sub(margin.sum_axes())
        .maybe_max(Size::ZERO);
    let stretch_width = inputs.available_space.width.into_option();
    let percent_basis = child_inputs.parent_size.width;
    match width_style.tag() {
        CompactLength::MIN_CONTENT_TAG => inputs.available_space.width = AvailableSpace::MinContent,
        CompactLength::MAX_CONTENT_TAG => inputs.available_space.width = AvailableSpace::MaxContent,
        CompactLength::FIT_CONTENT_PX_TAG => {
            inputs.available_space.width = AvailableSpace::Definite(width_style.value())
        }
        CompactLength::FIT_CONTENT_PERCENT_TAG => {
            if let Some(basis) = percent_basis {
                inputs.available_space.width =
                    AvailableSpace::Definite(basis * width_style.value());
            }
        }
        CompactLength::FIT_CONTENT_KEYWORD_TAG => {
            if let Some(width) = stretch_width {
                inputs.available_space.width = AvailableSpace::Definite(width);
            }
        }
        _ if width_style.is_fit_content_calc() => {
            if let Some(basis) = percent_basis {
                inputs.available_space.width =
                    AvailableSpace::Definite(resolve_calc_value(width_style.calc_value(), basis));
            }
        }
        CompactLength::STRETCH_TAG => {
            if let Some(width) = stretch_width {
                inputs.known_dimensions.width = Some(width);
                inputs.available_space.width = AvailableSpace::Definite(width);
            }
        }
        _ => {}
    }
    inputs
}
