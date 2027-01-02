//! Turns a laid-out blitz-dom document into a [`DisplayList`].
//!
//! Two walks. The first goes down the layout tree and settles, for every box, its absolute
//! rectangle and what its ancestors impose on it: the clip, the accumulated opacity, the
//! scroll container it moves with. The second puts the boxes in CSS paint order (CSS 2.1
//! appendix E, simplified as noted on [`Painter::paint_context`]) and reads each box's
//! decorations from its computed style.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use blitz_dom::node::SpecialElementData;
use blitz_dom::{BaseDocument, Node, NodeData};
use parley::PositionedLayoutItem;
use style::properties::ComputedValues;
use style::properties::generated::longhands::position::computed_value::T as Position;
use style::values::computed::{BorderStyle, Length, OutlineStyle, Overflow};
use style::values::specified::text::TextOverflowSide;

use crate::dom::form;
use crate::html::NodeId;
use crate::layout::background::{self, Boxes};
use crate::layout::convert;
use crate::layout::image::{BROKEN_IMAGE_ICON, ImageLookup};
use crate::layout::{
    LAZY_INDEX_ATTRIBUTE, LAZY_KEY_ATTRIBUTE, LAZY_ROWS_ATTRIBUTE, button_content_offset,
    centres_content, inline_content_height, is_fixed, is_sticky, local,
};
use crate::paint::display_list::{
    AnimatedProperty, AnimatedValue, Animation, Border, BorderLine, BoxShadow, CanvasBackground,
    Corners, DisplayList, DisplayListDiff, FlattenedSpace, ImageFallback, InputField, InputKind,
    LazyItem, MarkerShape, MeasuredAlt, MeasuredMarker, MeasuredTexts, NodeEntry, Outline,
    PlayDirection, Radius, Rect, Rgba, RunMarker, ScrollContainer, Sides, SkippedTransform,
    TextAlign, TextDecoration, TextRun, Transform2D, Transform3D, TransformFunction3D,
};
use crate::paint::motion::{AnimationRequest, Playback};
use crate::paint::transform::{self, Moved, Perspective};

/// What the first walk settles for one box.
#[derive(PartialEq)]
struct Placed {
    /// The box as layout left it, which the entry reads its padding, border and content
    /// boxes from.
    layout: taffy::Layout,
    rect: Rect,
    /// Clip imposed by ancestors.
    clip: Option<Rect>,
    opacity: f32,
    scroll_parent: Option<NodeId>,
    /// The layout parent, when it is a box too.
    parent: Option<NodeId>,
    /// Layout children that are boxes, in tree order.
    children: Vec<NodeId>,
    /// Whether this box starts a stacking context, and at which `z-index`.
    context: Option<i32>,
    /// `position` other than `static`.
    positioned: bool,
    /// `position: fixed`: placed against the viewport, and moved by no scroll container.
    fixed: bool,
    /// `overflow` other than `visible`: nothing inside reaches past the padding box.
    clips: bool,
    /// The 2D transform that is drawn on top of this box's place, unless it only translates.
    transform: Option<Transform2D>,
    /// The 3D transform that is drawn on top of this box's place, when its transform is one.
    transform_3d: Option<Transform3D>,
    /// The functions the box's flat transform left out (see
    /// [`NodeEntry::transform_functions_3d`]).
    transform_functions_3d: Option<Vec<TransformFunction3D>>,
    /// The animations a renderer plays on this box.
    animations: Vec<Animation>,
    /// The text colour a running animation starts from, in place of the cascade's.
    color: Option<Rgba>,
    /// The background colour a running animation starts from, in place of the cascade's.
    background: Option<Rgba>,
}

/// Inherited down the first walk.
#[derive(Clone, Copy)]
struct Ambient {
    x: f32,
    y: f32,
    clip: Option<Rect>,
    opacity: f32,
    scroll_parent: Option<NodeId>,
    /// Viewport (padding box) of the nearest scroll ancestor in document coordinates,
    /// paired with its current scroll offset `(scroll_x, scroll_y)` in CSS pixels.
    scroll_viewport: Option<(Rect, (f32, f32))>,
    /// Containing block for `position: sticky` clamping: the parent's content box, or the
    /// scroll container's scrollable content bounds when the parent is a scroll container.
    containing_block: Option<Rect>,
    /// The parent's `perspective`, which its children's 3D transforms are seen through.
    perspective: Option<Perspective>,
}

/// Where each box of a built list was placed, kept so the next build can tell which boxes
/// are where they were.
#[derive(Default)]
pub(crate) struct Placements(HashMap<NodeId, Placed>);

/// The list a build may take entries from instead of building them again: the list built
/// last, the placements made for it, and the nodes whose entries can have changed since for
/// a reason their placement does not show. Those are the nodes whose style changed, and the
/// ancestors and descendants of each: a box's text runs read the styles of the inline
/// elements inside it, and its text decoration those of the elements around it.
pub(crate) struct Prior<'p> {
    pub(crate) list: DisplayList,
    pub(crate) placements: Placements,
    pub(crate) touched: &'p HashSet<NodeId>,
}

/// A display list, what it was built from, and what can have changed from the prior list.
pub(crate) struct Built {
    pub(crate) list: DisplayList,
    pub(crate) placements: Placements,
    pub(crate) prior: PriorChanges,
    /// How many entries were built rather than taken from the prior list.
    pub(crate) entries_built: usize,
}

/// What a build knows of how its list differs from the prior one.
pub(crate) enum PriorChanges {
    /// The build was given no prior list.
    Nothing,
    /// The prior list, given back whole because nothing could be taken from it.
    Whole(DisplayList),
    /// Entries were taken from the prior list; [`TakenChanges::diff`] says what changed.
    Taken(TakenChanges),
}

/// The entries a build made where it could have taken them from the prior list, with the
/// prior entry of each, and the prior list's order and canvas: everything
/// [`DisplayList::diff_from`] the prior list needs, once the list is finished.
pub(crate) struct TakenChanges {
    order: Vec<NodeId>,
    canvas: Option<CanvasBackground>,
    built: Vec<(usize, Option<NodeEntry>)>,
}

/// Reads a laid-out document into a display list. `playback` says which motions a renderer
/// plays: with it, a box's `@keyframes` animations are listed on its entry and its
/// transform is kept as one; without it the document is drawn as it is resolved.
/// `scroll_offsets` carries each scroll container's current `(scroll_x, scroll_y)` in CSS
/// pixels so `position: sticky` boxes clamp against their scroll viewport.
pub(crate) fn build_display_list<'a>(
    doc: &'a BaseDocument,
    texts: &'a MeasuredTexts,
    images: &'a mut ImageLookup<'_>,
    playback: Option<&'a mut dyn Playback>,
    scroll_offsets: &'a HashMap<NodeId, (f32, f32)>,
) -> DisplayList {
    build_display_list_from(doc, texts, images, playback, scroll_offsets, None).list
}

/// The entries of the prior list, each taken out when the new list uses it.
struct Taken<'p> {
    entries: Vec<Option<NodeEntry>>,
    index: HashMap<NodeId, usize>,
    order: Vec<NodeId>,
    canvas: Option<CanvasBackground>,
    placements: Placements,
    touched: &'p HashSet<NodeId>,
}

/// [`build_display_list`], taking from `prior` every entry that cannot have changed since
/// it was built, and saying what changed from it.
///
/// An entry is taken when its node's style and the styles around it are as they were, its
/// box was placed exactly as before, and nothing it is drawn with lives outside the style
/// and the layout: images (which arrive whenever the resolver has them), form controls
/// (whose state the user changes), scroll containers (whose content size is measured from
/// the boxes inside), and the root element and `<body>` (which the canvas background is
/// taken off). Every other entry is built, so the list is the one a build from nothing
/// makes. The caller decides whether a prior can be used at all: never with `playback`,
/// whose motions are described anew each frame, nor after anything other than styles
/// changed (the tree, attributes, stylesheets, the viewport, hover).
pub(crate) fn build_display_list_from<'a>(
    doc: &'a BaseDocument,
    texts: &'a MeasuredTexts,
    images: &'a mut ImageLookup<'_>,
    playback: Option<&'a mut dyn Playback>,
    scroll_offsets: &'a HashMap<NodeId, (f32, f32)>,
    prior: Option<Prior<'_>>,
) -> Built {
    let mut painter = Painter {
        doc,
        texts,
        images: RefCell::new(images),
        playback,
        scroll_offsets,
        skipped: Vec::new(),
        flattened: Vec::new(),
        placed: HashMap::new(),
        order: Vec::new(),
    };
    let root = doc.root_element().id;
    painter.place(
        root,
        None,
        Ambient {
            x: 0.0,
            y: 0.0,
            clip: None,
            opacity: 1.0,
            scroll_parent: None,
            scroll_viewport: None,
            containing_block: None,
            perspective: None,
        },
    );
    if painter.placed.contains_key(&root) {
        painter.paint_context(root);
    }
    // A prior list whose nodes are not each listed once cannot be told apart by node, so
    // nothing is taken from it and it is compared whole at the end.
    let (mut taken, whole) = match prior {
        None => (None, None),
        Some(prior) => {
            let order = prior.list.order();
            let index: HashMap<NodeId, usize> = order
                .iter()
                .enumerate()
                .map(|(index, &node)| (node, index))
                .collect();
            if index.len() == order.len() {
                let DisplayList {
                    canvas, entries, ..
                } = prior.list;
                let taken = Taken {
                    entries: entries.into_iter().map(Some).collect(),
                    index,
                    order,
                    canvas,
                    placements: prior.placements,
                    touched: prior.touched,
                };
                (Some(taken), None)
            } else {
                (None, Some(prior.list))
            }
        }
    };
    let mut entries = Vec::new();
    let mut index_of = HashMap::new();
    // The entries built here, by their index in the new list, with the prior entry of
    // their node: only these can differ from the prior list.
    let mut built: Vec<(usize, Option<NodeEntry>)> = Vec::new();
    let mut entries_built = 0;
    for &id in &painter.order {
        if let Some(taken) = taken.as_mut() {
            if let Some(entry) = painter.take_unchanged(id, taken) {
                index_of.insert(id, entries.len());
                entries.push(entry);
                continue;
            }
            entries_built += 1;
            if let Some(entry) = painter.entry(id) {
                let before = taken
                    .index
                    .get(&entry.node)
                    .and_then(|&index| taken.entries[index].take());
                built.push((entries.len(), before));
                index_of.insert(id, entries.len());
                entries.push(entry);
            }
            continue;
        }
        entries_built += 1;
        if let Some(entry) = painter.entry(id) {
            index_of.insert(id, entries.len());
            entries.push(entry);
        }
    }
    let scrollers: Vec<(NodeId, usize)> = index_of
        .iter()
        .filter(|&(_, &index)| entries[index].scroll.is_some())
        .map(|(&id, &index)| (id, index))
        .collect();
    for (id, index) in scrollers {
        let (width, height) = painter.scroll_content_size(id, &entries, &index_of);
        if let Some(scroll) = entries[index].scroll.as_mut() {
            scroll.content_width = width;
            scroll.content_height = height;
        }
    }
    let canvas = painter.canvas_background(&mut entries, &index_of);
    let list = DisplayList {
        canvas,
        entries,
        transitions: Vec::new(),
        skipped_transforms: std::mem::take(&mut painter.skipped),
        flattened_spaces: std::mem::take(&mut painter.flattened),
    };
    let prior = match (taken, whole) {
        (Some(taken), _) => PriorChanges::Taken(TakenChanges {
            order: taken.order,
            canvas: taken.canvas,
            built,
        }),
        (None, Some(whole)) => PriorChanges::Whole(whole),
        (None, None) => PriorChanges::Nothing,
    };
    Built {
        list,
        placements: Placements(std::mem::take(&mut painter.placed)),
        prior,
        entries_built,
    }
}

impl TakenChanges {
    /// [`DisplayList::diff_from`] the prior list, for `list` as the build made it and as the
    /// caller then finished it, changing only entries the build made: every other entry was
    /// taken from the prior list as it was.
    pub(crate) fn diff(self, list: &DisplayList) -> DisplayListDiff {
        let changed = self
            .built
            .into_iter()
            .filter(|(index, before)| before.as_ref() != Some(&list.entries[*index]))
            .map(|(index, _)| list.entries[index].clone())
            .collect();
        let order = list.order();
        let present: HashSet<NodeId> = order.iter().copied().collect();
        let removed = self
            .order
            .iter()
            .copied()
            .filter(|node| !present.contains(node))
            .collect();
        let order = (order != self.order).then_some(order);
        DisplayListDiff {
            changed,
            removed,
            order,
            transitions: list.transitions.clone(),
            canvas: (list.canvas != self.canvas).then(|| list.canvas.clone()),
        }
    }
}

struct Painter<'a, 'i> {
    doc: &'a BaseDocument,
    texts: &'a MeasuredTexts,
    /// Natural sizes for background images, and the base `<img>` sources resolve against.
    images: RefCell<&'a mut ImageLookup<'i>>,
    /// Which motions a renderer plays, if the caller wants them described.
    playback: Option<&'a mut dyn Playback>,
    /// Current `(scroll_x, scroll_y)` in CSS pixels for each scroll container.
    scroll_offsets: &'a HashMap<NodeId, (f32, f32)>,
    /// The motions of `transform` that are not played because they pass through 3D.
    skipped: Vec<SkippedTransform>,
    /// The elements whose `transform-style: preserve-3d` is drawn flat.
    flattened: Vec<FlattenedSpace>,
    placed: HashMap<NodeId, Placed>,
    order: Vec<NodeId>,
}

/// Whether a node is a box the display list describes: an element or an anonymous block
/// that takes part in layout.
fn is_box(node: &Node) -> bool {
    matches!(
        node.data,
        NodeData::Element(_) | NodeData::AnonymousBlock(_)
    ) && node.taffy_display() != taffy::Display::None
}

fn layout_children(node: &Node) -> Vec<NodeId> {
    node.layout_children
        .borrow()
        .as_ref()
        .map(|children| children.to_vec())
        .unwrap_or_default()
}

fn clips(style: &ComputedValues) -> bool {
    style.slow_clone_overflow_x() != Overflow::Visible
        || style.slow_clone_overflow_y() != Overflow::Visible
}

fn scrolls(overflow: Overflow) -> bool {
    matches!(overflow, Overflow::Scroll | Overflow::Auto)
}

fn padding_box(rect: &Rect, layout: &taffy::Layout) -> Rect {
    rect.inset(&Sides {
        top: layout.border.top,
        right: layout.border.right,
        bottom: layout.border.bottom,
        left: layout.border.left,
    })
}

/// The broken-image icon and alt text of an `<img>` with no picture, placed in its content
/// box.
fn image_fallback(alt: &MeasuredAlt, content: Rect) -> ImageFallback {
    let text = &alt.text;
    ImageFallback {
        icon: Rect::new(content.x, content.y, BROKEN_IMAGE_ICON, BROKEN_IMAGE_ICON),
        text: TextRun {
            owner: text.owner,
            rect: Rect::new(
                content.x + alt.x,
                content.y + alt.y,
                text.metrics.width,
                text.metrics.height,
            ),
            text: text.text.clone(),
            style: text.style.clone(),
            color: text.color,
            decoration: text.decoration,
            align: text.align,
            wrap_width: text.wrap_width,
            line_count: text.metrics.line_count,
            baseline: text.metrics.first_baseline,
            ellipsis: None,
            marker: RunMarker::None,
            spans: Vec::new(),
        },
    }
}

fn content_box(rect: &Rect, layout: &taffy::Layout) -> Rect {
    rect.inset(&Sides {
        top: layout.border.top + layout.padding.top,
        right: layout.border.right + layout.padding.right,
        bottom: layout.border.bottom + layout.padding.bottom,
        left: layout.border.left + layout.padding.left,
    })
}

/// Clamps a `position: sticky` box's rectangle against its scroll container's visible
/// viewport while keeping it inside its containing block `cb`.
fn clamp_sticky(
    mut rect: Rect,
    style: &ComputedValues,
    viewport: Rect,
    (scroll_x, scroll_y): (f32, f32),
    cb: Rect,
) -> Rect {
    let pos = style.get_position();
    let resolve = |inset: &style::values::computed::Inset, basis: f32| -> Option<f32> {
        match inset {
            style::values::computed::Inset::LengthPercentage(lp) => {
                Some(lp.resolve(Length::new(basis)).px())
            }
            _ => None,
        }
    };
    let top = resolve(&pos.top, viewport.height);
    let bottom = resolve(&pos.bottom, viewport.height);
    let left = resolve(&pos.left, viewport.width);
    let right = resolve(&pos.right, viewport.width);

    let vis_top = viewport.y + scroll_y;
    let vis_bottom = viewport.bottom() + scroll_y;
    let vis_left = viewport.x + scroll_x;
    let vis_right = viewport.right() + scroll_x;

    let mut new_y = rect.y;
    if let Some(bottom) = bottom {
        let limit = (vis_bottom - bottom - rect.height).max(cb.y);
        if limit < new_y {
            new_y = limit;
        }
    }
    if let Some(top) = top {
        let limit = (vis_top + top).min(cb.bottom() - rect.height);
        if limit > new_y {
            new_y = limit;
        }
    }

    let mut new_x = rect.x;
    if let Some(right) = right {
        let limit = (vis_right - right - rect.width).max(cb.x);
        if limit < new_x {
            new_x = limit;
        }
    }
    if let Some(left) = left {
        let limit = (vis_left + left).min(cb.right() - rect.width);
        if limit > new_x {
            new_x = limit;
        }
    }

    rect.x = new_x;
    rect.y = new_y;
    rect
}

impl Painter<'_, '_> {
    fn place(&mut self, id: NodeId, parent: Option<NodeId>, ambient: Ambient) {
        // A copy of the shared reference, so nodes borrowed from it do not hold `self`.
        let doc = self.doc;
        let Some(node) = doc.get_node(id) else {
            return;
        };
        if !is_box(node) {
            return;
        }
        let layout = node.unrounded_layout();
        let style = node.primary_styles();
        let (width, height) = (layout.size.width, layout.size.height);
        let tag_of = || {
            node.element_data()
                .map(|element| element.name.local.to_string())
                .unwrap_or_default()
        };

        // The animations a renderer plays on this box, and the value each one starts from,
        // which takes the cascade's place: the cascade was resolved at some point in the
        // middle of them.
        let keep = self
            .playback
            .as_deref()
            .is_some_and(|playback| playback.keeps_transform(id));
        let keep_3d = self
            .playback
            .as_deref()
            .is_some_and(|playback| playback.keeps_transform_3d(id));
        let mut animations = match (self.playback.as_deref_mut(), style.as_ref()) {
            (Some(playback), Some(style)) => playback.animations(&AnimationRequest {
                node: id,
                width,
                height,
                font_px: convert::font_size(style),
                origin: transform::origin_of(style, width, height),
                origin_depth: transform::origin_depth(style),
                backface_hidden: transform::backface_hidden(style),
            }),
            _ => Vec::new(),
        };
        // A renderer plays a motion through a 3D transform as matrices on the box's 3D
        // transform, and refuses a 2D transform animation on a box that has one. So once
        // one motion of `transform` on the box is 3D, the box's transform and every other
        // motion of it are 3D too.
        let three_d_motion = keep_3d || animations.iter().any(is_3d_motion);
        if three_d_motion && let Some(style) = style.as_ref() {
            let depth = transform::origin_depth(style);
            let hidden = transform::backface_hidden(style);
            for animation in &mut animations {
                lift_motion(animation, depth, hidden);
            }
        }
        let rest = |property: AnimatedProperty| {
            animations
                .iter()
                .find(|animation| animation.property == property)
                .map(rest_value)
        };
        let moved = match rest(AnimatedProperty::Transform) {
            Some(AnimatedValue::Transform(transform)) => Moved::Matrix(transform),
            Some(AnimatedValue::Transform3D(transform)) => Moved::ThreeD(transform),
            _ => style.as_ref().map_or(Moved::Nothing, |style| {
                transform::moved(style, width, height, keep)
            }),
        };
        // Whether the box is drawn through a transform as CSS sees it, before a flat or
        // missing one is carried as 3D: that changes how it is sent, not what it is.
        let moves = matches!(moved, Moved::Matrix(_) | Moved::ThreeD(_));
        let moved = match (three_d_motion, style.as_ref()) {
            (true, Some(style)) => transform::lifted(moved, style, width, height),
            _ => moved,
        };
        // A transition that later starts from this flat transform toward a 3D one needs
        // the functions the flat form left out. Only a box whose `transform` a renderer
        // plays can start one, and only the cascade's transform, not the value a running
        // animation starts from, is written by the style read here.
        let transform_functions_3d = match style.as_ref() {
            Some(style) if keep && rest(AnimatedProperty::Transform).is_none() => {
                transform::dropped_flat_3d(&moved, style, width, height)
            }
            _ => None,
        };
        let animated_opacity = match rest(AnimatedProperty::Opacity) {
            Some(AnimatedValue::Opacity(value)) => Some(value),
            _ => None,
        };
        let animated_color = match rest(AnimatedProperty::Color) {
            Some(AnimatedValue::Colour(colour)) => Some(colour),
            _ => None,
        };
        let animated_background = match rest(AnimatedProperty::BackgroundColor) {
            Some(AnimatedValue::Colour(colour)) => Some(colour),
            _ => None,
        };
        let (shift_x, shift_y, transform, transform_3d) = match moved {
            Moved::Nothing => (0.0, 0.0, None, None),
            Moved::Translated(x, y) => (x, y, None, None),
            Moved::Matrix(transform) => (0.0, 0.0, Some(transform), None),
            Moved::ThreeD(transform) => (0.0, 0.0, None, Some(transform)),
        };
        // Boxes inside a `preserve-3d` element would share its 3D space. Here each one is
        // drawn flat into the element's plane, and the element is named so the developer
        // can be told.
        if style.as_ref().is_some_and(|style| {
            matches!(
                style.slow_clone_transform_style(),
                style::values::computed::TransformStyle::Preserve3d
            )
        }) {
            self.flattened.push(FlattenedSpace {
                node: id,
                tag: tag_of(),
            });
        }
        let fixed = is_fixed(node);
        // A fixed box's location is in viewport coordinates already, and no ancestor's
        // clip or scroll position applies to it.
        let ambient = if fixed {
            Ambient {
                x: 0.0,
                y: 0.0,
                clip: None,
                scroll_parent: None,
                scroll_viewport: None,
                containing_block: None,
                ..ambient
            }
        } else {
            ambient
        };
        let mut rect = Rect::new(
            ambient.x + layout.location.x + shift_x,
            ambient.y + layout.location.y + shift_y,
            layout.size.width,
            layout.size.height,
        );
        if is_sticky(node)
            && let (Some((vp, scroll)), Some(cb), Some(style)) = (
                ambient.scroll_viewport,
                ambient.containing_block,
                style.as_ref(),
            )
        {
            rect = clamp_sticky(rect, style, vp, scroll, cb);
        }
        // The parent's perspective goes in front of this box's own 3D transform, inside
        // the one matrix. Both are in document coordinates, so this holds wherever the box
        // was placed.
        let transform_3d = match (transform_3d, ambient.perspective) {
            (Some(transform), Some(perspective)) => Some(transform::under_perspective(
                transform,
                &perspective,
                rect.x,
                rect.y,
            )),
            (transform, _) => transform,
        };
        // The keyframes of a 3D motion are seen through the same perspective as the
        // transform they replace while they play.
        if let Some(perspective) = ambient.perspective {
            for animation in &mut animations {
                for keyframe in &mut animation.keyframes {
                    if let AnimatedValue::Transform3D(transform) = &keyframe.value {
                        keyframe.value = AnimatedValue::Transform3D(transform::under_perspective(
                            transform.clone(),
                            &perspective,
                            rect.x,
                            rect.y,
                        ));
                    }
                }
            }
        }

        let own_opacity = animated_opacity.unwrap_or_else(|| {
            style
                .as_ref()
                .map_or(1.0, |style| style.slow_clone_opacity())
        });
        let positioned = style
            .as_ref()
            .is_some_and(|style| style.slow_clone_position() != Position::Static);
        let z_index = style.as_ref().and_then(|style| {
            let z = style.slow_clone_z_index();
            (!z.is_auto()).then(|| z.integer_or(0))
        });
        // A positioned box with an integer z-index, or any box with opacity below one or a
        // transform that does more than move it, starts a stacking context. (Filters and
        // the rest also do in CSS; this display list does not carry them.)
        let context = match (positioned, z_index) {
            (true, Some(z)) => Some(z),
            _ if own_opacity < 1.0 || moves => Some(0),
            _ => None,
        };
        let opacity = ambient.opacity * own_opacity;

        let own_content = content_box(&rect, layout);
        let mut inner = Ambient {
            x: rect.x,
            y: rect.y,
            clip: ambient.clip,
            opacity,
            scroll_parent: ambient.scroll_parent,
            scroll_viewport: ambient.scroll_viewport,
            containing_block: match node.data {
                NodeData::AnonymousBlock(_) => ambient.containing_block,
                _ => Some(own_content),
            },
            // A perspective is for the box's own children and goes no further down. An
            // anonymous block is not an element, so what it wraps are still the children
            // of the element above it.
            perspective: match node.data {
                NodeData::AnonymousBlock(_) => ambient.perspective,
                _ => style.as_ref().and_then(|style| {
                    transform::perspective_of(style, rect.x, rect.y, width, height)
                }),
            },
        };
        let own_clip = style.as_ref().is_some_and(|style| clips(style));
        if let Some(style) = style.as_ref() {
            if clips(style) {
                let padding = padding_box(&rect, layout);
                inner.clip = Some(match ambient.clip {
                    Some(outer) => outer.intersect(&padding),
                    None => padding,
                });
            }
            if scrolls(style.slow_clone_overflow_x()) || scrolls(style.slow_clone_overflow_y()) {
                let padding = padding_box(&rect, layout);
                let offset = self.scroll_offsets.get(&id).copied().unwrap_or((0.0, 0.0));
                inner.scroll_parent = Some(id);
                // The rows of a lazy list are laid out from its top whatever part of the list
                // they are, so there is no offset a sticky box inside one could be held
                // against: it stays in the flow of its row.
                inner.scroll_viewport = lazy_rows(node).is_none().then_some((padding, offset));
                inner.containing_block = Some(self.scroll_containing_block(id, &rect, own_content));
            }
        }
        drop(style);

        // A `<select>`'s options are listed by the renderer's dropdown, not drawn in the
        // page.
        let children: Vec<NodeId> = if form::tag(node) == Some("select") {
            Vec::new()
        } else {
            layout_children(node)
                .into_iter()
                .filter(|&child| doc.get_node(child).is_some_and(is_box))
                .collect()
        };
        for &child in &children {
            self.place(child, Some(id), inner);
        }
        self.placed.insert(
            id,
            Placed {
                layout: *layout,
                rect,
                clip: ambient.clip,
                opacity,
                scroll_parent: ambient.scroll_parent,
                parent,
                children,
                context,
                positioned,
                fixed,
                clips: own_clip,
                transform,
                transform_3d,
                transform_functions_3d,
                animations,
                color: animated_color,
                background: animated_background,
            },
        );
    }

    /// The containing block for a `position: sticky` direct child of a scroll container:
    /// its scrollable content area (at least its own content box, extended to the furthest
    /// in-flow child edge).
    fn scroll_containing_block(&self, id: NodeId, scroller_rect: &Rect, content: Rect) -> Rect {
        let Some(node) = self.doc.get_node(id) else {
            return content;
        };
        let mut right = content.right();
        let mut bottom = content.bottom();
        for child in layout_children(node) {
            let Some(child_node) = self.doc.get_node(child) else {
                continue;
            };
            if !is_box(child_node) || is_fixed(child_node) {
                continue;
            }
            let cl = child_node.unrounded_layout();
            let child_right =
                scroller_rect.x + cl.location.x + cl.size.width + cl.margin.right.max(0.0);
            let child_bottom =
                scroller_rect.y + cl.location.y + cl.size.height + cl.margin.bottom.max(0.0);
            right = right.max(child_right);
            bottom = bottom.max(child_bottom);
        }
        Rect::new(
            content.x,
            content.y,
            (right - content.x).max(content.width),
            (bottom - content.y).max(content.height),
        )
    }

    /// The size of what a scroll container scrolls, measured from its padding box's
    /// origin: the furthest any box inside it reaches (and the text of every box that does
    /// not clip), plus its own padding on the far side. An in-flow child counts with its
    /// margin. See [`ScrollContainer`].
    ///
    /// Taffy's own content size is not used. blitz-dom measures an inline formatting
    /// context with its border box where Taffy expects the content box, so every table cell
    /// and every block of mixed text it lays out reports content its padding beyond its
    /// own edge, and the container would scroll past where anything is drawn.
    fn scroll_content_size(
        &self,
        id: NodeId,
        entries: &[NodeEntry],
        index_of: &HashMap<NodeId, usize>,
    ) -> (f32, f32) {
        let (Some(node), Some(placed)) = (self.doc.get_node(id), self.placed.get(&id)) else {
            return (0.0, 0.0);
        };
        let layout = node.unrounded_layout();
        let viewport = padding_box(&placed.rect, layout);
        let content = content_box(&placed.rect, layout);
        let mut reach = (content.x, content.y);
        if let Some(&index) = index_of.get(&id) {
            let entry = &entries[index];
            let drawn = entry.texts.iter().map(|run| run.rect);
            for rect in drawn.chain(entry.marker.map(|marker| marker.rect)) {
                reach.0 = reach.0.max(rect.right());
                reach.1 = reach.1.max(rect.bottom());
            }
        }
        self.extend_reach(id, true, entries, index_of, &mut reach);
        (
            (reach.0 - viewport.x + layout.padding.right).max(0.0),
            (reach.1 - viewport.y + layout.padding.bottom).max(0.0),
        )
    }

    fn extend_reach(
        &self,
        id: NodeId,
        direct: bool,
        entries: &[NodeEntry],
        index_of: &HashMap<NodeId, usize>,
        reach: &mut (f32, f32),
    ) {
        let Some(placed) = self.placed.get(&id) else {
            return;
        };
        for &child in &placed.children {
            let Some(child_placed) = self.placed.get(&child) else {
                continue;
            };
            if child_placed.fixed {
                continue;
            }
            let rect = child_placed.rect;
            if rect.width > 0.0 && rect.height > 0.0 {
                let (mut right, mut bottom) = (rect.right(), rect.bottom());
                if direct
                    && !child_placed.positioned
                    && let Some(node) = self.doc.get_node(child)
                {
                    right += node.unrounded_layout().margin.right.max(0.0);
                    bottom += node.unrounded_layout().margin.bottom.max(0.0);
                }
                reach.0 = reach.0.max(right);
                reach.1 = reach.1.max(bottom);
            }
            if child_placed.clips {
                continue;
            }
            if let Some(&index) = index_of.get(&child) {
                let entry = &entries[index];
                let drawn = entry.texts.iter().map(|run| run.rect);
                for rect in drawn.chain(entry.marker.map(|marker| marker.rect)) {
                    reach.0 = reach.0.max(rect.right());
                    reach.1 = reach.1.max(rect.bottom());
                }
            }
            self.extend_reach(child, false, entries, index_of, reach);
        }
    }

    /// Paints a stacking context: the box itself, then descendants in negative z-index
    /// contexts, then in-flow descendants in tree order, then positioned descendants and
    /// z-index 0 contexts in tree order, then positive z-index contexts.
    ///
    /// Simplified from CSS 2.1 appendix E in two ways: in-flow descendants are painted
    /// whole, box then content, in tree order (CSS paints every block background before any
    /// inline content, which differs only where in-flow boxes overlap), and a positioned box
    /// with `z-index: auto` is painted as one unit with its descendants.
    fn paint_context(&mut self, id: NodeId) {
        self.order.push(id);
        let mut layers = Layers::default();
        self.collect(id, &mut layers);

        layers.negative.sort_by_key(|&(z, _)| z);
        for (_, child) in layers.negative {
            self.paint_context(child);
        }
        self.order.extend(layers.normal);
        for child in layers.positioned {
            self.paint_context(child);
        }
        layers.positive.sort_by_key(|&(z, _)| z);
        for (_, child) in layers.positive {
            self.paint_context(child);
        }
    }

    fn collect(&self, id: NodeId, layers: &mut Layers) {
        let Some(placed) = self.placed.get(&id) else {
            return;
        };
        for &child in &placed.children {
            let Some(child_placed) = self.placed.get(&child) else {
                continue;
            };
            match child_placed.context {
                Some(z) if z < 0 => layers.negative.push((z, child)),
                Some(z) if z > 0 => layers.positive.push((z, child)),
                Some(_) => layers.positioned.push(child),
                None if child_placed.positioned => layers.positioned.push(child),
                None => {
                    layers.normal.push(child);
                    self.collect(child, layers);
                }
            }
        }
    }

    /// The prior entry of `id`, taken out of `taken`, when it cannot differ from the entry
    /// [`Painter::entry`] would build now. See [`build_display_list_from`].
    fn take_unchanged(&self, id: NodeId, taken: &mut Taken<'_>) -> Option<NodeEntry> {
        if taken.touched.contains(&id) {
            return None;
        }
        let placed = self.placed.get(&id)?;
        if taken.placements.0.get(&id) != Some(placed) {
            return None;
        }
        let node = self.doc.get_node(id)?;
        let NodeData::Element(element) = &node.data else {
            return None;
        };
        if id == self.doc.root_element().id
            || !matches!(element.special_data, SpecialElementData::None)
            || matches!(
                &*element.name.local,
                "html" | "body" | "img" | "svg" | "input" | "textarea" | "select"
            )
        {
            return None;
        }
        if node
            .primary_styles()
            .is_some_and(|style| background::has_background_image(&style))
        {
            return None;
        }
        let &index = taken.index.get(&id)?;
        let before = taken.entries[index].as_ref()?;
        if before.scroll.is_some()
            || before.lazy_item.is_some()
            || before.image.is_some()
            || before.input.is_some()
            || !before.backgrounds.is_empty()
        {
            return None;
        }
        taken.entries[index].take()
    }

    fn entry(&self, id: NodeId) -> Option<NodeEntry> {
        let node = self.doc.get_node(id)?;
        let placed = self.placed.get(&id)?;
        let element = node.element_data()?;
        let layout = node.unrounded_layout();
        let rect = placed.rect;
        let tag = match node.data {
            NodeData::AnonymousBlock(_) => String::new(),
            _ => element.name.local.to_string(),
        };

        let style = node.primary_styles();
        let color = placed.color.unwrap_or_else(|| {
            style
                .as_ref()
                .map_or(Rgba::new(0, 0, 0, 255), |style| convert::text_color(style))
        });

        let mut entry = NodeEntry {
            node: display_key(self.doc, node),
            tag,
            widget: node
                .attr(crate::layout::local(crate::layout::WIDGET_ATTRIBUTE))
                .is_some(),
            rect,
            visible: true,
            background: None,
            backgrounds: Vec::new(),
            border: None,
            outline: None,
            pointer_events: true,
            takes_press: false,
            radii: None,
            corner_shape: 1.0,
            shadows: Vec::new(),
            clip: placed.clip,
            clips_children: false,
            opacity: placed.opacity,
            color,
            transform: placed.transform.clone(),
            transform_3d: placed.transform_3d.clone(),
            transform_functions_3d: placed.transform_functions_3d.clone(),
            animations: placed.animations.clone(),
            scroll: None,
            lazy_item: lazy_item(node),
            scroll_parent: placed.scroll_parent,
            // A fixed box is placed against the viewport, so it goes in the root box, not
            // inside a parent that may scroll or clip.
            parent: if placed.fixed && id != self.doc.root_element().id {
                Some(self.doc.root_element().id)
            } else {
                placed
                    .parent
                    .and_then(|parent| self.doc.get_node(parent))
                    .map(|parent| display_key(self.doc, parent))
            },
            texts: Vec::new(),
            marker: None,
            input: None,
            image: None,
        };

        if let Some(style) = style.as_ref() {
            entry.visible = matches!(
                style.slow_clone_visibility(),
                style::computed_values::visibility::T::Visible
            );
            entry.clips_children = clips(style);
            entry.pointer_events = !matches!(
                style.slow_clone_pointer_events(),
                style::values::computed::PointerEvents::None
            );
            let overflow_x = style.slow_clone_overflow_x();
            let overflow_y = style.slow_clone_overflow_y();
            if scrolls(overflow_x) || scrolls(overflow_y) {
                let viewport = padding_box(&rect, layout);
                entry.scroll = Some(ScrollContainer {
                    viewport,
                    // Measured from the boxes inside once every entry is built:
                    // `Painter::scroll_content_size`.
                    content_width: 0.0,
                    content_height: 0.0,
                    horizontal: scrolls(overflow_x),
                    vertical: scrolls(overflow_y),
                    lazy: lazy_rows(node),
                });
            }
            // An anonymous block has no style of its own worth drawing: it inherits from
            // its parent, which draws its own background.
            if entry.visible && !matches!(node.data, NodeData::AnonymousBlock(_)) {
                self.decorate(&mut entry, style, layout);
                if let Some(background) = placed.background {
                    entry.background = (!background.is_transparent()).then_some(background);
                }
                let images = self.images.borrow();
                entry.image =
                    background::replaced_image(node, style, content_box(&rect, layout), &images);
                if let Some(image) = entry.image.as_mut()
                    && image.natural_size.is_none()
                    && let Some(alt) = self.texts.alts.get(&id)
                {
                    image.fallback = Some(image_fallback(alt, image.content_rect));
                }
            }
        }
        drop(style);

        if entry.visible {
            // A `<select>` shows its chosen option in the renderer's dropdown.
            if form::tag(node) != Some("select") {
                entry.texts = self.text_runs(id, node, &rect, layout);
                entry.marker = self.texts.markers.get(&id).and_then(|marker| {
                    marker_shape(
                        marker,
                        &rect,
                        &content_box(&rect, layout),
                        entry.texts.first(),
                    )
                });
            }
            entry.input = input_field(self.doc, node, &rect, layout);
        }
        Some(entry)
    }

    /// Takes the canvas background off the element CSS takes it from: the root element,
    /// or the root's `<body>` child when the root's background colour is transparent and
    /// it has no image (CSS Backgrounds 3, section 2.11.2). That element's entry no longer
    /// paints it; the canvas paints it over the viewport and the whole document instead,
    /// with its images sized and placed against the root element's box. `None` when
    /// neither element has a background, which leaves the canvas transparent.
    fn canvas_background(
        &self,
        entries: &mut [NodeEntry],
        index_of: &HashMap<NodeId, usize>,
    ) -> Option<CanvasBackground> {
        let doc = self.doc;
        let root = doc.root_element();
        let &root_index = index_of.get(&root.id)?;
        let declares = |id: NodeId| -> Option<usize> {
            let &index = index_of.get(&id)?;
            let entry = &entries[index];
            if !entry.visible {
                return None;
            }
            let has_image = doc
                .get_node(id)
                .and_then(|node| node.primary_styles())
                .is_some_and(|style| background::has_background_image(&style));
            // A colour animation counts even while it is at a transparent keyframe: the
            // canvas is where it plays.
            let animates = entry
                .animations
                .iter()
                .any(|animation| animation.property == AnimatedProperty::BackgroundColor);
            (entry.background.is_some() || has_image || animates).then_some(index)
        };
        let (source, index) = match declares(root.id) {
            Some(index) => (root.id, index),
            None => {
                let body = root.children.iter().copied().find(|&child| {
                    doc.get_node(child)
                        .and_then(|node| node.element_data())
                        .is_some_and(|element| &*element.name.local == "body")
                })?;
                (body, declares(body)?)
            }
        };

        let area = self.canvas_area(entries);
        let root_rect = entries[root_index].rect;
        let root_layout = root.unrounded_layout();
        let boxes = Boxes {
            border: root_rect,
            padding: padding_box(&root_rect, root_layout),
            content: content_box(&root_rect, root_layout),
        };
        let backgrounds = match doc.get_node(source).and_then(|node| node.primary_styles()) {
            Some(style) => {
                let mut images = self.images.borrow_mut();
                background::canvas_layers(&style, &boxes, area, &mut images)
            }
            None => Vec::new(),
        };
        let entry = &mut entries[index];
        let background = entry.background.take();
        entry.backgrounds.clear();
        Some(CanvasBackground {
            source: entry.node,
            area,
            background,
            backgrounds,
        })
    }

    /// What the canvas covers: the viewport, stretched to every box the document draws
    /// outside it (as far as the boxes' clips let them reach).
    fn canvas_area(&self, entries: &[NodeEntry]) -> Rect {
        let viewport = self.doc.viewport();
        let scale = viewport.scale();
        let (mut right, mut bottom) = (
            viewport.window_size.0 as f32 / scale,
            viewport.window_size.1 as f32 / scale,
        );
        for entry in entries {
            let drawn = match entry.clip {
                Some(clip) => entry.rect.intersect(&clip),
                None => entry.rect,
            };
            if drawn.width > 0.0 && drawn.height > 0.0 {
                right = right.max(drawn.right());
                bottom = bottom.max(drawn.bottom());
            }
        }
        Rect::new(0.0, 0.0, right, bottom)
    }

    fn decorate(&self, entry: &mut NodeEntry, style: &ComputedValues, layout: &taffy::Layout) {
        let background = convert::resolve_color(&style.slow_clone_background_color(), style);
        if !background.is_transparent() {
            entry.background = Some(background);
        }
        let boxes = Boxes {
            border: entry.rect,
            padding: padding_box(&entry.rect, layout),
            content: content_box(&entry.rect, layout),
        };
        let mut images = self.images.borrow_mut();
        entry.backgrounds = background::background_layers(style, &boxes, &mut images);
        drop(images);

        let widths = Sides {
            top: layout.border.top,
            right: layout.border.right,
            bottom: layout.border.bottom,
            left: layout.border.left,
        };
        if widths.top > 0.0 || widths.right > 0.0 || widths.bottom > 0.0 || widths.left > 0.0 {
            entry.border = Some(Border {
                widths,
                colors: Sides {
                    top: convert::resolve_color(&style.slow_clone_border_top_color(), style),
                    right: convert::resolve_color(&style.slow_clone_border_right_color(), style),
                    bottom: convert::resolve_color(&style.slow_clone_border_bottom_color(), style),
                    left: convert::resolve_color(&style.slow_clone_border_left_color(), style),
                },
                lines: Sides {
                    top: border_line(style.slow_clone_border_top_style()),
                    right: border_line(style.slow_clone_border_right_style()),
                    bottom: border_line(style.slow_clone_border_bottom_style()),
                    left: border_line(style.slow_clone_border_left_style()),
                },
            });
        }

        entry.outline = outline(style);
        let corner_shape = corner_shape(style);
        if corner_shape.is_finite() {
            entry.radii = corner_radii(style, entry.rect.width, entry.rect.height);
            entry.corner_shape = corner_shape;
        }

        entry.shadows = style
            .slow_clone_box_shadow()
            .0
            .iter()
            .map(|shadow| BoxShadow {
                color: convert::resolve_color(&shadow.base.color, style),
                offset_x: shadow.base.horizontal.px(),
                offset_y: shadow.base.vertical.px(),
                blur: shadow.base.blur.0.px(),
                spread: shadow.spread.px(),
                inset: shadow.inset,
            })
            .filter(|shadow| !shadow.color.is_transparent())
            .collect();
    }

    fn text_runs(
        &self,
        id: NodeId,
        node: &Node,
        rect: &Rect,
        layout: &taffy::Layout,
    ) -> Vec<TextRun> {
        let content = content_box(rect, layout);
        // A button's content sits in the middle of its content box, top to bottom; its
        // children were moved there by the layout, and its own text moves here.
        let centred = centres_content(node);
        let mut runs = Vec::new();
        if let Some(measured) = self.texts.texts.get(&id) {
            let width = measured.metrics.width;
            let drop = if centred {
                button_content_offset(content.height, measured.metrics.height)
            } else {
                0.0
            };
            let free = (content.width - width).max(0.0);
            let offset = match measured.align {
                TextAlign::Center => free / 2.0,
                TextAlign::Right | TextAlign::End => free,
                TextAlign::Start | TextAlign::Left | TextAlign::Justify => 0.0,
            };
            runs.push(TextRun {
                owner: measured.owner,
                rect: Rect::new(
                    content.x + offset,
                    content.y + drop,
                    width,
                    measured.metrics.height,
                ),
                text: measured.text.clone(),
                style: measured.style.clone(),
                color: measured.color,
                decoration: measured.decoration,
                align: measured.align,
                wrap_width: measured.wrap_width,
                line_count: measured.metrics.line_count,
                baseline: measured.metrics.first_baseline,
                ellipsis: self.ellipsis(node, &content, width),
                marker: if measured.marker_prefix > 0 {
                    RunMarker::Prefix {
                        len: measured.marker_prefix,
                    }
                } else {
                    RunMarker::None
                },
                spans: measured.spans.clone(),
            });
        } else if node.flags.is_inline_root() {
            let drop = match inline_content_height(node) {
                Some(height) if centred => button_content_offset(content.height, height),
                _ => 0.0,
            };
            let lines = Rect::new(content.x, content.y + drop, content.width, content.height);
            runs = self.parley_runs(node, &lines);
        }
        if let Some(marker) = self.texts.markers.get(&id)
            && marker.symbol.is_none()
            && !marker.in_text
        {
            let run = marker_run(marker, rect, &content, runs.first());
            runs.insert(0, run);
        }
        runs
    }

    /// The width lines are cut at when `text-overflow: ellipsis` applies to the text of
    /// `node` and the text is wider than the box.
    ///
    /// The property applies to a block container whose `overflow` is not `visible`, at the
    /// end side of its lines. The end is the right side here: the document is laid out left
    /// to right.
    fn ellipsis(&self, node: &Node, content: &Rect, text_width: f32) -> Option<f32> {
        let style = node.primary_styles()?;
        let overflow = style.slow_clone_text_overflow();
        if !matches!(overflow.second, TextOverflowSide::Ellipsis) {
            return None;
        }
        if style.slow_clone_overflow_x() == Overflow::Visible {
            return None;
        }
        (text_width > content.width + 0.01).then_some(content.width)
    }

    /// The glyph runs of an inline formatting context blitz-dom laid out with Parley, one
    /// text run per stretch of text in one style on one line.
    fn parley_runs(&self, node: &Node, content: &Rect) -> Vec<TextRun> {
        let Some(text_layout) = node
            .element_data()
            .and_then(|element| element.inline_layout_data.as_ref())
        else {
            return Vec::new();
        };
        let layout = &text_layout.layout;
        let scale = layout.scale();
        let mut runs = Vec::new();
        for line in layout.lines() {
            let mut current_run: Option<std::ops::Range<usize>> = None;
            let mut run_start_x = 0.0f32;
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let run = glyph_run.run();
                let run_range = run.text_range();
                if current_run.as_ref() != Some(&run_range) {
                    current_run = Some(run_range);
                    run_start_x = glyph_run.offset();
                }
                // A shaped run can carry several styles (a coloured span in a sentence).
                // The clusters whose start falls inside this glyph run's extent are its text.
                let start = glyph_run.offset();
                let end = start + glyph_run.advance();
                let mut x = run_start_x;
                let mut range: Option<(usize, usize)> = None;
                for cluster in run.clusters() {
                    let cluster_x = x;
                    x += cluster.advance();
                    if cluster_x + 0.01 >= start && cluster_x < end - 0.01 {
                        let text_range = cluster.text_range();
                        range = Some(match range {
                            Some((from, to)) => {
                                (from.min(text_range.start), to.max(text_range.end))
                            }
                            None => (text_range.start, text_range.end),
                        });
                    }
                }
                let Some((from, to)) = range else {
                    continue;
                };
                let Some(text) = text_layout.text.get(from..to) else {
                    continue;
                };
                if text.trim().is_empty() {
                    continue;
                }
                let owner = stable_owner(self.doc, glyph_run.style().brush.id);
                let Some(owner_style) = self.doc.get_node(owner).and_then(|n| n.primary_styles())
                else {
                    continue;
                };
                let metrics = run.font_metrics();
                runs.push(TextRun {
                    owner,
                    rect: Rect::new(
                        content.x + start / scale,
                        content.y + (glyph_run.baseline() - metrics.ascent) / scale,
                        glyph_run.advance() / scale,
                        (metrics.ascent + metrics.descent) / scale,
                    ),
                    text: text.to_string(),
                    style: convert::text_style(&owner_style),
                    color: convert::text_color(&owner_style),
                    decoration: convert::text_decoration(self.doc, owner),
                    align: TextAlign::Start,
                    wrap_width: None,
                    line_count: 1,
                    baseline: metrics.ascent / scale,
                    ellipsis: None,
                    marker: RunMarker::None,
                    spans: Vec::new(),
                });
            }
        }
        runs
    }
}

/// The run a list marker is drawn with.
///
/// An outside marker ends one space before the item's border box, and an inside marker
/// that has no text beside it starts at the item's content box. Either sits on the first
/// line's baseline when the item has text of its own, and at the top of its content
/// otherwise.
fn marker_run(
    marker: &MeasuredMarker,
    rect: &Rect,
    content: &Rect,
    first: Option<&TextRun>,
) -> TextRun {
    let metrics = marker.text.metrics;
    let x = if marker.inside {
        content.x
    } else {
        rect.x - marker.gap - metrics.width
    };
    let baseline = match first {
        Some(run) => run.rect.y + run.baseline,
        None => content.y + metrics.first_baseline,
    };
    TextRun {
        owner: marker.text.owner,
        rect: Rect::new(
            x,
            baseline - metrics.first_baseline,
            metrics.width,
            metrics.height,
        ),
        text: marker.text.text.clone(),
        style: marker.text.style.clone(),
        color: marker.text.color,
        decoration: TextDecoration::default(),
        align: TextAlign::Start,
        wrap_width: None,
        line_count: metrics.line_count,
        baseline: metrics.first_baseline,
        ellipsis: None,
        marker: RunMarker::Marker,
        spans: Vec::new(),
    }
}

/// The shape a `disc`, `circle` or `square` marker is drawn as, sized and placed the way
/// Chromium paints it.
///
/// Everything comes from the font's ascent `a`, rounded to a whole pixel, in whole-pixel
/// steps: the shape is `s = (2a/3 + 1) / 2` across (5px for a 16px font, whose ascent is
/// 15), and its top is `3(a - 2a/3) / 2` below the top of the marker's text, which is the
/// first line's baseline less `a`. That puts its middle about a third of the ascent above
/// the baseline, level with the middle of the lowercase letters.
///
/// An outside marker's shape starts `2a/3 + 6` pixels to the left of the item's border
/// box, so a 16px item has its disc's left edge 16px before the item, as Chromium draws
/// it (measured from a Chromium capture of `samples/article`). An inside marker's shape
/// starts 1px into the marker's place at the start of the line: the place the marker's
/// character and its space keep in the text.
fn marker_shape(
    marker: &MeasuredMarker,
    rect: &Rect,
    content: &Rect,
    first: Option<&TextRun>,
) -> Option<MarkerShape> {
    let symbol = marker.symbol?;
    let ascent = marker.ascent.max(0.0).round();
    let offset = (ascent * 2.0 / 3.0).floor();
    let size = ((offset + 1.0) / 2.0).floor();
    let drop = (3.0 * (ascent - offset) / 2.0).floor();
    let baseline = match first {
        Some(run) => run.rect.y + run.baseline,
        None => content.y + marker.text.metrics.first_baseline,
    };
    let x = if marker.in_text {
        first.map_or(content.x, |run| run.rect.x) + 1.0
    } else if marker.inside {
        content.x + 1.0
    } else {
        rect.x - offset - 6.0
    };
    Some(MarkerShape {
        owner: marker.text.owner,
        symbol,
        rect: Rect::new(x, baseline - ascent + drop, size, size),
        color: marker.text.color,
    })
}

/// The id an entry is listed under.
///
/// blitz-dom rebuilds the anonymous blocks it wraps around loose text on every layout, under
/// new ids, so an anonymous block is listed under the first node it wraps that has no box
/// of its own (its first text node or inline element). Those are DOM nodes and keep their
/// ids, so an unchanged anonymous block diffs as unchanged.
fn display_key(doc: &BaseDocument, node: &Node) -> NodeId {
    if !matches!(node.data, NodeData::AnonymousBlock(_)) {
        return node.id;
    }
    let boxes = layout_children(node);
    let wrapped: Vec<NodeId> = node
        .children
        .iter()
        .copied()
        .filter(|child| doc.get_node(*child).is_some())
        .collect();
    if let Some(child) = wrapped.iter().copied().find(|child| !boxes.contains(child)) {
        return child;
    }
    // Everything the block wraps has a box of its own (an image, a form control), so each
    // is listed under its own id and none is free to stand for the block. The block takes
    // the first one's id with a tag bit set: still a function of DOM nodes only, and never
    // the id of a box that is listed itself.
    match wrapped.first() {
        Some(&child) => NodeId::from_u64(child.as_u64() | ANONYMOUS_BLOCK_TAG),
        None => node.id,
    }
}

/// Set on the id an anonymous block is listed under when it wraps only nodes that have
/// boxes of their own, so that it cannot be mistaken for the first of them.
/// The bit is the top bit of the id's version half, which no live node reaches.
const ANONYMOUS_BLOCK_TAG: u64 = 1 << 63;

/// The element text belongs to: for text shaped in an anonymous block's own style, the
/// element the block was made inside.
fn stable_owner(doc: &BaseDocument, id: NodeId) -> NodeId {
    match doc.get_node(id) {
        Some(node) if matches!(node.data, NodeData::AnonymousBlock(_)) => {
            node.layout_parent.get().unwrap_or(id)
        }
        _ => id,
    }
}

#[derive(Default)]
struct Layers {
    negative: Vec<(i32, NodeId)>,
    normal: Vec<NodeId>,
    positioned: Vec<NodeId>,
    positive: Vec<(i32, NodeId)>,
}

/// Whether the animation is a motion of `transform` with a 3D keyframe.
fn is_3d_motion(animation: &Animation) -> bool {
    animation.property == AnimatedProperty::Transform
        && animation
            .keyframes
            .iter()
            .any(|keyframe| matches!(keyframe.value, AnimatedValue::Transform3D(_)))
}

/// Turns the 2D keyframes of a motion of `transform` into the 3D transforms they are.
fn lift_motion(animation: &mut Animation, depth: f32, backface_hidden: bool) {
    if animation.property != AnimatedProperty::Transform {
        return;
    }
    for keyframe in &mut animation.keyframes {
        if let AnimatedValue::Transform(flat) = &keyframe.value {
            keyframe.value =
                AnimatedValue::Transform3D(Transform3D::from_2d(flat, depth, backface_hidden));
        }
    }
}

/// The value of its property that a running animation starts from: the first keyframe, or
/// the last when the animation plays backwards.
fn rest_value(animation: &Animation) -> AnimatedValue {
    match animation.direction {
        PlayDirection::Normal | PlayDirection::Alternate => animation.start(),
        PlayDirection::Reverse | PlayDirection::AlternateReverse => animation.end(),
    }
}

/// The `outline` of a box, or `None` when its style is `none` or its width is zero.
/// `outline-style: auto` is drawn as a solid line.
fn outline(style: &ComputedValues) -> Option<Outline> {
    let line = match style.slow_clone_outline_style() {
        OutlineStyle::Auto => BorderLine::Solid,
        OutlineStyle::BorderStyle(line) => border_line(line),
    };
    let width = style.slow_clone_outline_width().0.to_f32_px();
    if line == BorderLine::None || width <= 0.0 {
        return None;
    }
    Some(Outline {
        width,
        offset: style.slow_clone_outline_offset().to_f32_px(),
        color: convert::resolve_color(&style.slow_clone_outline_color(), style),
        line,
    })
}

fn border_line(style: BorderStyle) -> BorderLine {
    match style {
        BorderStyle::Solid => BorderLine::Solid,
        BorderStyle::Dashed => BorderLine::Dashed,
        BorderStyle::Dotted => BorderLine::Dotted,
        BorderStyle::Double => BorderLine::Double,
        BorderStyle::Groove => BorderLine::Groove,
        BorderStyle::Ridge => BorderLine::Ridge,
        BorderStyle::Inset => BorderLine::Inset,
        BorderStyle::Outset => BorderLine::Outset,
        BorderStyle::None | BorderStyle::Hidden => BorderLine::None,
    }
}

/// The `superellipse()` parameter all four corners share: 1 for `round`, infinity for
/// `square`.
///
/// The renderer curves the corners of a box all alike and only outwards, so corners that
/// differ from each other, and the straight and inward shapes below 1 (`bevel`, `scoop`,
/// `notch`), are drawn as `round`.
fn corner_shape(style: &ComputedValues) -> f32 {
    let shape = style.slow_clone_corner_top_left_shape();
    let alike = shape == style.slow_clone_corner_top_right_shape()
        && shape == style.slow_clone_corner_bottom_right_shape()
        && shape == style.slow_clone_corner_bottom_left_shape();
    if alike && shape.k > 1.0 { shape.k } else { 1.0 }
}

/// The four corner radii, percentages resolved against the border box and reduced the way
/// CSS reduces radii whose sum exceeds a side (CSS Backgrounds 3, 5.5).
fn corner_radii(style: &ComputedValues, width: f32, height: f32) -> Option<Corners<Radius>> {
    let resolve = |radius: style::values::computed::BorderCornerRadius| Radius {
        x: radius.0.width.0.resolve(Length::new(width)).px().max(0.0),
        y: radius.0.height.0.resolve(Length::new(height)).px().max(0.0),
    };
    let mut corners = Corners {
        top_left: resolve(style.slow_clone_border_top_left_radius()),
        top_right: resolve(style.slow_clone_border_top_right_radius()),
        bottom_right: resolve(style.slow_clone_border_bottom_right_radius()),
        bottom_left: resolve(style.slow_clone_border_bottom_left_radius()),
    };
    if corners.top_left.is_zero()
        && corners.top_right.is_zero()
        && corners.bottom_right.is_zero()
        && corners.bottom_left.is_zero()
    {
        return None;
    }
    let ratio = |side: f32, a: f32, b: f32| {
        if a + b > side && a + b > 0.0 {
            side / (a + b)
        } else {
            1.0
        }
    };
    let factor = ratio(width, corners.top_left.x, corners.top_right.x)
        .min(ratio(width, corners.bottom_left.x, corners.bottom_right.x))
        .min(ratio(height, corners.top_left.y, corners.bottom_left.y))
        .min(ratio(height, corners.top_right.y, corners.bottom_right.y));
    if factor < 1.0 {
        for radius in [
            &mut corners.top_left,
            &mut corners.top_right,
            &mut corners.bottom_right,
            &mut corners.bottom_left,
        ] {
            radius.x *= factor;
            radius.y *= factor;
        }
    }
    Some(corners)
}

fn input_field(
    doc: &BaseDocument,
    node: &Node,
    rect: &Rect,
    layout: &taffy::Layout,
) -> Option<InputField> {
    let element = node.element_data()?;
    let tag: &str = &element.name.local;
    let attr = |name: &str| element.attr(local(name)).map(str::to_string);
    if tag == "select" && matches!(node.data, NodeData::Element(_)) {
        let options = form::select_options(doc, node.id);
        let selected = form::selected_index(doc, node.id, &options);
        let style = node.primary_styles()?;
        return Some(InputField {
            value: selected
                .map(|index| options[index].value.clone())
                .unwrap_or_default(),
            kind: InputKind::Select {
                options: options.into_iter().map(|option| option.label).collect(),
                selected,
            },
            placeholder: None,
            content_rect: content_box(rect, layout),
            style: convert::text_style(&style),
            color: convert::text_color(&style),
        });
    }
    let kind = match tag {
        "textarea" => InputKind::TextArea,
        "input" => {
            let checked = match &element.special_data {
                SpecialElementData::CheckboxInput(checked) => *checked,
                _ => element
                    .attr(local("checked"))
                    .is_some_and(|value| value != "false"),
            };
            match attr("type")
                .as_deref()
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                None | Some("text") | Some("") => InputKind::Text,
                Some("password") => InputKind::Password,
                Some("email") => InputKind::Email,
                Some("number") => InputKind::Number,
                Some("search") => InputKind::Search,
                Some("tel") => InputKind::Tel,
                Some("url") => InputKind::Url,
                Some("checkbox") => InputKind::Checkbox { checked },
                Some("radio") => InputKind::Radio { checked },
                Some("hidden") => return None,
                Some(other) => InputKind::Other(other.to_string()),
            }
        }
        _ => return None,
    };
    // The `value` attribute is what the Host set. blitz-dom's own editor for the field is
    // seeded with a single space when there is no value, and the renderer, not the Host,
    // owns the text once the user types, so the editor is not consulted.
    let value = attr("value").unwrap_or_default();
    let style = node.primary_styles()?;
    Some(InputField {
        kind,
        value,
        placeholder: attr("placeholder"),
        content_rect: content_box(rect, layout),
        style: convert::text_style(&style),
        color: convert::text_color(&style),
    })
}

/// How many rows the list `node` has, if it is one whose rows the renderer asks for.
fn lazy_rows(node: &Node) -> Option<usize> {
    node.attr(local(LAZY_ROWS_ATTRIBUTE))?.parse().ok()
}

/// The row `node` holds, if it is the box around one row of such a list.
fn lazy_item(node: &Node) -> Option<LazyItem> {
    Some(LazyItem {
        index: node.attr(local(LAZY_INDEX_ATTRIBUTE))?.parse().ok()?,
        key: node.attr(local(LAZY_KEY_ATTRIBUTE))?.to_string(),
    })
}
