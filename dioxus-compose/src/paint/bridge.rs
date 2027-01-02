//! A plan, drawn by compose-rust.
//!
//! [`PlanBridge`] keeps the renderer's tree in step with the latest [`Plan`]. The first plan
//! is written whole; after that the bridge asks [`diff`] what changed and writes only that:
//! a node created, moved or removed, a property or a modifier whose value is new. A node
//! nothing happened to costs no record.
//!
//! Every plan node becomes one compose-rust node of the widget its kind names
//! ([`widget_for`]). A few need nodes of their own that the plan does not list:
//!
//! - the page sits in a vertical scroll that fills the window, so a page taller than the
//!   window scrolls the way a browser's viewport does;
//! - an image is a box of the image's content-box size, clipped where the plan says so,
//!   holding an `Image` placed where `object-fit` put the picture;
//! - a dropdown's options are `Text` children, which is how compose-rust's `Dropdown` takes
//!   them;
//! - each background image or gradient is a box of its painting area, clipped, holding one
//!   box per tile painted with the brush. They come before the node's own children, so the
//!   content is drawn over them.
//!
//! Lengths are CSS pixels, which compose-rust draws as dp. Sides and corners are physical
//! (top, right, bottom, left), and an `Offset` is absolute, so a right-to-left page is not
//! mirrored a second time.

use std::collections::{BTreeMap, HashMap, HashSet};

use compose_rust::Batch;
use compose_rust::brush::{Brush as WireBrush, Stop, brush as register_brush};
use compose_rust::drawing::DrawList;
use compose_rust::fonts::FontRefs;
use compose_rust::protocol::{Mutation, PropertyValue};
use compose_rust::schema::{
    AnimationControl, AnimationEvents, Color, ColorRole, Modifier, Paint, PropertyKind,
    TextAlign as WireAlign, TextOverflow, TileMode, TypeRole, WidgetKind,
};
use compose_rust::spans::{TextSpan, TextSpans};

use crate::html::NodeId;
use crate::layout::font_face::DeclaredFonts;
use crate::layout::measure::{SpanRun, TextLineHeight, TextStyle};
use crate::layout::renderer_measure::{
    SpanBase, font_refs, wire_overflow_wrap, wire_spans, wire_word_break,
};
use crate::paint::animate;
use crate::paint::display_list::{
    AnimatedProperty, AnimatedValue, Animation as CssAnimation, GradientStop, Rect, Rgba,
    TextAlign, TileRepeat,
};
use crate::paint::plan::{
    Brush, BrushId, Plan, PlanChange, PlanDropdown, PlanImage, PlanKey, PlanKind, PlanModifier,
    PlanNode, PlanText, PlanTextField, diff,
};

/// The most tiles one background layer is drawn with. A tiny `background-size` repeated
/// over a large box would otherwise be thousands of nodes; past this many, the rest of the
/// layer is left unpainted.
const MAX_TILES: usize = 1024;

/// The line height `line-height: normal` is sent as, in multiples of the font size. The
/// renderer would otherwise use its design system's line height for the text, which is
/// not the height the page was laid out with.
const NORMAL_LINE_HEIGHT: f32 = 1.2;

/// What the page says about clicks and keys, which a plan does not carry.
pub trait ClickTargets {
    /// Whether a click on the box drawn for `node` does anything of its own.
    fn takes_clicks(&self, node: NodeId) -> bool;

    /// The element a click on a run of text is for: `owner`, the element the text belongs
    /// to, or the nearest element around it that takes clicks, short of `container`, the
    /// element whose box the run is drawn in. `None` when there is none, so a click on the
    /// run falls through to the box.
    fn run_target(&self, owner: NodeId, container: NodeId) -> Option<NodeId>;

    /// Whether a key pressed in the box drawn for `node`, or in anything inside it that
    /// has the focus, is for the page. A page that says nothing takes no keys there.
    fn takes_keys(&self, node: NodeId) -> bool {
        let _ = node;
        false
    }

    /// Whether the renderer should run an input method on the box drawn for `node` while
    /// it has the focus, and report what it composes and commits there. A page that says
    /// nothing takes no text input there.
    fn takes_text_input(&self, node: NodeId) -> bool {
        let _ = node;
        false
    }

    /// Whether the page listens for the DOM event `event` (`transitionend`, `animationend`
    /// and the like) at `node` or at an element around it, where the event bubbles to. A
    /// page that says nothing hears nothing, and then no animation of the node asks the
    /// renderer to report anything.
    fn listens(&self, node: NodeId, event: &str) -> bool {
        let _ = (node, event);
        false
    }

    /// The kinds of pointer report the box drawn for `node` takes, as a bit mask of
    /// `1 << (kind - 1)`. 0 for a node the page does not listen to.
    fn pointer_kinds(&self, node: NodeId) -> u32 {
        let _ = node;
        0
    }

    /// The document root, whose pointer subscription the page's top box carries.
    fn pointer_root(&self) -> Option<NodeId> {
        None
    }

    /// The CSS `cursor` of `node` as the wire value; 0 (`auto`) leaves it to the widget.
    fn pointer_cursor(&self, node: NodeId) -> u32 {
        let _ = node;
        0
    }

    /// The CSS `user-select` of `node` as the wire value; 0 (`auto`) follows the parent.
    fn pointer_user_select(&self, node: NodeId) -> u32 {
        let _ = node;
        0
    }

    /// What the element `node` is to assistive technology, when its role, name or state says
    /// anything (`takes_clicks` is whether a click on it does something).
    fn node_semantics(
        &self,
        node: NodeId,
        takes_clicks: bool,
    ) -> Option<crate::dom::NodeSemantics> {
        let _ = (node, takes_clicks);
        None
    }

    /// The `app-region` of `node` itself: 0 when the page says nothing, 1 for `drag` (a press
    /// moves the window), 2 for `no-drag` (cut out of the drag region around it).
    fn pointer_app_region(&self, node: NodeId) -> u8 {
        let _ = node;
        0
    }

    /// The elements whose answers to the questions above may differ from what they were
    /// when the plan of layout revision `revision` was made, sorted, when the page can
    /// tell. The bridge then asks again only about these, and about the nodes the plan
    /// itself changed, instead of about every node it drew. `None`, the default, means any
    /// answer may have changed.
    fn answers_changed_since(&self, revision: u64) -> Option<&[NodeId]> {
        let _ = revision;
        None
    }
}

/// Which nodes a frame asks the page about again: every node, or only the nodes whose
/// element the page says may have changed and those whose kind the plan changed.
#[derive(Clone, Copy)]
enum Asked<'a> {
    All,
    Only {
        elements: &'a [NodeId],
        kind_changed: &'a [PlanKey],
    },
}

impl<'a> Asked<'a> {
    /// What to ask about after a plan diff that `moved` nodes (added, took away or
    /// reordered any) and changed the kinds of `kind_changed`, from the plan of
    /// `revision`.
    fn of(
        clicks: &'a dyn ClickTargets,
        revision: u64,
        moved: bool,
        kind_changed: &'a [PlanKey],
    ) -> Self {
        match clicks.answers_changed_since(revision) {
            Some(elements) if !moved => Asked::Only {
                elements,
                kind_changed,
            },
            _ => Asked::All,
        }
    }

    fn element(&self, node: NodeId) -> bool {
        match self {
            Asked::All => true,
            Asked::Only { elements, .. } => elements.binary_search(&node).is_ok(),
        }
    }

    /// Whether the answers for the plan node `node` may have changed.
    fn node(&self, node: &PlanNode) -> bool {
        let Asked::Only { kind_changed, .. } = self else {
            return true;
        };
        if kind_changed.contains(&node.key) || node.key.node().is_some_and(|dom| self.element(dom))
        {
            return true;
        }
        match &node.kind {
            PlanKind::Text(text) => {
                self.element(text.owner)
                    || text
                        .spans
                        .iter()
                        .any(|run| run.owner.is_some_and(|owner| self.element(owner)))
            }
            _ => false,
        }
    }

    /// Whether the pointer answers for the drawn node `key`, whose element is `dom`, may
    /// have changed.
    fn pointer(&self, key: PlanKey, dom: Option<NodeId>) -> bool {
        match self {
            Asked::All => true,
            Asked::Only { kind_changed, .. } => {
                kind_changed.contains(&key) || dom.is_some_and(|dom| self.element(dom))
            }
        }
    }
}

/// What an animation event from the renderer is for in the page.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationTarget {
    /// The DOM node the animation plays on.
    pub node: NodeId,
    /// The `@keyframes` name; `None` for a transition.
    pub name: Option<String>,
    pub property: AnimatedProperty,
}

/// A moment of an animation that only the Host knows: it sent the animation, replaced it,
/// cancelled it, or removed the node it played on. The renderer does not report these.
#[derive(Clone, Debug, PartialEq)]
pub struct HostMoment {
    pub kind: HostMomentKind,
    /// The DOM node the animation played on.
    pub node: NodeId,
    /// The `@keyframes` name; `None` for a transition.
    pub name: Option<String>,
    pub property: AnimatedProperty,
    /// The node was removed. Its event goes to the node's own handlers or nowhere: the
    /// event dispatch climbs from a node to the elements around it, and a detached node
    /// may still point at its old parent.
    pub removed: bool,
    /// The animation's time in seconds when it happened, without the delay.
    pub elapsed: f32,
}

/// Which moment a [`HostMoment`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostMomentKind {
    /// A transition was sent to the renderer: `transitionrun`.
    Run,
    /// An animation or transition that had not ended was replaced, cancelled or removed:
    /// `animationcancel` or `transitioncancel`.
    Cancel,
}

/// An animation the renderer was told to play.
#[derive(Clone, Debug)]
struct Running {
    id: u32,
    property: AnimatedProperty,
    slot: u8,
    animation: CssAnimation,
    transition: bool,
}

/// What a renderer event on a node the bridge made means for the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeEvent {
    /// The user clicked a box that has a click handler, or that a click activates (a
    /// `<label>`, a `<button>`, a submit `<input>`).
    Click,
    /// The user changed the text of an `<input>` or `<textarea>`.
    TextChange,
    /// The user pressed Enter in a single-line field.
    TextSubmit,
    /// A field lost focus.
    FocusLost,
    FocusGained,
    /// The user pressed a key in a box whose element listens for keys, or in something
    /// inside it that has the focus.
    KeyDown,
    /// The user released a key in a box whose element listens for keys, or in something
    /// inside it that has the focus.
    KeyUp,
    /// The user pressed a key in an `<input>` or `<textarea>`.
    FieldKeyDown,
    /// The user released a key in an `<input>` or `<textarea>`.
    FieldKeyUp,
    /// An IME composition changed in an `<input>` or `<textarea>`.
    CompositionChange,
    /// The input method running on a focusable box that takes text input started,
    /// changed or ended a composition, or committed text without one.
    TextInput,
    /// The user ticked or cleared a checkbox, or picked a radio button.
    Toggle,
    /// The user picked an option of a `<select>`.
    Choose,
    /// The pointer did something in a box that has a pointer listener, or that `:hover`
    /// and `:active` need to follow.
    Pointer,
    /// The renderer asked for the rows of a lazy list that it is about to show.
    RangeRequested,
    /// The renderer reported where the vertical scroll of a scroll container is.
    VerticalScroll,
    /// The renderer reported where the horizontal scroll of a scroll container is.
    HorizontalScroll,
}

/// One handler the bridge gave the renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeHandler {
    /// The renderer node the handler was set on. An event naming the handler from any
    /// other node is refused.
    pub node_id: u32,
    /// The DOM node the event is for.
    pub node: NodeId,
    pub event: BridgeEvent,
}

/// What the renderer was last told about a node's pointer input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PointerSent {
    handler: Option<(u64, NodeId)>,
    kinds: u32,
    cursor: u32,
    user_select: u32,
}

/// A property value as last sent, to tell whether the next one is new.
#[derive(Clone, Debug, PartialEq)]
enum Prop {
    None,
    Str(String),
    Bool(bool),
    Int(i64),
    Float(f32),
    Fonts(FontRefs),
    Spans(TextSpans),
    /// The font table of a list of runs, which travels as a property of its own.
    SpanFonts(TextSpans),
    /// A `Canvas` drawing.
    Drawing(DrawList),
}

impl Prop {
    fn wire(&self) -> PropertyValue<'_> {
        match self {
            Prop::None => PropertyValue::None,
            Prop::Str(value) => PropertyValue::String(value),
            Prop::Bool(value) => PropertyValue::Bool(*value),
            Prop::Int(value) => PropertyValue::Integer(*value),
            Prop::Float(value) => PropertyValue::Float(*value),
            Prop::Fonts(value) => PropertyValue::Bytes(value.as_bytes()),
            Prop::Spans(value) => PropertyValue::Bytes(value.as_bytes()),
            Prop::SpanFonts(value) => PropertyValue::Bytes(value.font_table()),
            Prop::Drawing(value) => PropertyValue::Bytes(value.as_bytes()),
        }
    }
}

/// One background layer as it is drawn: the painting area from the node's top-left
/// corner, the corners it is cut to, and each tile from the area's top-left corner.
#[derive(Clone, Debug, PartialEq)]
struct LayerSpec {
    area: Rect,
    corners: Option<[f32; 4]>,
    /// The smoothing of those corners, where they are not plain arcs.
    curve: Option<f32>,
    tiles: Vec<Rect>,
    paint: Paint,
}

/// A plan node the renderer has.
struct Placed {
    id: u32,
    parent: Option<PlanKey>,
    /// The kind it was last given.
    kind: PlanKind,
    /// The plan children, in the renderer's order. They come after `layers` and `extras`.
    children: Vec<PlanKey>,
    /// The modifier list the renderer holds, by index.
    modifiers: Vec<Modifier>,
    props: Vec<(PropertyKind, Prop)>,
    /// The background layer boxes, first among the node's renderer children.
    layers: Vec<u32>,
    layer_specs: Vec<LayerSpec>,
    /// Nodes the kind needs that the plan does not list: a dropdown's options, an image's
    /// picture. After the layers, before the plan children.
    extras: Vec<u32>,
    /// Every handler set on this node, the click handler included.
    handlers: Vec<u64>,
    /// The click handler, and the DOM node it is for.
    click: Option<(u64, NodeId)>,
    /// Per-span click handlers on a text node, each with the DOM node it targets.
    span_clicks: Vec<(u64, NodeId)>,
    /// The key-down handler of a box whose element listens for keys, and that element. A
    /// field's key handlers are set once, with its other handlers, and are not these.
    keys: Option<(u64, NodeId)>,
    /// The key-up handler of a box whose element listens for keys, and that element.
    key_up: Option<(u64, NodeId)>,
    /// The text-input handler of a box whose element takes text input, and that element.
    /// The handler is what marks the box to the renderer.
    text_input: Option<(u64, NodeId)>,
    /// The pointer subscription as sent: the handler, the DOM node, the kinds taken, the
    /// cursor and the user-select values.
    pointer: Option<PointerSent>,
    /// What a text field shows: the last value the Host sent or the user typed, whichever
    /// came last.
    shown: String,
    /// The element the node's `aria-activedescendant` names. Which renderer node that is
    /// is worked out after the whole plan is placed, since the option is often placed after
    /// the combobox that points at it.
    active_descendant: Option<NodeId>,
}

impl Placed {
    fn first_child_index(&self) -> usize {
        self.layers.len() + self.extras.len()
    }
}

/// Keeps a compose-rust tree in step with a sequence of plans.
pub struct PlanBridge {
    /// The faces the plan's document declares with `@font-face`, which font lists are
    /// built against.
    fonts: DeclaredFonts,
    next_node_id: u32,
    next_handler_id: u64,
    /// The scroll the page is placed in.
    viewport_node: Option<u32>,
    /// Whether the page is the whole screen, and so is wrapped in an island root of its own
    /// that names the factor it is drawn at. A page inside a widget tree hangs from a box
    /// the tree already has, and that box names the factor.
    wraps_island: bool,
    /// The scroll is given the viewport's size instead of filling what it is in, for a page
    /// whose box measures its children without bounds.
    sizes_scroll: bool,
    /// The box that names the factor a whole-screen page is drawn at.
    island_node: Option<u32>,
    /// The name the island box is measured under, for a page that has to know the size of
    /// the area it is drawn in. The renderer reports that box's size as soon as it has
    /// laid it out.
    island_token: Option<u32>,
    /// The factor the page is drawn at, and the one the island root last named.
    zoom: f32,
    zoom_sent: Option<f32>,
    /// The size the scroll of a whole-screen page was last given.
    viewport_sent: Option<(f32, f32)>,
    /// The canvas colour the island root of a whole-screen page was last painted in, and
    /// `None` while it paints nothing.
    island_fill: Option<Rgba>,
    nodes: HashMap<PlanKey, Placed>,
    handlers: HashMap<u64, BridgeHandler>,
    /// The plan applied last, or only its revision when it was lent rather than handed over.
    previous: Option<Applied>,
    /// The size the page is given: the window's width, and the larger of the window's
    /// height and the page's content.
    page_size: (f32, f32),
    /// Each brush as compose-rust paints it, for the tile size it fills. Gradient geometry
    /// is sent as fractions of the area filled, so one plan brush on tiles of two sizes is
    /// two compose-rust brushes.
    paints: HashMap<(BrushId, u32, u32), Paint>,
    /// The brushes of the plan being applied.
    brushes: BTreeMap<BrushId, Brush>,
    next_animation_id: u32,
    /// The animations the renderer plays, by the node they play on. A transition is in
    /// slot 0 and the `@keyframes` animations in the slots after it, in the order the node
    /// lists them, so an animation wins over a transition of the same property as in CSS.
    playing: HashMap<PlanKey, Vec<Running>>,
    /// The animations the page listens to, by the id the renderer reports them under.
    targets: HashMap<u32, AnimationTarget>,
    /// The animations the renderer reported as over, which no longer get a cancel event.
    finished: HashSet<u32>,
    /// What happened to animations since the runtime last took it.
    host_moments: Vec<HostMoment>,
    /// The properties a node animates, which must have a modifier to play on. The renderer
    /// refuses an animation of a property the node has no modifier for, and a plan leaves
    /// out the modifier of a property at its initial value (an `opacity` of 1). A pinned
    /// property gets the modifier that changes nothing instead, for as long as the node
    /// lives.
    pins: HashMap<PlanKey, Vec<AnimatedProperty>>,
    /// The element the canvas background came from, whose background-colour animations
    /// play on the page and are reported as that element's.
    canvas_source: Option<NodeId>,
    /// The `transform-origin`, in pixels from the box's top-left corner, of the last
    /// transform animation or transition of each node. A node animated from no transform
    /// has a pinned identity modifier, and compose-rust turns the animated matrix about
    /// that modifier's origin, so it is given this one.
    pin_origins: HashMap<PlanKey, (f32, f32)>,
    /// The nodes that carry an `aria-activedescendant`, so the pass that sends which
    /// renderer node each one names looks at these and not at every node.
    descendant_owners: HashSet<PlanKey>,
}

impl Default for PlanBridge {
    fn default() -> Self {
        Self::new()
    }
}

/// How an element that takes clicks looks under the mouse and while it is pressed: as its CSS
/// says, with `:hover` and `:active`, as in a browser. Without these the renderer lays its own
/// hover layer and press tint over it, which on a cover over the whole window is the window.
/// The ring of keyboard focus stays the renderer's.
const CSS_ONLY_LOOK: [Modifier; 2] = [
    // A fill, though it shows nothing: with none the renderer draws its own.
    Modifier::HoverStyle {
        fill: Some(Paint::Role(ColorRole::Surface)),
        fill_alpha: 0.0,
        border: None,
        content_alpha: 1.0,
    },
    Modifier::PressFeedback {
        scale: 1.0,
        tint_alpha: 0.0,
    },
];

impl PlanBridge {
    pub fn new() -> Self {
        Self::with_id_bases(1, 1)
    }

    /// A bridge whose renderer node ids start at `first_node` and whose handler ids start
    /// at `first_handler`. A bridge that writes into a batch another writer also writes
    /// into takes ids from a range of its own, so the two never name the same node.
    pub fn with_id_bases(first_node: u32, first_handler: u64) -> Self {
        Self {
            fonts: DeclaredFonts::default(),
            next_node_id: first_node,
            next_handler_id: first_handler,
            viewport_node: None,
            wraps_island: false,
            sizes_scroll: false,
            island_node: None,
            island_token: None,
            zoom: 1.0,
            zoom_sent: None,
            viewport_sent: None,
            island_fill: None,
            nodes: HashMap::new(),
            handlers: HashMap::new(),
            previous: None,
            page_size: (0.0, 0.0),
            paints: HashMap::new(),
            brushes: BTreeMap::new(),
            next_animation_id: 1,
            playing: HashMap::new(),
            targets: HashMap::new(),
            finished: HashSet::new(),
            host_moments: Vec::new(),
            pins: HashMap::new(),
            canvas_source: None,
            pin_origins: HashMap::new(),
            descendant_owners: HashSet::new(),
        }
    }

    /// The DOM node the animations a plan node plays belong to: its own for a box, and
    /// the element the canvas background came from for the page.
    fn animated_element(&self, key: PlanKey) -> Option<NodeId> {
        match key {
            PlanKey::Node(node) => Some(node),
            PlanKey::Page => self.canvas_source,
            _ => None,
        }
    }

    /// What the renderer's report `animation_id`, about the renderer node `node_id`, is for
    /// in the page. `ended` says the animation is over, which for a transition is the end
    /// of what the bridge keeps about it.
    pub fn animation_target(
        &mut self,
        node_id: u32,
        animation_id: u32,
        ended: bool,
    ) -> Option<AnimationTarget> {
        let target = self.targets.get(&animation_id)?.clone();
        let on = |key: PlanKey| self.nodes.get(&key).map(|placed| placed.id) == Some(node_id);
        let on_canvas = self.canvas_source == Some(target.node)
            && target.property == AnimatedProperty::BackgroundColor
            && on(PlanKey::Page);
        if !on(PlanKey::Node(target.node)) && !on_canvas {
            return None;
        }
        if ended {
            self.finished.insert(animation_id);
        }
        if ended && target.name.is_none() {
            self.targets.remove(&animation_id);
        }
        Some(target)
    }

    /// The animation moments only the Host knows, since the last call, in the order they
    /// happened.
    pub fn take_host_moments(&mut self) -> Vec<HostMoment> {
        std::mem::take(&mut self.host_moments)
    }

    /// The animation `running` on `key` is gone before its end: replaced, cancelled or
    /// removed. Records the cancel for a page that asked to hear about the animation, and
    /// forgets the animation either way. One that already ended is not cancelled.
    fn cancelled(&mut self, key: PlanKey, running: &Running, removed: bool) {
        let listened = self.targets.remove(&running.id).is_some();
        let ended = self.finished.remove(&running.id);
        if let Some(node) = self.animated_element(key)
            && listened
            && !ended
        {
            self.host_moments.push(HostMoment {
                kind: HostMomentKind::Cancel,
                node,
                name: running.animation.name.clone(),
                property: running.property,
                removed,
                elapsed: 0.0,
            });
        }
    }

    /// The handler a renderer event names, if the bridge gave it out.
    pub fn handler(&self, handler_id: u64) -> Option<BridgeHandler> {
        self.handlers.get(&handler_id).copied()
    }

    /// Whether the renderer runs an input method on the box of the element `node` while
    /// it has the focus, so that a key pressed there which the page leaves alone goes on
    /// to the input method instead of being answered as used.
    pub fn runs_input_method(&self, node: NodeId) -> bool {
        self.nodes
            .get(&PlanKey::Node(node))
            .is_some_and(|placed| placed.text_input.is_some())
    }

    /// The scroll node every page is placed in, once a plan has been applied. A caller that
    /// embeds the page in a tree of its own inserts this node where the page goes.
    pub fn root_node(&self) -> Option<u32> {
        self.viewport_node
    }

    /// The renderer node drawn for a plan node.
    pub fn node_id(&self, key: PlanKey) -> Option<u32> {
        self.nodes.get(&key).map(|placed| placed.id)
    }

    /// The renderer node that holds keyboard focus for a DOM element: its native field
    /// when it has one, otherwise its box node.
    pub fn focus_target_id(&self, node: NodeId) -> Option<u32> {
        self.node_id(PlanKey::Field(node))
            .or_else(|| self.node_id(PlanKey::Node(node)))
    }

    /// Whether the renderer says when `node` gains and loses the focus, which it does for the
    /// text fields: they take the focus from a press by themselves.
    pub(crate) fn reports_focus(&self, node: NodeId) -> bool {
        self.nodes
            .get(&PlanKey::Field(node))
            .is_some_and(|placed| matches!(placed.kind, PlanKind::TextField(_)))
    }

    /// Whether the renderer node drawn for `key` is inside the one drawn for `ancestor`.
    pub(crate) fn is_inside(&self, key: PlanKey, ancestor: PlanKey) -> bool {
        let mut current = self.nodes.get(&key).and_then(|placed| placed.parent);
        while let Some(parent) = current {
            if parent == ancestor {
                return true;
            }
            current = self.nodes.get(&parent).and_then(|placed| placed.parent);
        }
        false
    }

    /// Records the text the user typed into the field of `node`, so that the same text
    /// coming back from the page is not sent to the renderer again. The field owns its
    /// text while the user edits it.
    pub fn user_typed(&mut self, node: NodeId, text: &str) {
        if let Some(placed) = self.nodes.get_mut(&PlanKey::Field(node)) {
            placed.shown.clear();
            placed.shown.push_str(text);
        }
    }

    /// Wraps the page in an `AbsoluteBox` that fills the window and names the factor the
    /// page is drawn at, for a page that is the whole screen. Call before the first plan.
    pub(crate) fn wrap_in_island(&mut self) {
        self.wraps_island = true;
    }

    /// Asks the renderer to measure the island box under `token`. The box fills the area the
    /// window gives its content, below the window's title band where it has one, so its
    /// size is the viewport the page has to be laid out in. Call before the first plan.
    pub(crate) fn observe_island(&mut self, token: u32) {
        self.island_token = Some(token);
    }

    /// The island box, once the first plan has been applied.
    pub(crate) fn island_node(&self) -> Option<u32> {
        self.island_node
    }

    /// Gives the scroll the viewport's size rather than a fill, for a page that is one island
    /// in a tree: the box it hangs from measures its children without bounds, and a scroll
    /// that only fills would be measured with an infinite height. Call before the first plan.
    pub(crate) fn size_scroll_to_viewport(&mut self) {
        self.sizes_scroll = true;
    }

    /// The factor the page is drawn at, written on the island root with the next plan.
    pub(crate) fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom;
    }

    /// Names the factor on the island root when it differs from the one it last named, and
    /// gives the scroll the viewport's size when that changed.
    fn sync_zoom(&mut self, viewport: (f32, f32), batch: &mut Batch) {
        if let Some(scroll) = self.viewport_node
            && (self.wraps_island || self.sizes_scroll)
            && self.viewport_sent != Some(viewport)
        {
            self.viewport_sent = Some(viewport);
            batch.write(Mutation::SetModifier {
                node_id: scroll,
                index: 0,
                modifier: Modifier::RequiredSize {
                    width: viewport.0,
                    height: viewport.1,
                },
            });
        }
        let Some(island) = self.island_node else {
            return;
        };
        if self
            .zoom_sent
            .is_some_and(|sent| sent.to_bits() == self.zoom.to_bits())
        {
            return;
        }
        self.zoom_sent = Some(self.zoom);
        batch.write(Mutation::SetProp {
            node_id: island,
            property: PropertyKind::IslandZoom,
            value: PropertyValue::Float(self.zoom),
        });
    }

    /// Paints the island root of a whole-screen page in the page's canvas colour, and
    /// clears it when the page has none.
    ///
    /// The window fills the band above its content, the strip beside its own buttons, with
    /// the colour its root node paints, and with the design system's background when the
    /// root paints none. The canvas colour is drawn by the page node, two levels below the
    /// island root, where the window does not look, so a dark page sat under a band in the
    /// theme's light background. A browser paints the canvas over the whole window, and
    /// the root carrying the colour gives the band the page's colour in the same way.
    fn sync_island_fill(&mut self, page: &PlanNode, batch: &mut Batch) {
        let Some(island) = self.island_node else {
            return;
        };
        let fill = page.modifiers.iter().find_map(|modifier| match modifier {
            PlanModifier::Background(color) => Some(*color),
            _ => None,
        });
        if fill == self.island_fill {
            return;
        }
        self.island_fill = fill;
        batch.write(Mutation::SetModifier {
            node_id: island,
            index: self.island_fill_slot(),
            modifier: fill.map_or(Modifier::Empty, |color| {
                Modifier::Background(literal(color))
            }),
        });
    }

    /// The modifier slot the island root's colour is written in: after its fill and the
    /// size observation when it has one.
    fn island_fill_slot(&self) -> u16 {
        if self.island_token.is_some() { 3 } else { 2 }
    }

    /// Writes into `batch` what turns the renderer's tree into `plan`: everything on the
    /// first call, what changed since the previous plan after that.
    ///
    /// `viewport` is the window's size in dp. `clicks` says which nodes take clicks; the
    /// box drawn for one, or a run of text it owns, is given a `Clickable` modifier whose
    /// handler names it.
    pub fn apply(
        &mut self,
        plan: Plan,
        viewport: (f32, f32),
        clicks: &dyn ClickTargets,
        batch: &mut Batch,
    ) {
        self.apply_diffed(plan, None, viewport, clicks, batch);
    }

    /// The layout revision of the plan this bridge was handed last, `None` before the first.
    /// A plan made outside an [`HtmlDom`](crate::html::HtmlDom) has revision `0`.
    pub fn applied_revision(&self) -> Option<u64> {
        self.previous.as_ref().map(|applied| applied.revision)
    }

    /// [`PlanBridge::apply_with_changes`] for a plan the caller keeps: the bridge reads it
    /// and keeps only its revision, so the plan is not copied. `unchanged` says the plan is
    /// the one applied last, and then only the viewport is brought up to date.
    ///
    /// A later [`PlanBridge::apply`] without changes has no plan of this one's to compare
    /// against, and draws the page it is given anew.
    pub(crate) fn apply_lent(
        &mut self,
        plan: &Plan,
        unchanged: bool,
        changes: Option<Vec<PlanChange>>,
        viewport: (f32, f32),
        clicks: &dyn ClickTargets,
        batch: &mut Batch,
    ) {
        self.apply_from(
            Incoming::Lent(plan, unchanged),
            changes,
            viewport,
            clicks,
            batch,
        );
    }

    /// [`PlanBridge::apply`] for a frame that has already diffed its plan: `changes` is
    /// [`diff`](crate::paint::plan::diff) of the plan this bridge was handed last and
    /// `plan`, so the bridge does not compare every node of the two plans a second time.
    /// Changes from any other pair of plans leave the renderer out of step with `plan`.
    pub fn apply_with_changes(
        &mut self,
        plan: Plan,
        changes: Vec<PlanChange>,
        viewport: (f32, f32),
        clicks: &dyn ClickTargets,
        batch: &mut Batch,
    ) {
        self.apply_diffed(plan, Some(changes), viewport, clicks, batch);
    }

    fn apply_diffed(
        &mut self,
        plan: Plan,
        changes: Option<Vec<PlanChange>>,
        viewport: (f32, f32),
        clicks: &dyn ClickTargets,
        batch: &mut Batch,
    ) {
        self.apply_from(
            Incoming::Owned(Box::new(plan)),
            changes,
            viewport,
            clicks,
            batch,
        );
    }

    fn apply_from(
        &mut self,
        incoming: Incoming<'_>,
        changes: Option<Vec<PlanChange>>,
        viewport: (f32, f32),
        clicks: &dyn ClickTargets,
        batch: &mut Batch,
    ) {
        let (plan, unchanged) = match &incoming {
            Incoming::Owned(plan) => (&**plan, plan.unchanged),
            Incoming::Lent(plan, unchanged) => (*plan, *unchanged),
        };
        if unchanged
            && self
                .previous
                .as_ref()
                .is_some_and(|prev| prev.revision != 0 && prev.revision == plan.revision)
        {
            self.sync_zoom(viewport, batch);
            return;
        }
        let old_fonts = (self.fonts != plan.fonts)
            .then(|| std::mem::replace(&mut self.fonts, plan.fonts.clone()));
        self.page_size = (viewport.0, viewport.1.max(page_extent(&plan.root)));
        self.canvas_source = plan.canvas;
        // Brushes the plan no longer uses. compose-rust keeps a registration for the life
        // of the process and sends it once, so only the bridge's own record of them goes.
        let gone: HashSet<BrushId> = self
            .brushes
            .keys()
            .filter(|id| !plan.brushes.contains_key(id))
            .copied()
            .collect();
        if self.brushes != plan.brushes {
            self.brushes.clone_from(&plan.brushes);
        }
        // Every node, walked once and shared by everything below that needs the whole
        // tree.
        let nodes = plan.nodes();
        let pinned = self.pin(&nodes, &plan.transitions);
        // The previous plan's revision, whether the diff moved nodes, and the nodes whose
        // kind it changed; `None` for the first plan, after which every node is asked about.
        let mut changes_seen: Option<(u64, bool, Vec<PlanKey>)> = None;
        match self.previous.take() {
            None => {
                let viewport_node = self.create(batch, WidgetKind::ScrollColumn);
                if self.wraps_island || self.sizes_scroll {
                    // An island box measures its children without bounds, so the scroll
                    // cannot fill what it is in. It is given the window's size instead,
                    // in the page's own pixels.
                    batch.write(Mutation::SetModifier {
                        node_id: viewport_node,
                        index: 0,
                        modifier: Modifier::RequiredSize {
                            width: viewport.0,
                            height: viewport.1,
                        },
                    });
                    self.viewport_sent = Some(viewport);
                } else {
                    batch.write(Mutation::SetModifier {
                        node_id: viewport_node,
                        index: 0,
                        modifier: Modifier::FillMaxWidth,
                    });
                    batch.write(Mutation::SetModifier {
                        node_id: viewport_node,
                        index: 1,
                        modifier: Modifier::FillMaxHeight,
                    });
                }
                self.viewport_node = Some(viewport_node);
                let page = self.build(batch, &plan.root, None, None, clicks);
                batch.write(Mutation::Insert {
                    parent_id: viewport_node,
                    node_id: page,
                    index: 0,
                });
                self.play_nodes(batch, &nodes, Vec::new(), Vec::new(), clicks);
                if self.wraps_island {
                    let island = self.create(batch, WidgetKind::AbsoluteBox);
                    batch.write(Mutation::SetModifier {
                        node_id: island,
                        index: 0,
                        modifier: Modifier::FillMaxWidth,
                    });
                    batch.write(Mutation::SetModifier {
                        node_id: island,
                        index: 1,
                        modifier: Modifier::FillMaxHeight,
                    });
                    if let Some(token) = self.island_token {
                        batch.write(Mutation::SetModifier {
                            node_id: island,
                            index: 2,
                            modifier: Modifier::ObserveSize {
                                token,
                                // Every dp change, not only a size class change: the box
                                // is the area the page is drawn in, so the page follows it
                                // through every resize, and the window's own report is
                                // only a stand-in until the box has spoken.
                                every_dp: true,
                            },
                        });
                    }
                    batch.write(Mutation::Insert {
                        parent_id: island,
                        node_id: viewport_node,
                        index: 0,
                    });
                    self.island_node = Some(island);
                }
            }
            Some(previous) => {
                let changes = match (changes, &previous.plan) {
                    (Some(changes), _) => Some(changes),
                    (None, Some(before)) => Some(diff(before, plan)),
                    (None, None) => None,
                };
                let (moved, kind_changed) = match changes {
                    Some(changes) => self.apply_changes(
                        batch,
                        changes,
                        previous.revision,
                        PlanWalk {
                            root: &plan.root,
                            nodes: &nodes,
                        },
                        &pinned,
                        clicks,
                    ),
                    // The plan before was lent and is gone, so there is nothing to compare
                    // with: the page is drawn anew.
                    None => {
                        self.replace_page(batch, &plan.root, clicks);
                        self.play_nodes(batch, &nodes, Vec::new(), Vec::new(), clicks);
                        (true, Vec::new())
                    }
                };
                // New fonts restyle text across the page, so every node is asked again.
                let moved = moved || old_fonts.is_some();
                changes_seen = Some((previous.revision, moved, kind_changed));
                if let Some(old_fonts) = &old_fonts {
                    self.refresh_fonts(batch, old_fonts, clicks);
                }
                if !gone.is_empty() {
                    self.paints.retain(|(id, _, _), _| !gone.contains(id));
                }
            }
        }
        self.sync_zoom(viewport, batch);
        self.sync_island_fill(&plan.root, batch);
        let asked = match &changes_seen {
            Some((revision, moved, kind_changed)) => {
                Asked::of(clicks, *revision, *moved, kind_changed)
            }
            None => Asked::All,
        };
        self.sync_pointer(batch, clicks, asked);
        self.sync_active_descendants(batch);
        let revision = plan.revision;
        self.previous = Some(Applied {
            revision,
            plan: match incoming {
                Incoming::Owned(plan) => Some(*plan),
                Incoming::Lent(..) => None,
            },
        });
    }

    fn apply_changes(
        &mut self,
        batch: &mut Batch,
        changes: Vec<PlanChange>,
        previous_revision: u64,
        walk: PlanWalk<'_>,
        pinned: &[PlanKey],
        clicks: &dyn ClickTargets,
    ) -> (bool, Vec<PlanKey>) {
        let PlanWalk { root, nodes } = walk;
        let mut dirty: HashSet<PlanKey> = pinned.iter().copied().collect();
        let mut changed: Vec<(PlanKey, Vec<CssAnimation>)> = Vec::new();
        let mut started: Vec<(PlanKey, CssAnimation)> = Vec::new();
        // A node added, taken away or moved can change what the nodes around it answer
        // (whether a box holds a text field, for one), so then every node is asked again.
        let mut moved = false;
        let mut kind_changed: Vec<PlanKey> = Vec::new();
        for change in changes {
            match change {
                PlanChange::Removed { key } => {
                    moved = true;
                    self.remove(batch, key);
                }
                PlanChange::Reordered { parent, order } => {
                    moved = true;
                    self.reorder(batch, parent, &order);
                }
                PlanChange::Inserted {
                    parent,
                    index,
                    node,
                } => {
                    moved = true;
                    if node.key == parent {
                        // A different root: nothing carries over.
                        self.replace_page(batch, &node, clicks);
                    } else {
                        self.insert(batch, parent, index, &node, clicks);
                    }
                }
                PlanChange::KindChanged { key, kind } => {
                    kind_changed.push(key);
                    self.set_kind(batch, key, &kind, false, None, clicks);
                }
                PlanChange::ModifierSet { key, .. } | PlanChange::ModifierRemoved { key, .. } => {
                    dirty.insert(key);
                }
                // Played after the modifiers are written, because the renderer needs the
                // modifier of a property to animate it.
                PlanChange::AnimationsChanged { key, animations } => {
                    changed.push((key, animations));
                }
                PlanChange::AnimationStarted { key, animation } => started.push((key, animation)),
            }
        }

        // A handler added to or taken off a box changes nothing in the plan, and the page's
        // size follows the window. Only the nodes the page says may have changed, and the
        // ones the plan changed, are asked about, when the page can tell.
        let asked = Asked::of(clicks, previous_revision, moved, &kind_changed);
        let mut span_dirty: Vec<PlanKey> = Vec::new();
        for &node in nodes {
            if !asked.node(node) {
                continue;
            }
            if let Some(placed) = self.nodes.get(&node.key) {
                if placed.click.map(|(_, target)| target) != click_target(node, clicks)
                    || placed.keys.map(|(_, target)| target) != key_target(node, clicks)
                    || placed.text_input.map(|(_, target)| target)
                        != text_input_target(node, clicks)
                    || semantics_changed(placed, node, clicks)
                {
                    dirty.insert(node.key);
                }
                if span_clicks_changed(placed, node, clicks) {
                    span_dirty.push(node.key);
                }
            }
        }
        if !span_dirty.is_empty() {
            for &node in nodes {
                if span_dirty.contains(&node.key)
                    && let PlanKind::Text(text) = &node.kind
                {
                    self.sync_text_spans(batch, node.key, text, clicks);
                }
            }
        }
        if let Some(placed) = self.nodes.get(&PlanKey::Page)
            && placed.modifiers.first()
                != Some(&Modifier::RequiredSize {
                    width: self.page_size.0,
                    height: self.page_size.1,
                })
        {
            dirty.insert(PlanKey::Page);
        }

        if !dirty.is_empty() {
            for &node in nodes {
                if dirty.contains(&node.key) {
                    self.decorate(batch, node, clicks);
                }
            }
        }
        if self
            .pins
            .values()
            .any(|pins| pins.contains(&AnimatedProperty::Color))
        {
            self.sync_colors(batch, root, None);
        }
        self.play_nodes(batch, nodes, changed, started, clicks);
        (moved, kind_changed)
    }

    /// Keeps container `Color` properties and inheriting `Text` nodes in sync with any
    /// `AnimatedProperty::Color` pins. A container pinned for a `color` animation carries
    /// `PropertyKind::Color` as its steady value, and descendant `Text` nodes whose colour
    /// matches it omit their own `PropertyKind::Color` so the renderer's inherited colour
    /// producer recolours them in the draw phase without per-frame Host work.
    fn sync_colors(&mut self, batch: &mut Batch, node: &PlanNode, inherited: Option<Rgba>) {
        let next = match &node.kind {
            PlanKind::AbsoluteBox
            | PlanKind::Box
            | PlanKind::ScrollColumn
            | PlanKind::ScrollRow
            | PlanKind::LazyColumn { .. }
            | PlanKind::LazyItem { .. } => {
                let pinned = self
                    .pins
                    .get(&node.key)
                    .is_some_and(|pins| pins.contains(&AnimatedProperty::Color));
                if pinned {
                    let color = node.color.unwrap_or(Rgba::new(0, 0, 0, 255));
                    self.set_prop(
                        batch,
                        node.key,
                        PropertyKind::Color,
                        Prop::Int(literal(color).to_bits() as i64),
                    );
                    Some(color)
                } else if let (Some(parent_color), Some(own_color)) = (inherited, node.color)
                    && own_color != parent_color
                {
                    None
                } else {
                    inherited
                }
            }
            PlanKind::Text(text) => {
                let value = if inherited == Some(text.color) {
                    Prop::None
                } else {
                    Prop::Int(literal(text.color).to_bits() as i64)
                };
                self.set_prop(batch, node.key, PropertyKind::Color, value);
                return;
            }
            _ => return,
        };
        for child in &node.children {
            self.sync_colors(batch, child, next);
        }
    }

    /// Records the properties the plan animates, and returns the nodes that gained one.
    fn pin(
        &mut self,
        nodes: &[&PlanNode],
        transitions: &[(PlanKey, CssAnimation)],
    ) -> Vec<PlanKey> {
        let mut gained = Vec::new();
        let mut add = |pins: &mut HashMap<PlanKey, Vec<AnimatedProperty>>,
                       key: PlanKey,
                       property: AnimatedProperty| {
            let list = pins.entry(key).or_default();
            if !list.contains(&property) {
                list.push(property);
                if !gained.contains(&key) {
                    gained.push(key);
                }
            }
        };
        let mut origins: Vec<(PlanKey, (f32, f32))> = Vec::new();
        for node in nodes {
            for animation in &node.animations {
                add(&mut self.pins, node.key, animation.property);
                if let Some(origin) = transform_origin(animation) {
                    origins.push((node.key, origin));
                }
            }
        }
        for (key, animation) in transitions {
            add(&mut self.pins, *key, animation.property);
            if let Some(origin) = transform_origin(animation) {
                origins.push((*key, origin));
            }
        }
        // A pinned modifier whose origin moved is written again.
        for (key, origin) in origins {
            if self.pin_origins.insert(key, origin) != Some(origin) && !gained.contains(&key) {
                gained.push(key);
            }
        }
        gained
    }

    /// Tells the renderer to play what the plan says is playing: the animations that
    /// changed, the nodes new to the renderer that already have some, and the transitions
    /// that began.
    fn play_nodes(
        &mut self,
        batch: &mut Batch,
        nodes: &[&PlanNode],
        changed: Vec<(PlanKey, Vec<CssAnimation>)>,
        started: Vec<(PlanKey, CssAnimation)>,
        clicks: &dyn ClickTargets,
    ) {
        if changed.is_empty()
            && started.is_empty()
            && nodes.iter().all(|node| node.animations.is_empty())
        {
            return;
        }
        // Looked up for the few nodes whose animations changed or began, rather than
        // measured for every node of the page.
        let size_of = |key: &PlanKey| {
            nodes
                .iter()
                .rev()
                .find(|node| node.key == *key)
                .and_then(|node| node_size(node))
                .unwrap_or((0.0, 0.0))
        };
        let mut done: HashSet<PlanKey> = HashSet::new();
        for (key, animations) in changed {
            self.sync_animations(batch, key, &animations, size_of(&key), clicks);
            done.insert(key);
        }
        for node in nodes {
            if !node.animations.is_empty()
                && !done.contains(&node.key)
                && !self.playing.contains_key(&node.key)
            {
                self.sync_animations(
                    batch,
                    node.key,
                    &node.animations,
                    size_of(&node.key),
                    clicks,
                );
            }
        }
        for (key, animation) in started {
            self.start_transition(batch, key, &animation, size_of(&key), clicks);
        }
    }

    /// The moments of an animation the page listens to.
    fn events_for(
        clicks: &dyn ClickTargets,
        element: Option<NodeId>,
        transition: bool,
    ) -> AnimationEvents {
        let Some(node) = element else {
            return AnimationEvents::NONE;
        };
        let mut events = AnimationEvents::NONE;
        let mut ask = |name: &str, kind: AnimationEvents| {
            if clicks.listens(node, name) {
                events = events.union(kind);
            }
        };
        // A page that listens for the cancel also gets the end reported, because an
        // animation that ended is not cancelled afterwards and only the end says so.
        if transition {
            ask("transitionstart", AnimationEvents::ACTIVE);
            ask("transitionend", AnimationEvents::END);
            ask("transitioncancel", AnimationEvents::END);
        } else {
            ask("animationstart", AnimationEvents::ACTIVE);
            ask("animationiteration", AnimationEvents::ITERATION);
            ask("animationend", AnimationEvents::END);
            ask("animationcancel", AnimationEvents::END);
        }
        events
    }

    /// Writes the `StartAnimation` for `animation`, in `slot` of the node `key`.
    fn start(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        slot: u8,
        animation: &CssAnimation,
        size: (f32, f32),
        clicks: &dyn ClickTargets,
    ) -> Option<Running> {
        let node_id = self.nodes.get(&key)?.id;
        let transition = animation.name.is_none();
        let id = self.next_animation_id;
        self.next_animation_id = self.next_animation_id.checked_add(1).unwrap_or(1);
        let element = self.animated_element(key);
        let events = Self::events_for(clicks, element, transition);
        let wire = animate::to_wire(node_id, id, slot, animation, size, events)?;
        batch.write(Mutation::StartAnimation(wire));
        if events != AnimationEvents::NONE
            && let Some(node) = element
        {
            self.targets.insert(
                id,
                AnimationTarget {
                    node,
                    name: animation.name.clone(),
                    property: animation.property,
                },
            );
        }
        Some(Running {
            id,
            property: animation.property,
            slot,
            animation: animation.clone(),
            transition,
        })
    }

    fn control(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        running: &Running,
        op: AnimationControl,
    ) {
        let Some(node_id) = self.nodes.get(&key).map(|placed| placed.id) else {
            return;
        };
        batch.write(Mutation::ControlAnimation {
            node_id,
            animation_id: running.id,
            property: animate::wire_property_of(&running.animation),
            slot: running.slot,
            op,
            at_time_nanos: 0,
        });
    }

    /// A transition began on `key`: it plays in slot 0 and replaces the one before it on the
    /// same property.
    fn start_transition(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        animation: &CssAnimation,
        size: (f32, f32),
        clicks: &dyn ClickTargets,
    ) {
        let Some(running) = self.start(batch, key, 0, animation, size, clicks) else {
            return;
        };
        let list = self.playing.entry(key).or_default();
        let mut replaced = Vec::new();
        list.retain(|other| {
            let same = other.transition && other.property == running.property;
            if same {
                replaced.push(other.clone());
            }
            !same
        });
        let (property, seconds) = (running.property, animation.duration);
        list.push(running);
        // The one replaced is cancelled before the new one runs, as a browser orders them.
        for old in replaced {
            self.cancelled(key, &old, false);
        }
        if let Some(node) = self.animated_element(key)
            && clicks.listens(node, "transitionrun")
        {
            self.host_moments.push(HostMoment {
                kind: HostMomentKind::Run,
                node,
                name: None,
                property,
                removed: false,
                elapsed: if animation.delay < 0.0 {
                    (-animation.delay).min(seconds)
                } else {
                    0.0
                },
            });
        }
    }

    /// Makes the `@keyframes` animations playing on `key` the ones in `list`: those already
    /// playing as they are listed go on, one that only paused or resumed is told so, a new
    /// or changed one starts, and one no longer listed is cancelled.
    fn sync_animations(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        list: &[CssAnimation],
        size: (f32, f32),
        clicks: &dyn ClickTargets,
    ) {
        if !self.nodes.contains_key(&key) {
            return;
        }
        let old = self.playing.remove(&key).unwrap_or_default();
        let (mut next, mut unmatched): (Vec<Running>, Vec<Running>) =
            old.into_iter().partition(|running| running.transition);
        for (index, animation) in list.iter().enumerate() {
            let slot = u8::try_from(index + 1).unwrap_or(u8::MAX);
            if let Some(at) = unmatched
                .iter()
                .position(|running| running.slot == slot && running.property == animation.property)
            {
                let mut running = unmatched.remove(at);
                if running.animation == *animation {
                    next.push(running);
                    continue;
                }
                let mut flipped = running.animation.clone();
                flipped.paused = animation.paused;
                if flipped == *animation {
                    let op = if animation.paused {
                        AnimationControl::Pause
                    } else {
                        AnimationControl::Resume
                    };
                    self.control(batch, key, &running, op);
                    running.animation = animation.clone();
                    next.push(running);
                    continue;
                }
                // The new one has the same key on the wire and replaces it.
                self.cancelled(key, &running, false);
            }
            if let Some(running) = self.start(batch, key, slot, animation, size, clicks) {
                next.push(running);
            }
        }
        for gone in unmatched {
            self.control(batch, key, &gone, AnimationControl::Cancel);
            self.cancelled(key, &gone, false);
        }
        if !next.is_empty() {
            self.playing.insert(key, next);
        }
    }

    fn create(&mut self, batch: &mut Batch, widget: WidgetKind) -> u32 {
        let node_id = self.next_node_id;
        self.next_node_id = self.next_node_id.checked_add(1).unwrap_or(1);
        batch.write(Mutation::Create { node_id, widget });
        node_id
    }

    /// Creates the renderer nodes for `node` and everything inside it, and returns the
    /// node's id. The caller inserts it.
    fn build(
        &mut self,
        batch: &mut Batch,
        node: &PlanNode,
        parent: Option<PlanKey>,
        inherited_color: Option<Rgba>,
        clicks: &dyn ClickTargets,
    ) -> u32 {
        let id = self.create(batch, widget_for(&node.kind));
        self.nodes.insert(
            node.key,
            Placed {
                id,
                parent,
                kind: node.kind.clone(),
                children: Vec::new(),
                modifiers: Vec::new(),
                props: Vec::new(),
                layers: Vec::new(),
                layer_specs: Vec::new(),
                extras: Vec::new(),
                handlers: Vec::new(),
                click: None,
                span_clicks: Vec::new(),
                keys: None,
                key_up: None,
                text_input: None,
                pointer: None,
                shown: String::new(),
                active_descendant: None,
            },
        );
        let next_inherited = match &node.kind {
            PlanKind::AbsoluteBox
            | PlanKind::Box
            | PlanKind::ScrollColumn
            | PlanKind::ScrollRow
            | PlanKind::LazyColumn { .. }
            | PlanKind::LazyItem { .. } => {
                let pinned = self
                    .pins
                    .get(&node.key)
                    .is_some_and(|pins| pins.contains(&AnimatedProperty::Color));
                if pinned {
                    let color = node.color.unwrap_or(Rgba::new(0, 0, 0, 255));
                    self.set_prop(
                        batch,
                        node.key,
                        PropertyKind::Color,
                        Prop::Int(literal(color).to_bits() as i64),
                    );
                    Some(color)
                } else if let (Some(parent_color), Some(own_color)) = (inherited_color, node.color)
                    && own_color != parent_color
                {
                    None
                } else {
                    inherited_color
                }
            }
            _ => None,
        };
        self.set_kind(batch, node.key, &node.kind, true, inherited_color, clicks);
        self.decorate(batch, node, clicks);
        for child in &node.children {
            let child_id = self.build(batch, child, Some(node.key), next_inherited, clicks);
            let placed = self
                .nodes
                .get_mut(&node.key)
                .expect("the node was placed above");
            let index = placed.first_child_index() + placed.children.len();
            placed.children.push(child.key);
            batch.write(Mutation::Insert {
                parent_id: id,
                node_id: child_id,
                index: index as u32,
            });
        }
        id
    }

    fn insert(
        &mut self,
        batch: &mut Batch,
        parent: PlanKey,
        index: usize,
        node: &PlanNode,
        clicks: &dyn ClickTargets,
    ) {
        if !self.nodes.contains_key(&parent) {
            return;
        }
        let child_id = self.build(batch, node, Some(parent), None, clicks);
        let placed = self
            .nodes
            .get_mut(&parent)
            .expect("checked at the top of this function");
        let index = index.min(placed.children.len());
        placed.children.insert(index, node.key);
        let parent_id = placed.id;
        let position = placed.first_child_index() + index;
        batch.write(Mutation::Insert {
            parent_id,
            node_id: child_id,
            index: position as u32,
        });
    }

    fn replace_page(&mut self, batch: &mut Batch, page: &PlanNode, clicks: &dyn ClickTargets) {
        let old: Vec<PlanKey> = self
            .nodes
            .iter()
            .filter(|(_, placed)| placed.parent.is_none())
            .map(|(key, _)| *key)
            .collect();
        for key in old {
            self.remove(batch, key);
        }
        let Some(viewport_node) = self.viewport_node else {
            return;
        };
        let id = self.build(batch, page, None, None, clicks);
        batch.write(Mutation::Insert {
            parent_id: viewport_node,
            node_id: id,
            index: 0,
        });
    }

    /// Removes the node and everything inside it, on both sides.
    fn remove(&mut self, batch: &mut Batch, key: PlanKey) {
        let Some(placed) = self.nodes.get(&key) else {
            return;
        };
        let (id, parent) = (placed.id, placed.parent);
        batch.write(Mutation::Remove { node_id: id });
        if let Some(parent) = parent.and_then(|parent| self.nodes.get_mut(&parent)) {
            parent.children.retain(|child| *child != key);
        }
        self.forget(key);
    }

    fn forget(&mut self, key: PlanKey) {
        let Some(placed) = self.nodes.remove(&key) else {
            return;
        };
        self.pins.remove(&key);
        self.pin_origins.remove(&key);
        self.descendant_owners.remove(&key);
        for running in self.playing.remove(&key).unwrap_or_default() {
            // The cancel is addressed to the removed node itself and to nothing above it: a
            // browser does not bubble an event from a detached element. The page has
            // usually dropped the node's handlers by now, and then the event goes nowhere.
            self.cancelled(key, &running, true);
        }
        for handler in placed.handlers {
            self.handlers.remove(&handler);
        }
        for child in placed.children {
            self.forget(child);
        }
    }

    /// Sends each `aria-activedescendant` as the renderer node of the element it names, and
    /// clears it while that element is not drawn as a node of its own. A property that
    /// already says the same is not sent again, so only a change goes out.
    fn sync_active_descendants(&mut self, batch: &mut Batch) {
        if self.descendant_owners.is_empty() {
            return;
        }
        let owners = std::mem::take(&mut self.descendant_owners);
        for &key in &owners {
            let Some(target) = self
                .nodes
                .get(&key)
                .and_then(|placed| placed.active_descendant)
            else {
                continue;
            };
            let value = self
                .nodes
                .get(&PlanKey::Node(target))
                .map_or(Prop::None, |placed| Prop::Int(i64::from(placed.id)));
            self.set_prop(batch, key, PropertyKind::ActiveDescendant, value);
        }
        self.descendant_owners = owners;
    }

    /// Puts the children `parent` kept into `order`, moving as few as it takes.
    fn reorder(&mut self, batch: &mut Batch, parent: PlanKey, order: &[PlanKey]) {
        let Some(placed) = self.nodes.get(&parent) else {
            return;
        };
        let parent_id = placed.id;
        let base = placed.first_child_index();
        let mut current = placed.children.clone();
        current.retain(|key| order.contains(key));
        let mut moves = Vec::new();
        for (index, key) in order.iter().enumerate() {
            if current.get(index) == Some(key) {
                continue;
            }
            let Some(from) = current.iter().position(|child| child == key) else {
                continue;
            };
            let moved = current.remove(from);
            current.insert(index, moved);
            if let Some(child) = self.nodes.get(key) {
                moves.push((child.id, base + index));
            }
        }
        for (node_id, index) in moves {
            batch.write(Mutation::Move {
                parent_id,
                node_id,
                index: index as u32,
            });
        }
        if let Some(placed) = self.nodes.get_mut(&parent) {
            placed.children = current;
        }
    }

    /// Brings what the renderer knows of each node's pointer input up to date: the
    /// subscription, the cursor and the user-select. Checked for every node after each
    /// layout, since a listener or a `:hover` rule can change them while the plan node
    /// stays as it was. The page's top box carries the document root's subscription.
    ///
    /// With `asked` narrowed, a node whose pointer input was sent before is skipped unless
    /// its element is among those the page says may have changed.
    fn sync_pointer(&mut self, batch: &mut Batch, clicks: &dyn ClickTargets, asked: Asked<'_>) {
        let root = clicks.pointer_root();
        let keys: Vec<PlanKey> = self.nodes.keys().copied().collect();
        for key in keys {
            if let Asked::Only { .. } = asked {
                let dom = match key {
                    PlanKey::Page => root,
                    PlanKey::Node(dom) => Some(dom),
                    _ => continue,
                };
                let sent = self
                    .nodes
                    .get(&key)
                    .is_some_and(|placed| placed.pointer.is_some());
                if sent && !asked.pointer(key, dom) {
                    continue;
                }
            }
            let (dom, kinds, cursor, user_select) = match key {
                PlanKey::Page => match root {
                    Some(root) => (root, clicks.pointer_kinds(root), 0, 0),
                    None => continue,
                },
                PlanKey::Node(dom) => (
                    dom,
                    if Some(dom) == root {
                        0
                    } else {
                        clicks.pointer_kinds(dom)
                    },
                    clicks.pointer_cursor(dom),
                    clicks.pointer_user_select(dom),
                ),
                _ => continue,
            };
            let Some(placed) = self.nodes.get_mut(&key) else {
                continue;
            };
            let sent = placed.pointer;
            let handler = match sent.and_then(|sent| sent.handler) {
                Some(existing) => Some(existing),
                None if kinds != 0 => {
                    let handler_id = self.next_handler_id;
                    self.next_handler_id += 1;
                    placed.handlers.push(handler_id);
                    self.handlers.insert(
                        handler_id,
                        BridgeHandler {
                            node_id: placed.id,
                            node: dom,
                            event: BridgeEvent::Pointer,
                        },
                    );
                    batch.write(Mutation::SetProp {
                        node_id: placed.id,
                        property: PropertyKind::OnPointer,
                        value: PropertyValue::Integer(handler_id as i64),
                    });
                    Some((handler_id, dom))
                }
                None => None,
            };
            let now = PointerSent {
                handler,
                kinds,
                cursor,
                user_select,
            };
            let before = sent.unwrap_or(PointerSent {
                handler: None,
                kinds: 0,
                cursor: 0,
                user_select: 0,
            });
            if now.kinds != before.kinds && (handler.is_some() || before.kinds != 0) {
                batch.write(Mutation::SetProp {
                    node_id: placed.id,
                    property: PropertyKind::PointerKinds,
                    value: if kinds == 0 {
                        PropertyValue::None
                    } else {
                        PropertyValue::Integer(i64::from(kinds))
                    },
                });
            }
            for (property, new, old) in [
                (PropertyKind::Cursor, cursor, before.cursor),
                (PropertyKind::UserSelect, user_select, before.user_select),
            ] {
                if new != old {
                    batch.write(Mutation::SetProp {
                        node_id: placed.id,
                        property,
                        value: if new == 0 {
                            PropertyValue::None
                        } else {
                            PropertyValue::Integer(i64::from(new))
                        },
                    });
                }
            }
            placed.pointer = Some(now);
        }
    }

    /// Sets a property, unless the renderer already has that value.
    fn set_prop(&mut self, batch: &mut Batch, key: PlanKey, property: PropertyKind, value: Prop) {
        let Some(placed) = self.nodes.get_mut(&key) else {
            return;
        };
        match placed.props.iter().position(|(kind, _)| *kind == property) {
            Some(at) if placed.props[at].1 == value => return,
            Some(at) => placed.props[at].1 = value.clone(),
            // A property never set reads as unset on the other side already.
            None if value == Prop::None => return,
            None => placed.props.push((property, value.clone())),
        }
        batch.write(Mutation::SetProp {
            node_id: placed.id,
            property,
            value: value.wire(),
        });
    }

    fn add_handler(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        property: PropertyKind,
        event: BridgeEvent,
    ) {
        let Some(node) = key.node() else {
            return;
        };
        let Some(placed) = self.nodes.get_mut(&key) else {
            return;
        };
        let handler_id = self.next_handler_id;
        self.next_handler_id += 1;
        placed.handlers.push(handler_id);
        self.handlers.insert(
            handler_id,
            BridgeHandler {
                node_id: placed.id,
                node,
                event,
            },
        );
        batch.write(Mutation::SetProp {
            node_id: placed.id,
            property,
            value: PropertyValue::Integer(handler_id as i64),
        });
    }

    /// Sends what a node's kind carries: a run's text and style, a field's value, whether
    /// a box is ticked, the options of a dropdown, the picture of an image.
    fn set_kind(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        kind: &PlanKind,
        created: bool,
        inherited_color: Option<Rgba>,
        clicks: &dyn ClickTargets,
    ) {
        let Some(placed) = self.nodes.get(&key) else {
            return;
        };
        let previous = placed.kind.clone();
        match kind {
            PlanKind::AbsoluteBox | PlanKind::Box => {}
            // Every scroll container reports where it is, so the page can read its offset
            // whether or not it listens for `scroll`. The renderer reports at most once a
            // frame, and only when something moved.
            PlanKind::ScrollColumn | PlanKind::ScrollRow => {
                if created {
                    let event = if matches!(kind, PlanKind::ScrollRow) {
                        BridgeEvent::HorizontalScroll
                    } else {
                        BridgeEvent::VerticalScroll
                    };
                    self.add_handler(batch, key, PropertyKind::OnScrollChanged, event);
                }
            }
            PlanKind::LazyColumn { count } => {
                self.set_prop(
                    batch,
                    key,
                    PropertyKind::ItemCount,
                    Prop::Int(*count as i64),
                );
                if created {
                    for (property, event) in [
                        (PropertyKind::OnScrollChanged, BridgeEvent::VerticalScroll),
                        (PropertyKind::OnRangeRequested, BridgeEvent::RangeRequested),
                    ] {
                        self.add_handler(batch, key, property, event);
                    }
                }
            }
            PlanKind::LazyItem { index, key: item } => {
                self.set_prop(
                    batch,
                    key,
                    PropertyKind::ItemIndex,
                    Prop::Int(*index as i64),
                );
                self.set_prop(batch, key, PropertyKind::ItemKey, Prop::Str(item.clone()));
            }
            PlanKind::Text(text) => {
                self.set_prop(batch, key, PropertyKind::Text, Prop::Str(text.text.clone()));
                let color = (inherited_color != Some(text.color)).then_some(text.color);
                self.set_text_style(batch, key, &text.style, color);
                self.set_prop(
                    batch,
                    key,
                    PropertyKind::Font,
                    font_prop(&text.style, &self.fonts),
                );
                self.sync_text_spans(batch, key, text, clicks);
                self.set_prop(
                    batch,
                    key,
                    PropertyKind::TextAlign,
                    Prop::Int(wire_align(text.align) as i64),
                );
                self.set_prop(
                    batch,
                    key,
                    PropertyKind::SoftWrap,
                    Prop::Bool(text.soft_wrap),
                );
                // A run laid out as unconstrained lines is drawn without wrapping: as many
                // lines as it has forced breaks, overflowing its width rather than wrapping
                // where the renderer's own measurement comes out a little wider.
                let max_lines = if text.soft_wrap {
                    Prop::None
                } else {
                    Prop::Int(text.text.matches('\n').count() as i64 + 1)
                };
                self.set_prop(batch, key, PropertyKind::MaxLines, max_lines);
                // Where a line may break inside a word, sent on every run, `normal` included:
                // a word too long for its line stays whole and overflows only when the
                // renderer is told `overflow-wrap: normal`, and a property never sent reads
                // as unset rather than as `normal`.
                self.set_prop(
                    batch,
                    key,
                    PropertyKind::WordBreak,
                    Prop::Int(wire_word_break(text.style.word_break) as i64),
                );
                self.set_prop(
                    batch,
                    key,
                    PropertyKind::OverflowWrap,
                    Prop::Int(wire_overflow_wrap(text.style.overflow_wrap) as i64),
                );
                // `text-overflow: ellipsis` ends a line cut at the node's width in an
                // ellipsis. Every other run is drawn whole and its box clips it, if the
                // box clips at all.
                let overflow = if text.ellipsis.is_some() {
                    TextOverflow::Ellipsis
                } else {
                    TextOverflow::Visible
                };
                self.set_prop(
                    batch,
                    key,
                    PropertyKind::Overflow,
                    Prop::Int(overflow as i64),
                );
            }
            PlanKind::TextField(field) => self.set_field(batch, key, field, &previous, created),
            PlanKind::Checkbox { checked } | PlanKind::RadioButton { selected: checked } => {
                self.set_prop(batch, key, PropertyKind::Checked, Prop::Bool(*checked));
                if created {
                    self.add_handler(batch, key, PropertyKind::OnValueChange, BridgeEvent::Toggle);
                }
            }
            PlanKind::Dropdown(dropdown) => {
                self.set_dropdown(batch, key, dropdown, &previous, created)
            }
            PlanKind::Image(image) => self.set_image(batch, key, image, &previous, created),
            PlanKind::BrokenImageIcon => self.set_prop(
                batch,
                key,
                PropertyKind::Commands,
                Prop::Drawing(broken_image_icon()),
            ),
        }
        if let Some(placed) = self.nodes.get_mut(&key) {
            placed.kind = kind.clone();
        }
    }

    fn set_text_style(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        style: &TextStyle,
        color: Option<Rgba>,
    ) {
        for (property, value) in text_style(style, color) {
            self.set_prop(batch, key, property, value);
        }
    }

    fn set_field(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        field: &PlanTextField,
        previous: &PlanKind,
        created: bool,
    ) {
        if created {
            self.set_prop(
                batch,
                key,
                PropertyKind::Text,
                Prop::Str(field.value.clone()),
            );
            if let Some(placed) = self.nodes.get_mut(&key) {
                placed.shown = field.value.clone();
            }
            self.add_handler(
                batch,
                key,
                PropertyKind::OnValueChange,
                BridgeEvent::TextChange,
            );
            self.add_handler(
                batch,
                key,
                PropertyKind::OnFocusLost,
                BridgeEvent::FocusLost,
            );
            self.add_handler(
                batch,
                key,
                PropertyKind::OnFocusGained,
                BridgeEvent::FocusGained,
            );
            if !field.multiline {
                self.add_handler(batch, key, PropertyKind::OnSubmit, BridgeEvent::TextSubmit);
            }
            // Keys pressed or released in a field go to the page whether or not anything
            // listens yet: the renderer asks before Enter submits or starts a line, and the
            // answer depends on handlers that may be added later.
            self.add_handler(
                batch,
                key,
                PropertyKind::OnCompositionChange,
                BridgeEvent::CompositionChange,
            );
            self.add_handler(
                batch,
                key,
                PropertyKind::OnKeyDown,
                BridgeEvent::FieldKeyDown,
            );
            self.add_handler(batch, key, PropertyKind::OnKeyUp, BridgeEvent::FieldKeyUp);
        } else if let Some(placed) = self.nodes.get_mut(&key) {
            // The renderer owns the text while the user edits it. The Host's value goes out
            // only when the app set a new one, and not when it is what the field already
            // shows, which is what an app that mirrors its field into its state sends back.
            let host_changed =
                !matches!(previous, PlanKind::TextField(before) if before.value == field.value);
            if host_changed && placed.shown != field.value {
                placed.shown = field.value.clone();
                batch.write(Mutation::SetText {
                    node_id: placed.id,
                    text: &field.value,
                    selection: None,
                });
            }
        }
        let placeholder = field
            .placeholder
            .as_ref()
            .map_or(Prop::None, |text| Prop::Str(text.clone()));
        // The CSS border and background of an `<input>` or `<textarea>` are the Host's own
        // boxes, so the renderer's `TextField` draws without the design system's frame.
        self.set_prop(batch, key, PropertyKind::Bare, Prop::Bool(true));
        self.set_prop(batch, key, PropertyKind::Placeholder, placeholder);
        self.set_prop(
            batch,
            key,
            PropertyKind::Multiline,
            Prop::Bool(field.multiline),
        );
        self.set_text_style(batch, key, &field.style, Some(field.color));
        self.set_prop(
            batch,
            key,
            PropertyKind::Font,
            font_prop(&field.style, &self.fonts),
        );
    }

    fn set_dropdown(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        dropdown: &PlanDropdown,
        previous: &PlanKind,
        created: bool,
    ) {
        if created {
            self.add_handler(batch, key, PropertyKind::OnValueChange, BridgeEvent::Choose);
        }
        let selected = dropdown
            .selected
            .map_or(Prop::None, |index| Prop::Int(index as i64));
        self.set_prop(batch, key, PropertyKind::SelectedIndex, selected);
        // A `<select>` rests as a closed field on every design system, as a browser draws
        // it, and never as a wheel that shows every option at once. The CSS border and
        // background are the Host's own boxes, so the field itself is bare.
        self.set_prop(batch, key, PropertyKind::Bare, Prop::Bool(true));
        self.set_prop(batch, key, PropertyKind::Collapsible, Prop::Bool(true));

        let same_options = matches!(previous, PlanKind::Dropdown(before)
            if before.options == dropdown.options
                && before.style == dropdown.style
                && before.color == dropdown.color);
        if same_options && !created {
            return;
        }
        let Some(placed) = self.nodes.get_mut(&key) else {
            return;
        };
        let parent_id = placed.id;
        let base = placed.layers.len();
        let old = std::mem::take(&mut placed.extras);
        for option in old {
            batch.write(Mutation::Remove { node_id: option });
        }
        let mut extras = Vec::with_capacity(dropdown.options.len());
        for (index, label) in dropdown.options.iter().enumerate() {
            let option = self.create(batch, WidgetKind::Text);
            batch.write(Mutation::SetProp {
                node_id: option,
                property: PropertyKind::Text,
                value: PropertyValue::String(label),
            });
            for (property, value) in text_style(&dropdown.style, Some(dropdown.color)) {
                batch.write(Mutation::SetProp {
                    node_id: option,
                    property,
                    value: value.wire(),
                });
            }
            let font = font_prop(&dropdown.style, &self.fonts);
            if font != Prop::None {
                batch.write(Mutation::SetProp {
                    node_id: option,
                    property: PropertyKind::Font,
                    value: font.wire(),
                });
            }
            batch.write(Mutation::Insert {
                parent_id,
                node_id: option,
                index: (base + index) as u32,
            });
            extras.push(option);
        }
        if let Some(placed) = self.nodes.get_mut(&key) {
            placed.extras = extras;
        }
    }

    fn set_image(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        image: &PlanImage,
        previous: &PlanKind,
        created: bool,
    ) {
        let Some(placed) = self.nodes.get(&key) else {
            return;
        };
        let parent_id = placed.id;
        let base = placed.layers.len();
        let existing = placed.extras.first().copied();
        let picture = match existing {
            Some(picture) if !created => picture,
            _ => {
                let picture = self.create(batch, WidgetKind::Image);
                batch.write(Mutation::Insert {
                    parent_id,
                    node_id: picture,
                    index: base as u32,
                });
                if let Some(placed) = self.nodes.get_mut(&key) {
                    placed.extras = vec![picture];
                }
                picture
            }
        };
        let before = match previous {
            PlanKind::Image(before) if !created => Some(before),
            _ => None,
        };
        if before.is_none_or(|before| before.asset != image.asset) {
            batch.write(Mutation::SetProp {
                node_id: picture,
                property: PropertyKind::Asset,
                value: PropertyValue::Integer(i64::from(image.asset.0)),
            });
        }
        // The renderer draws a picture whole and centred in its node, so the node is the
        // rectangle `object-fit` gave the picture, and the box around it clips.
        if before.is_none_or(|before| before.draw != image.draw) {
            batch.write(Mutation::SetModifier {
                node_id: picture,
                index: 0,
                modifier: Modifier::Offset {
                    x: image.draw.x,
                    y: image.draw.y,
                },
            });
            batch.write(Mutation::SetModifier {
                node_id: picture,
                index: 1,
                modifier: Modifier::RequiredSize {
                    width: image.draw.width,
                    height: image.draw.height,
                },
            });
        }
    }

    /// Sends every text's font list again, built against faces the document declared
    /// since: a text already drawn in a family that has just loaded switches to its face.
    /// Only lists that changed go out. `old` is what the lists were built against before.
    fn refresh_fonts(&mut self, batch: &mut Batch, old: &DeclaredFonts, clicks: &dyn ClickTargets) {
        let texts: Vec<(PlanKey, PlanKind, Vec<u32>)> = self
            .nodes
            .iter()
            .filter(|(_, placed)| {
                matches!(
                    placed.kind,
                    PlanKind::Text(_) | PlanKind::TextField(_) | PlanKind::Dropdown(_)
                )
            })
            .map(|(key, placed)| (*key, placed.kind.clone(), placed.extras.clone()))
            .collect();
        for (key, kind, extras) in texts {
            match kind {
                PlanKind::Text(text) => {
                    let font = font_prop(&text.style, &self.fonts);
                    self.set_prop(batch, key, PropertyKind::Font, font);
                    self.sync_text_spans(batch, key, &text, clicks);
                }
                PlanKind::TextField(field) => {
                    let font = font_prop(&field.style, &self.fonts);
                    self.set_prop(batch, key, PropertyKind::Font, font);
                }
                // A dropdown's options are Text nodes of its own, each sent the dropdown's
                // font list when it was made; they are sent the new one.
                PlanKind::Dropdown(dropdown) => {
                    let font = font_prop(&dropdown.style, &self.fonts);
                    if font == font_prop(&dropdown.style, old) {
                        continue;
                    }
                    for option in extras {
                        batch.write(Mutation::SetProp {
                            node_id: option,
                            property: PropertyKind::Font,
                            value: font.wire(),
                        });
                    }
                }
                _ => {}
            }
        }
    }

    /// Brings a text node's spans, span fonts, and per-span click handlers up to date.
    fn sync_text_spans(
        &mut self,
        batch: &mut Batch,
        key: PlanKey,
        text: &PlanText,
        clicks: &dyn ClickTargets,
    ) {
        let container = key.node();
        let mut wanted: Vec<NodeId> = Vec::new();
        for run in &text.spans {
            if let Some(owner) = run.owner
                && let Some(container) = container
                && let Some(target) = clicks.run_target(owner, container)
                && !wanted.contains(&target)
            {
                wanted.push(target);
            }
        }
        let span_handlers: Vec<(NodeId, u64)> = {
            let Some(placed) = self.nodes.get_mut(&key) else {
                return;
            };
            let mut kept = Vec::with_capacity(wanted.len());
            for &(handler_id, target) in &placed.span_clicks {
                if wanted.contains(&target) {
                    kept.push((handler_id, target));
                } else {
                    placed.handlers.retain(|handler| *handler != handler_id);
                    self.handlers.remove(&handler_id);
                }
            }
            for target in &wanted {
                if !kept.iter().any(|&(_, existing)| existing == *target) {
                    let handler_id = self.next_handler_id;
                    self.next_handler_id += 1;
                    placed.handlers.push(handler_id);
                    kept.push((handler_id, *target));
                    self.handlers.insert(
                        handler_id,
                        BridgeHandler {
                            node_id: placed.id,
                            node: *target,
                            event: BridgeEvent::Click,
                        },
                    );
                }
            }
            placed.span_clicks = kept;
            placed
                .span_clicks
                .iter()
                .map(|&(handler_id, target)| (target, handler_id))
                .collect()
        };
        let (spans, span_fonts) = text_spans(text, &self.fonts, &mut |run| {
            let owner = run.owner?;
            let container = container?;
            let target = clicks.run_target(owner, container)?;
            span_handlers
                .iter()
                .find(|&&(t, _)| t == target)
                .map(|&(_, handler_id)| handler_id)
        });
        self.set_prop(batch, key, PropertyKind::Spans, spans);
        self.set_prop(batch, key, PropertyKind::SpanFonts, span_fonts);
    }

    /// Brings a node's modifiers and background layers up to date with the plan.
    fn decorate(&mut self, batch: &mut Batch, node: &PlanNode, clicks: &dyn ClickTargets) {
        let key = node.key;
        let target = click_target(node, clicks);
        let pins = self.pins.get(&key).cloned().unwrap_or_default();
        let pin_origin = self.pin_origins.get(&key).copied();
        let Some(placed) = self.nodes.get_mut(&key) else {
            return;
        };
        let click = match (placed.click, target) {
            (Some((handler_id, current)), Some(target)) if current == target => Some(handler_id),
            (old, target) => {
                if let Some((handler_id, _)) = old {
                    placed.handlers.retain(|handler| *handler != handler_id);
                    self.handlers.remove(&handler_id);
                }
                placed.click = None;
                if let Some(target) = target {
                    let handler_id = self.next_handler_id;
                    self.next_handler_id += 1;
                    placed.handlers.push(handler_id);
                    placed.click = Some((handler_id, target));
                    self.handlers.insert(
                        handler_id,
                        BridgeHandler {
                            node_id: placed.id,
                            node: target,
                            event: BridgeEvent::Click,
                        },
                    );
                }
                placed.click.map(|(handler_id, _)| handler_id)
            }
        };

        let keys = key_target(node, clicks);
        if placed.keys.map(|(_, target)| target) != keys {
            if let Some((handler_id, _)) = placed.keys.take() {
                placed.handlers.retain(|handler| *handler != handler_id);
                self.handlers.remove(&handler_id);
            }
            if let Some((handler_id, _)) = placed.key_up.take() {
                placed.handlers.retain(|handler| *handler != handler_id);
                self.handlers.remove(&handler_id);
            }
            let (down_value, up_value) = match keys {
                Some(target) => {
                    let down_id = self.next_handler_id;
                    self.next_handler_id += 1;
                    placed.handlers.push(down_id);
                    placed.keys = Some((down_id, target));
                    self.handlers.insert(
                        down_id,
                        BridgeHandler {
                            node_id: placed.id,
                            node: target,
                            event: BridgeEvent::KeyDown,
                        },
                    );
                    let up_id = self.next_handler_id;
                    self.next_handler_id += 1;
                    placed.handlers.push(up_id);
                    placed.key_up = Some((up_id, target));
                    self.handlers.insert(
                        up_id,
                        BridgeHandler {
                            node_id: placed.id,
                            node: target,
                            event: BridgeEvent::KeyUp,
                        },
                    );
                    (
                        PropertyValue::Integer(down_id as i64),
                        PropertyValue::Integer(up_id as i64),
                    )
                }
                None => (PropertyValue::None, PropertyValue::None),
            };
            batch.write(Mutation::SetProp {
                node_id: placed.id,
                property: PropertyKind::OnKeyDown,
                value: down_value,
            });
            batch.write(Mutation::SetProp {
                node_id: placed.id,
                property: PropertyKind::OnKeyUp,
                value: up_value,
            });
        }

        let text_input = text_input_target(node, clicks);
        if placed.text_input.map(|(_, target)| target) != text_input {
            if let Some((handler_id, _)) = placed.text_input.take() {
                placed.handlers.retain(|handler| *handler != handler_id);
                self.handlers.remove(&handler_id);
            }
            let mut handler = None;
            if let Some(target) = text_input {
                let handler_id = self.next_handler_id;
                self.next_handler_id += 1;
                placed.handlers.push(handler_id);
                placed.text_input = Some((handler_id, target));
                self.handlers.insert(
                    handler_id,
                    BridgeHandler {
                        node_id: placed.id,
                        node: target,
                        event: BridgeEvent::TextInput,
                    },
                );
                handler = Some(handler_id);
            }
            write_text_input_mark(batch, placed.id, handler);
        }

        let mut modifiers = wire_modifiers(node, &pins, pin_origin);
        if key == PlanKey::Page {
            modifiers.insert(
                0,
                Modifier::RequiredSize {
                    width: self.page_size.0,
                    height: self.page_size.1,
                },
            );
        }
        if let Some(handler_id) = click {
            modifiers.push(Modifier::Clickable { handler_id });
            modifiers.extend(CSS_ONLY_LOOK);
        }
        let semantics = semantics_of(node, clicks);
        if let Some(semantics) = &semantics {
            modifiers.push(semantics.semantics.to_modifier());
        }
        if let PlanKey::Node(dom) = key {
            match clicks.pointer_app_region(dom) {
                1 => modifiers.push(Modifier::WindowDrag(true)),
                2 => modifiers.push(Modifier::WindowDrag(false)),
                _ => {}
            }
        }
        let node_id = placed.id;
        for (index, modifier) in modifiers.iter().enumerate() {
            if placed.modifiers.get(index) != Some(modifier) {
                batch.write(Mutation::SetModifier {
                    node_id,
                    index: index as u16,
                    modifier: modifier.clone(),
                });
            }
        }
        for (index, old) in placed.modifiers.iter().enumerate().skip(modifiers.len()) {
            if *old != Modifier::Empty {
                batch.write(Mutation::SetModifier {
                    node_id,
                    index: index as u16,
                    modifier: Modifier::Empty,
                });
            }
        }
        placed.modifiers = modifiers;

        // The accessible name travels as a property of its own: a string does not fit in a
        // modifier's words. An element that lost its name sends none.
        let (label, active_descendant) = semantics.map_or((None, None), |semantics| {
            (semantics.label, semantics.active_descendant)
        });
        self.set_prop(
            batch,
            key,
            PropertyKind::AccessibleName,
            label.map_or(Prop::None, Prop::Str),
        );
        // Which renderer node the element names is sent by `sync_active_descendants`, once
        // every node of the plan is placed. One that no longer names any is cleared here.
        if let Some(placed) = self.nodes.get_mut(&key) {
            placed.active_descendant = active_descendant;
        }
        if active_descendant.is_some() {
            self.descendant_owners.insert(key);
        } else if self.descendant_owners.remove(&key) {
            self.set_prop(batch, key, PropertyKind::ActiveDescendant, Prop::None);
        }

        let specs = self.layer_specs(node);
        let Some(placed) = self.nodes.get_mut(&key) else {
            return;
        };
        if placed.layer_specs == specs {
            return;
        }
        for layer in std::mem::take(&mut placed.layers) {
            batch.write(Mutation::Remove { node_id: layer });
        }
        let mut layers = Vec::with_capacity(specs.len());
        for (index, spec) in specs.iter().enumerate() {
            let layer = self.build_layer(batch, spec);
            batch.write(Mutation::Insert {
                parent_id: node_id,
                node_id: layer,
                index: index as u32,
            });
            layers.push(layer);
        }
        if let Some(placed) = self.nodes.get_mut(&key) {
            placed.layers = layers;
            placed.layer_specs = specs;
        }
    }

    /// The background layers of a node, back to front, with each brush registered.
    fn layer_specs(&mut self, node: &PlanNode) -> Vec<LayerSpec> {
        let mut specs = Vec::new();
        // The page draws the canvas background, which covers all of the page however far
        // the plan thought the canvas reached.
        let page = node.key == PlanKey::Page;
        let size = if page {
            Some(self.page_size)
        } else {
            node_size(node)
        };
        let corners = node_corners(node);
        let curve = node_corner_curve(node);
        for modifier in &node.modifiers {
            let PlanModifier::BackgroundBrush {
                brush,
                area,
                tile,
                repeat_x,
                repeat_y,
            } = modifier
            else {
                continue;
            };
            let area = &if page {
                Rect::new(0.0, 0.0, self.page_size.0, self.page_size.1)
            } else {
                *area
            };
            let Some(source) = self.brushes.get(brush) else {
                continue;
            };
            if tile.width <= 0.0 || tile.height <= 0.0 || area.width <= 0.0 || area.height <= 0.0 {
                continue;
            }
            let paint = *self
                .paints
                .entry((*brush, tile.width.to_bits(), tile.height.to_bits()))
                .or_insert_with(|| register_brush(wire_brush(source, tile.width, tile.height)));
            let covers_node = size.is_some_and(|(width, height)| {
                close(area.x, 0.0)
                    && close(area.y, 0.0)
                    && close(area.width, width)
                    && close(area.height, height)
            });
            specs.push(LayerSpec {
                area: *area,
                corners: corners.filter(|_| covers_node),
                curve: curve.filter(|_| covers_node),
                tiles: tiles(area, tile, *repeat_x, *repeat_y),
                paint,
            });
        }
        specs
    }

    fn build_layer(&mut self, batch: &mut Batch, spec: &LayerSpec) -> u32 {
        let layer = self.create(batch, WidgetKind::AbsoluteBox);
        let mut modifiers = vec![
            Modifier::Offset {
                x: spec.area.x,
                y: spec.area.y,
            },
            Modifier::RequiredSize {
                width: spec.area.width,
                height: spec.area.height,
            },
        ];
        if let Some([top_left, top_right, bottom_right, bottom_left]) = spec.corners {
            modifiers.push(Modifier::CornerEach {
                top_left,
                top_right,
                bottom_right,
                bottom_left,
            });
        }
        if let Some(smoothing) = spec.curve {
            modifiers.push(Modifier::CornerCurve { smoothing });
        }
        modifiers.push(Modifier::Clip(true));
        for (index, modifier) in modifiers.into_iter().enumerate() {
            batch.write(Mutation::SetModifier {
                node_id: layer,
                index: index as u16,
                modifier,
            });
        }
        for (index, tile) in spec.tiles.iter().enumerate() {
            let tile_node = self.create(batch, WidgetKind::Box);
            let modifiers = [
                Modifier::Offset {
                    x: tile.x,
                    y: tile.y,
                },
                Modifier::RequiredSize {
                    width: tile.width,
                    height: tile.height,
                },
                Modifier::Background(spec.paint),
            ];
            for (slot, modifier) in modifiers.into_iter().enumerate() {
                batch.write(Mutation::SetModifier {
                    node_id: tile_node,
                    index: slot as u16,
                    modifier,
                });
            }
            batch.write(Mutation::Insert {
                parent_id: layer,
                node_id: tile_node,
                index: index as u32,
            });
        }
        layer
    }
}

/// How close two lengths must be to count as equal, in CSS pixels.
const EPSILON: f32 = 0.01;

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < EPSILON
}

/// Whether the per-span click targets of a text node changed since it was last synced.
fn span_clicks_changed(placed: &Placed, node: &PlanNode, clicks: &dyn ClickTargets) -> bool {
    let PlanKind::Text(text) = &node.kind else {
        return false;
    };
    let Some(container) = node.key.node() else {
        return false;
    };
    let mut wanted: Vec<NodeId> = Vec::new();
    for run in &text.spans {
        if let Some(owner) = run.owner
            && let Some(target) = clicks.run_target(owner, container)
            && !wanted.contains(&target)
        {
            wanted.push(target);
        }
    }
    let current: Vec<NodeId> = placed
        .span_clicks
        .iter()
        .map(|&(_, target)| target)
        .collect();
    wanted != current
}

/// The DOM node a click on a plan node is for, if a click there does anything.
fn click_target(node: &PlanNode, clicks: &dyn ClickTargets) -> Option<NodeId> {
    match (node.key, &node.kind) {
        (PlanKey::Node(dom), _) => clicks.takes_clicks(dom).then_some(dom),
        (
            PlanKey::Text {
                node: container, ..
            },
            PlanKind::Text(text),
        ) => clicks.run_target(text.owner, container),
        _ => None,
    }
}

/// What the element a plan node draws is to assistive technology. Only an element's own
/// box carries it: a run of text, a field or a layer is part of the element's box.
fn semantics_of(node: &PlanNode, clicks: &dyn ClickTargets) -> Option<crate::dom::NodeSemantics> {
    match node.key {
        PlanKey::Node(dom) => clicks.node_semantics(dom, clicks.takes_clicks(dom)),
        _ => None,
    }
}

/// Whether the role, state or name of the element `node` draws differs from what the
/// renderer was sent. An attribute such as `aria-selected` changes nothing in the plan, so
/// the plan's own diff does not see it.
fn semantics_changed(placed: &Placed, node: &PlanNode, clicks: &dyn ClickTargets) -> bool {
    let now = semantics_of(node, clicks);
    let sent_modifier = placed
        .modifiers
        .iter()
        .find(|modifier| matches!(modifier, Modifier::Semantics { .. }));
    let sent_name = placed
        .props
        .iter()
        .find_map(|(kind, value)| match (kind, value) {
            (PropertyKind::AccessibleName, Prop::Str(name)) => Some(name.as_str()),
            _ => None,
        });
    match now {
        None => {
            sent_modifier.is_some() || sent_name.is_some() || placed.active_descendant.is_some()
        }
        Some(now) => {
            sent_modifier != Some(&now.semantics.to_modifier())
                || sent_name != now.label.as_deref()
                || placed.active_descendant != now.active_descendant
        }
    }
}

/// The DOM node a key pressed in the box of a plan node is for, if the page takes keys
/// there. Only an element's own box, and not the box of an `<input>` or `<textarea>`
/// drawn as a text field: the field routes its keys itself, and a second handler around
/// it would offer the page the same key twice. A run of text cannot hold the focus.
fn key_target(node: &PlanNode, clicks: &dyn ClickTargets) -> Option<NodeId> {
    match node.key {
        PlanKey::Node(dom) if !draws_text_field(node, dom) => clicks.takes_keys(dom).then_some(dom),
        _ => None,
    }
}

/// The DOM node the input method running on the box of a plan node reports to, if the
/// page takes text input there. As with keys, only an element's own box, never the box
/// around a text field, which runs an input method of its own.
fn text_input_target(node: &PlanNode, clicks: &dyn ClickTargets) -> Option<NodeId> {
    match node.key {
        PlanKey::Node(dom) if !draws_text_field(node, dom) => {
            clicks.takes_text_input(dom).then_some(dom)
        }
        _ => None,
    }
}

/// Tells the renderer that the box `node_id` takes text input, reported to `handler`, or,
/// with `None`, that it no longer does. Called only when that changes, so an unchanged
/// frame writes nothing.
fn write_text_input_mark(batch: &mut Batch, node_id: u32, handler: Option<u64>) {
    batch.write(Mutation::SetProp {
        node_id,
        property: PropertyKind::OnTextInput,
        value: handler.map_or(PropertyValue::None, |id| PropertyValue::Integer(id as i64)),
    });
}

/// Whether the text field of the element `dom` is inside `node`.
fn draws_text_field(node: &PlanNode, dom: NodeId) -> bool {
    node.children.iter().any(|child| {
        (child.key == PlanKey::Field(dom) && matches!(child.kind, PlanKind::TextField(_)))
            || draws_text_field(child, dom)
    })
}

/// The widget a plan node is drawn with.
pub fn widget_for(kind: &PlanKind) -> WidgetKind {
    match kind {
        PlanKind::AbsoluteBox => WidgetKind::AbsoluteBox,
        PlanKind::Box => WidgetKind::Box,
        PlanKind::Text(_) => WidgetKind::Text,
        // The box the picture is clipped to. The picture is an `Image` inside it.
        PlanKind::Image(_) => WidgetKind::AbsoluteBox,
        PlanKind::BrokenImageIcon => WidgetKind::Canvas,
        PlanKind::ScrollColumn => WidgetKind::ScrollColumn,
        PlanKind::ScrollRow => WidgetKind::ScrollRow,
        PlanKind::LazyColumn { .. } => WidgetKind::LazyColumn,
        PlanKind::LazyItem { .. } => WidgetKind::AbsoluteBox,
        PlanKind::TextField(_) => WidgetKind::TextField,
        PlanKind::Checkbox { .. } => WidgetKind::Checkbox,
        PlanKind::RadioButton { .. } => WidgetKind::RadioButton,
        PlanKind::Dropdown(_) => WidgetKind::Dropdown,
    }
}

/// The broken-image icon, 16 by 16 dp: a picture of sky over a green hill in a grey frame,
/// torn across, after the icon Chromium draws for an image it could not load. The same
/// list every time, so an icon already sent compares equal and costs no record.
fn broken_image_icon() -> DrawList {
    let paint = |argb: u32| Paint::Literal(Color::argb(argb));
    DrawList::builder()
        .rect(paint(0xfff4_f7fb), 1.0, 1.0, 14.0, 14.0, 0.0)
        .rect(paint(0xffb9_d4f2), 2.0, 2.0, 12.0, 8.0, 0.0)
        .circle(paint(0xff5f_a84f), 6.0, 11.0, 3.0, 0.0)
        .rect(paint(0xff5f_a84f), 2.0, 10.0, 12.0, 4.0, 0.0)
        .rect(paint(0xff8c_8c8c), 1.5, 1.5, 13.0, 13.0, 1.0)
        .line(paint(0xffff_ffff), 11.0, 1.0, 5.0, 15.0, 2.0)
        .build()
}

/// A colour as compose-rust's `0xAARRGGBB`.
fn argb(color: Rgba) -> Color {
    Color::argb(
        (u32::from(color.a) << 24)
            | (u32::from(color.r) << 16)
            | (u32::from(color.g) << 8)
            | u32::from(color.b),
    )
}

/// A colour as compose-rust paints it.
fn literal(color: Rgba) -> Paint {
    Paint::Literal(argb(color))
}

/// A node's modifiers as compose-rust takes them, in the plan's order, which is the order
/// they apply in: where the node goes and how big it is, its opacity, its corners, its
/// shadows, its background, its border, and its clip.
///
/// Background images and gradients are not here: they are boxes inside the node.
///
/// `pin_origin` is the `transform-origin` in pixels of the transform the node animates,
/// for the identity modifier a pinned transform gets.
fn wire_modifiers(
    node: &PlanNode,
    pins: &[AnimatedProperty],
    pin_origin: Option<(f32, f32)>,
) -> Vec<Modifier> {
    let mut out = Vec::with_capacity(node.modifiers.len() + 1);
    let size = node_size(node);
    for modifier in &node.modifiers {
        let wire = match modifier {
            PlanModifier::Offset { x, y } => Modifier::Offset { x: *x, y: *y },
            PlanModifier::RequiredSize { width, height } => Modifier::RequiredSize {
                width: *width,
                height: *height,
            },
            // compose-rust takes the origin as a fraction of the node's size and turns the
            // matrix about it. It also turns an animation of the transform about that same
            // origin, so the origin goes as itself rather than folded into the matrix: a
            // keyframe rotation then turns about `transform-origin` as the static one does.
            // A box with no area has no fraction for a pixel origin, so its origin is
            // folded in and the origin sent is (0, 0).
            // A value that is not finite is a protocol error on the wire, so it is left out.
            PlanModifier::Transform(transform) => {
                let (m, (origin_x, origin_y)) = match origin_fraction(transform.origin, size) {
                    Some(fraction) => (transform.matrix, fraction),
                    None => (transform.about_origin(), (0.0, 0.0)),
                };
                if ![m.a, m.b, m.c, m.d, m.e, m.f].iter().all(|v| v.is_finite()) {
                    continue;
                }
                Modifier::Transform {
                    a: m.a,
                    b: m.b,
                    c: m.c,
                    d: m.d,
                    e: m.e,
                    f: m.f,
                    origin_x,
                    origin_y,
                }
            }
            // A 3D transform goes the same way: the whole matrix, perspective included, and
            // the origin as a fraction of the box. The matrix is sent as CSS computed it,
            // whether or not it comes apart into rotations and scales; drawing it is the
            // renderer's.
            PlanModifier::Transform3D(transform) => {
                let (m, (origin_x, origin_y)) = match origin_fraction(transform.origin, size) {
                    Some(fraction) => (transform.matrix, fraction),
                    None => (transform.about_origin(), (0.0, 0.0)),
                };
                if !m.0.iter().all(|v| v.is_finite()) {
                    continue;
                }
                Modifier::Transform3D {
                    m: m.0,
                    origin_x,
                    origin_y,
                    backface_hidden: transform.backface_hidden,
                }
            }
            PlanModifier::Width(width) => Modifier::Width(*width),
            PlanModifier::Alpha(alpha) => Modifier::Alpha(*alpha),
            // Corners always go per corner, even when all four are the same. compose-rust's
            // `Shape` is cut the way the design system cuts corners and clips the content
            // to it; CSS `border-radius` is a plain arc and clips nothing unless `overflow`
            // says so, which is what `CornerEach` and a separate `Clip` are.
            PlanModifier::Shape { radius } => Modifier::CornerEach {
                top_left: *radius,
                top_right: *radius,
                bottom_right: *radius,
                bottom_left: *radius,
            },
            PlanModifier::CornerEach(corners) => Modifier::CornerEach {
                top_left: corners.top_left,
                top_right: corners.top_right,
                bottom_right: corners.bottom_right,
                bottom_left: corners.bottom_left,
            },
            PlanModifier::CornerCurve(smoothing) => Modifier::CornerCurve {
                smoothing: *smoothing,
            },
            PlanModifier::Shadow {
                x,
                y,
                blur,
                spread,
                color,
            } => Modifier::Shadow {
                x: *x,
                y: *y,
                blur: *blur,
                spread: *spread,
                paint: literal(*color),
            },
            PlanModifier::Background(color) => Modifier::Background(literal(*color)),
            PlanModifier::BackgroundBrush { .. } => continue,
            PlanModifier::Border { width, color } => Modifier::Border {
                width: *width,
                paint: literal(*color),
            },
            PlanModifier::BorderEach(sides) => Modifier::BorderEach {
                top: sides.top.width,
                right: sides.right.width,
                bottom: sides.bottom.width,
                left: sides.left.width,
                top_paint: literal(sides.top.color),
                right_paint: literal(sides.right.color),
                bottom_paint: literal(sides.bottom.color),
                left_paint: literal(sides.left.color),
            },
            PlanModifier::Clip => Modifier::Clip(true),
        };
        out.push(wire);
    }
    // An identity changes nothing about any origin, so one the node cannot place goes
    // about the centre, the initial `transform-origin`.
    let pin_origin = pin_origin
        .and_then(|origin| origin_fraction(origin, size))
        .unwrap_or((0.5, 0.5));
    pin_modifiers(&mut out, pins, pin_origin);
    // The plan lists a box's shadows in CSS order, where the first is drawn on top. A
    // modifier list draws in its own order, so they go last to first.
    let shadows: Vec<usize> = out
        .iter()
        .enumerate()
        .filter(|(_, modifier)| matches!(modifier, Modifier::Shadow { .. }))
        .map(|(index, _)| index)
        .collect();
    let reversed: Vec<Modifier> = shadows
        .iter()
        .rev()
        .map(|&index| out[index].clone())
        .collect();
    for (&index, modifier) in shadows.iter().zip(reversed) {
        out[index] = modifier;
    }
    out
}

/// Gives the node the modifier of each property in `pins` it lacks, with the value that
/// changes nothing, in the place the plan would have put it. A pinned transform turns about
/// `origin`, a fraction of the node's size, because an animation of it turns about that.
fn pin_modifiers(out: &mut Vec<Modifier>, pins: &[AnimatedProperty], origin: (f32, f32)) {
    let ends_placement = |modifier: &Modifier| {
        !matches!(
            modifier,
            Modifier::Offset { .. } | Modifier::RequiredSize { .. } | Modifier::Width(_)
        )
    };
    let paints = |modifier: &Modifier| {
        matches!(
            modifier,
            Modifier::CornerEach { .. }
                | Modifier::CornerCurve { .. }
                | Modifier::Shadow { .. }
                | Modifier::Background(_)
                | Modifier::Border { .. }
                | Modifier::BorderEach { .. }
                | Modifier::Clip(_)
        )
    };
    if pins.contains(&AnimatedProperty::Transform)
        && !out.iter().any(|modifier| {
            matches!(
                modifier,
                Modifier::Transform { .. } | Modifier::Transform3D { .. }
            )
        })
    {
        let at = out.iter().position(ends_placement).unwrap_or(out.len());
        out.insert(
            at,
            Modifier::Transform {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                e: 0.0,
                f: 0.0,
                origin_x: origin.0,
                origin_y: origin.1,
            },
        );
    }
    if pins.contains(&AnimatedProperty::Opacity)
        && !out
            .iter()
            .any(|modifier| matches!(modifier, Modifier::Alpha(_)))
    {
        let at = out.iter().position(paints).unwrap_or(out.len());
        out.insert(at, Modifier::Alpha(1.0));
    }
    if pins.contains(&AnimatedProperty::BackgroundColor)
        && !out
            .iter()
            .any(|modifier| matches!(modifier, Modifier::Background(_)))
    {
        let at = out
            .iter()
            .position(|modifier| {
                matches!(
                    modifier,
                    Modifier::Border { .. } | Modifier::BorderEach { .. } | Modifier::Clip(_)
                )
            })
            .unwrap_or(out.len());
        out.insert(
            at,
            Modifier::Background(literal(Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            })),
        );
    }
}

/// `origin`, in pixels from the top-left corner of a box of `size`, as the fraction of the
/// box compose-rust takes, or `None` when the box has no area to be a fraction of.
fn origin_fraction(origin: (f32, f32), size: Option<(f32, f32)>) -> Option<(f32, f32)> {
    let (width, height) = size?;
    if !(width > 0.0 && height > 0.0) {
        return None;
    }
    let fraction = (origin.0 / width, origin.1 / height);
    (fraction.0.is_finite() && fraction.1.is_finite()).then_some(fraction)
}

/// The `transform-origin` in pixels of a transform animation, from its first keyframe.
fn transform_origin(animation: &CssAnimation) -> Option<(f32, f32)> {
    if animation.property != AnimatedProperty::Transform {
        return None;
    }
    animation
        .keyframes
        .iter()
        .find_map(|keyframe| match &keyframe.value {
            AnimatedValue::Transform(transform) => Some(transform.origin),
            AnimatedValue::Transform3D(transform) => Some(transform.origin),
            _ => None,
        })
}

/// A node's `RequiredSize`, if it has one.
fn node_size(node: &PlanNode) -> Option<(f32, f32)> {
    node.modifiers.iter().find_map(|modifier| match modifier {
        PlanModifier::RequiredSize { width, height } => Some((*width, *height)),
        _ => None,
    })
}

/// A node's corner radii (top left, top right, bottom right, bottom left), if it has any.
fn node_corners(node: &PlanNode) -> Option<[f32; 4]> {
    node.modifiers.iter().find_map(|modifier| match modifier {
        PlanModifier::Shape { radius } => Some([*radius; 4]),
        PlanModifier::CornerEach(corners) => Some([
            corners.top_left,
            corners.top_right,
            corners.bottom_right,
            corners.bottom_left,
        ]),
        _ => None,
    })
}

/// The smoothing of a node's rounded corners, if they are not plain arcs.
fn node_corner_curve(node: &PlanNode) -> Option<f32> {
    node.modifiers.iter().find_map(|modifier| match modifier {
        PlanModifier::CornerCurve(smoothing) => Some(*smoothing),
        _ => None,
    })
}

/// How far down the page's boxes reach.
fn page_extent(page: &PlanNode) -> f32 {
    page.children
        .iter()
        .filter_map(|child| {
            let (_, y) = child.offset();
            node_size(child).map(|(_, height)| y + height)
        })
        .fold(0.0, f32::max)
}

/// The properties a run of text, a field or a dropdown option is styled with.
///
/// Every one is sent, because the renderer fills an unsent one from its design system,
/// and text drawn in the design system's size, height or spacing would not fit the box
/// the page laid out for it. The type role is `TypeRole::None`: text with any rung of the
/// type ladder, or with no role sent, is drawn in the theme's family and ignores the
/// `Font` list ([`font_prop`]) the page's `font-family` travels as. The slant is not among
/// them: a run of text sends it as a span instead ([`slant_and_lines`]).
fn text_style(style: &TextStyle, color: Option<Rgba>) -> [(PropertyKind, Prop); 6] {
    let line_height = match style.line_height {
        TextLineHeight::Px(px) => px,
        TextLineHeight::Normal => style.font_size * NORMAL_LINE_HEIGHT,
    };
    [
        (PropertyKind::TypeRole, Prop::Int(TypeRole::None as i64)),
        (PropertyKind::FontSize, Prop::Float(style.font_size)),
        (
            PropertyKind::FontWeight,
            Prop::Int(style.font_weight.round() as i64),
        ),
        (PropertyKind::LineHeight, Prop::Float(line_height)),
        // `letter-spacing: normal` computes to 0, which is what the page was measured
        // with, and a 0 on the wire is a 0: no extra space, not the type role's spacing.
        (
            PropertyKind::LetterSpacing,
            Prop::Float(style.letter_spacing),
        ),
        (
            PropertyKind::Color,
            match color {
                Some(color) => Prop::Int(literal(color).to_bits() as i64),
                None => Prop::None,
            },
        ),
    ]
}

/// The `PropertyKind::Font` property for a text style's `font-family` list.
fn font_prop(style: &TextStyle, declared: &DeclaredFonts) -> Prop {
    let fonts = font_refs(
        &style.font_family,
        style.font_weight,
        style.italic,
        declared,
    );
    if fonts.is_empty() {
        Prop::None
    } else {
        Prop::Fonts(fonts)
    }
}

/// The `Spans` and `SpanFonts` properties of a run of text.
///
/// A run that carries spans is a whole inline formatting context, and its spans go out with
/// the font table for the runs that name a family: the renderer measures and draws the
/// text, bold phrase and link included, as one. A run without spans sends the slant and
/// lines of the whole text, if it has any, and no font table.
fn text_spans(
    text: &PlanText,
    fonts: &DeclaredFonts,
    on_click: &mut dyn FnMut(&SpanRun) -> Option<u64>,
) -> (Prop, Prop) {
    if text.spans.is_empty() {
        return (slant_and_lines(text), Prop::None);
    }
    let base = SpanBase {
        italic: text.style.italic,
        underline: text.decoration.underline,
        line_through: text.decoration.line_through,
        weight: text.style.font_weight,
    };
    let spans = wire_spans(
        text.text.len(),
        base,
        &text.spans,
        fonts,
        &mut |colour| Some(literal(colour)),
        on_click,
    );
    let fonts = if spans.font_entry_count() > 0 {
        Prop::SpanFonts(spans.clone())
    } else {
        Prop::None
    };
    let spans = if spans.is_empty() {
        Prop::None
    } else {
        Prop::Spans(spans)
    };
    (spans, fonts)
}

/// The slant and the lines of a run of text, as one span over all of it.
///
/// compose-rust's text style has no italic, underline or line-through, but a span does, so
/// a run whose whole text is slanted or decorated says so with a span covering every byte.
/// A run with none of them sends no span.
fn slant_and_lines(text: &PlanText) -> Prop {
    let mut span = TextSpan::new(0, text.text.len() as u32);
    span.italic = text.style.italic;
    span.underline = text.decoration.underline;
    span.strikethrough = text.decoration.line_through;
    if !(span.italic || span.underline || span.strikethrough) || text.text.is_empty() {
        return Prop::None;
    }
    Prop::Spans(TextSpans::new([span]))
}

/// `start` and `end` follow the reading direction and `left` and `right` do not, on the
/// wire as in CSS, so a right-to-left page aligned left stays on the left.
fn wire_align(align: TextAlign) -> WireAlign {
    match align {
        TextAlign::Start => WireAlign::Start,
        TextAlign::End => WireAlign::End,
        TextAlign::Left => WireAlign::Left,
        TextAlign::Right => WireAlign::Right,
        TextAlign::Center => WireAlign::Center,
        TextAlign::Justify => WireAlign::Justify,
    }
}

/// A plan brush as compose-rust's, for a tile `width` by `height`.
///
/// The plan measures gradient geometry in pixels from the tile's top-left corner;
/// compose-rust measures it in fractions of the area it fills. A radial gradient's radii
/// are fractions of the larger side there. A circle sends its vertical radius as 0, which
/// is how compose-rust names one, and an ellipse sends both.
fn wire_brush(brush: &Brush, width: f32, height: f32) -> WireBrush {
    let stops = |stops: &[GradientStop]| -> Vec<Stop> {
        stops
            .iter()
            .map(|stop| Stop::new(stop.offset, argb(stop.color)))
            .collect()
    };
    let tile = |repeating: bool| {
        if repeating {
            TileMode::Repeat
        } else {
            TileMode::Clamp
        }
    };
    match brush {
        Brush::LinearGradient {
            start,
            end,
            stops: list,
            repeating,
        } => WireBrush::Linear {
            start: (start.0 / width, start.1 / height),
            end: (end.0 / width, end.1 / height),
            stops: stops(list),
            tile: tile(*repeating),
        },
        Brush::RadialGradient {
            center,
            radius_x,
            radius_y,
            stops: list,
            repeating,
        } => WireBrush::Radial {
            center: (center.0 / width, center.1 / height),
            radius: radius_x / width.max(height),
            radius_y: if radius_x == radius_y {
                0.0
            } else {
                radius_y / width.max(height)
            },
            stops: stops(list),
            tile: tile(*repeating),
        },
        Brush::Image(asset) => WireBrush::Image {
            asset: asset.0,
            tile: TileMode::Clamp,
        },
    }
}

/// Where each tile of a background layer goes, from the painting area's top-left corner.
fn tiles(area: &Rect, tile: &Rect, repeat_x: TileRepeat, repeat_y: TileRepeat) -> Vec<Rect> {
    let xs = positions(tile.x, tile.width, area.x, area.right(), repeat_x);
    let ys = positions(tile.y, tile.height, area.y, area.bottom(), repeat_y);
    let mut out = Vec::new();
    'rows: for &y in &ys {
        for &x in &xs {
            if out.len() == MAX_TILES {
                break 'rows;
            }
            out.push(Rect::new(x - area.x, y - area.y, tile.width, tile.height));
        }
    }
    out
}

/// Where tiles of `size` start along one axis, for a tile placed at `start` in an area
/// from `from` to `to`.
fn positions(start: f32, size: f32, from: f32, to: f32, repeat: TileRepeat) -> Vec<f32> {
    let mut out = Vec::new();
    match repeat {
        TileRepeat::NoRepeat => out.push(start),
        TileRepeat::Repeat => {
            // Back from the placed tile to the first one that reaches into the area.
            let mut at = start - ((start - from) / size).ceil() * size;
            while at < to - EPSILON && out.len() < MAX_TILES {
                out.push(at);
                at += size;
            }
        }
        TileRepeat::Space { gap } => {
            let step = size + gap.max(0.0);
            let mut at = start;
            while at + size <= to + EPSILON && out.len() < MAX_TILES {
                out.push(at);
                at += step;
            }
            if out.is_empty() {
                out.push(start);
            }
        }
    }
    out
}

/// A plan handed to the bridge, or lent to it for one apply.
enum Incoming<'p> {
    Owned(Box<Plan>),
    /// The plan, and whether it is the one applied last.
    Lent(&'p Plan, bool),
}

/// What the bridge keeps of the plan it applied last: its revision, and the plan itself
/// when it was handed over rather than lent.
struct Applied {
    revision: u64,
    plan: Option<Plan>,
}

/// The new plan's root and its nodes in tree order, walked once per apply and shared by
/// the steps that need them.
#[derive(Clone, Copy)]
struct PlanWalk<'a> {
    root: &'a PlanNode,
    nodes: &'a [&'a PlanNode],
}

#[cfg(test)]
mod scaling_tests {
    //! How much a frame asks the page, against how big the page is. A frame whose plan
    //! changes one bar has to cost the same above 30 untouched rows as above 3000.

    use std::cell::Cell;

    use ::dioxus_core::ScopeId;
    use compose_rust::Batch;

    use super::{ClickTargets, PlanBridge};
    use crate::dom::NodeSemantics;
    use crate::html::prelude::*;
    use crate::html::{
        HtmlConfig, HtmlDom, LiteralColours, NodeId, TextLineHeight, TextMeasureRequest,
        TextMeasurer, TextMetrics,
    };

    thread_local! {
        static ROWS: Cell<usize> = const { Cell::new(0) };
        static BAR_WIDTH: Cell<usize> = const { Cell::new(100) };
        static BAR_IS_WIDE: Cell<bool> = const { Cell::new(false) };
    }

    const VIEWPORT: (f32, f32) = (400.0, 800.0);

    const CSS: &str = "html, body { margin: 0; padding: 0; }
#bar { height: 20px; background-color: rgb(200, 0, 0); transition: width 1s linear; width: 100px; }
#bar.wide { width: 300px; }";

    /// A bar whose width the app writes inline, above `ROWS` rows nothing changes.
    fn written_bar() -> Element {
        let width = BAR_WIDTH.with(Cell::get);
        let rows = ROWS.with(Cell::get);
        rsx! {
            div { style: "height: 20px; width: {width}px; background-color: rgb(200, 0, 0)" }
            div { style: "display: flex; flex-direction: column; width: 400px",
                for index in 0..rows {
                    div {
                        key: "{index}",
                        style: "height: 20px; padding: 0px 8px; background-color: rgb(30, 30, 30)",
                        "Row {index}"
                    }
                }
            }
        }
    }

    /// A bar whose width a CSS transition moves, above `ROWS` rows nothing changes.
    fn transitioned_bar() -> Element {
        let class = if BAR_IS_WIDE.with(Cell::get) {
            "wide"
        } else {
            ""
        };
        let rows = ROWS.with(Cell::get);
        rsx! {
            div { id: "bar", class: class }
            div { style: "display: flex; flex-direction: column; width: 400px",
                for index in 0..rows {
                    div {
                        key: "{index}",
                        style: "height: 20px; padding: 0px 8px; background-color: rgb(30, 30, 30)",
                        "Row {index}"
                    }
                }
            }
        }
    }

    /// Half an em per character on one line. Allocates nothing.
    struct FixedAdvance;

    impl TextMeasurer for FixedAdvance {
        fn measure(&mut self, request: &TextMeasureRequest<'_>) -> TextMetrics {
            let size = request.style.font_size;
            let line = match request.style.line_height {
                TextLineHeight::Px(px) => px,
                TextLineHeight::Normal => size * 1.2,
            };
            TextMetrics {
                width: request.text.chars().count() as f32 * size * 0.5,
                height: line,
                first_baseline: line * 0.8,
                line_count: 1,
            }
        }
    }

    /// The page's answers, counted. `narrow` passes on what the page says changed; without
    /// it every answer may have changed, as for a page that cannot tell.
    struct Counting<'a> {
        dom: &'a HtmlDom,
        narrow: bool,
        asked: Cell<usize>,
    }

    impl Counting<'_> {
        fn ask(&self) {
            self.asked.set(self.asked.get() + 1);
        }
    }

    impl ClickTargets for Counting<'_> {
        fn takes_clicks(&self, node: NodeId) -> bool {
            self.ask();
            ClickTargets::takes_clicks(self.dom, node)
        }

        fn run_target(&self, owner: NodeId, container: NodeId) -> Option<NodeId> {
            self.ask();
            ClickTargets::run_target(self.dom, owner, container)
        }

        fn takes_keys(&self, node: NodeId) -> bool {
            self.ask();
            ClickTargets::takes_keys(self.dom, node)
        }

        fn takes_text_input(&self, node: NodeId) -> bool {
            self.ask();
            ClickTargets::takes_text_input(self.dom, node)
        }

        fn listens(&self, node: NodeId, event: &str) -> bool {
            self.ask();
            ClickTargets::listens(self.dom, node, event)
        }

        fn pointer_kinds(&self, node: NodeId) -> u32 {
            self.ask();
            ClickTargets::pointer_kinds(self.dom, node)
        }

        fn pointer_root(&self) -> Option<NodeId> {
            ClickTargets::pointer_root(self.dom)
        }

        fn pointer_cursor(&self, node: NodeId) -> u32 {
            self.ask();
            ClickTargets::pointer_cursor(self.dom, node)
        }

        fn pointer_user_select(&self, node: NodeId) -> u32 {
            self.ask();
            ClickTargets::pointer_user_select(self.dom, node)
        }

        fn node_semantics(&self, node: NodeId, takes_clicks: bool) -> Option<NodeSemantics> {
            self.ask();
            ClickTargets::node_semantics(self.dom, node, takes_clicks)
        }

        fn pointer_app_region(&self, node: NodeId) -> u8 {
            self.ask();
            ClickTargets::pointer_app_region(self.dom, node)
        }

        fn answers_changed_since(&self, revision: u64) -> Option<&[NodeId]> {
            if self.narrow {
                ClickTargets::answers_changed_since(self.dom, revision)
            } else {
                None
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Motion {
        /// The app writes the bar's `width` into its `style` each frame.
        Written,
        /// A CSS transition moves the bar's `width`, and the Host ticks the page.
        Ticked,
    }

    /// One bridge fed the frames of `motion` above `rows` rows. Returns, for each frame
    /// after the first, how many questions apply asked the page and the bytes it wrote.
    ///
    /// With `prediffed`, each frame diffs its plans itself and hands the diff to
    /// [`PlanBridge::apply_with_changes`], as a Host that already diffed them does.
    fn frames(motion: Motion, rows: usize, narrow: bool, prediffed: bool) -> Vec<(usize, Vec<u8>)> {
        ROWS.with(|cell| cell.set(rows));
        BAR_WIDTH.with(|cell| cell.set(100));
        BAR_IS_WIDE.with(|cell| cell.set(false));
        let (app, stylesheet): (fn() -> Element, &str) = match motion {
            Motion::Written => (written_bar, "html, body { margin: 0; padding: 0; }"),
            Motion::Ticked => (transitioned_bar, CSS),
        };
        let mut dom = HtmlDom::with_config(
            app,
            HtmlConfig {
                stylesheets: vec![stylesheet.to_string()],
                measurer: Some(Box::new(FixedAdvance)),
                ..HtmlConfig::default()
            },
        );
        let mut bridge = PlanBridge::new();
        let mut seconds = 0.0;
        dom.set_time(seconds);
        let mut out = Vec::new();
        let mut previous: Option<crate::paint::plan::Plan> = None;
        for frame in 0..4 {
            seconds += 1.0 / 60.0;
            match (motion, frame) {
                (_, 0) => {
                    dom.layout(VIEWPORT.0, VIEWPORT.1, 1.0);
                }
                (Motion::Written, _) => {
                    BAR_WIDTH.with(|cell| cell.set(100 + frame * 10));
                    dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
                    dom.render();
                    dom.layout(VIEWPORT.0, VIEWPORT.1, 1.0);
                }
                (Motion::Ticked, 1) => {
                    BAR_IS_WIDE.with(|cell| cell.set(true));
                    dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
                    dom.render();
                    dom.set_time(seconds);
                    dom.layout(VIEWPORT.0, VIEWPORT.1, 1.0);
                    assert!(dom.needs_frames(), "the bar's width transition is ticked");
                }
                (Motion::Ticked, _) => {
                    dom.tick(seconds, VIEWPORT.0, VIEWPORT.1, 1.0);
                }
            }
            let plan = dom
                .plan(&mut LiteralColours)
                .expect("the page was laid out");
            let counting = Counting {
                dom: &dom,
                narrow,
                asked: Cell::new(0),
            };
            let mut batch = Batch::new();
            batch.begin();
            match previous.replace(plan.clone()) {
                Some(before) if prediffed => {
                    let changes = crate::paint::plan::diff(&before, &plan);
                    bridge.apply_with_changes(plan, changes, VIEWPORT, &counting, &mut batch);
                }
                _ => bridge.apply(plan, VIEWPORT, &counting, &mut batch),
            }
            let bytes = batch.finish().expect("the batch closes").to_vec();
            if frame > 0 {
                out.push((counting.asked.get(), bytes));
            }
        }
        out
    }

    fn assert_scales_with_the_changes(motion: Motion) {
        let small = frames(motion, 30, true, false);
        let large = frames(motion, 3000, true, false);
        // The last frame is one where only the bar's width moved.
        let (small_asked, _) = small.last().expect("frames ran");
        let (large_asked, _) = large.last().expect("frames ran");
        assert!(
            large_asked <= small_asked,
            "{motion:?}: a frame that moves one bar asked the page {small_asked} questions \
             above 30 rows and {large_asked} above 3000; the rows did not change, so the \
             questions should not grow with them"
        );
    }

    #[test]
    fn nfr9_bridge_apply_scales_with_the_changes_not_the_page() {
        assert_scales_with_the_changes(Motion::Written);
    }

    #[test]
    fn nfr9_ticked_bridge_apply_scales_with_the_changes_not_the_page() {
        assert_scales_with_the_changes(Motion::Ticked);
    }

    #[test]
    fn nfr9_narrowed_bridge_apply_writes_what_asking_everything_writes() {
        for motion in [Motion::Written, Motion::Ticked] {
            let narrowed = frames(motion, 30, true, false);
            let full = frames(motion, 30, false, false);
            for (frame, ((_, narrowed), (_, full))) in narrowed.iter().zip(&full).enumerate() {
                assert_eq!(
                    narrowed,
                    full,
                    "{motion:?}: frame {} wrote different records when the bridge asked only \
                     about what changed",
                    frame + 1
                );
            }
        }
    }

    #[test]
    fn nfr9_bridge_apply_with_the_frames_diff_writes_what_apply_writes() {
        for motion in [Motion::Written, Motion::Ticked] {
            let prediffed = frames(motion, 30, true, true);
            let diffed_inside = frames(motion, 30, true, false);
            for (frame, ((_, prediffed), (_, inside))) in
                prediffed.iter().zip(&diffed_inside).enumerate()
            {
                assert_eq!(
                    prediffed,
                    inside,
                    "{motion:?}: frame {} wrote different records when the bridge was handed \
                     the frame's plan diff instead of diffing the plans itself",
                    frame + 1
                );
            }
        }
    }
}

#[cfg(test)]
mod text_input_tests {
    //! The mark that tells the renderer a focusable box takes text input: given once,
    //! kept while the page says the same, taken back when it stops.

    use std::cell::Cell;

    use ::dioxus_core::ScopeId;
    use compose_rust::Batch;

    use super::{BridgeEvent, PlanBridge};
    use crate::html::prelude::*;
    use crate::html::{HtmlDom, LiteralColours, NodeId};
    use crate::paint::plan::PlanKey;

    thread_local! {
        static LISTENS: Cell<bool> = const { Cell::new(true) };
    }

    const VIEWPORT: (f32, f32) = (400.0, 300.0);

    fn page() -> Element {
        if LISTENS.with(Cell::get) {
            rsx! {
                div {
                    id: "terminal",
                    tabindex: "0",
                    style: "width: 200px; height: 40px; background-color: rgb(0, 0, 0)",
                    oncompositionupdate: move |_| {},
                }
            }
        } else {
            rsx! {
                div {
                    id: "terminal",
                    tabindex: "0",
                    style: "width: 200px; height: 40px; background-color: rgb(0, 0, 0)",
                }
            }
        }
    }

    fn frame(dom: &mut HtmlDom, bridge: &mut PlanBridge) {
        dom.layout(VIEWPORT.0, VIEWPORT.1, 1.0);
        let plan = dom
            .plan(&mut LiteralColours)
            .expect("the page was laid out");
        let mut batch = Batch::new();
        batch.begin();
        bridge.apply(plan, VIEWPORT, &*dom, &mut batch);
        batch.finish().expect("the batch closes");
    }

    /// The text-input handler the box of `node` was given, if any.
    fn mark(bridge: &PlanBridge, node: NodeId) -> Option<u64> {
        let (handler_id, target) = bridge.nodes.get(&PlanKey::Node(node))?.text_input?;
        assert_eq!(target, node, "the mark reports to the box's own element");
        Some(handler_id)
    }

    #[test]
    fn fr34_5_text_input_mark_is_kept_across_frames_and_follows_the_listener() {
        LISTENS.with(|listens| listens.set(true));
        let mut dom = HtmlDom::new(page);
        let mut bridge = PlanBridge::new();
        frame(&mut dom, &mut bridge);
        let terminal = dom.element_by_id("terminal").expect("the box is there");
        let handler_id = mark(&bridge, terminal).expect("the box is marked");
        let handler = bridge.handler(handler_id).expect("the mark is a handler");
        assert_eq!(handler.event, BridgeEvent::TextInput);
        assert_eq!(handler.node, terminal);
        assert!(
            bridge.runs_input_method(terminal),
            "the renderer runs an input method on a marked box"
        );

        // A frame in which the page says the same keeps the mark it gave.
        dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
        dom.render();
        frame(&mut dom, &mut bridge);
        assert_eq!(mark(&bridge, terminal), Some(handler_id));

        LISTENS.with(|listens| listens.set(false));
        dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
        dom.render();
        frame(&mut dom, &mut bridge);
        let terminal = dom.element_by_id("terminal").expect("the box is there");
        assert_eq!(mark(&bridge, terminal), None, "no listener, no mark");
        assert!(!bridge.runs_input_method(terminal));
        assert_eq!(
            bridge.handler(handler_id),
            None,
            "the handler the mark named is gone"
        );
        LISTENS.with(|listens| listens.set(true));
    }
}
