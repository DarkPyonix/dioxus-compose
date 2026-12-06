//! The layout pass: Taffy over blitz-dom's styled tree, with text sizes from a
//! caller-supplied [`TextMeasurer`].
//!
//! blitz-dom lays itself out by implementing Taffy's tree traits on `BaseDocument`
//! (`layout/mod.rs`), and measures every inline formatting context with Parley inside that
//! implementation (`layout/inline.rs`, `compute_inline_layout`). Both are private to the
//! crate and there is no hook for another measurer. What it does make public is every piece
//! the traits need: each node's Taffy style, layout children, cache and layout fields, the
//! inline-root flag, and the style and construction steps of `resolve` one by one.
//!
//! So this module implements the same traits on a wrapper around the document. Block, flex
//! and grid containers run Taffy's own algorithms over the wrapper, exactly as blitz-dom
//! does. An inline formatting context whose text is all in one font, with no inline boxes
//! and no inline element that pads or borders its text, is sized by the measurer, generated
//! content (`::before` and `::after`) included. Everything else (tables, replaced elements,
//! form controls, inline contexts that mix fonts or embed boxes) is handed back to
//! blitz-dom's own implementation for that subtree, so it keeps working, measured by Parley.
//!
//! Taffy 0.9 has no intrinsic size keywords, and stylo_taffy turns `width`, `min-width` and
//! `max-width` of `min-content`, `max-content` and `fit-content` into `auto`. So before a
//! container is laid out, the children that use them are measured and the result is written
//! into their Taffy styles as a length.
//!
//! A `<select>` is sized here as a control of its own: as wide as its widest option plus
//! room for the dropdown's indicator, one line tall. Its options are not laid out.
//!
//! A `<button>` that is not a flex or grid container has its content centred top to bottom
//! in its content box, where Chromium centres the anonymous box it lays a button's content
//! out in (see [`centres_content`]).
//!
//! stylo_taffy reads `position: fixed` as `absolute`, and Taffy places an absolutely
//! positioned box against its parent. A fixed box belongs to the viewport, so once the tree
//! is laid out each fixed box is sized and placed again against the viewport, and its
//! location is kept in viewport coordinates (see [`is_fixed`]).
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

use blitz_dom::node::{NodeFlags, TextLayout};
use blitz_dom::{Atom, BaseDocument, LocalName, Node, NodeData};
use style::properties::generated::longhands::position::computed_value::T as Position;
use style::values::computed::length_percentage::CalcLengthPercentage;
use style::values::computed::{
    Display as StyloDisplay, Length, LengthPercentage, MaxSize as StyloMaxSize, Size as StyloSize,
};
use style::values::specified::box_::DisplayOutside;
use taffy::{
    AvailableSpace, BoxSizing, Cache, CacheTree, Dimension, Display, FlexDirection, FlexWrap,
    Layout, LayoutBlockContainer, LayoutFlexboxContainer, LayoutGridContainer, LayoutInput,
    LayoutOutput, LayoutPartialTree, Line, MaybeResolve, NodeId, Point, Rect, RequestedAxis,
    ResolveOrZero, RoundTree, RunMode, Size, SizingMode, Style, TraversePartialTree, TraverseTree,
    compute_block_layout, compute_cached_layout, compute_flexbox_layout, compute_grid_layout,
    compute_leaf_layout, compute_root_layout, round_layout,
};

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
        .is_some_and(|style| style.clone_position() == Position::Fixed)
}

/// Whether a box is `position: sticky`. Its CSS insets clamp its painted position against
/// the nearest scroll container rather than shifting its normal-flow layout position.
pub(crate) fn is_sticky(node: &Node) -> bool {
    node.primary_styles()
        .is_some_and(|style| style.clone_position() == Position::Sticky)
}

/// Clears Taffy's relative insets on `position: sticky` boxes before layout so they sit at
/// their normal-flow positions; their CSS insets are applied when clamping against the
/// scroll viewport during display list construction.
fn clear_sticky_insets(doc: &mut BaseDocument) {
    let sticky: Vec<usize> = doc
        .tree()
        .iter()
        .filter_map(|(id, node)| is_sticky(node).then_some(id))
        .collect();
    for id in sticky {
        if let Some(node) = doc.get_node_mut(id) {
            node.style.inset = Rect {
                left: taffy::LengthPercentageAuto::auto(),
                right: taffy::LengthPercentageAuto::auto(),
                top: taffy::LengthPercentageAuto::auto(),
                bottom: taffy::LengthPercentageAuto::auto(),
            };
        }
    }
}

/// Whether `id` is a replaced element or a form control, whose `auto` width is its own
/// size (from its attributes, its image or the widget it stands for) rather than the
/// width of anything it contains.
fn is_replaced(doc: &BaseDocument, id: usize) -> bool {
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
        && node.style.display == Display::Block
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

/// Resolves a CSS `calc()` that Taffy carries as an opaque pointer to stylo's value.
pub(crate) fn resolve_calc_value(calc_ptr: *const (), basis: f32) -> f32 {
    // Taffy only hands back pointers that stylo_taffy stored when it converted a computed
    // `calc()`, and the computed style that owns the value outlives the layout pass.
    let calc = unsafe { &*(calc_ptr as *const CalcLengthPercentage) };
    calc.resolve(Length::new(basis)).px()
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
    pub(crate) styles: HashMap<usize, Style<Atom>>,
    /// The computed values each node had at the last pass. They are compared by address,
    /// so the values themselves are kept: an address alone could be handed to a new
    /// value once the old one is freed, and a changed style would then read as unchanged.
    pub(crate) computed_ptrs:
        HashMap<usize, style::servo_arc::Arc<style::properties::ComputedValues>>,
    pub(crate) text_styles:
        HashMap<usize, (TextStyle, TextWhiteSpace, TextAlign, Rgba, TextDecoration)>,
    pub(crate) display_modes: HashMap<usize, StyloDisplay>,
    pub(crate) positions: HashMap<usize, Position>,
    pub(crate) viewport: Option<(u32, u32, u32)>,
    /// The nodes whose computed values the last [`resolve_styles_incremental`] found
    /// changed, compared value by value rather than by the identity of the values.
    pub(crate) restyled: Vec<usize>,
    /// Those of `restyled` whose text style, colour or text decoration changed: the ones
    /// whose change can reach the text the boxes inside them draw without restyling them.
    pub(crate) text_restyled: Vec<usize>,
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

    pub(crate) fn forget(&mut self, id: usize) {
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

/// Runs stylo's cascade and blitz-dom's box construction: everything `BaseDocument::resolve`
/// does except its own layout, which [`run_layout`] replaces.
///
/// `now` is the time in seconds that CSS transitions and animations are resolved at. A
/// transition or animation starts at the time of the resolve that first sees it, and a
/// document resolved at 0 every time never moves past its first values.
pub(crate) fn resolve_styles(doc: &mut BaseDocument, now: f64) {
    note_styled!(nodes_in_document(doc));
    doc.resolve_stylist(now);
    doc.resolve_layout_children();
    doc.resolve_deferred_tasks();
    let root = doc.root_element().id;
    doc.flush_styles_to_layout(root);
}

/// Resolves styles incrementally against `state`.
///
/// When `tree_dirty` is false and no restyled node changed its `display`, `position`, or
/// text-shaping properties, skips full box reconstruction (`resolve_layout_children` and
/// `resolve_deferred_tasks`) and updates Taffy styles only on nodes whose computed style
/// changed. When box reconstruction does run, preserves Taffy caches on clean nodes outside
/// the dirty subtrees and their ancestors.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_styles_incremental(
    doc: &mut BaseDocument,
    now: f64,
    tree_dirty: bool,
    dirty_nodes: &HashSet<usize>,
    dirty_children_nodes: &HashSet<usize>,
    dirty_style_nodes: &HashSet<usize>,
    non_inherited_style_nodes: &HashSet<usize>,
    state: &mut LayoutState,
) -> HashSet<usize> {
    // A control whose disabled state changes takes a snapshot here, before the children
    // are parked, so it is kept for the restyle. `resolve_stylist` runs the same update
    // again, but by then a parked control is not in the tree it walks.
    #[cfg(feature = "patched-blitz")]
    doc.update_form_control_states();
    let mut parked_restyle_children: Vec<(usize, Vec<usize>, Option<usize>)> = Vec::new();
    if state.initialized {
        for &id in non_inherited_style_nodes {
            let can_park = doc.get_node(id).is_some_and(|n| {
                n.flags.is_in_document()
                    && n.primary_styles().is_some()
                    && !n.has_snapshot
                    && n.selector_flags.borrow().is_empty()
                    && n.stylo_element_data.borrow().as_ref().is_some_and(|d| {
                        !d.hint
                            .intersects(style::invalidation::element::restyle_hints::RestyleHint::RESTYLE_DESCENDANTS)
                    })
            });
            if !can_park {
                continue;
            }
            let children = doc
                .get_node(id)
                .map(|n| n.children.clone())
                .unwrap_or_default();
            if children.is_empty() {
                continue;
            }
            let mut keep = Vec::new();
            let mut park = Vec::new();
            let mut all_siblings_clean_or_new = true;
            for (idx, &cid) in children.iter().enumerate() {
                let child_needs_style = dirty_nodes.contains(&cid)
                    || dirty_children_nodes.contains(&cid)
                    || dirty_style_nodes.contains(&cid)
                    || doc.get_node(cid).is_some_and(|cn| {
                        cn.has_snapshot
                            || match &cn.data {
                                NodeData::Element(_) => {
                                    cn.stylo_element_data.borrow().as_ref().is_none_or(|cd| {
                                        cd.styles.primary.is_none() || !cd.hint.is_empty()
                                    })
                                }
                                _ => false,
                            }
                    });
                let child_has_flags = doc
                    .get_node(cid)
                    .is_some_and(|cn| !cn.selector_flags.borrow().is_empty());
                if child_has_flags {
                    all_siblings_clean_or_new = false;
                    break;
                }
                if child_needs_style {
                    keep.push(cid);
                } else {
                    park.push((idx, cid));
                }
            }
            if !all_siblings_clean_or_new || park.is_empty() {
                continue;
            }
            let saved_damage = doc.get_node(id).and_then(|n| {
                n.stylo_element_data
                    .borrow()
                    .as_ref()
                    .map(|d| d.damage.bits())
            });
            if let Some(node) = doc.get_node_mut(id) {
                node.children = keep;
                parked_restyle_children.push((id, children, saved_damage.map(|b| b as usize)));
            }
        }
    }

    doc.resolve_stylist(now);

    for (id, children, saved_damage) in parked_restyle_children {
        if let Some(node) = doc.get_node_mut(id) {
            node.children = children;
            if let Some(bits) = saved_damage
                && let Some(data) = node.stylo_element_data.borrow_mut().as_mut()
            {
                data.damage |= style::selector_parser::RestyleDamage::from_bits_retain(bits as u16);
            }
        }
    }

    let mut need_box_rebuild = !state.initialized || tree_dirty;
    let mut box_style_changed_nodes = HashSet::new();
    let mut text_style_changed_nodes = HashSet::new();
    let mut computed_changed_nodes = Vec::new();
    let mut restyled = Vec::new();

    for (id, node) in doc.tree().iter() {
        if !node.flags.is_in_document() {
            continue;
        }
        let Some(primary) = node.primary_styles() else {
            continue;
        };
        let Some(held) = node
            .stylo_element_data
            .borrow()
            .as_ref()
            .and_then(|data| data.styles.primary.clone())
        else {
            continue;
        };
        if state.initialized
            && state
                .computed_ptrs
                .get(&id)
                .is_some_and(|kept| style::servo_arc::Arc::ptr_eq(kept, &held))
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
            restyled.push(id);
        }
        state.computed_ptrs.insert(id, held);
        computed_changed_nodes.push(id);

        let disp = primary.clone_display();
        let pos = primary.clone_position();
        if state.display_modes.insert(id, disp) != Some(disp) {
            if state.initialized {
                box_style_changed_nodes.insert(id);
            }
            need_box_rebuild = true;
        }
        if state.positions.insert(id, pos) != Some(pos) {
            if state.initialized {
                box_style_changed_nodes.insert(id);
            }
            need_box_rebuild = true;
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
                    need_box_rebuild = true;
                }
            }
            state.text_styles.insert(id, ts);
        }
    }

    note_styled!(if need_box_rebuild {
        nodes_in_document(doc)
    } else {
        computed_changed_nodes.len()
    });

    let mut saved_caches: HashMap<usize, Cache> = HashMap::new();
    if state.initialized {
        for (id, node) in doc.tree().iter() {
            if node.flags.is_in_document() || node.layout_parent.get().is_some() {
                saved_caches.insert(id, node.cache.clone());
            }
        }
    }

    if need_box_rebuild {
        let mut parked: Vec<ParkedBoxSubtree> = Vec::new();

        if state.initialized {
            let mut rebuild_tree = HashSet::new();
            let mut stack: Vec<usize> = dirty_nodes
                .iter()
                .chain(box_style_changed_nodes.iter())
                .chain(text_style_changed_nodes.iter())
                .copied()
                .collect();
            while let Some(id) = stack.pop() {
                if rebuild_tree.insert(id)
                    && let Some(node) = doc.get_node(id)
                {
                    stack.extend(node.children.iter().copied());
                    if let Some(lc) = node.layout_children.borrow().as_ref() {
                        stack.extend(lc.iter().copied());
                    }
                }
            }
            for &seed in dirty_nodes
                .iter()
                .chain(dirty_children_nodes.iter())
                .chain(box_style_changed_nodes.iter())
                .chain(text_style_changed_nodes.iter())
            {
                let mut cur = Some(seed);
                while let Some(id) = cur {
                    rebuild_tree.insert(id);
                    if let Some(node) = doc.get_node(id) {
                        if let Some(el) = node.element_data()
                            && matches!(
                                el.name.local.as_ref(),
                                "ol" | "ul" | "table" | "thead" | "tbody" | "tfoot" | "tr"
                            )
                        {
                            let mut sub = node.children.clone();
                            while let Some(sub_id) = sub.pop() {
                                if rebuild_tree.insert(sub_id)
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

            let candidate_ids: Vec<usize> = doc
                .tree()
                .iter()
                .filter_map(|(id, node)| {
                    if !node.flags.is_in_document()
                        || rebuild_tree.contains(&id)
                        || node.before.is_some()
                        || node.after.is_some()
                    {
                        return None;
                    }
                    let has_box =
                        node.layout_children.borrow().is_some() || node.flags.is_inline_root();
                    if !has_box {
                        return None;
                    }
                    let el = node.element_data()?;
                    if matches!(
                        el.name.local.as_ref(),
                        "html"
                            | "body"
                            | "ol"
                            | "ul"
                            | "table"
                            | "svg"
                            | "input"
                            | "textarea"
                            | "select"
                    ) {
                        return None;
                    }
                    let disp = state.display_modes.get(&id)?;
                    if disp.outside() != DisplayOutside::Block {
                        return None;
                    }
                    let has_pseudo =
                        node.stylo_element_data.borrow().as_ref().is_some_and(|d| {
                            d.styles.pseudos.as_array().iter().any(Option::is_some)
                        });
                    if has_pseudo {
                        return None;
                    }
                    Some(id)
                })
                .collect();

            for id in candidate_ids {
                if let Some(node) = doc.get_node_mut(id) {
                    let children = std::mem::take(&mut node.children);
                    let flags = node.flags;
                    let inline_layout = node
                        .element_data_mut()
                        .and_then(|el| el.inline_layout_data.take());
                    let layout_children = node.layout_children.borrow_mut().take();
                    let paint_children = node.paint_children.borrow_mut().take();
                    parked.push(ParkedBoxSubtree {
                        id,
                        children,
                        flags,
                        inline_layout,
                        layout_children,
                        paint_children,
                    });
                }
            }
        }

        doc.resolve_layout_children();
        doc.resolve_deferred_tasks();
        let root = doc.root_element().id;
        doc.flush_styles_to_layout(root);

        for item in parked {
            if let Some(node) = doc.get_node_mut(item.id) {
                node.children = item.children;
                node.flags = item.flags;
                if let Some(el) = node.element_data_mut() {
                    el.inline_layout_data = item.inline_layout;
                }
                *node.layout_children.borrow_mut() = item.layout_children;
                *node.paint_children.borrow_mut() = item.paint_children;
            }
        }
        flush_changed_nodes_only(doc, &computed_changed_nodes);
    } else {
        flush_changed_nodes_only(doc, &computed_changed_nodes);
    }

    let mut style_changed_nodes = HashSet::new();
    if need_box_rebuild {
        for (id, node) in doc.tree().iter() {
            if !node.flags.is_in_document() && node.layout_parent.get().is_none() {
                continue;
            }
            if state.styles.get(&id) != Some(&node.style) {
                state.styles.insert(id, node.style.clone());
                style_changed_nodes.insert(id);
            }
        }
    } else {
        for &id in &computed_changed_nodes {
            if let Some(node) = doc.get_node(id)
                && state.styles.get(&id) != Some(&node.style)
            {
                state.styles.insert(id, node.style.clone());
                style_changed_nodes.insert(id);
            }
        }
    }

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

    // Include descendants of any seed in `dirty_nodes` or `text_style_changed_nodes`.
    let mut stack: Vec<usize> = dirty_nodes
        .iter()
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
                    let mut sub = node.children.clone();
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

    if state.initialized {
        for (id, saved) in saved_caches {
            if !invalidated.contains(&id)
                && let Some(node) = doc.get_node_mut(id)
            {
                node.cache = saved;
            }
        }
    }

    for &id in &invalidated {
        state.texts.texts.remove(&id);
    }
    state.restyled = restyled;
    state.text_restyled = text_style_changed_nodes.iter().copied().collect();
    state.boxes_rebuilt = need_box_rebuild;
    state.initialized = true;
    invalidated
}

/// Whether two computed styles hold the same values, style struct by style struct. Every
/// struct this style engine computes is compared, so no property can change unseen.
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

struct ParkedBoxSubtree {
    id: usize,
    children: Vec<usize>,
    flags: NodeFlags,
    inline_layout: Option<Box<TextLayout>>,
    layout_children: Option<Vec<usize>>,
    paint_children: Option<Vec<usize>>,
}

/// Flushes the computed style of `id` alone to its Taffy style, leaving its children's as
/// they are.
pub(crate) fn flush_node_alone(doc: &mut BaseDocument, id: usize) {
    if doc.get_node(id).is_none() {
        return;
    }
    note_styled!(1);
    let children = doc
        .get_node(id)
        .and_then(|n| n.layout_children.borrow_mut().take());
    doc.flush_styles_to_layout(id);
    if let Some(node) = doc.get_node(id) {
        *node.layout_children.borrow_mut() = children;
    }
}

/// Flushes computed styles to Taffy styles for `changed_nodes` without recursing into
/// their unchanged subtrees, and updates the `layout_children` / `paint_children` sort
/// order of their immediate parents without recursing into sibling subtrees.
fn flush_changed_nodes_only(doc: &mut BaseDocument, changed_nodes: &[usize]) {
    let mut flush_parents = HashSet::new();
    for &id in changed_nodes {
        let children = doc
            .get_node(id)
            .and_then(|n| n.layout_children.borrow_mut().take());
        doc.flush_styles_to_layout(id);
        if let Some(node) = doc.get_node(id) {
            *node.layout_children.borrow_mut() = children;
            if let Some(parent) = node.layout_parent.get().or(node.parent) {
                flush_parents.insert(parent);
            }
        }
    }
    for parent in flush_parents {
        let children = doc
            .get_node(parent)
            .and_then(|n| n.layout_children.borrow_mut().take());
        if let Some(mut children) = children {
            let mut child_grandchildren: Vec<(usize, Option<Vec<usize>>)> =
                Vec::with_capacity(children.len());
            for &c in &children {
                let gc = doc
                    .get_node(c)
                    .and_then(|n| n.layout_children.borrow_mut().take());
                child_grandchildren.push((c, gc));
            }
            if let Some(node) = doc.get_node(parent) {
                *node.layout_children.borrow_mut() = Some(std::mem::take(&mut children));
            }
            doc.flush_styles_to_layout(parent);
            for (c, gc) in child_grandchildren {
                if let Some(node) = doc.get_node(c) {
                    *node.layout_children.borrow_mut() = gc;
                }
            }
        }
    }
}

/// Lays the document out at its current viewport. Returns the text measured on the way,
/// keyed by the inline formatting context that holds it, and the list markers that are
/// drawn on their own.
pub(crate) fn run_layout(doc: &mut BaseDocument, measurer: &mut dyn TextMeasurer) -> MeasuredTexts {
    let mut laid_out = run_layout_pass(doc, measurer, None);
    // A measurer that answers from outside the pass (the renderer) is given the questions
    // the pass asked, all at once, and the page is laid out again with its answers. The
    // answers are kept, so the second pass asks nothing new unless a width moved.
    for _ in 0..MAX_SETTLE_PASSES {
        if !measurer.settle() {
            break;
        }
        laid_out = run_layout_pass(doc, measurer, None);
    }
    laid_out
}

/// Incremental counterpart to [`run_layout`] that preserves Taffy caches and measured text
/// runs on clean subtrees.
pub(crate) fn run_layout_incremental(
    doc: &mut BaseDocument,
    measurer: &mut dyn TextMeasurer,
    state: &mut LayoutState,
    invalidated: &HashSet<usize>,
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
    let mut laid_out = run_layout_pass(doc, measurer, filter);
    for _ in 0..MAX_SETTLE_PASSES {
        if !measurer.settle() {
            break;
        }
        laid_out = run_layout_pass(doc, measurer, filter);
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

fn run_layout_pass(
    doc: &mut BaseDocument,
    measurer: &mut dyn TextMeasurer,
    invalidated: Option<&HashSet<usize>>,
) -> MeasuredTexts {
    // No size blitz-dom measured with Parley may answer for a node this pass measures.
    match invalidated {
        Some(dirty) => {
            for &id in dirty {
                if let Some(node) = doc.get_node_mut(id) {
                    node.cache.clear();
                }
            }
        }
        None => {
            let ids: Vec<usize> = doc.tree().iter().map(|(id, _)| id).collect();
            for id in ids {
                if let Some(node) = doc.get_node_mut(id) {
                    node.cache.clear();
                }
            }
        }
    }

    let viewport = doc.viewport();
    let scale = viewport.scale();
    let width = viewport.window_size.0 as f32 / scale;
    let height = viewport.window_size.1 as f32 / scale;
    let root = NodeId::from(doc.root_element().id);
    size_selects_in_lines(doc, measurer);
    size_widgets(doc);
    size_image_fallbacks(doc, measurer);
    clear_sticky_insets(doc);

    let mut texts = HashMap::new();
    let mut tree = MeasuredTree {
        doc: &mut *doc,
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
    let markers = measure_markers(doc, measurer, &texts);
    let alts = measure_alts(doc, measurer);
    MeasuredTexts {
        texts,
        markers,
        alts,
    }
}

/// The attribute that marks an element as the place of a Compose widget.
pub(crate) const WIDGET_ATTRIBUTE: &str = "data-compose-widget";

fn widget_attr_name() -> LocalName {
    thread_local! {
        static NAME: LocalName = LocalName::from(WIDGET_ATTRIBUTE);
    }
    NAME.with(Clone::clone)
}

/// The token of the widget an element stands for, if it is the place of one.
fn widget_token(node: &Node) -> Option<u32> {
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
fn size_widgets(doc: &mut BaseDocument) {
    let widget_ids: Vec<(usize, u32)> = doc
        .tree()
        .iter()
        .filter(|(_, node)| node.flags.is_in_document())
        .filter_map(|(id, node)| Some((id, widget_token(node)?)))
        .collect();
    for (id, token) in widget_ids {
        let Some((width, height)) = crate::html_widget::size_of(token, id) else {
            continue;
        };
        let Some(node) = doc.get_node_mut(id) else {
            continue;
        };
        let style = &mut node.style;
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
        node.cache.clear();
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
fn size_image_fallbacks(doc: &mut BaseDocument, measurer: &mut dyn TextMeasurer) {
    let images: Vec<usize> = doc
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
        let inline = computed.clone_display() == StyloDisplay::Inline;
        let text_style = convert::text_style(&computed);
        drop(computed);

        let target = match fallback_alt(node) {
            None => css,
            Some(alt) => {
                let style = &node.style;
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

        let Some(node) = doc.get_node_mut(id) else {
            continue;
        };
        let mut changed = false;
        if let Some(width) = target.width
            && node.style.size.width != width
        {
            node.style.size.width = width;
            changed = true;
        }
        if let Some(height) = target.height
            && node.style.size.height != height
        {
            node.style.size.height = height;
            changed = true;
        }
        if changed {
            node.cache.clear();
        }
    }
}

/// Lays out the alt text of every `<img>` drawn as a broken image in the content box layout
/// gave it.
fn measure_alts(
    doc: &BaseDocument,
    measurer: &mut dyn TextMeasurer,
) -> HashMap<usize, MeasuredAlt> {
    let mut alts = HashMap::new();
    for (id, node) in doc.tree().iter() {
        if !node.flags.is_in_document() || node.style.display == Display::None {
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
        let layout = &node.final_layout;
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
    measurer: &mut dyn TextMeasurer,
    texts: &HashMap<usize, MeasuredText>,
) -> HashMap<usize, MeasuredMarker> {
    let mut markers = HashMap::new();
    for (id, node) in doc.tree().iter() {
        if !node.flags.is_in_document() {
            continue;
        }
        if node.element_data().is_none() || node.style.display == Display::None {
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
    owner: usize,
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
    /// An inline formatting context sized by the measurer. `None` when it holds no text.
    Measured(Option<PreparedText>),
    Block,
    Flex,
    Grid,
}

struct MeasuredTree<'a> {
    doc: &'a mut BaseDocument,
    measurer: &'a mut dyn TextMeasurer,
    texts: &'a mut HashMap<usize, MeasuredText>,
}

impl MeasuredTree<'_> {
    fn node(&self, id: NodeId) -> &Node {
        self.doc
            .get_node(usize::from(id))
            .expect("Taffy only visits nodes the document lists as layout children")
    }

    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        self.doc
            .get_node_mut(usize::from(id))
            .expect("Taffy only visits nodes the document lists as layout children")
    }

    fn route(&self, id: usize) -> Route {
        let Some(node) = self.doc.get_node(id) else {
            return Route::Hidden;
        };
        match &node.data {
            NodeData::Document => Route::Block,
            NodeData::Element(element) | NodeData::AnonymousBlock(element) => {
                let tag: &str = &element.name.local;
                if tag == "select" && matches!(node.data, NodeData::Element(_)) {
                    return match node.style.display {
                        Display::None => Route::Hidden,
                        _ => Route::Select,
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
                match node.style.display {
                    Display::Block => Route::Block,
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
    fn compute_select(&mut self, id: usize, inputs: LayoutInput) -> LayoutOutput {
        let style = self.node(NodeId::from(id)).style.clone();
        let content = select_content_size(&*self.doc, id, &mut *self.measurer);
        compute_leaf_layout(inputs, &style, resolve_calc_value, |_, _| content)
    }

    /// Sizes embedded inline boxes (buttons, images, inline-blocks) inside an inline formatting
    /// context before blitz-dom lays out the line, so their children and text runs are measured
    /// by this tree and recorded in measured texts.
    fn pre_measure_inline_boxes(&mut self, node_id: NodeId, inputs: LayoutInput) {
        let id = usize::from(node_id);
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
        let style = node.style.clone();
        let boxes: Vec<usize> = layout
            .layout
            .inline_boxes()
            .iter()
            .map(|ibox| ibox.id as usize)
            .collect();
        if boxes.is_empty() {
            return;
        }
        let mut child_space = None;
        compute_leaf_layout(
            inputs,
            &style,
            resolve_calc_value,
            |_known, available_space| {
                child_space = Some(available_space);
                Size::ZERO
            },
        );
        let Some(available_space) = child_space else {
            return;
        };
        let child_inputs = LayoutInput {
            known_dimensions: Size::NONE,
            available_space,
            parent_size: available_space.into_options(),
            ..inputs
        };
        for box_id in boxes {
            let is_abs = self
                .doc
                .get_node(box_id)
                .and_then(|n| n.primary_styles())
                .is_some_and(|s| {
                    matches!(s.clone_position(), Position::Absolute | Position::Fixed)
                });
            if is_abs {
                continue;
            }
            self.compute_child_layout(NodeId::from(box_id), child_inputs);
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
    fn measure_table_texts(&mut self, table_id: usize) {
        let mut stack = vec![table_id];
        while let Some(id) = stack.pop() {
            let Some(node) = self.doc.get_node(id) else {
                continue;
            };
            if node.style.display == Display::None {
                continue;
            }
            if id != table_id && node.flags.is_table_root() {
                continue;
            }
            let children = node.children.clone();
            if node.flags.is_inline_root() {
                let layout = node.unrounded_layout;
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

    /// Sizes and places every `position: fixed` box under `root` against the viewport,
    /// outer boxes before the boxes inside them. A fixed box's location is written in
    /// viewport coordinates.
    ///
    /// The insets, sizes, margins, padding and borders resolve against the viewport, as
    /// they do against any containing block, by the rules Taffy applies to absolutely
    /// positioned boxes. On an axis where both insets are `auto` the box stays where it
    /// would have been in flow (its static position), which Taffy has already worked out
    /// against its parent; that place is turned into viewport coordinates here, without the
    /// `transform` of any ancestor.
    fn place_fixed_boxes(&mut self, root: NodeId, viewport: Size<f32>) {
        let mut fixed = Vec::new();
        collect_fixed(&*self.doc, usize::from(root), &mut fixed);
        let mut placed = HashSet::new();
        for id in fixed {
            let static_origin = self.page_origin_of_parent(id, &placed);
            self.place_fixed(NodeId::from(id), viewport, static_origin);
            placed.insert(id);
        }
    }

    /// Where the parent of `id` is, in viewport coordinates: its layout location and every
    /// layout ancestor's added up, up to the first fixed one, whose location already is in
    /// viewport coordinates.
    fn page_origin_of_parent(&self, id: usize, fixed: &HashSet<usize>) -> Point<f32> {
        let mut origin = Point { x: 0.0, y: 0.0 };
        let mut current = self
            .doc
            .get_node(id)
            .and_then(|node| node.layout_parent.get());
        while let Some(ancestor) = current {
            let Some(node) = self.doc.get_node(ancestor) else {
                break;
            };
            origin.x += node.unrounded_layout.location.x;
            origin.y += node.unrounded_layout.location.y;
            if fixed.contains(&ancestor) {
                break;
            }
            current = node.layout_parent.get();
        }
        origin
    }

    fn place_fixed(&mut self, node: NodeId, viewport: Size<f32>, static_origin: Point<f32>) {
        let calc = resolve_calc_value;
        let style = self.node(node).style.clone();
        let current = self.node(node).unrounded_layout;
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
        let min_width = resolve(style.min_size.width, width, adjust_x)
            .unwrap_or(0.0)
            .max(insets_x);
        let min_height = resolve(style.min_size.height, height, adjust_y)
            .unwrap_or(0.0)
            .max(insets_y);
        let max_width = resolve(style.max_size.width, width, adjust_x);
        let max_height = resolve(style.max_size.height, height, adjust_y);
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

        self.node_mut(node).unrounded_layout = Layout {
            location,
            size,
            content_size: output.content_size,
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
        id: usize,
        prepared: Option<PreparedText>,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let style = self.node(NodeId::from(id)).style.clone();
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
            output.first_baselines.y = Some(top_inset + metrics.first_baseline);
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
        let id = usize::from(node_id);
        let node = self.node(node_id);
        if !centres_content(node) {
            return;
        }
        let padding = node
            .style
            .padding
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let border = node
            .style
            .border
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let top = padding.top + border.top;
        let inner = output.size.height - top - padding.bottom - border.bottom;

        let in_flow: Vec<usize> = self
            .child_ids(node_id)
            .map(usize::from)
            .filter(|&child| {
                self.doc
                    .get_node(child)
                    .is_some_and(|child| child.style.position != taffy::Position::Absolute)
            })
            .collect();
        let content = if let Some(text) = self.texts.get(&id) {
            text.metrics.height
        } else if let Some(height) = inline_content_height(node) {
            height
        } else {
            let bottom = in_flow
                .iter()
                .filter_map(|&child| self.doc.get_node(child))
                .map(|child| {
                    let layout = &child.unrounded_layout;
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
                child.unrounded_layout.location.y += offset;
            }
        }
    }

    /// Puts the main-axis `gap` back between the items of a flex line whose free space went
    /// to `auto` margins.
    ///
    /// Taffy 0.9 subtracts the gaps from a line's free space and hands the rest to the auto
    /// margins, but then places the items one after another with no gap between them, so a
    /// row such as an icon, a label and a shortcut pushed to the end by `margin-left: auto`
    /// draws its icon and label touching. Chromium keeps the gaps: the line fills the
    /// container either way, so the only thing missing is each item's share of the gaps
    /// before it, and that is what moves here. Lines without auto margins, or with no room
    /// for them to take, Taffy places correctly and are left alone.
    fn restore_gaps_beside_auto_margins(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        output: &LayoutOutput,
    ) {
        let style = &self.node(node_id).style;
        let row = matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        );
        let reverse = matches!(
            style.flex_direction,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        );
        let wraps = style.flex_wrap != FlexWrap::NoWrap;
        let width = inputs.parent_size.width;
        let padding = style.padding.resolve_or_zero(width, resolve_calc_value);
        let border = style.border.resolve_or_zero(width, resolve_calc_value);
        let inner = Size {
            width: output.size.width - padding.left - padding.right - border.left - border.right,
            height: output.size.height - padding.top - padding.bottom - border.top - border.bottom,
        };
        let gap = style
            .gap
            .resolve_or_zero(inner.map(Some), resolve_calc_value);
        let gap = if row { gap.width } else { gap.height };
        if gap <= 0.0 {
            return;
        }

        // The flex items, in document order, with where each one starts and ends on the
        // main axis.
        let items: Vec<(usize, f32, f32)> = self
            .child_ids(node_id)
            .map(usize::from)
            .filter_map(|child| {
                let node = self.doc.get_node(child)?;
                if node.style.display == Display::None
                    || node.style.position == taffy::Position::Absolute
                {
                    return None;
                }
                let layout = &node.unrounded_layout;
                let (start, size) = if row {
                    (layout.location.x, layout.size.width)
                } else {
                    (layout.location.y, layout.size.height)
                };
                Some((child, start, start + size))
            })
            .collect();

        // A wrapping container's lines: each line starts again at the main-axis start, so
        // an item that does not follow the one before it (in placement order, which is the
        // reverse of document order for a reversed direction) begins a new line.
        let mut lines: Vec<&[(usize, f32, f32)]> = Vec::new();
        let mut first = 0;
        for index in 1..items.len() {
            let (_, previous_start, previous_end) = items[index - 1];
            let (_, start, end) = items[index];
            let breaks = if reverse {
                end > previous_start + 0.01
            } else {
                start < previous_end - 0.01
            };
            if wraps && breaks {
                lines.push(&items[first..index]);
                first = index;
            }
        }
        if first < items.len() {
            lines.push(&items[first..]);
        }

        for line in lines {
            // Taffy gives the free space to the auto margins only when there is some; with
            // none they are zero and the items are placed with their gaps.
            let takes_free_space = line.iter().any(|&(child, _, _)| {
                self.doc.get_node(child).is_some_and(|node| {
                    let (style, used) = (&node.style.margin, &node.unrounded_layout.margin);
                    let sides = if row {
                        [(style.left, used.left), (style.right, used.right)]
                    } else {
                        [(style.top, used.top), (style.bottom, used.bottom)]
                    };
                    sides
                        .iter()
                        .any(|&(margin, used)| margin.is_auto() && used > 0.0)
                })
            });
            if !takes_free_space {
                continue;
            }
            let count = line.len();
            for (index, &(child, _, _)) in line.iter().enumerate() {
                let placed = if reverse { count - 1 - index } else { index };
                let shift = placed as f32 * gap;
                if shift == 0.0 {
                    continue;
                }
                if let Some(node) = self.doc.get_node_mut(child) {
                    let location = &mut node.unrounded_layout.location;
                    if row {
                        location.x += shift;
                    } else {
                        location.y += shift;
                    }
                }
            }
        }
    }

    /// Writes the intrinsic width keywords of `parent`'s children into their Taffy styles.
    ///
    /// stylo_taffy reads `width`, `min-width` and `max-width` of `min-content`,
    /// `max-content` and `fit-content` as `auto`, because Taffy 0.9 has no such sizes. A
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
        let parent_style = &self.node(parent).style;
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
            let out_of_flow = (child.style.position == taffy::Position::Absolute).then(|| {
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
                intrinsic_widths(&*self.doc, usize::from(child_id), containing_width)
            else {
                continue;
            };
            if self.node(child_id).style.display == Display::None {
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
                let style = &mut self.node_mut(child_id).style;
                if keywords.width.is_some() {
                    style.size.width = Dimension::auto();
                }
                if keywords.min.is_some() {
                    style.min_size.width = Dimension::auto();
                }
                if keywords.max.is_some() {
                    style.max_size.width = Dimension::auto();
                }
            }
            if !keep_cache {
                self.node_mut(child_id).cache.clear();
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
                self.node_mut(child_id).cache.clear();
            }

            let style = &self.node(child_id).style;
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
            let length = |keyword: IntrinsicWidth| {
                Dimension::length((border_box(keyword) - content_box_adjustment).max(0.0))
            };
            let width = keywords.width.map(length);
            let min = keywords.min.map(length);
            let max = keywords.max.map(length);

            let style = &mut self.node_mut(child_id).style;
            if let Some(width) = width {
                style.size.width = width;
            }
            if let Some(min) = min {
                style.min_size.width = min;
            }
            if let Some(max) = max {
                style.max_size.width = max;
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
        let parent_style = &self.node(parent).style;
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
            let Some(keywords) = intrinsic_heights(&*self.doc, usize::from(child_id)) else {
                continue;
            };
            let child = self.node(child_id);
            if child.style.display == Display::None {
                continue;
            }
            let absolute = child.style.position == taffy::Position::Absolute;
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
                let style = &mut self.node_mut(child_id).style;
                if absolute {
                    // Over-constrained: the box keeps its content height and sits at `top`.
                    if !style.inset.top.is_auto() {
                        style.inset.bottom = taffy::LengthPercentageAuto::auto();
                    }
                } else {
                    let stretches = |align: Option<taffy::AlignItems>| {
                        matches!(align, None | Some(taffy::AlignItems::Stretch))
                    };
                    let start = match parent_display {
                        Display::Flex if row => Some(taffy::AlignItems::FlexStart),
                        Display::Grid => Some(taffy::AlignItems::Start),
                        _ => None,
                    };
                    if let Some(start) = start
                        && style.align_self.map_or(stretches(align_items), |align| {
                            align == taffy::AlignItems::Stretch
                        })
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
                let style = &mut self.node_mut(child_id).style;
                let height = style.size.height;
                style.size.height = Dimension::auto();
                if keywords.min {
                    style.min_size.height = Dimension::auto();
                }
                if keywords.max {
                    style.max_size.height = Dimension::auto();
                }
                height
            };
            self.node_mut(child_id).cache.clear();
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
            self.node_mut(child_id).cache.clear();

            let style = &self.node(child_id).style;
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
            let length = Dimension::length((content - content_box_adjustment).max(0.0));
            let style = &mut self.node_mut(child_id).style;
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
fn intrinsic_heights(doc: &BaseDocument, id: usize) -> Option<IntrinsicHeights> {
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
    id: usize,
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
fn prepare_inline(doc: &BaseDocument, root: usize) -> Option<Option<PreparedText>> {
    let node = doc.get_node(root)?;
    let element = node.element_data()?;
    let layout = element.inline_layout_data.as_ref()?;
    if !layout.layout.inline_boxes().is_empty() {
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
    let handled = |holder: usize| {
        LISTENING.with(|listening| listening.borrow().contains(&holder))
            || doc.get_node(holder).is_some_and(|node| {
                node.element_data()
                    .is_some_and(|element| &*element.name.local == "a")
                    && node.attr(local("href")).is_some()
            })
    };
    let interactive_owner = |holder: usize| -> Option<usize> {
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

    let styled = |id: usize| {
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
    let mut helds: HashMap<usize, inline_spans::Held> = HashMap::new();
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
        let known = |holder: usize| helds.contains_key(&holder);
        let Some(segments) = inline_spans::align(own_text, &content.pieces, collapses, &known)
        else {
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
    static LISTENING: std::cell::RefCell<HashSet<usize>> = std::cell::RefCell::new(HashSet::new());
}

/// Tells the layout which nodes have event listeners.
pub(crate) fn set_listening(nodes: HashSet<usize>) {
    LISTENING.with(|listening| *listening.borrow_mut() = nodes);
}

/// Says on stderr, once for each element and reason, that an inline formatting context
/// stays with the fallback shaper because its text changes something a span cannot carry.
/// The text is then laid out and drawn piece by piece, so it will not line up with how the
/// renderer shapes a whole line.
fn warn_unspanned(doc: &BaseDocument, root: usize, reason: &'static str) {
    use std::cell::RefCell;
    thread_local! {
        static WARNED: RefCell<HashSet<(usize, &'static str)>> = RefCell::new(HashSet::new());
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
    id: usize,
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
fn size_selects_in_lines(doc: &mut BaseDocument, measurer: &mut dyn TextMeasurer) {
    let selects: Vec<usize> = doc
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
        let Some(node) = doc.get_node_mut(id) else {
            continue;
        };
        let style = &mut node.style;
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
        node.cache.clear();
    }
}

/// The `position: fixed` boxes below `id` in the layout tree, in tree order, so that a fixed
/// box comes before the fixed boxes inside it.
fn collect_fixed(doc: &BaseDocument, id: usize, out: &mut Vec<usize>) {
    let Some(node) = doc.get_node(id) else {
        return;
    };
    let children = node.layout_children.borrow().clone().unwrap_or_default();
    for child in children {
        let Some(child_node) = doc.get_node(child) else {
            continue;
        };
        if child_node.style.display == Display::None {
            continue;
        }
        if is_fixed(child_node) {
            out.push(child);
        }
        collect_fixed(doc, child, out);
    }
}

/// What an inline formatting context holds, as far as the measurer is concerned.
#[derive(Default)]
struct InlineContent {
    /// The nodes whose children include a text node that is not only white space.
    holders: Vec<usize>,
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
fn collect_inline_content(doc: &BaseDocument, id: usize, content: &mut InlineContent) {
    let Some(node) = doc.get_node(id) else {
        return;
    };
    let children = node
        .before
        .into_iter()
        .chain(node.children.iter().copied())
        .chain(node.after);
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
                let display = style.clone_display();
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
fn common_ancestor(doc: &BaseDocument, root: usize, holders: &[usize]) -> usize {
    let chain = |id: usize| {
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
    items: Ref<'a, [usize]>,
    index: usize,
}

impl Iterator for LayoutChildren<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        let id = self.items.get(self.index).copied()?;
        self.index += 1;
        Some(NodeId::from(id))
    }
}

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
        NodeId::from(id)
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
        &self.node(node_id).style
    }

    fn resolve_calc_value(&self, calc_ptr: *const (), basis: f32) -> f32 {
        resolve_calc_value(calc_ptr, basis)
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.node_mut(node_id).unrounded_layout = *layout;
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            #[cfg(feature = "frame-phases")]
            note_laid_out();
            let id = usize::from(node_id);
            let output = match tree.route(id) {
                Route::Hidden => LayoutOutput::HIDDEN,
                Route::Select => tree.compute_select(id, inputs),
                Route::Blitz => {
                    tree.pre_measure_inline_boxes(node_id, inputs);
                    let output = <BaseDocument as LayoutPartialTree>::compute_child_layout(
                        &mut *tree.doc,
                        node_id,
                        inputs,
                    );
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
                    compute_block_layout(tree, node_id, inputs)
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
                        tree.node(node_id).style.flex_direction,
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
                    let output = compute_flexbox_layout(tree, node_id, inputs);
                    if inputs.run_mode == RunMode::PerformLayout {
                        tree.restore_gaps_beside_auto_margins(node_id, inputs, &output);
                    }
                    output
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
            }
            output
        })
    }
}

impl CacheTree for MeasuredTree<'_> {
    fn cache_get(
        &self,
        node_id: NodeId,
        known_dimensions: Size<Option<f32>>,
        available_space: Size<AvailableSpace>,
        run_mode: RunMode,
    ) -> Option<LayoutOutput> {
        self.node(node_id)
            .cache
            .get(known_dimensions, available_space, run_mode)
    }

    fn cache_store(
        &mut self,
        node_id: NodeId,
        known_dimensions: Size<Option<f32>>,
        available_space: Size<AvailableSpace>,
        run_mode: RunMode,
        layout_output: LayoutOutput,
    ) {
        self.node_mut(node_id).cache.store(
            known_dimensions,
            available_space,
            run_mode,
            layout_output,
        );
    }

    fn cache_clear(&mut self, node_id: NodeId) {
        self.node_mut(node_id).cache.clear();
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
        &self.node(node_id).style
    }

    fn get_block_child_style(&self, child_node_id: NodeId) -> Self::BlockItemStyle<'_> {
        &self.node(child_node_id).style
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
        &self.node(node_id).style
    }

    fn get_flexbox_child_style(&self, child_node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        &self.node(child_node_id).style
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
        &self.node(node_id).style
    }

    fn get_grid_child_style(&self, child_node_id: NodeId) -> Self::GridItemStyle<'_> {
        &self.node(child_node_id).style
    }
}

impl RoundTree for MeasuredTree<'_> {
    fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
        self.node(node_id).unrounded_layout
    }

    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.node_mut(node_id).final_layout = *layout;
    }
}

/// A tag name for comparisons that do not go through markup5ever's static atom macros.
pub(crate) fn local(name: &str) -> LocalName {
    LocalName::from(name)
}
