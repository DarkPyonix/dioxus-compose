//! Pointer input for the HTML path: node-level pointer events in, `:hover` and `:active` on
//! the document, DOM mouse, pointer and wheel events out, and the `cursor` and
//! `user-select` of a node for the renderer.
//!
//! The renderer reports a pointer per subscribed node: the node the event is for, with the
//! position in that node's own space in dp. It carries an event up through the subscribed
//! ancestors until a handler consumes it, so a handler here is only ever called for the
//! node that owns it and never bubbles a second time. [`HtmlDom::pointer_event`] takes one
//! such report.
//!
//! What stays with this side:
//! - which box is under the pointer. A report for a node counts only when the box drawn on
//!   top at that point is the node or inside it, so `pointer-events: none`, an overlay and
//!   a transformed box decide the same way for hover as they do for a click;
//! - `:hover` and `:active`, set on the box under the pointer and every ancestor of it,
//!   the way a browser does, and applied at the next layout;
//! - the pointer's capture: from a press until its release or cancel, the pointer's moves
//!   and its release belong to the node that took the press wherever the pointer goes, and
//!   no other box is hovered meanwhile (dragging a splitter).

use std::any::Any;
use std::cell::{Ref, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use blitz_dom::NodeData;
use dioxus_core::Event;
use dioxus_html::geometry::{ClientPoint, ElementPoint, PagePoint, ScreenPoint, WheelDelta};
use dioxus_html::input_data::{MouseButton, MouseButtonSet, decode_mouse_button_set};
use dioxus_html::point_interaction::{
    InteractionElementOffset, InteractionLocation, ModifiersInteraction, PointerInteraction,
};
use dioxus_html::{HasMouseData, HasPointerData, HasWheelData, Modifiers, PlatformEventData};
use style::values::computed::ui::CursorKind;

use super::HtmlDom;
use crate::html::NodeId;
use crate::layout::{local, widget_token};

/// What a pointer report is about. The numbers are the wire values of the `kind` field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum PointerKind {
    Move = 1,
    Enter = 2,
    Leave = 3,
    Down = 4,
    Up = 5,
    Cancel = 6,
    Wheel = 7,
    ContextMenu = 8,
}

impl PointerKind {
    /// The kind a wire value names, or `None` for a value that names none.
    pub fn from_wire(value: u32) -> Option<Self> {
        Some(match value {
            1 => Self::Move,
            2 => Self::Enter,
            3 => Self::Leave,
            4 => Self::Down,
            5 => Self::Up,
            6 => Self::Cancel,
            7 => Self::Wheel,
            8 => Self::ContextMenu,
            _ => return None,
        })
    }

    /// The bit this kind has in a subscription mask.
    pub const fn bit(self) -> u32 {
        1 << (self as u32 - 1)
    }
}

/// Which device a pointer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerType {
    Mouse,
    Touch,
    Pen,
}

/// The unit of a wheel report's deltas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelMode {
    Pixel,
    Line,
    Page,
}

/// One pointer report for one node.
#[derive(Clone, Debug, PartialEq)]
pub struct PointerInput {
    pub kind: PointerKind,
    /// Tells apart the fingers, pens and mice that are down at once. A mouse is 1.
    pub pointer_id: u32,
    pub pointer_type: PointerType,
    /// The position in the node's own space, in dp, with transforms and zoom taken off.
    pub x: f32,
    pub y: f32,
    /// The buttons held now: primary 1, secondary 2, tertiary 4, back 8, forward 16.
    pub buttons: u32,
    /// The button that caused a press or a release, in the same bits, else 0.
    pub button: u32,
    /// Shift 1, Ctrl 2, Alt 4, Meta 8.
    pub modifiers: u32,
    /// The number of presses in a row, on a press or a release, else 0.
    pub click_count: u32,
    pub delta_x: f32,
    pub delta_y: f32,
    pub delta_mode: WheelMode,
}

impl PointerInput {
    /// A report of a mouse at `(x, y)` with nothing held.
    pub fn new(kind: PointerKind, x: f32, y: f32) -> Self {
        Self {
            kind,
            pointer_id: 1,
            pointer_type: PointerType::Mouse,
            x,
            y,
            buttons: 0,
            button: 0,
            modifiers: 0,
            click_count: 0,
            delta_x: 0.0,
            delta_y: 0.0,
            delta_mode: WheelMode::Pixel,
        }
    }

    /// A press of `button` that leaves it held.
    pub fn press(x: f32, y: f32, button: u32, click_count: u32) -> Self {
        Self {
            buttons: button,
            button,
            click_count,
            ..Self::new(PointerKind::Down, x, y)
        }
    }

    /// The release of `button`, which leaves nothing held.
    pub fn release(x: f32, y: f32, button: u32, click_count: u32) -> Self {
        Self {
            button,
            click_count,
            ..Self::new(PointerKind::Up, x, y)
        }
    }

    /// A wheel turn of `(delta_x, delta_y)` pixels.
    pub fn wheel(x: f32, y: f32, delta_x: f32, delta_y: f32) -> Self {
        Self {
            delta_x,
            delta_y,
            ..Self::new(PointerKind::Wheel, x, y)
        }
    }
}

/// A node the renderer should send pointer reports for, and the kinds it should send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerSubscription {
    pub node: NodeId,
    /// The bits of [`PointerKind::bit`] for each kind the node takes. Never 0.
    pub kinds: u32,
}

/// The CSS `cursor` keywords. The numbers are the wire values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Cursor {
    Auto = 0,
    Default,
    Pointer,
    Text,
    VerticalText,
    Crosshair,
    Move,
    Grab,
    Grabbing,
    NotAllowed,
    NoDrop,
    Wait,
    Progress,
    Help,
    ContextMenu,
    Cell,
    Copy,
    Alias,
    AllScroll,
    ZoomIn,
    ZoomOut,
    ColResize,
    RowResize,
    EResize,
    NResize,
    NeResize,
    NwResize,
    SResize,
    SeResize,
    SwResize,
    WResize,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    None,
}

impl Cursor {
    fn from_style(kind: CursorKind) -> Self {
        match kind {
            CursorKind::Auto => Self::Auto,
            CursorKind::Default => Self::Default,
            CursorKind::Pointer => Self::Pointer,
            CursorKind::Text => Self::Text,
            CursorKind::VerticalText => Self::VerticalText,
            CursorKind::Crosshair => Self::Crosshair,
            CursorKind::Move => Self::Move,
            CursorKind::Grab => Self::Grab,
            CursorKind::Grabbing => Self::Grabbing,
            CursorKind::NotAllowed => Self::NotAllowed,
            CursorKind::NoDrop => Self::NoDrop,
            CursorKind::Wait => Self::Wait,
            CursorKind::Progress => Self::Progress,
            CursorKind::Help => Self::Help,
            CursorKind::ContextMenu => Self::ContextMenu,
            CursorKind::Cell => Self::Cell,
            CursorKind::Copy => Self::Copy,
            CursorKind::Alias => Self::Alias,
            CursorKind::AllScroll => Self::AllScroll,
            CursorKind::ZoomIn => Self::ZoomIn,
            CursorKind::ZoomOut => Self::ZoomOut,
            CursorKind::ColResize => Self::ColResize,
            CursorKind::RowResize => Self::RowResize,
            CursorKind::EResize => Self::EResize,
            CursorKind::NResize => Self::NResize,
            CursorKind::NeResize => Self::NeResize,
            CursorKind::NwResize => Self::NwResize,
            CursorKind::SResize => Self::SResize,
            CursorKind::SeResize => Self::SeResize,
            CursorKind::SwResize => Self::SwResize,
            CursorKind::WResize => Self::WResize,
            CursorKind::EwResize => Self::EwResize,
            CursorKind::NsResize => Self::NsResize,
            CursorKind::NeswResize => Self::NeswResize,
            CursorKind::NwseResize => Self::NwseResize,
            CursorKind::None => Self::None,
        }
    }
}

/// The CSS `user-select` keywords. The numbers are the wire values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum UserSelect {
    Auto = 0,
    None = 1,
    Text = 2,
    All = 3,
}

/// The CSS `app-region` keywords (`-webkit-app-region` in Chromium): whether an element is
/// part of the window's drag region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppRegion {
    /// The page says nothing: the element is neither added to nor cut from the drag region.
    Auto,
    /// A press on the element moves the window.
    Drag,
    /// A press on the element does not move the window, inside a drag region.
    NoDrag,
}

/// Where a press of the primary button takes the focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PressFocus {
    /// To this element, the nearest one at or around the press that can take it.
    Element(NodeId),
    /// To nothing: no element there can take it, so the page's focus ends.
    Nothing,
    /// Wherever the renderer takes it: the press is in a widget tree, or starts a text
    /// selection, and a focus request from here would end either.
    Renderer,
}

/// How far a finger may move, in CSS pixels, and still have tapped.
const TAP_SLOP: f32 = 8.0;

/// The pointer state a document keeps between reports.
#[derive(Default)]
pub(crate) struct PointerState {
    /// The elements that match `:hover`: the box under the pointer and its ancestors.
    hover: Vec<NodeId>,
    /// The elements that match `:active`.
    active: Vec<NodeId>,
    /// Where a mouse or a pen was last reported, in the page's window, until it leaves the
    /// page. A finger has no place here: once it is lifted it is over nothing.
    at: Option<(f32, f32)>,
    /// Set by a scroll that moves sticky boxes. Only the next layout knows where they are, so
    /// it looks for the box under the pointer again.
    pub(crate) look_again: bool,
    /// The node that took the press of each pointer, until its release.
    captures: HashMap<u32, NodeId>,
    /// The node whose capture the last release ended. The same release still arrives for
    /// the subscribed ancestors of that node, and they take it as the capture did.
    released: Option<(u32, NodeId)>,
    /// A finger or a pen that went down: its pointer, where, and where its tap takes the
    /// focus once it is lifted.
    touch: Option<(u32, (f32, f32), PressFocus)>,
    /// Where the last press took the focus, until the runtime reads it.
    press_focus: Option<PressFocus>,
    /// Set when `:hover` or `:active` moved to other elements and the page has not been
    /// drawn since. Only the layout that restyles them clears it.
    pub(crate) restyle: bool,
    /// Whether a frame was asked for since `restyle` was last set.
    restyle_asked: bool,
    /// Cached answer for whether any `<style>` in the document mentions `:hover` or `:active`.
    pub(crate) uses_pointer_state: RefCell<Option<bool>>,
    /// The author stylesheets' `user-select`, worked out on first use after a layout.
    author: RefCell<Option<Author>>,
    /// Cached flag for whether any `<style>` in the document declares `user-select`.
    pub(crate) has_author_user_select: RefCell<Option<bool>>,
    /// The kinds each subscribed node takes, worked out on first use after a change.
    pub(crate) kinds: RefCell<Option<HashMap<NodeId, u32>>>,
}

impl PointerState {
    /// Drops removed nodes from hover, active and capture tracking so a later pointer
    /// report never snapshots a dropped node or aliases a reused slab id.
    pub(crate) fn prune_removed(&mut self, removed: &std::collections::HashSet<NodeId>) {
        self.hover.retain(|id| !removed.contains(id));
        self.active.retain(|id| !removed.contains(id));
        self.captures.retain(|_, id| !removed.contains(id));
        if self.released.is_some_and(|(_, id)| removed.contains(&id)) {
            self.released = None;
        }
    }

    /// The page scrolled, so the finger that is down is not tapping.
    pub(crate) fn forget_touch(&mut self) {
        self.touch = None;
    }
}

/// For each node a `user-select` rule reaches: importance, specificity, position, value.
type AuthorSelect = HashMap<NodeId, (bool, u32, usize, UserSelect)>;

/// The same for `app-region`.
type AuthorRegion = HashMap<NodeId, (bool, u32, usize, AppRegion)>;

/// The same for `appearance`: whether the winning value is `none`.
type AuthorAppearance = HashMap<NodeId, (bool, u32, usize, bool)>;

/// What the author stylesheets say about the properties this crate reads itself.
#[derive(Default)]
struct Author {
    select: AuthorSelect,
    region: AuthorRegion,
    appearance: AuthorAppearance,
}

/// The kinds of report a listener for `event` needs.
fn kinds_for(event: &str) -> u32 {
    use PointerKind::*;
    match event {
        "mousemove" | "pointermove" => Move.bit(),
        "mouseenter" | "mouseover" | "pointerenter" | "pointerover" => Enter.bit(),
        "mouseleave" | "mouseout" | "pointerleave" | "pointerout" => Leave.bit(),
        "mousedown" | "pointerdown" => Down.bit(),
        "mouseup" | "pointerup" | "dblclick" => Up.bit(),
        "pointercancel" => Cancel.bit(),
        "wheel" => Wheel.bit(),
        "contextmenu" => ContextMenu.bit(),
        _ => 0,
    }
}

/// The DOM events each kind of report is delivered as, in order.
fn events_for(kind: PointerKind) -> &'static [&'static str] {
    match kind {
        PointerKind::Move => &["pointermove", "mousemove"],
        PointerKind::Enter => &["pointerover", "pointerenter", "mouseover", "mouseenter"],
        PointerKind::Leave => &["pointerout", "pointerleave", "mouseout", "mouseleave"],
        PointerKind::Down => &["pointerdown", "mousedown"],
        PointerKind::Up => &["pointerup", "mouseup"],
        PointerKind::Cancel => &["pointercancel"],
        PointerKind::Wheel => &["wheel"],
        PointerKind::ContextMenu => &["contextmenu"],
    }
}

/// What the page's root takes so that a press can move the focus.
const FOCUS_KINDS: u32 = (1 << 3) | (1 << 4) | (1 << 5);

const HOVER_KINDS: u32 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5);

impl HtmlDom {
    /// The nodes that take pointer reports, with the kinds each takes: a node for every
    /// pointer listener the page has, and the `<html>` element for `:hover` and `:active`
    /// when a stylesheet uses either and for the presses that move the focus when an element
    /// can take it. A page with none of these has none, so the renderer tracks nothing for it.
    pub fn pointer_subscriptions(&self) -> Vec<PointerSubscription> {
        let mut kinds: HashMap<NodeId, u32> = HashMap::new();
        for (node, events) in self.state.listening() {
            let mask = events.iter().fold(0, |mask, event| mask | kinds_for(event));
            if mask != 0 {
                kinds.insert(node, mask);
            }
        }
        if self.stylesheets_use_pointer_state() {
            *kinds.entry(self.root).or_insert(0) |= HOVER_KINDS;
        }
        if self.state.seen_focusable {
            *kinds.entry(self.root).or_insert(0) |= FOCUS_KINDS;
        }
        self.drag_subscriptions(&mut kinds);
        let mut subscriptions: Vec<_> = kinds
            .into_iter()
            .map(|(node, kinds)| PointerSubscription { node, kinds })
            .collect();
        subscriptions.sort_by_key(|subscription| subscription.node);
        subscriptions
    }

    /// Whether any `<style>` in the document mentions `:hover` or `:active`.
    fn stylesheets_use_pointer_state(&self) -> bool {
        if let Some(cached) = *self.pointer.uses_pointer_state.borrow() {
            return cached;
        }
        let uses = self.doc.tree().iter().any(|(_, node)| {
            let NodeData::Text(text) = &node.data else {
                return false;
            };
            let in_style = node
                .parent
                .and_then(|parent| self.doc.get_node(parent))
                .is_some_and(|parent| parent.data.is_element_with_tag_name(&local("style")));
            in_style && (text.content.contains(":hover") || text.content.contains(":active"))
        });
        *self.pointer.uses_pointer_state.borrow_mut() = Some(uses);
        uses
    }

    /// The deepest box under the pointer as the last report left it, or `None` when the
    /// pointer is over nothing the page draws.
    pub fn hovered(&self) -> Option<NodeId> {
        self.pointer.hover.first().copied()
    }

    /// Whether a pointer report moved `:hover` or `:active` since the last call, which
    /// means the page needs a frame to be restyled. Each change is answered once, and not at
    /// all when a layout has shown it already.
    ///
    /// The change itself stays noted for the layout of that frame. A page inside a widget tree
    /// is laid out only in the frame this asks for, and a layout that finds nothing noted
    /// skips the restyle.
    pub fn take_pointer_restyle(&mut self) -> bool {
        self.pointer.restyle && !std::mem::replace(&mut self.pointer.restyle_asked, true)
    }

    /// Whether `node` matches `:hover` now.
    pub fn is_hovered(&self, node: NodeId) -> bool {
        self.pointer.hover.contains(&node)
    }

    /// Whether `node` matches `:active` now.
    pub fn is_active(&self, node: NodeId) -> bool {
        self.pointer.active.contains(&node)
    }

    /// What a renderer calls with a pointer report for `node`. Runs the handlers it names,
    /// updates `:hover` and `:active` (applied at the next layout), and returns whether a
    /// handler consumed the event by preventing its default, which stops the renderer from
    /// carrying it further.
    ///
    /// A report is dropped, and `false` returned, when the box on top at the pointer is not
    /// `node` or inside it, unless the pointer is captured: then the moves and the release
    /// are for the node that took the press.
    pub fn pointer_event(&mut self, node: NodeId, input: &PointerInput) -> bool {
        let Some(list) = self.current.as_ref() else {
            return false;
        };
        // The document root has a box only if the page drew one; its reports come from the
        // page's top box, whose space is the document's.
        //
        // Either way the point is where the pointer is in the window, with the content of a
        // scrolled container where it is drawn, and the box there is looked for the same way.
        let point = match list.get(node).map(|entry| (entry.rect.x, entry.rect.y)) {
            Some(origin) => {
                let scrolls = self.scrolls.borrow();
                match list.project_scrolled(
                    node,
                    origin.0 + input.x,
                    origin.1 + input.y,
                    |container| scrolls.offset(container),
                ) {
                    Some(point) => point,
                    None => return false,
                }
            }
            None if node == self.root => (input.x, input.y),
            None => return false,
        };
        let hit = self.hit_test(point.0, point.1);

        let kind = input.kind;
        let pointer = input.pointer_id;
        let gone = input.pointer_type == PointerType::Touch
            || kind == PointerKind::Cancel
            || (kind == PointerKind::Leave && node == self.root);
        self.pointer.at = (!gone).then_some(point);
        if !matches!(kind, PointerKind::Up | PointerKind::Cancel) {
            self.pointer.released = None;
        }
        let held = self.pointer.captures.get(&pointer).copied();
        // The pointer belongs to the node that took the press, wherever it is. The release
        // that ended the capture still arrives for the ancestors of that node.
        let routed = match kind {
            PointerKind::Move | PointerKind::Enter | PointerKind::Leave => held,
            PointerKind::Up | PointerKind::Cancel => held.or_else(|| {
                self.pointer
                    .released
                    .filter(|(id, _)| *id == pointer)
                    .map(|(_, captured)| captured)
            }),
            _ => None,
        }
        // The root also takes presses for the page itself, for `:active` and the focus. A
        // press only it took is held for no listener, so the other nodes go on hearing the
        // pointer where it is.
        .filter(|owner| node == *owner || *owner != self.root || self.root_hears_presses());
        let captured = routed.is_some();
        if let Some(owner) = routed {
            if !self.contains(node, owner) {
                return false;
            }
        } else if !matches!(kind, PointerKind::Leave | PointerKind::Cancel) {
            match hit {
                Some(top) if self.contains(node, top) => {}
                _ => return false,
            }
        }

        match kind {
            PointerKind::Move | PointerKind::Enter if !captured => self.set_hover(hit),
            PointerKind::Leave if !captured => self.set_hover(hit),
            PointerKind::Down => {
                self.set_hover(hit);
                self.set_active(hit);
                self.pointer.captures.entry(pointer).or_insert(node);
            }
            _ => {}
        }

        let data = EventData::new(input, point, (input.x, input.y));
        // A report that belongs to a drag has been delivered as drag events, and counts
        // as used: no mouse or pointer event is made from it, as in a browser.
        let mut consumed = self.drag_pointer(input, point, hit);
        if !consumed {
            for name in events_for(kind) {
                consumed |= self.send_own(node, name, &data);
            }
            if kind == PointerKind::Up && input.click_count == 2 && input.button == 1 {
                consumed |= self.send_own(node, "dblclick", &data);
            }
        }

        if node == self.root {
            self.note_press_focus(input, point, hit, consumed);
        }

        if matches!(kind, PointerKind::Up | PointerKind::Cancel) {
            if let Some(held) = self.pointer.captures.remove(&pointer) {
                self.pointer.released = Some((pointer, held));
            }
            self.set_active(None);
            if kind == PointerKind::Up {
                self.set_hover(hit);
            }
        }
        consumed
    }

    /// Whether the page itself listens for presses on its root.
    fn root_hears_presses(&self) -> bool {
        self.state
            .listeners(self.root)
            .iter()
            .any(|event| kinds_for(event) & PointerKind::Down.bit() != 0)
    }

    /// Works out where a press moves the focus, once every handler has run. The renderer
    /// reports to the innermost node first and stops at one that prevented the default, so
    /// the root hears of a press last, and only when nothing prevented it.
    ///
    /// A mouse moves the focus as it goes down. A finger does it when it is lifted where it
    /// went down, so that one that scrolls the page does not raise the keyboard.
    fn note_press_focus(
        &mut self,
        input: &PointerInput,
        point: (f32, f32),
        hit: Option<NodeId>,
        prevented: bool,
    ) {
        let far = |from: (f32, f32)| {
            (point.0 - from.0).abs() > TAP_SLOP || (point.1 - from.1).abs() > TAP_SLOP
        };
        match input.kind {
            PointerKind::Down => {
                self.pointer.touch = None;
                if prevented || input.button != 1 {
                    return;
                }
                let Some(hit) = hit else {
                    return;
                };
                let mouse = input.pointer_type == PointerType::Mouse;
                let focus = self.press_focus_at(hit, mouse);
                if mouse {
                    self.pointer.press_focus = Some(focus);
                } else {
                    self.pointer.touch = Some((input.pointer_id, point, focus));
                }
            }
            PointerKind::Up => {
                if let Some((pointer, from, focus)) = self.pointer.touch.take()
                    && pointer == input.pointer_id
                    && !prevented
                    && !far(from)
                {
                    self.pointer.press_focus = Some(focus);
                }
            }
            PointerKind::Cancel => self.pointer.touch = None,
            PointerKind::Move
                if self
                    .pointer
                    .touch
                    .is_some_and(|(pointer, from, _)| pointer == input.pointer_id && far(from)) =>
            {
                self.pointer.touch = None;
            }
            _ => {}
        }
    }

    /// Where a press on the box `hit` takes the focus.
    fn press_focus_at(&self, hit: NodeId, mouse: bool) -> PressFocus {
        for id in self.ancestors(hit) {
            let Some(node) = self.doc.get_node(id) else {
                continue;
            };
            if widget_token(node).is_some() {
                return PressFocus::Renderer;
            }
            if super::can_take_focus(node) && node.attr(local("disabled")).is_none() {
                return PressFocus::Element(id);
            }
        }
        // A mouse that goes down on text begins a selection, and the renderer gives the
        // region around it the focus so that the copy shortcut reaches it.
        let on_text = self.doc.get_node(hit).is_some_and(|node| {
            node.flags.is_inline_root() && !node.text_content().trim().is_empty()
        });
        if mouse && on_text && self.user_select(hit) != UserSelect::None {
            PressFocus::Renderer
        } else {
            PressFocus::Nothing
        }
    }

    /// Where the last press took the focus, once.
    pub(crate) fn take_press_focus(&mut self) -> Option<PressFocus> {
        self.pointer.press_focus.take()
    }

    /// Double-clicks `node` with the primary button at the centre of its box, sending what a
    /// renderer reports for two presses: a press and a release with a click count of 1, the
    /// click, then a press and a release with a click count of 2, which sends `dblclick`,
    /// and the second click. An `ondoubleclick` handler runs once. Two calls of
    /// [`HtmlDom::click_node`] send no `dblclick`.
    ///
    /// The order is the one a window sees, `mouseup`, `dblclick` and then `click` on the
    /// second press, so a test runs the handlers as the window does.
    ///
    /// Handlers run immediately; call [`HtmlDom::render`] to apply what they changed.
    pub fn double_click_node(&mut self, node: NodeId) {
        let (x, y) = self
            .current
            .as_ref()
            .and_then(|list| list.get(node))
            .map(|entry| (entry.rect.width / 2.0, entry.rect.height / 2.0))
            .unwrap_or((0.0, 0.0));
        for count in [1, 2] {
            self.pointer_event(node, &PointerInput::press(x, y, 1, count));
            self.pointer_event(node, &PointerInput::release(x, y, 1, count));
            self.click_node(node);
        }
    }

    /// Delivers `name` to the handler of `node` itself and no other, and returns whether
    /// it prevented the default.
    fn send_own(&mut self, node: NodeId, name: &'static str, data: &EventData) -> bool {
        if !self.state.listeners(node).contains(&name) {
            return false;
        }
        let Some(element) = self.state.element_of(node) else {
            return false;
        };
        let event = Event::new(
            Rc::new(PlatformEventData::new(Box::new(data.clone()))),
            false,
        );
        let probe = event.clone();
        self.vdom
            .runtime()
            .handle_event(name, event.into_any(), element);
        !probe.default_action_enabled()
    }

    /// Whether `inner` is `outer` or hangs below it.
    fn contains(&self, outer: NodeId, inner: NodeId) -> bool {
        self.ancestors(inner).contains(&outer)
    }

    /// `node` and the nodes it hangs from, nearest first.
    fn ancestors(&self, node: NodeId) -> Vec<NodeId> {
        let mut chain = Vec::new();
        let mut current = Some(node);
        while let Some(id) = current {
            if chain.contains(&id) {
                break;
            }
            chain.push(id);
            current = self
                .doc
                .get_node(id)
                .and_then(|node| node.parent.or(node.layout_parent.get()));
        }
        chain
    }

    /// The elements `:hover` and `:active` reach from `node`: itself and its ancestors.
    fn element_chain(&self, node: Option<NodeId>) -> Vec<NodeId> {
        let Some(node) = node else {
            return Vec::new();
        };
        self.ancestors(node)
            .into_iter()
            .filter(|id| self.doc.get_node(*id).is_some_and(|node| node.is_element()))
            .collect()
    }

    /// Moves `:hover` to the box that is under the pointer now, after the page moved and the
    /// pointer did not. A pointer that holds a press keeps `:hover` where it is, as its moves
    /// do. The handlers of the boxes hear nothing from here: the renderer reports the pointer
    /// coming in and going out itself.
    pub(crate) fn follow_pointer(&mut self) {
        if let Some((x, y)) = self.pointer.at
            && self.pointer.captures.is_empty()
        {
            let hit = self.hit_test(x, y);
            self.set_hover(hit);
        }
    }

    fn set_hover(&mut self, target: Option<NodeId>) {
        let next = self.element_chain(target);
        let previous = std::mem::take(&mut self.pointer.hover);
        for id in previous.iter().copied().filter(|id| !next.contains(id)) {
            if self.doc.get_node(id).is_some() {
                // The element state is snapshotted before it changes, so stylo can tell
                // which `:hover` and `:active` rules stop or start matching.
                self.doc.snapshot_node_state_only(id);
                if let Some(node) = self.doc.get_node_mut(id) {
                    node.unhover();
                }
            }
        }
        for id in next.iter().copied().filter(|id| !previous.contains(id)) {
            if self.doc.get_node(id).is_some() {
                // The element state is snapshotted before it changes, so stylo can tell
                // which `:hover` and `:active` rules stop or start matching.
                self.doc.snapshot_node_state_only(id);
                if let Some(node) = self.doc.get_node_mut(id) {
                    node.hover();
                }
            }
        }
        if next != previous {
            self.pointer.restyle = true;
            self.pointer.restyle_asked = false;
        }
        self.pointer.hover = next;
    }

    fn set_active(&mut self, target: Option<NodeId>) {
        let next = self.element_chain(target);
        let previous = std::mem::take(&mut self.pointer.active);
        for id in previous.iter().copied().filter(|id| !next.contains(id)) {
            if self.doc.get_node(id).is_some() {
                // The element state is snapshotted before it changes, so stylo can tell
                // which `:hover` and `:active` rules stop or start matching.
                self.doc.snapshot_node_state_only(id);
                if let Some(node) = self.doc.get_node_mut(id) {
                    node.unactive();
                }
            }
        }
        for id in next.iter().copied().filter(|id| !previous.contains(id)) {
            if self.doc.get_node(id).is_some() {
                // The element state is snapshotted before it changes, so stylo can tell
                // which `:hover` and `:active` rules stop or start matching.
                self.doc.snapshot_node_state_only(id);
                if let Some(node) = self.doc.get_node_mut(id) {
                    node.active();
                }
            }
        }
        if next != previous {
            self.pointer.restyle = true;
            self.pointer.restyle_asked = false;
        }
        self.pointer.active = next;
    }

    /// The `cursor` the page gives `node`, inherited the way CSS inherits it. [`Cursor::Auto`]
    /// when the page does not choose one, which leaves the shape to the widget under the
    /// pointer.
    pub fn cursor(&self, node: NodeId) -> Cursor {
        self.doc
            .get_node(node)
            .and_then(|node| node.primary_styles())
            .map_or(Cursor::Auto, |style| {
                Cursor::from_style(style.slow_clone_cursor().keyword)
            })
    }

    /// The `user-select` the page gives `node`, inherited: the nearest element from `node`
    /// outwards whose value is not `auto`.
    ///
    /// The style engine this document uses does not know the property, so it is read here:
    /// from the `style` attribute and from the rules of the `<style>` elements, matched
    /// with the engine's selector matching and ordered by importance, specificity and
    /// position. Rules inside `@media` are not read, since their conditions are not
    /// evaluated here.
    pub fn user_select(&self, node: NodeId) -> UserSelect {
        let author = self.author_user_select();
        let author = &author.select;
        for id in self.ancestors(node) {
            let inline = self
                .doc
                .get_node(id)
                .and_then(|node| node.attr(local("style")))
                .and_then(declared_user_select);
            let value = match (inline, author.get(&id)) {
                (Some((value, important)), Some((author_important, _, _, author_value))) => {
                    if important || !author_important {
                        value
                    } else {
                        *author_value
                    }
                }
                (Some((value, _)), None) => value,
                (None, Some((_, _, _, value))) => *value,
                (None, None) if self.ua_user_select_none(id) => return UserSelect::None,
                (None, None) => continue,
            };
            if value != UserSelect::Auto {
                return value;
            }
        }
        UserSelect::Auto
    }

    /// Whether a browser's user-agent stylesheet gives `node` `user-select: none`: the
    /// controls whose label is not text to select, a `<button>`, a `<select>` and its
    /// `<option>`s, and the `<input>` types drawn as a control rather than a text box.
    /// The page's own `user-select` on the element, `auto` included, takes precedence.
    fn ua_user_select_none(&self, node: NodeId) -> bool {
        let Some(element) = self.doc.get_node(node).and_then(|node| node.element_data()) else {
            return false;
        };
        match element.name.local.as_ref() {
            "button" | "select" | "option" | "optgroup" => true,
            "input" => element.attr(local("type")).is_some_and(|kind| {
                matches!(
                    kind.trim().to_ascii_lowercase().as_str(),
                    "button"
                        | "submit"
                        | "reset"
                        | "checkbox"
                        | "radio"
                        | "color"
                        | "file"
                        | "image"
                        | "range"
                )
            }),
            _ => false,
        }
    }

    /// The `app-region` the page gives `node` itself, from its `style` attribute and the
    /// rules of the `<style>` elements, read the way `user-select` is. Not inherited: a
    /// `no-drag` child cuts itself out of a `drag` parent's region.
    pub fn app_region(&self, node: NodeId) -> AppRegion {
        let inline = self
            .doc
            .get_node(node)
            .and_then(|node| node.attr(local("style")))
            .and_then(declared_app_region);
        let author = self.author_user_select();
        match (inline, author.region.get(&node)) {
            (Some((value, important)), Some((author_important, _, _, author_value))) => {
                if important || !author_important {
                    value
                } else {
                    *author_value
                }
            }
            (Some((value, _)), None) => value,
            (None, Some((_, _, _, value))) => *value,
            (None, None) => AppRegion::Auto,
        }
    }

    /// Whether the page gives `node` `appearance: none` (or `-webkit-appearance: none`),
    /// from its `style` attribute and the rules of the `<style>` elements, read the way
    /// `user-select` is. Not inherited. A form control with `appearance: none` is the
    /// author's box and nothing else: the renderer's control is not drawn in it.
    pub(crate) fn appearance_is_none(&self, node: NodeId) -> bool {
        let inline = self
            .doc
            .get_node(node)
            .and_then(|node| node.attr(local("style")))
            .and_then(declared_appearance_none);
        let author = self.author_user_select();
        match (inline, author.appearance.get(&node)) {
            (Some((none, important)), Some((author_important, _, _, author_none))) => {
                if important || !author_important {
                    none
                } else {
                    *author_none
                }
            }
            (Some((none, _)), None) => none,
            (None, Some((_, _, _, none))) => *none,
            (None, None) => false,
        }
    }

    /// The author stylesheets' `user-select` for each node a rule reaches, with the key the
    /// cascade orders by: importance, specificity, position.
    fn author_user_select(&self) -> Ref<'_, Author> {
        if self.pointer.author.borrow().is_none() {
            let computed = self.compute_author_user_select();
            *self.pointer.author.borrow_mut() = Some(computed);
        }
        Ref::map(self.pointer.author.borrow(), |cached| {
            cached.as_ref().expect("filled just above")
        })
    }

    /// Drops what was worked out from the stylesheets; the next use works it out again.
    pub(crate) fn forget_author_styles(&self) {
        self.pointer.author.borrow_mut().take();
        self.pointer.kinds.borrow_mut().take();
        self.pointer.uses_pointer_state.borrow_mut().take();
        self.pointer.has_author_user_select.borrow_mut().take();
    }

    /// Drops only the node-matched `user-select` map when DOM nodes change without
    /// changing `<style>` rules.
    pub(crate) fn invalidate_author_user_select(&self) {
        if *self.pointer.has_author_user_select.borrow() != Some(false) {
            self.pointer.author.borrow_mut().take();
        }
    }

    /// Whether the page does something with a press on `node` itself: it takes clicks, or has
    /// a pointer listener of its own.
    pub(crate) fn takes_press(&self, node: NodeId) -> bool {
        self.is_click_target(node)
            || self
                .state
                .listeners(node)
                .iter()
                .any(|event| kinds_for(event) != 0)
    }

    /// The kinds of report `node` takes, 0 when it is not subscribed.
    pub(crate) fn subscribed_kinds(&self, node: NodeId) -> u32 {
        if self.pointer.kinds.borrow().is_none() {
            let all = self
                .pointer_subscriptions()
                .into_iter()
                .map(|subscription| (subscription.node, subscription.kinds))
                .collect();
            *self.pointer.kinds.borrow_mut() = Some(all);
        }
        self.pointer
            .kinds
            .borrow()
            .as_ref()
            .and_then(|all| all.get(&node).copied())
            .unwrap_or(0)
    }

    fn compute_author_user_select(&self) -> Author {
        if *self.pointer.has_author_user_select.borrow() == Some(false) {
            return Author::default();
        }
        let viewport = self.doc.viewport();
        let scale = viewport.hidpi_scale.max(f32::MIN_POSITIVE);
        let env = MediaEnv {
            width: viewport.window_size.0 as f32 / scale,
            height: viewport.window_size.1 as f32 / scale,
            dark: matches!(self.color_scheme, crate::html::ColorScheme::Dark),
        };
        let mut winners: AuthorSelect = HashMap::new();
        let mut regions: AuthorRegion = HashMap::new();
        let mut appearances: AuthorAppearance = HashMap::new();
        let mut position = 0;
        let mut any_rule = false;
        for (_, node) in self.doc.tree().iter() {
            if !node.flags.is_in_document() {
                continue;
            }
            let NodeData::Text(text) = &node.data else {
                continue;
            };
            let in_style = node
                .parent
                .and_then(|parent| self.doc.get_node(parent))
                .is_some_and(|parent| parent.data.is_element_with_tag_name(&local("style")));
            if !in_style {
                continue;
            }
            let lowered = text.content.to_ascii_lowercase();
            if !lowered.contains("user-select")
                && !lowered.contains("app-region")
                && !lowered.contains("appearance")
            {
                continue;
            }
            for (selectors, body) in style_rules(&text.content, &env) {
                position += 1;
                let selected = declared_user_select(&body);
                let region = declared_app_region(&body);
                let appearance = declared_appearance_none(&body);
                if selected.is_none() && region.is_none() && appearance.is_none() {
                    continue;
                }
                any_rule = true;
                for part in split_selectors(&selectors) {
                    if part.is_empty() || part.contains("::") {
                        continue;
                    }
                    let Ok(matched) = self.doc.query_selector_all(&part) else {
                        continue;
                    };
                    let spec = specificity(&part);
                    for id in matched {
                        if let Some((value, important)) = selected {
                            let key = (important, spec, position);
                            let better = winners
                                .get(&id)
                                .is_none_or(|(i, s, p, _)| key > (*i, *s, *p));
                            if better {
                                winners.insert(id, (key.0, key.1, key.2, value));
                            }
                        }
                        if let Some((value, important)) = region {
                            let key = (important, spec, position);
                            let better = regions
                                .get(&id)
                                .is_none_or(|(i, s, p, _)| key > (*i, *s, *p));
                            if better {
                                regions.insert(id, (key.0, key.1, key.2, value));
                            }
                        }
                        if let Some((none, important)) = appearance {
                            let key = (important, spec, position);
                            let better = appearances
                                .get(&id)
                                .is_none_or(|(i, s, p, _)| key > (*i, *s, *p));
                            if better {
                                appearances.insert(id, (key.0, key.1, key.2, none));
                            }
                        }
                    }
                }
            }
        }
        *self.pointer.has_author_user_select.borrow_mut() = Some(any_rule);
        Author {
            select: winners,
            region: regions,
            appearance: appearances,
        }
    }
}

/// The last `user-select` a declaration block sets, and whether it is `!important`.
fn declared_user_select(block: &str) -> Option<(UserSelect, bool)> {
    let mut found = None;
    for declaration in block.split(';') {
        let Some((name, value)) = declaration.split_once(':') else {
            continue;
        };
        if !matches!(
            name.trim().to_ascii_lowercase().as_str(),
            "user-select" | "-webkit-user-select" | "-moz-user-select"
        ) {
            continue;
        }
        let value = value.trim().to_ascii_lowercase();
        let important = value.contains("!important");
        let keyword = value.replace("!important", "");
        let parsed = match keyword.trim() {
            "none" | "-moz-none" => UserSelect::None,
            "text" => UserSelect::Text,
            "all" => UserSelect::All,
            "auto" => UserSelect::Auto,
            _ => continue,
        };
        found = Some((parsed, important));
    }
    found
}

/// The last `app-region` a declaration block sets, and whether it is `!important`.
fn declared_app_region(block: &str) -> Option<(AppRegion, bool)> {
    let mut found = None;
    for declaration in block.split(';') {
        let Some((name, value)) = declaration.split_once(':') else {
            continue;
        };
        if !matches!(
            name.trim().to_ascii_lowercase().as_str(),
            "app-region" | "-webkit-app-region"
        ) {
            continue;
        }
        let value = value.trim().to_ascii_lowercase();
        let important = value.contains("!important");
        let keyword = value.replace("!important", "");
        let parsed = match keyword.trim() {
            "drag" => AppRegion::Drag,
            "no-drag" => AppRegion::NoDrag,
            "none" => AppRegion::Auto,
            _ => continue,
        };
        found = Some((parsed, important));
    }
    found
}

/// The last `appearance` a declaration block sets, as whether it is `none`, and whether it
/// is `!important`. The prefixed names are read too, since pages write
/// `-webkit-appearance: none` for Safari. A value that is not one of the keywords leaves
/// the declaration out, as an invalid declaration is.
fn declared_appearance_none(block: &str) -> Option<(bool, bool)> {
    let mut found = None;
    for declaration in block.split(';') {
        let Some((name, value)) = declaration.split_once(':') else {
            continue;
        };
        if !matches!(
            name.trim().to_ascii_lowercase().as_str(),
            "appearance" | "-webkit-appearance" | "-moz-appearance"
        ) {
            continue;
        }
        let value = value.trim().to_ascii_lowercase();
        let important = value.contains("!important");
        let keyword = value.replace("!important", "");
        let none = match keyword.trim() {
            "none" => true,
            "auto" | "menulist-button" | "textfield" | "searchfield" | "textarea"
            | "push-button" | "slider-horizontal" | "checkbox" | "radio" | "square-button"
            | "menulist" | "listbox" | "meter" | "progress-bar" | "button" => false,
            _ => continue,
        };
        found = Some((none, important));
    }
    found
}

/// The style rules of a stylesheet as (selector list, declaration block), in order. Rules
/// inside `@supports` and `@layer` are included; other at-rules are skipped whole.
fn style_rules(css: &str, env: &MediaEnv) -> Vec<(String, String)> {
    let mut clean = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        clean.push_str(&rest[..start]);
        rest = match rest[start + 2..].find("*/") {
            Some(end) => &rest[start + 2 + end + 2..],
            None => "",
        };
    }
    clean.push_str(rest);
    let mut rules = Vec::new();
    collect_rules(&clean, env, &mut rules);
    rules
}

fn collect_rules(css: &str, env: &MediaEnv, rules: &mut Vec<(String, String)>) {
    let mut rest = css;
    while let Some(open) = rest.find('{') {
        let prelude = rest[..open].trim();
        let mut depth = 1;
        let mut close = rest.len();
        for (offset, c) in rest[open + 1..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = open + 1 + offset;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &rest[open + 1..close];
        if let Some(at) = prelude.strip_prefix('@') {
            if at.starts_with("supports") || at.starts_with("layer") {
                collect_rules(body, env, rules);
            } else if let Some(queries) = at.strip_prefix("media")
                && media_matches(queries, env)
            {
                collect_rules(body, env, rules);
            }
        } else if !prelude.is_empty() {
            // A statement before the rule (`@import url(a.css);`) ends at its semicolon.
            let selectors = prelude.rsplit(';').next().unwrap_or(prelude).trim();
            rules.push((selectors.to_string(), body.to_string()));
        }
        rest = rest.get(close + 1..).unwrap_or("");
    }
}

/// The window a media query is asked about.
struct MediaEnv {
    /// The viewport in CSS pixels.
    width: f32,
    height: f32,
    dark: bool,
}

/// Whether a media query list holds: any of its comma-separated queries does. Knows the
/// media types, `and`, `not`, `only`, the width, height, orientation and
/// `prefers-color-scheme` features (with `min-`, `max-` and range forms), and takes any
/// other feature not to hold.
fn media_matches(list: &str, env: &MediaEnv) -> bool {
    let list = list.trim();
    list.is_empty()
        || list
            .split(',')
            .any(|query| query_matches(query.trim(), env))
}

fn query_matches(query: &str, env: &MediaEnv) -> bool {
    let query = query.to_ascii_lowercase();
    let (negated, query) = match query.strip_prefix("not ") {
        Some(rest) => (true, rest),
        None => (false, query.strip_prefix("only ").unwrap_or(&query)),
    };
    let holds = query.split(" and ").all(|part| {
        let part = part.trim();
        match part {
            "all" | "screen" => true,
            "print" | "speech" => false,
            _ => match part
                .strip_prefix('(')
                .and_then(|rest| rest.strip_suffix(')'))
            {
                Some(condition) => feature_holds(condition.trim(), env),
                None => false,
            },
        }
    });
    holds != negated
}

fn feature_holds(condition: &str, env: &MediaEnv) -> bool {
    if let Some((name, value)) = condition.split_once(':') {
        let (name, value) = (name.trim(), value.trim());
        return match name {
            "min-width" => length(value).is_some_and(|v| env.width >= v),
            "max-width" => length(value).is_some_and(|v| env.width <= v),
            "min-height" => length(value).is_some_and(|v| env.height >= v),
            "max-height" => length(value).is_some_and(|v| env.height <= v),
            "width" => length(value).is_some_and(|v| env.width == v),
            "height" => length(value).is_some_and(|v| env.height == v),
            "prefers-color-scheme" => value == if env.dark { "dark" } else { "light" },
            "orientation" => {
                value
                    == if env.width >= env.height {
                        "landscape"
                    } else {
                        "portrait"
                    }
            }
            _ => false,
        };
    }
    for op in [">=", "<=", ">", "<", "="] {
        if let Some((name, value)) = condition.split_once(op) {
            let actual = match name.trim() {
                "width" => env.width,
                "height" => env.height,
                _ => return false,
            };
            let Some(value) = length(value.trim()) else {
                return false;
            };
            return match op {
                ">=" => actual >= value,
                "<=" => actual <= value,
                ">" => actual > value,
                "<" => actual < value,
                _ => actual == value,
            };
        }
    }
    // A bare feature (`(width)`) holds when the viewport has the dimension.
    matches!(condition, "width" | "height")
}

/// A media query length in CSS pixels.
fn length(value: &str) -> Option<f32> {
    let value = value.trim();
    for (unit, factor) in [("px", 1.0), ("rem", 16.0), ("em", 16.0)] {
        if let Some(number) = value.strip_suffix(unit) {
            return number.trim().parse::<f32>().ok().map(|n| n * factor);
        }
    }
    (value == "0").then_some(0.0)
}

/// The selectors of a comma-separated list, split outside brackets and parentheses.
fn split_selectors(list: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut current = String::new();
    for c in list.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(current.trim().to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    parts.push(current.trim().to_string());
    parts
}

/// A selector's specificity as one number: ids, then classes, attributes and
/// pseudo-classes, then tags.
fn specificity(selector: &str) -> u32 {
    let (mut ids, mut classes, mut tags) = (0u32, 0u32, 0u32);
    let chars: Vec<char> = selector.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '#' => ids += 1,
            '.' | '[' | ':' => classes += 1,
            c if c.is_ascii_alphabetic() => {
                let starts_compound =
                    i == 0 || matches!(chars[i - 1], ' ' | '>' | '+' | '~' | '(' | ',');
                if starts_compound {
                    tags += 1;
                }
                while i + 1 < chars.len()
                    && (chars[i + 1].is_ascii_alphanumeric() || matches!(chars[i + 1], '-' | '_'))
                {
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    ids.min(255) * 65536 + classes.min(255) * 256 + tags.min(255)
}

/// What a mouse, pointer or wheel event carries to its handler.
#[derive(Clone)]
pub(crate) struct EventData {
    client: (f64, f64),
    element: (f64, f64),
    modifiers: Modifiers,
    buttons: MouseButtonSet,
    trigger: Option<MouseButton>,
    pointer_id: i32,
    pointer_type: &'static str,
    delta: WheelDelta,
}

impl EventData {
    fn new(input: &PointerInput, client: (f32, f32), element: (f32, f32)) -> Self {
        let mut modifiers = Modifiers::empty();
        modifiers.set(Modifiers::SHIFT, input.modifiers & 1 != 0);
        modifiers.set(Modifiers::CONTROL, input.modifiers & 2 != 0);
        modifiers.set(Modifiers::ALT, input.modifiers & 4 != 0);
        modifiers.set(Modifiers::META, input.modifiers & 8 != 0);
        let delta = (f64::from(input.delta_x), f64::from(input.delta_y), 0.0);
        Self {
            client: (f64::from(client.0), f64::from(client.1)),
            element: (f64::from(element.0), f64::from(element.1)),
            modifiers,
            buttons: decode_mouse_button_set(input.buttons as u16),
            trigger: match input.button {
                0 => None,
                1 => Some(MouseButton::Primary),
                2 => Some(MouseButton::Secondary),
                4 => Some(MouseButton::Auxiliary),
                8 => Some(MouseButton::Fourth),
                16 => Some(MouseButton::Fifth),
                _ => Some(MouseButton::Unknown),
            },
            pointer_id: input.pointer_id as i32,
            pointer_type: match input.pointer_type {
                PointerType::Mouse => "mouse",
                PointerType::Touch => "touch",
                PointerType::Pen => "pen",
            },
            delta: match input.delta_mode {
                WheelMode::Pixel => WheelDelta::pixels(delta.0, delta.1, delta.2),
                WheelMode::Line => WheelDelta::lines(delta.0, delta.1, delta.2),
                WheelMode::Page => WheelDelta::pages(delta.0, delta.1, delta.2),
            },
        }
    }
}

impl InteractionLocation for EventData {
    fn client_coordinates(&self) -> ClientPoint {
        ClientPoint::new(self.client.0, self.client.1)
    }

    fn screen_coordinates(&self) -> ScreenPoint {
        ScreenPoint::new(self.client.0, self.client.1)
    }

    fn page_coordinates(&self) -> PagePoint {
        PagePoint::new(self.client.0, self.client.1)
    }
}

impl InteractionElementOffset for EventData {
    fn element_coordinates(&self) -> ElementPoint {
        ElementPoint::new(self.element.0, self.element.1)
    }
}

impl ModifiersInteraction for EventData {
    fn modifiers(&self) -> Modifiers {
        self.modifiers
    }
}

impl PointerInteraction for EventData {
    fn held_buttons(&self) -> MouseButtonSet {
        self.buttons
    }

    fn trigger_button(&self) -> Option<MouseButton> {
        self.trigger
    }
}

impl HasMouseData for EventData {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl HasPointerData for EventData {
    fn pointer_id(&self) -> i32 {
        self.pointer_id
    }

    fn width(&self) -> f64 {
        1.0
    }

    fn height(&self) -> f64 {
        1.0
    }

    fn pressure(&self) -> f32 {
        if self.buttons.is_empty() { 0.0 } else { 0.5 }
    }

    fn tangential_pressure(&self) -> f32 {
        0.0
    }

    fn tilt_x(&self) -> i32 {
        0
    }

    fn tilt_y(&self) -> i32 {
        0
    }

    fn twist(&self) -> i32 {
        0
    }

    fn pointer_type(&self) -> String {
        self.pointer_type.to_string()
    }

    fn is_primary(&self) -> bool {
        true
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl HasWheelData for EventData {
    fn delta(&self) -> WheelDelta {
        self.delta
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
