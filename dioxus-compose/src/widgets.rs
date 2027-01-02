#![allow(non_snake_case)]

use dioxus_core::{AttributeValue, Callback, Element, EventHandler};
use dioxus_core_macro::{Props, component, rsx};
use dioxus_hooks::use_signal;
use dioxus_signals::WritableExt as _;

use crate as dioxus_elements;
use crate::hooks::use_node_size;
use compose_rust::drawing::DrawList;
use compose_rust::schema::{
    Alignment, Arrangement, ButtonKind, ButtonVariant, ColorRole, CompactNavigation, Cursor,
    HorizontalAlignment, IconRole, MaterialRole, MotionRole, OverflowWrap, Paint, PopoverAlign,
    PopoverPlacement, SemanticsRole, ShapeRole, SlotRole, Snap, SpaceRole, TextAlign, TextOverflow,
    TypeRole, UserSelect, VerticalAlignment, WordBreak,
};
use compose_rust::ui::SemanticsState;
use compose_rust::{
    FileDrop, FontFeature, KeyEvent, MotionFinished, NestedScroll, NestedScrollKinds, PointerEvent,
    PointerKinds, RangeRequest, TextInput,
};

/// What a node is to assistive technology: the role it plays and the state a screen reader
/// announces for it, such as checked, selected or expanded.
///
/// A role left out keeps the one the widget already has, and every state field left unset
/// says nothing, so `Semantics::default()` changes nothing at all. The name that is read is
/// a separate attribute, `accessible_name`, because a string does not fit in a modifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Semantics {
    pub role: Option<SemanticsRole>,
    pub state: SemanticsState,
}

impl Semantics {
    /// A node that plays `role` and says nothing about its state.
    pub const fn new(role: SemanticsRole) -> Self {
        Self {
            role: Some(role),
            // The state that says nothing. compose-rust's `SemanticsState` cannot be written
            // as a literal, and `Default` is not `const`; `hidden(false)` sets only the one
            // field that is already false.
            state: SemanticsState::hidden(false),
        }
    }

    /// The same role, with this state.
    pub const fn with_state(mut self, state: SemanticsState) -> Self {
        self.state = state;
        self
    }

    /// The state word the `Semantics` modifier carries: each tri-state field two bits wide,
    /// 0 for unset, 1 for off and 2 for on, and the flags above them.
    pub fn state_bits(&self) -> u32 {
        use compose_rust::schema::{
            SEMANTICS_CHECKED_SHIFT, SEMANTICS_CLICK_ACTION_BIT, SEMANTICS_DISABLED_SHIFT,
            SEMANTICS_EXPANDED_SHIFT, SEMANTICS_FOCUS_ACTION_BIT, SEMANTICS_FOCUSED_SHIFT,
            SEMANTICS_HIDDEN_BIT, SEMANTICS_MODAL_BIT, SEMANTICS_SELECTED_SHIFT,
        };
        let tri = |value: Option<bool>| value.map_or(0_u32, |on| if on { 2 } else { 1 });
        let flag = |on: bool, bit: u32| if on { bit } else { 0 };
        let state = self.state;
        (tri(state.checked) << SEMANTICS_CHECKED_SHIFT)
            | (tri(state.selected) << SEMANTICS_SELECTED_SHIFT)
            | (tri(state.expanded) << SEMANTICS_EXPANDED_SHIFT)
            | (tri(state.disabled) << SEMANTICS_DISABLED_SHIFT)
            | (tri(state.focused) << SEMANTICS_FOCUSED_SHIFT)
            | flag(state.hidden, SEMANTICS_HIDDEN_BIT)
            | flag(state.click_action, SEMANTICS_CLICK_ACTION_BIT)
            | flag(state.focus_action, SEMANTICS_FOCUS_ACTION_BIT)
            | flag(state.modal, SEMANTICS_MODAL_BIT)
    }

    /// The modifier this travels as.
    pub fn to_modifier(&self) -> compose_rust::Modifier {
        compose_rust::Modifier::Semantics {
            role: self.role.unwrap_or(SemanticsRole::None),
            state: self.state_bits(),
        }
    }

    /// The value of the `semantics` attribute.
    pub(crate) fn attribute(self) -> AttributeValue {
        AttributeValue::any_value(self.to_modifier())
    }
}

/// Where a scroll container is, as the Renderer reports it to `on_scroll_changed`: at most
/// once a frame while it moves, and once more with `settled` when it comes to rest.
///
/// Every length is in physical pixels, the unit the Renderer scrolls in, so a value read
/// here and asked for again names the same place. In a lazy list `item` is the first
/// visible item and the main-axis offset is the distance into it; such a list does not know
/// its whole length, so its main-axis maximum is `-1.0`. Anywhere else `item` is 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollChange {
    pub item: u32,
    /// The movement ended: a drag, a fling or an animation came to rest.
    pub settled: bool,
    /// The container can still scroll towards the start of its main axis.
    pub can_scroll_backward: bool,
    /// The container can still scroll towards the end of its main axis.
    pub can_scroll_forward: bool,
    pub x_px: f64,
    pub y_px: f64,
    pub max_x_px: f64,
    pub max_y_px: f64,
    pub viewport_width_px: f64,
    pub viewport_height_px: f64,
}

/// A request to go back that nothing the Renderer owns took, as `on_back_requested` hears
/// it: Android's back gesture or button, Escape when no control and no open overlay used
/// it, a mouse's back button, or a swipe in from the leading edge on iOS.
///
/// The innermost container with a handler hears it first. A handler that acted on it calls
/// [`consume`](Self::consume), and the request stops there. One that leaves it alone lets
/// the Renderer offer it to the next container out that has a handler, then to the window,
/// and after the last of them to the platform, which on Android does what it does with a
/// back nobody claimed.
#[derive(Clone, Debug)]
pub struct BackRequest(compose_rust::BackRequested);

impl BackRequest {
    pub(crate) fn new(source: compose_rust::BackSource) -> Self {
        Self(compose_rust::BackRequested::new(source))
    }

    /// Which gesture, button or key asked. Most screens treat them alike; the source is
    /// there for the one that wants Escape to mean something else.
    pub fn source(&self) -> compose_rust::BackSource {
        self.0.source()
    }

    /// Says the request was acted on, so no outer handler and no platform default sees it.
    pub fn consume(&self) {
        self.0.consume();
    }

    /// Whether a handler consumed it.
    pub fn consumed(&self) -> bool {
        self.0.consumed()
    }
}

/// What the application drew behind a node, seen through it: blurred by `blur_dp`, its
/// saturation multiplied by `saturation` (1 leaves it as it is) and `tint` laid over it,
/// all inside the node's outline.
///
/// The values are the application's and look the same on every design system, where a
/// `material` leaves the look to the design system; on a node with both, this is what is
/// drawn. Only what this application drew is blurred, never the desktop behind the window.
/// Where the Renderer cannot blur, or the reader asked for reduced transparency, the node is
/// painted with `tint` at full opacity, so pick a tint that reads on its own. A `blur_dp` or
/// a `saturation` that is negative or not a number is reported by the Renderer as a
/// protocol error, and the node is painted the same way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backdrop {
    pub blur_dp: f32,
    pub saturation: f32,
    pub tint: Paint,
}

impl Backdrop {
    pub const fn new(blur_dp: f32, saturation: f32, tint: Paint) -> Self {
        Self {
            blur_dp,
            saturation,
            tint,
        }
    }

    /// The modifier this travels as.
    pub const fn to_modifier(self) -> compose_rust::Modifier {
        compose_rust::Modifier::Backdrop {
            blur_dp: self.blur_dp,
            saturation: self.saturation,
            tint: self.tint,
        }
    }

    /// The value of the `backdrop` attribute. An unchanged backdrop compares equal, so it
    /// costs no record after the first frame.
    pub(crate) fn attribute(self) -> AttributeValue {
        AttributeValue::any_value(self)
    }
}

/// The OpenType features a text asks its font for, in order: tabular figures, a ligature
/// left apart, a stylistic set. A feature never changes which font the text is set in; it
/// picks one of the forms the font already has, so text with a type role takes them too.
///
/// Built from [`FontFeature`]s or from `(tag, value)` pairs, such as
/// `[(b"tnum", 1), (b"liga", 0)]`. A node carries at most 16; a longer list is sent as it
/// is, and the Renderer reports it as a protocol error and draws the text without any.
/// An empty list sends nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FontFeatures(Vec<FontFeature>);

impl FontFeatures {
    /// No features: the font's defaults.
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// The features, in the order they were given.
    pub fn as_slice(&self) -> &[FontFeature] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The value of the `font_feature_settings` attribute, or nothing for an empty list.
    pub(crate) fn attribute(self) -> Option<AttributeValue> {
        (!self.0.is_empty()).then(|| AttributeValue::any_value(self))
    }
}

impl From<Vec<FontFeature>> for FontFeatures {
    fn from(features: Vec<FontFeature>) -> Self {
        Self(features)
    }
}

impl From<&[FontFeature]> for FontFeatures {
    fn from(features: &[FontFeature]) -> Self {
        Self(features.to_vec())
    }
}

impl<const N: usize> From<[FontFeature; N]> for FontFeatures {
    fn from(features: [FontFeature; N]) -> Self {
        Self(features.to_vec())
    }
}

impl From<Vec<([u8; 4], u32)>> for FontFeatures {
    fn from(features: Vec<([u8; 4], u32)>) -> Self {
        features.into_iter().collect()
    }
}

impl<const N: usize> From<[([u8; 4], u32); N]> for FontFeatures {
    fn from(features: [([u8; 4], u32); N]) -> Self {
        features.into_iter().collect()
    }
}

impl<const N: usize> From<[(&[u8; 4], u32); N]> for FontFeatures {
    fn from(features: [(&[u8; 4], u32); N]) -> Self {
        features
            .into_iter()
            .map(|(tag, value)| FontFeature::new(tag, value))
            .collect()
    }
}

impl FromIterator<FontFeature> for FontFeatures {
    fn from_iter<I: IntoIterator<Item = FontFeature>>(features: I) -> Self {
        Self(features.into_iter().collect())
    }
}

impl FromIterator<([u8; 4], u32)> for FontFeatures {
    fn from_iter<I: IntoIterator<Item = ([u8; 4], u32)>>(features: I) -> Self {
        Self(
            features
                .into_iter()
                .map(|(tag, value)| FontFeature::new(&tag, value))
                .collect(),
        )
    }
}

/// A handler that is announced to the Renderer only when there is one, so a widget whose
/// screen did not ask for the event costs no record and is never sent it.
fn optional_listener<T: 'static, U: 'static>(
    handler: Option<EventHandler<U>>,
    convert: impl Fn(&T) -> U + 'static,
) -> Option<dioxus_core::ListenerCallback<T>> {
    handler.map(|handler| {
        dioxus_core::ListenerCallback::new(move |event: dioxus_core::Event<T>| {
            handler.call(convert(&event.data()))
        })
    })
}

/// One layer of a container's shadow, as CSS `box-shadow` gives one: an offset, a blur
/// radius and a spread in dp, and a paint whose alpha is the shadow's opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowLayer {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub paint: Paint,
}

impl ShadowLayer {
    pub const fn new(x: f32, y: f32, blur: f32, spread: f32, paint: Paint) -> Self {
        Self {
            x,
            y,
            blur,
            spread,
            paint,
        }
    }
}

/// A shadow list in the order of the modifier chain, which draws a later modifier over an
/// earlier one. Carried as one attribute value and written to one position each.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShadowChain(pub(crate) Vec<compose_rust::Modifier>);

/// The `shadow` attribute of a container from its list, which is in CSS order: the first
/// layer is on top, so the chain gets it last. A list longer than the node can carry keeps
/// the layers that are on top. An empty list sends nothing.
fn shadow_attr(layers: &[ShadowLayer]) -> Option<AttributeValue> {
    if layers.is_empty() {
        return None;
    }
    let chain = layers
        .iter()
        .take(crate::renderer::MAX_SHADOWS)
        .rev()
        .map(|layer| compose_rust::Modifier::Shadow {
            x: layer.x,
            y: layer.y,
            blur: layer.blur,
            spread: layer.spread,
            paint: layer.paint,
        })
        .collect();
    Some(AttributeValue::any_value(ShadowChain(chain)))
}

/// One layer of a node's background image, as CSS draws one `background-image` with its
/// `background-position`, `background-size` and `background-repeat`.
///
/// `x`, `y`, `width` and `height` are the rectangle the paint is laid into, in dp from the
/// node's top left corner: one tile, which a gradient is measured against rather than the
/// node. `repeat` says which ways the tile repeats, and `tile_width` and `tile_height` how
/// far apart the copies are, in dp. The layer is cut to the node's outline, its corners
/// included, and drawn over the `background` colour and under the border.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackgroundLayer {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub paint: Paint,
    pub repeat: compose_rust::BackgroundRepeat,
    pub tile_width: f32,
    pub tile_height: f32,
}

impl BackgroundLayer {
    /// `paint` laid once into the rectangle at `x`, `y`, `width` by `height` dp.
    pub const fn new(paint: Paint, x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
            paint,
            repeat: compose_rust::BackgroundRepeat::NoRepeat,
            tile_width: width,
            tile_height: height,
        }
    }

    /// The same layer repeated as `repeat` says, a copy every rectangle's width and height
    /// as a plain CSS repeat places them.
    pub const fn repeat(mut self, repeat: compose_rust::BackgroundRepeat) -> Self {
        self.repeat = repeat;
        self
    }

    /// The step between copies, in dp, where it is not the rectangle's own size: what CSS
    /// `background-repeat: space` or `round` works out.
    pub const fn step(mut self, tile_width: f32, tile_height: f32) -> Self {
        self.tile_width = tile_width;
        self.tile_height = tile_height;
        self
    }

    /// The modifier this layer is on the wire.
    pub const fn modifier(self) -> compose_rust::Modifier {
        compose_rust::Modifier::BackgroundBrush {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
            paint: self.paint,
            repeat: self.repeat,
            tile_width: self.tile_width,
            tile_height: self.tile_height,
        }
    }
}

/// A background layer list in the order of the modifier chain, the bottom layer first.
/// Carried as one attribute value and written to one position each.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BackgroundChain(pub(crate) Vec<compose_rust::Modifier>);

/// The chain for a list of layers in CSS order, the first on top. A list longer than a node
/// can carry keeps the layers on top.
pub(crate) fn background_chain(layers: &[BackgroundLayer]) -> BackgroundChain {
    BackgroundChain(
        layers
            .iter()
            .take(crate::renderer::MAX_BACKGROUND_LAYERS)
            .rev()
            .map(|layer| layer.modifier())
            .collect(),
    )
}

/// The `background_brush` attribute of a widget from its list, in CSS order. An empty list
/// sends nothing.
fn background_attr(layers: &[BackgroundLayer]) -> Option<AttributeValue> {
    if layers.is_empty() {
        return None;
    }
    Some(AttributeValue::any_value(background_chain(layers)))
}

/// A role that was not set is tag 0, which means "not sent". The Renderer
/// never sees a zero role, so it never has to guess what an unset role meant.
fn role(value: Option<impl Into<u16>>) -> i64 {
    value.map_or(0, |value| i64::from(value.into()))
}

/// A Modifier value that was not set sends nothing at all, rather than a zero. No padding
/// and a padding of zero look the same on screen, but only one of them should cost a
/// mutation on every frame the widget appears in.
fn opt_dp(value: Option<f32>) -> Option<f64> {
    value.map(f64::from)
}

fn opt_role(value: Option<impl Into<u16>>) -> Option<i64> {
    value.map(|value| i64::from(value.into()))
}

fn opt_paint(value: Option<Paint>) -> Option<i64> {
    value.map(|paint| paint.to_bits() as i64)
}

fn dp(value: Option<f32>) -> f64 {
    f64::from(value.unwrap_or(0.0))
}

fn opt_press_feedback(value: Option<(f32, f32)>) -> Option<AttributeValue> {
    value.map(AttributeValue::any_value)
}

/// The bounds a node's size is kept within, in dp, as Compose's `sizeIn` takes them. A
/// bound left out does not constrain, so `SizeIn::default()` changes nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SizeIn {
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub min_height: Option<f32>,
    pub max_height: Option<f32>,
}

impl SizeIn {
    /// No bounds at all.
    pub const fn new() -> Self {
        Self {
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
        }
    }

    pub const fn min_width(mut self, dp: f32) -> Self {
        self.min_width = Some(dp);
        self
    }

    pub const fn max_width(mut self, dp: f32) -> Self {
        self.max_width = Some(dp);
        self
    }

    pub const fn min_height(mut self, dp: f32) -> Self {
        self.min_height = Some(dp);
        self
    }

    pub const fn max_height(mut self, dp: f32) -> Self {
        self.max_height = Some(dp);
        self
    }

    /// The modifier this travels as. A bound left out crosses as NaN, which the Renderer
    /// reads as unconstrained.
    pub fn to_modifier(&self) -> compose_rust::Modifier {
        let bound = |value: Option<f32>| value.unwrap_or(f32::NAN);
        compose_rust::Modifier::SizeIn {
            min_width: bound(self.min_width),
            max_width: bound(self.max_width),
            min_height: bound(self.min_height),
            max_height: bound(self.max_height),
        }
    }

    /// The value of the `size_in` attribute. The bounds travel as themselves rather than
    /// as the modifier, so an unchanged set compares equal: a bound left out is NaN in the
    /// modifier, and NaN never equals itself.
    pub(crate) fn attribute(self) -> AttributeValue {
        AttributeValue::any_value(self)
    }
}

/// The `aspect_ratio` attribute: the width over the height, and whether the height's
/// constraints are tried before the width's. Nothing when no ratio is given.
fn aspect_ratio_attr(
    ratio: Option<f32>,
    match_height_constraints_first: bool,
) -> Option<AttributeValue> {
    ratio.map(|ratio| {
        AttributeValue::any_value(compose_rust::Modifier::AspectRatio {
            ratio,
            match_height_constraints_first,
        })
    })
}

/// Discrete pointer gesture handlers on a widget, merged into the node's single
/// `pointer_kinds` mask and `on_pointer` callback so no extra wire properties are needed.
#[derive(Clone, Copy, Default)]
struct PointerGestures {
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    on_long_press: Option<EventHandler<PointerEvent>>,
    on_context_menu: Option<EventHandler<PointerEvent>>,
    on_drag_start: Option<EventHandler<PointerEvent>>,
    on_drag_move: Option<EventHandler<PointerEvent>>,
    on_drag_end: Option<EventHandler<PointerEvent>>,
    on_scroll: Option<EventHandler<PointerEvent>>,
}

impl PointerGestures {
    /// Combined `pointer_kinds` bitmask from an explicit `pointer_kinds` prop and every
    /// discrete gesture handler that is set. Returns `None` when nothing is subscribed.
    fn kinds(&self, explicit: Option<PointerKinds>) -> Option<i64> {
        let mut mask = explicit.unwrap_or(PointerKinds::NONE);
        if self.on_pointer_enter.is_some() {
            mask = mask.union(PointerKinds::ENTER);
        }
        if self.on_pointer_leave.is_some() {
            mask = mask.union(PointerKinds::LEAVE);
        }
        if self.on_pointer_move.is_some() {
            mask = mask.union(PointerKinds::MOVE);
        }
        if self.on_long_press.is_some() {
            mask = mask.union(PointerKinds::DOWN);
        }
        if self.on_context_menu.is_some() {
            mask = mask.union(PointerKinds::CONTEXT_MENU);
        }
        if self.on_drag_start.is_some() {
            mask = mask.union(PointerKinds::DOWN);
        }
        if self.on_drag_move.is_some() {
            mask = mask.union(PointerKinds::MOVE);
        }
        if self.on_drag_end.is_some() {
            mask = mask.union(PointerKinds::UP).union(PointerKinds::CANCEL);
        }
        if self.on_scroll.is_some() {
            mask = mask.union(PointerKinds::WHEEL);
        }
        (mask != PointerKinds::NONE).then(|| i64::from(mask.bits()))
    }

    /// Routes an incoming pointer event to matching discrete gesture handlers and then to
    /// the widget's general `on_pointer` handler.
    fn dispatch(&self, on_pointer: EventHandler<PointerEvent>, event: PointerEvent) {
        use compose_rust::schema::PointerKind;
        match event.kind() {
            PointerKind::Enter => {
                if let Some(handler) = self.on_pointer_enter {
                    handler.call(event.clone());
                }
            }
            PointerKind::Leave => {
                if let Some(handler) = self.on_pointer_leave {
                    handler.call(event.clone());
                }
            }
            PointerKind::Move => {
                if let Some(handler) = self.on_pointer_move {
                    handler.call(event.clone());
                }
                if let Some(handler) = self.on_drag_move {
                    handler.call(event.clone());
                }
            }
            PointerKind::Down => {
                if let Some(handler) = self.on_long_press {
                    handler.call(event.clone());
                }
                if let Some(handler) = self.on_drag_start {
                    handler.call(event.clone());
                }
            }
            PointerKind::Up | PointerKind::Cancel => {
                if let Some(handler) = self.on_drag_end {
                    handler.call(event.clone());
                }
            }
            PointerKind::Wheel => {
                if let Some(handler) = self.on_scroll {
                    handler.call(event.clone());
                }
            }
            PointerKind::ContextMenu => {
                if let Some(handler) = self.on_context_menu {
                    handler.call(event.clone());
                }
            }
        }
        on_pointer.call(event);
    }
}

/// A box that places each child where the Host already put it, for a screen whose layout
/// was computed before it got here, such as an HTML page laid out by a CSS engine.
///
/// Every property is the box's own place and decoration, in CSS's terms: `offset` from the
/// box it is in, `required_size` whatever that box allows, a border and a radius for each
/// side and corner in CSS order (top, right, bottom, left and top left, top right, bottom
/// right, bottom left), one `box-shadow`, `overflow: hidden` and `opacity`. A child is
/// placed by giving it its own `offset`, which for anything but another `AbsoluteBox`
/// means wrapping it in one. Equal sides and equal corners go out as the ordinary border
/// and shape records.
#[component]
pub fn AbsoluteBox(
    #[props(default)] match_parent_size: bool,
    #[props(default)] window_drag: Option<bool>,
    #[props(default)] press_feedback: Option<(f32, f32)>,
    #[props(default)] offset: Option<(f32, f32)>,
    #[props(default)] required_size: Option<(f32, f32)>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] border: Option<([f32; 4], [Paint; 4])>,
    #[props(default)] corners: Option<[f32; 4]>,
    /// x and y offset, blur, spread and paint, as CSS `box-shadow` takes them.
    #[props(default)]
    shadow: Option<(f32, f32, f32, f32, Paint)>,
    #[props(default)] clip: bool,
    #[props(default)] alpha: Option<f32>,
    /// CSS `matrix(a, b, c, d, e, f)`, with `e` and `f` in dp. Drawn without moving the
    /// layout, and a pointer is tested against the shape that is drawn.
    #[props(default)]
    transform: Option<(f32, f32, f32, f32, f32, f32)>,
    /// The point the transform turns about, as a fraction of the box's size. The middle,
    /// as in CSS, when it is not given.
    #[props(default)]
    transform_origin: Option<(f32, f32)>,
    /// CSS `matrix3d(...)`: sixteen values in column-major order, translations in dp, with
    /// any perspective already folded in, and whether the box is hidden while its back is
    /// turned to the viewer (`backface-visibility: hidden`). It turns about
    /// `transform_origin` and takes the place of `transform`.
    #[props(default)]
    transform_3d: Option<([f32; 16], bool)>,
    /// How the rounded corners curve, from 0 (a circular arc) to 1 (the smoothest curve).
    #[props(default)]
    corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    /// What the box is to assistive technology.
    #[props(default)]
    semantics: Option<Semantics>,
    /// The name assistive technology reads for the box.
    #[props(into, default)]
    accessible_name: Option<String>,
    /// The name an `active_descendant` elsewhere uses for this node.
    #[props(into, default)]
    descendant_key: Option<String>,
    /// The `descendant_key` of the option this node's keys point at while the
    /// focus stays here, as `aria-activedescendant` does on a page.
    #[props(into, default)]
    active_descendant: Option<String>,
    /// Compose's `graphicsLayer`: a rotation, a scale, a translation and an opacity, drawn
    /// as a `Transform` and an `Alpha`. It takes the place of `transform` and `alpha`.
    #[props(default)]
    graphics_layer: Option<compose_rust::GraphicsLayer>,
    /// An opacity the Renderer animates to, from `animate_float_as_state`. It takes the
    /// place of `alpha`.
    #[props(default)]
    animated_alpha: Option<crate::hooks::Animated<f32>>,
    /// A background the Renderer animates to, from `animate_color_as_state`. It takes the
    /// place of `background`.
    #[props(default)]
    animated_background: Option<crate::hooks::Animated<Paint>>,
    /// A translation the Renderer animates to, from `animate_offset_as_state`. It takes the
    /// place of `transform` and `graphics_layer`.
    #[props(default)]
    animated_offset: Option<crate::hooks::Animated<(f32, f32)>>,
    children: Element,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
    /// Makes the node respond to a press. Left out, nothing is written for it and it takes
    /// no press. What a press looks like is the design system's, and press feedback for
    /// these nodes is not drawn yet (tracked as compose-rust #305).
    #[props(default)]
    on_click: Option<EventHandler<()>>,
    /// The factor an HTML island is drawn at, on the island's root: the Renderer draws what
    /// is inside at its density times this, with no font scale of its own. Left out, the
    /// box draws its children as the widgets around it are drawn.
    #[props(default)]
    island_zoom: Option<f32>,
) -> Element {
    use compose_rust::Modifier;
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    let (origin_x, origin_y) = transform_origin.unwrap_or((0.5, 0.5));
    // An animated value takes the place of the plain one in the same slot, and a graphics
    // layer takes the place of a bare transform and opacity.
    let background = if animated_background.is_some() {
        None
    } else {
        opt_paint(background)
    };
    let alpha = if animated_alpha.is_some() {
        None
    } else {
        opt_dp(graphics_layer.map(|layer| layer.alpha).or(alpha))
    };
    let transform_3d = transform_3d.map(|(m, backface_hidden)| {
        AttributeValue::any_value(Modifier::Transform3D {
            m,
            origin_x,
            origin_y,
            backface_hidden,
        })
    });
    let transform = if animated_offset.is_some() || transform_3d.is_some() {
        None
    } else if let Some(layer) = graphics_layer {
        Some(AttributeValue::any_value(layer.transform()))
    } else {
        transform.map(|(a, b, c, d, e, f)| {
            AttributeValue::any_value(Modifier::Transform {
                a,
                b,
                c,
                d,
                e,
                f,
                origin_x,
                origin_y,
            })
        })
    };
    rsx! {
        absolutebox {
            match_parent_size: match_parent_size.then_some(true),
            window_drag,
            press_feedback: opt_press_feedback(press_feedback),
            island_zoom: island_zoom.map(f64::from),
            cursor: opt_role(cursor),
            user_select: opt_role(user_select),
            pointer_kinds: pointer_gestures.kinds(pointer_kinds),
            onclickable: on_click.map(|handler| dioxus_core::ListenerCallback::new(move |_: dioxus_core::Event<()>| handler.call(()))),
            onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
            offset: offset.map(|(x, y)| AttributeValue::any_value(Modifier::Offset { x, y })),
            required_size: required_size.map(|(width, height)| {
                AttributeValue::any_value(Modifier::RequiredSize { width, height })
            }),
            background,
            border_each: border.map(|(widths, paints)| {
                AttributeValue::any_value(Modifier::border_sides(widths, paints))
            }),
            corner_each: corners.map(|radii| AttributeValue::any_value(Modifier::corner_radii(radii))),
            shadow: shadow.map(|(x, y, blur, spread, paint)| {
                AttributeValue::any_value(Modifier::Shadow { x, y, blur, spread, paint })
            }),
            clip: clip.then_some(true),
            alpha,
            transform,
            transform_3d,
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            animated_alpha: animated_alpha.map(AttributeValue::any_value),
            animated_background: animated_background.map(AttributeValue::any_value),
            animated_offset: animated_offset.map(AttributeValue::any_value),
            {children}
        }
    }
}

#[component]
pub fn Column(
    #[props(default)] match_parent_size: bool,
    #[props(default)] window_drag: Option<bool>,
    #[props(default)] press_feedback: Option<(f32, f32)>,
    /// Asks the Renderer to report this node's measured size, under the name a
    /// screen gave it with `use_node_size`. Nothing is measured without it.
    #[props(default)]
    observe_size: Option<i64>,
    /// How important this node's changes are. The curve and the length are the design
    /// system's answer to that, and are never sent from here.
    #[props(default)]
    motion: Option<MotionRole>,
    /// What this node's surface is made of. Blur on the systems that blur, a lifted tone
    /// on the ones that lift, a flat fill on the rest.
    #[props(default)]
    material: Option<MaterialRole>,
    /// Called once when this node's size motion comes to rest, with the size it settled at
    /// in dp. The node needs a `motion` role for its size to move. Left out, the Renderer
    /// attaches nothing to the motion.
    #[props(default)]
    on_motion_finished: Option<EventHandler<MotionFinished>>,
    /// Called with a request to go back that no open overlay and no focused control
    /// took. The innermost container with a handler hears it first; calling `consume`
    /// on it stops it there, and leaving it lets the next container out hear it. Left
    /// out, nothing is announced and the request passes this container by.
    #[props(default)]
    on_back_requested: Option<EventHandler<BackRequest>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    /// Background images over the `background` colour, in CSS order: the first is on top.
    /// A node carries up to four; a longer list keeps the four on top. An empty list sends
    /// nothing.
    #[props(default)]
    background_brush: Vec<BackgroundLayer>,
    /// Shadows cast behind the node, in CSS order: the first is on top. Each follows the
    /// node's corner radius. An empty list casts none.
    #[props(default)]
    shadow: Vec<ShadowLayer>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] arrangement: Option<Arrangement>,
    #[props(default)] spacing: Option<f32>,
    #[props(default)] space_role: Option<SpaceRole>,
    #[props(default)] alignment: Option<Alignment>,
    /// Makes this layout a group of the `RadioButton`s inside it. The group is one stop for
    /// Tab, on the selected button or the first, the arrow keys move focus along its
    /// buttons, wrapping at the ends, and each one they land on reports `on_change(true)`
    /// once, as a click would. Which button is selected stays the application's to decide.
    /// Assistive technology hears the layout as a radio group. Left out, it is no group and
    /// nothing is sent.
    #[props(default)]
    radio_group: bool,
    children: Element,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
    /// Makes the node respond to a press. Left out, nothing is written for it and it takes
    /// no press. What a press looks like is the design system's, and press feedback for
    /// these nodes is not drawn yet (tracked as compose-rust #305).
    #[props(default)]
    on_click: Option<EventHandler<()>>,
    /// The `RestoreKey` of the window to open when this node is torn off by dragging.
    #[props(into, default)]
    tear_off_key: Option<String>,
    /// Called when a torn-off window is dragged over or dropped onto this node.
    #[props(default)]
    on_window_drag_over: Option<EventHandler<compose_rust::WindowDragOver>>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
    /// Called with what the input method gives this node while it is focused:
    /// compositions starting, changing and ending, and text committed without one. Giving
    /// a handler is what makes the node take platform text input, for a container that
    /// draws its own text.
    #[props(default)]
    on_text_input: Option<EventHandler<TextInput>>,
    /// Where the node draws its caret, `[x, y, width, height]` in dp from its top left,
    /// so the input method puts its candidate window there. Left out, the node's own
    /// rectangle is used.
    #[props(default)]
    text_input_caret: Option<[f32; 4]>,
) -> Element {
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    rsx! {
        column {
            ontextinput: optional_listener(on_text_input, TextInput::clone),
            text_input_caret: text_input_caret.map(|caret| {
                let bytes = caret.iter().flat_map(|value| value.to_le_bytes()).collect();
                AttributeValue::any_value(crate::renderer::PropertyBytes(bytes))
            }),
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onbackrequested: optional_listener(on_back_requested, BackRequest::clone),
            onmotionfinished: optional_listener(on_motion_finished, |size: &MotionFinished| *size),
            match_parent_size: match_parent_size.then_some(true),
            window_drag,
            press_feedback: opt_press_feedback(press_feedback),
            cursor: opt_role(cursor),
            user_select: opt_role(user_select),
            pointer_kinds: pointer_gestures.kinds(pointer_kinds),
            onclickable: on_click.map(|handler| dioxus_core::ListenerCallback::new(move |_: dioxus_core::Event<()>| handler.call(()))),
            onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
            tear_off_key,
            onwindowdragover: on_window_drag_over.map(|handler| {
                dioxus_core::ListenerCallback::new(
                    move |event: dioxus_core::Event<compose_rust::WindowDragOver>| {
                        handler.call(*event.data())
                    },
                )
            }),
            observe_size,
            motion: opt_role(motion),
            material: opt_role(material),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            background_brush: background_attr(&background_brush),
            shadow: shadow_attr(&shadow),
            fill_max_width,
            fill_max_height,
            arrangement: role(arrangement),
            spacing: dp(spacing),
            space_role: role(space_role),
            alignment: role(alignment),
            radio_group: radio_group.then_some(true),
            {children}
        }
    }
}

#[component]
pub fn Row(
    #[props(default)] match_parent_size: bool,
    #[props(default)] window_drag: Option<bool>,
    #[props(default)] press_feedback: Option<(f32, f32)>,
    /// Asks the Renderer to report this node's measured size, under the name a
    /// screen gave it with `use_node_size`. Nothing is measured without it.
    #[props(default)]
    observe_size: Option<i64>,
    /// How important this node's changes are. The curve and the length are the design
    /// system's answer to that, and are never sent from here.
    #[props(default)]
    motion: Option<MotionRole>,
    /// What this node's surface is made of. Blur on the systems that blur, a lifted tone
    /// on the ones that lift, a flat fill on the rest.
    #[props(default)]
    material: Option<MaterialRole>,
    /// Called once when this node's size motion comes to rest, with the size it settled at
    /// in dp. The node needs a `motion` role for its size to move. Left out, the Renderer
    /// attaches nothing to the motion.
    #[props(default)]
    on_motion_finished: Option<EventHandler<MotionFinished>>,
    /// Called with a request to go back that no open overlay and no focused control
    /// took. The innermost container with a handler hears it first; calling `consume`
    /// on it stops it there, and leaving it lets the next container out hear it. Left
    /// out, nothing is announced and the request passes this container by.
    #[props(default)]
    on_back_requested: Option<EventHandler<BackRequest>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    /// Background images over the `background` colour, in CSS order: the first is on top.
    /// A node carries up to four; a longer list keeps the four on top. An empty list sends
    /// nothing.
    #[props(default)]
    background_brush: Vec<BackgroundLayer>,
    /// Shadows cast behind the node, in CSS order: the first is on top. Each follows the
    /// node's corner radius. An empty list casts none.
    #[props(default)]
    shadow: Vec<ShadowLayer>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] arrangement: Option<Arrangement>,
    #[props(default)] spacing: Option<f32>,
    #[props(default)] space_role: Option<SpaceRole>,
    #[props(default)] alignment: Option<Alignment>,
    /// Makes this layout a group of the `RadioButton`s inside it. The group is one stop for
    /// Tab, on the selected button or the first, the arrow keys move focus along its
    /// buttons, wrapping at the ends, and each one they land on reports `on_change(true)`
    /// once, as a click would. Which button is selected stays the application's to decide.
    /// Assistive technology hears the layout as a radio group. Left out, it is no group and
    /// nothing is sent.
    #[props(default)]
    radio_group: bool,
    children: Element,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
    /// Makes the node respond to a press. Left out, nothing is written for it and it takes
    /// no press. What a press looks like is the design system's, and press feedback for
    /// these nodes is not drawn yet (tracked as compose-rust #305).
    #[props(default)]
    on_click: Option<EventHandler<()>>,
    /// The `RestoreKey` of the window to open when this node is torn off by dragging.
    #[props(into, default)]
    tear_off_key: Option<String>,
    /// Called when a torn-off window is dragged over or dropped onto this node.
    #[props(default)]
    on_window_drag_over: Option<EventHandler<compose_rust::WindowDragOver>>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
    /// Called with what the input method gives this node while it is focused:
    /// compositions starting, changing and ending, and text committed without one. Giving
    /// a handler is what makes the node take platform text input, for a container that
    /// draws its own text.
    #[props(default)]
    on_text_input: Option<EventHandler<TextInput>>,
    /// Where the node draws its caret, `[x, y, width, height]` in dp from its top left,
    /// so the input method puts its candidate window there. Left out, the node's own
    /// rectangle is used.
    #[props(default)]
    text_input_caret: Option<[f32; 4]>,
) -> Element {
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    rsx! {
        row {
            ontextinput: optional_listener(on_text_input, TextInput::clone),
            text_input_caret: text_input_caret.map(|caret| {
                let bytes = caret.iter().flat_map(|value| value.to_le_bytes()).collect();
                AttributeValue::any_value(crate::renderer::PropertyBytes(bytes))
            }),
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onbackrequested: optional_listener(on_back_requested, BackRequest::clone),
            onmotionfinished: optional_listener(on_motion_finished, |size: &MotionFinished| *size),
            match_parent_size: match_parent_size.then_some(true),
            window_drag,
            press_feedback: opt_press_feedback(press_feedback),
            cursor: opt_role(cursor),
            user_select: opt_role(user_select),
            pointer_kinds: pointer_gestures.kinds(pointer_kinds),
            onclickable: on_click.map(|handler| dioxus_core::ListenerCallback::new(move |_: dioxus_core::Event<()>| handler.call(()))),
            onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
            tear_off_key,
            onwindowdragover: on_window_drag_over.map(|handler| {
                dioxus_core::ListenerCallback::new(
                    move |event: dioxus_core::Event<compose_rust::WindowDragOver>| {
                        handler.call(*event.data())
                    },
                )
            }),
            observe_size,
            motion: opt_role(motion),
            material: opt_role(material),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            background_brush: background_attr(&background_brush),
            shadow: shadow_attr(&shadow),
            fill_max_width,
            fill_max_height,
            arrangement: role(arrangement),
            spacing: dp(spacing),
            space_role: role(space_role),
            alignment: role(alignment),
            radio_group: radio_group.then_some(true),
            {children}
        }
    }
}

/// A row that wraps, Compose's `FlowRow`. Each child is measured at its own width and
/// placed after the one before it; a child that does not fit in what is left of the line
/// starts the next one, and a child wider than the whole line has the line to itself.
///
/// Every property is left to the Renderer's default when it is not given: no gaps, lines
/// that start at the start, children at the top of their line, and no limit on how many
/// share one.
#[component]
pub fn FlowRow(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// The gap between two children on the same line, in dp.
    #[props(default)]
    horizontal_spacing: Option<f32>,
    /// The gap between two lines, in dp.
    #[props(default)]
    vertical_spacing: Option<f32>,
    /// Where the children of a line sit along it when they do not fill it.
    #[props(default)]
    horizontal_alignment: Option<HorizontalAlignment>,
    /// Where a child sits inside the height of its line.
    #[props(default)]
    vertical_alignment: Option<VerticalAlignment>,
    /// The most children one line holds, even when more would fit.
    #[props(default)]
    max_items_in_each_row: Option<u32>,
    children: Element,
) -> Element {
    rsx! {
        flowrow {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            horizontal_spacing: opt_dp(horizontal_spacing),
            vertical_spacing: opt_dp(vertical_spacing),
            horizontal_alignment: opt_role(horizontal_alignment),
            vertical_alignment: opt_role(vertical_alignment),
            max_items_in_each_row: max_items_in_each_row.map(i64::from),
            {children}
        }
    }
}

#[component]
pub fn ComposeBox(
    #[props(default)] match_parent_size: bool,
    #[props(default)] window_drag: Option<bool>,
    #[props(default)] press_feedback: Option<(f32, f32)>,
    /// Asks the Renderer to report this node's measured size, under the name a
    /// screen gave it with `use_node_size`. Nothing is measured without it.
    #[props(default)]
    observe_size: Option<i64>,
    /// How important this node's changes are. The curve and the length are the design
    /// system's answer to that, and are never sent from here.
    #[props(default)]
    motion: Option<MotionRole>,
    /// What this node's surface is made of. Blur on the systems that blur, a lifted tone
    /// on the ones that lift, a flat fill on the rest.
    #[props(default)]
    material: Option<MaterialRole>,
    /// Called once when this node's size motion comes to rest, with the size it settled at
    /// in dp. The node needs a `motion` role for its size to move. Left out, the Renderer
    /// attaches nothing to the motion.
    #[props(default)]
    on_motion_finished: Option<EventHandler<MotionFinished>>,
    /// Called with a request to go back that no open overlay and no focused control
    /// took. The innermost container with a handler hears it first; calling `consume`
    /// on it stops it there, and leaving it lets the next container out hear it. Left
    /// out, nothing is announced and the request passes this container by.
    #[props(default)]
    on_back_requested: Option<EventHandler<BackRequest>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    /// Background images over the `background` colour, in CSS order: the first is on top.
    /// A node carries up to four; a longer list keeps the four on top. An empty list sends
    /// nothing.
    #[props(default)]
    background_brush: Vec<BackgroundLayer>,
    /// Shadows cast behind the node, in CSS order: the first is on top. Each follows the
    /// node's corner radius. An empty list casts none.
    #[props(default)]
    shadow: Vec<ShadowLayer>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] alignment: Option<Alignment>,
    children: Element,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
    /// Makes the node respond to a press. Left out, nothing is written for it and it takes
    /// no press. What a press looks like is the design system's, and press feedback for
    /// these nodes is not drawn yet (tracked as compose-rust #305).
    #[props(default)]
    on_click: Option<EventHandler<()>>,
    /// The `RestoreKey` of the window to open when this node is torn off by dragging.
    #[props(into, default)]
    tear_off_key: Option<String>,
    /// Called when a torn-off window is dragged over or dropped onto this node.
    #[props(default)]
    on_window_drag_over: Option<EventHandler<compose_rust::WindowDragOver>>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
    /// Called with what the input method gives this node while it is focused:
    /// compositions starting, changing and ending, and text committed without one. Giving
    /// a handler is what makes the node take platform text input, for a container that
    /// draws its own text.
    #[props(default)]
    on_text_input: Option<EventHandler<TextInput>>,
    /// Where the node draws its caret, `[x, y, width, height]` in dp from its top left,
    /// so the input method puts its candidate window there. Left out, the node's own
    /// rectangle is used.
    #[props(default)]
    text_input_caret: Option<[f32; 4]>,
) -> Element {
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    rsx! {
        composebox {
            ontextinput: optional_listener(on_text_input, TextInput::clone),
            text_input_caret: text_input_caret.map(|caret| {
                let bytes = caret.iter().flat_map(|value| value.to_le_bytes()).collect();
                AttributeValue::any_value(crate::renderer::PropertyBytes(bytes))
            }),
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onbackrequested: optional_listener(on_back_requested, BackRequest::clone),
            onmotionfinished: optional_listener(on_motion_finished, |size: &MotionFinished| *size),
            match_parent_size: match_parent_size.then_some(true),
            window_drag,
            press_feedback: opt_press_feedback(press_feedback),
            cursor: opt_role(cursor),
            user_select: opt_role(user_select),
            pointer_kinds: pointer_gestures.kinds(pointer_kinds),
            onclickable: on_click.map(|handler| dioxus_core::ListenerCallback::new(move |_: dioxus_core::Event<()>| handler.call(()))),
            onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
            tear_off_key,
            onwindowdragover: on_window_drag_over.map(|handler| {
                dioxus_core::ListenerCallback::new(
                    move |event: dioxus_core::Event<compose_rust::WindowDragOver>| {
                        handler.call(*event.data())
                    },
                )
            }),
            observe_size,
            motion: opt_role(motion),
            material: opt_role(material),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            background_brush: background_attr(&background_brush),
            shadow: shadow_attr(&shadow),
            fill_max_width,
            fill_max_height,
            alignment: role(alignment),
            {children}
        }
    }
}

/// The whole content with a vertical scroll attached. The scroll position is the
/// Renderer's, like focus and animation state, so scrolling never reaches the Host.
#[component]
pub fn ScrollColumn(
    /// Called with where the container is, at most once a frame while it scrolls and once
    /// more when it comes to rest. Left out, the Renderer is not asked to report it.
    #[props(default)]
    on_scroll_changed: Option<EventHandler<ScrollChange>>,
    #[props(default)] match_parent_size: bool,
    #[props(default)] window_drag: Option<bool>,
    #[props(default)] press_feedback: Option<(f32, f32)>,
    /// Where a fling comes to rest: `Snap::ItemStart` stops it with a child at the start of
    /// the visible area, like CSS `scroll-snap-align: start`. Left out, it scrolls freely.
    #[props(default)]
    snap: Option<Snap>,
    /// How the scrollbar is drawn: `Thin`, or `None` for no bar at all, with scrolling
    /// as it was. Left out, the design system's bar.
    #[props(default)]
    scrollbar_width: Option<compose_rust::schema::ScrollbarWidth>,
    /// Called with a request to go back that no open overlay and no focused control
    /// took. The innermost container with a handler hears it first; calling `consume`
    /// on it stops it there, and leaving it lets the next container out hear it. Left
    /// out, nothing is announced and the request passes this container by.
    #[props(default)]
    on_back_requested: Option<EventHandler<BackRequest>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    children: Element,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
) -> Element {
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    rsx! {
        scrollcolumn {
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onbackrequested: optional_listener(on_back_requested, BackRequest::clone),
            snap: opt_role(snap.filter(|snap| *snap != Snap::None)),
            scrollbar_width: opt_role(
                scrollbar_width.filter(|width| *width != compose_rust::schema::ScrollbarWidth::Auto),
            ),
            onscrollchanged: optional_listener(on_scroll_changed, |change: &ScrollChange| *change),
            match_parent_size: match_parent_size.then_some(true),
            window_drag,
            press_feedback: opt_press_feedback(press_feedback),
            cursor: opt_role(cursor),
            user_select: opt_role(user_select),
            pointer_kinds: pointer_gestures.kinds(pointer_kinds),
            onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            {children}
        }
    }
}

/// The whole content with a horizontal scroll attached: a [`ScrollColumn`] on its side.
/// Every child is materialised, so a long horizontal list belongs in a [`LazyRow`]. The
/// scroll position is the Renderer's, so scrolling never reaches the Host.
#[component]
pub fn ScrollRow(
    /// Called with where the container is, at most once a frame while it scrolls and once
    /// more when it comes to rest. Left out, the Renderer is not asked to report it.
    #[props(default)]
    on_scroll_changed: Option<EventHandler<ScrollChange>>,
    #[props(default)] match_parent_size: bool,
    #[props(default)] window_drag: Option<bool>,
    #[props(default)] press_feedback: Option<(f32, f32)>,
    /// Where a fling comes to rest: `Snap::ItemStart` stops it with a child at the start of
    /// the visible area, like CSS `scroll-snap-align: start`. Left out, it scrolls freely.
    #[props(default)]
    snap: Option<Snap>,
    /// How the scrollbar is drawn: `Thin`, or `None` for no bar at all, with scrolling
    /// as it was. Left out, the design system's bar.
    #[props(default)]
    scrollbar_width: Option<compose_rust::schema::ScrollbarWidth>,
    /// Called with a request to go back that no open overlay and no focused control
    /// took. The innermost container with a handler hears it first; calling `consume`
    /// on it stops it there, and leaving it lets the next container out hear it. Left
    /// out, nothing is announced and the request passes this container by.
    #[props(default)]
    on_back_requested: Option<EventHandler<BackRequest>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    children: Element,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
) -> Element {
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    rsx! {
        scrollrow {
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onbackrequested: optional_listener(on_back_requested, BackRequest::clone),
            snap: opt_role(snap.filter(|snap| *snap != Snap::None)),
            scrollbar_width: opt_role(
                scrollbar_width.filter(|width| *width != compose_rust::schema::ScrollbarWidth::Auto),
            ),
            onscrollchanged: optional_listener(on_scroll_changed, |change: &ScrollChange| *change),
            match_parent_size: match_parent_size.then_some(true),
            window_drag,
            press_feedback: opt_press_feedback(press_feedback),
            cursor: opt_role(cursor),
            user_select: opt_role(user_select),
            pointer_kinds: pointer_gestures.kinds(pointer_kinds),
            onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            {children}
        }
    }
}

/// `type_role` alone takes the design system's size, weight, line height and letter
/// spacing. Each override replaces one axis and costs one `SetProp`, so changing the font
/// size does not resend the rest of the text's styling.
#[component]
pub fn Text(
    #[props(default)] match_parent_size: bool,
    #[props(default)] window_drag: Option<bool>,
    #[props(default)] press_feedback: Option<(f32, f32)>,
    /// The OpenType features the text asks its font for, such as tabular figures. Taken
    /// with or without a type role. Left out, or empty, nothing is sent.
    #[props(into, default)]
    font_feature_settings: FontFeatures,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// Runs of different treatment inside [text]: a bold phrase, a link, a piece of
    /// code. Left out, the widget travels exactly as it did before runs existed.
    #[props(default)]
    spans: compose_rust::spans::TextSpans,
    #[props(into)] text: String,
    #[props(default)] type_role: Option<TypeRole>,
    #[props(default)] font_size: Option<f32>,
    #[props(default)] font_weight: Option<u16>,
    #[props(default)] line_height: Option<f32>,
    /// The line height as a multiple of the font size, as CSS's unitless `line-height`.
    /// Where both this and `line_height` are set, this one is used. Left out, nothing is
    /// sent.
    #[props(default)]
    line_height_em: Option<f32>,
    #[props(default)] letter_spacing: Option<f32>,
    #[props(default)] color: Option<Paint>,
    #[props(default)] text_align: Option<TextAlign>,
    #[props(default)] max_lines: Option<u32>,
    #[props(default)] overflow: Option<TextOverflow>,
    /// The fonts to try, in order, for text whose `type_role` is `TypeRole::None`. Text
    /// with a role is set in the theme's font whatever this says.
    #[props(default)]
    font: compose_rust::fonts::FontRefs,
    /// Where a line may break: CSS `word-break`.
    #[props(default)]
    word_break: Option<WordBreak>,
    /// Whether a word too long for its line may be broken inside: CSS `overflow-wrap`.
    #[props(default)]
    overflow_wrap: Option<OverflowWrap>,
    /// How many spaces apart the tab stops are. Left out, eight.
    #[props(default)]
    tab_size: Option<u8>,
    /// The sizes are CSS pixels, which the system's font scale does not enlarge.
    #[props(default)]
    absolute_size: bool,
    /// Whether lines wrap at the width they are given. `false` is CSS `nowrap` and `pre`.
    #[props(default = true)]
    soft_wrap: bool,
    /// Says this string usually grows at the end, the way a reply arriving token by token
    /// does. While it only grows, the Renderer is sent the new tail rather than the whole
    /// string again. Any other change is sent whole, so this never changes what is shown.
    #[props(default)]
    streaming: bool,
    /// Called with a link run's value when that run is pressed. The value is whatever the
    /// run's `on_click` named it, so one handler can tell several links apart. Without a
    /// handler a press on a link run does nothing.
    #[props(default)]
    on_link: Option<EventHandler<u64>>,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
) -> Element {
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    // Worked out before the element, because the run list travels twice: its records as
    // `spans` and its font table as `span_fonts`, and only one of them can take it.
    let span_fonts = (spans.font_entry_count() > 0)
        .then(|| AttributeValue::any_value(crate::renderer::SpanFontTable(spans.clone())));
    // The OpenType features each run names travel beside the runs the same way, and only
    // a text whose runs name some carries them at all.
    // The sizes and letter spacing its runs set for themselves, beside the runs.
    let span_metrics = (spans.metrics_entry_count() > 0)
        .then(|| AttributeValue::any_value(crate::renderer::SpanMetricsTable(spans.clone())));
    let span_font_features = (spans.feature_entry_count() > 0)
        .then(|| AttributeValue::any_value(crate::renderer::SpanFeatureTable(spans.clone())));
    let spans = (!spans.is_empty()).then(|| AttributeValue::any_value(spans));
    let font = (!font.is_empty()).then(|| AttributeValue::any_value(font));
    let text: dioxus_core::AttributeValue = if streaming {
        dioxus_core::AttributeValue::any_value(crate::renderer::GrowingText(text))
    } else {
        dioxus_core::AttributeValue::Text(text)
    };
    // The element is written out twice so that a `Text` without a link handler carries no
    // listener at all, and travels exactly as it did before links reported anything.
    macro_rules! text_element {
        ($($listener:tt)*) => {
            rsx! {
                text {
                    match_parent_size: match_parent_size.then_some(true),
                    window_drag,
                    press_feedback: opt_press_feedback(press_feedback),
                    cursor: opt_role(cursor),
                    user_select: opt_role(user_select),
                    pointer_kinds: pointer_gestures.kinds(pointer_kinds),
                    onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
                    weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
                    width: opt_dp(width),
                    height: opt_dp(height),
                    padding: opt_dp(padding),
                    padding_role: opt_role(padding_role),
                    background: opt_paint(background),
                    shape_role: opt_role(shape_role),
                    corner_radius: opt_dp(corner_radius),
                    corner_curve: opt_dp(corner_curve),
                    size_in: size_in.map(SizeIn::attribute),
                    backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
                    aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
                    min_touch_target: opt_dp(min_touch_target),
                    overlay: opt_paint(overlay),
                    sticky: sticky.then_some(true),
                    unbounded_width: unbounded_width.then_some(true),
                    semantics: semantics.map(Semantics::attribute),
                    accessible_name,
                    descendant_key,
                    active_descendant,
                    border_width: opt_dp(border_width),
                    border_color: opt_paint(border_color),
                    elevation: opt_dp(elevation),
                    fill_max_width,
                    fill_max_height,
                    // Left out entirely when there are none, so a Text that says nothing
                    // about runs travels exactly as it did before runs existed.
                    span_fonts,
                    span_font_features,
                    span_metrics,
                    spans,
                    text,
                    // Sent only when there is one, and as its tag when there is:
                    // `TypeRole::None` is tag 0 and has to arrive as a value, because
                    // absent is the default rung.
                    type_role: type_role.map(|role| i64::from(u16::from(role))),
                    font,
                    font_feature_settings: font_feature_settings.attribute(),
                    word_break: role(word_break),
                    overflow_wrap: role(overflow_wrap),
                    tab_size: i64::from(tab_size.unwrap_or(0)),
                    absolute_size: i64::from(absolute_size),
                    soft_wrap: (!soft_wrap).then_some(false),
                    font_size: dp(font_size),
                    font_weight: i64::from(font_weight.unwrap_or(0)),
                    line_height: dp(line_height),
                    line_height_em: line_height_em.map(f64::from),
                    // 0 is a spacing of its own, no extra space, so only a spacing that is
                    // left out sends nothing and takes the type role's.
                    letter_spacing: opt_dp(letter_spacing),
                    color: color.map_or(0, |paint| paint.to_bits() as i64),
                    text_align: role(text_align),
                    max_lines: i64::from(max_lines.unwrap_or(0)),
                    overflow: role(overflow),
                    $($listener)*
                }
            }
        };
    }
    if let Some(on_link) = on_link {
        return text_element!(onlink: move |event: dioxus_core::Event<u64>| on_link.call(*event.data()),);
    }
    text_element!()
}

#[component]
pub fn TextField(
    /// The OpenType features the text asks its font for, such as tabular figures. Taken
    /// with or without a type role. Left out, or empty, nothing is sent.
    #[props(into, default)]
    font_feature_settings: FontFeatures,
    /// Called once when this node's size motion comes to rest, with the size it settled at
    /// in dp. The node needs a `motion` role for its size to move. Left out, the Renderer
    /// attaches nothing to the motion.
    #[props(default)]
    on_motion_finished: Option<EventHandler<MotionFinished>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(into, default)] placeholder: String,
    #[props(default = true)] enabled: bool,
    #[props(default)] multiline: bool,
    /// The rung of the type ladder the field's own text is set in. A field holding a file
    /// path or a snippet of code wants the monospace rung; prose does not.
    #[props(default)]
    type_role: Option<TypeRole>,
    /// The fonts to try, in order, for a field whose `type_role` is `TypeRole::None`, the
    /// way `Text` takes them. A field with a role is set in the theme's font for it.
    #[props(default)]
    font: compose_rust::fonts::FontRefs,
    #[props(default)] on_value_change: EventHandler<String>,
    #[props(default)] on_submit: EventHandler<String>,
    #[props(default)] on_focus_lost: EventHandler<()>,
    #[props(default)] on_key_down: EventHandler<KeyEvent>,
    /// Asked before the field pastes, from the shortcut, the context menu or any other
    /// way the platform pastes. Calling `consume` on the request drops the paste; leaving
    /// it lets the field insert the text. Left out, the field pastes and asks nobody.
    #[props(default)]
    on_paste: Option<EventHandler<compose_rust::PasteRequest>>,
    /// Drawn without the design system's frame: no fill, line, underline, corner clip,
    /// inner padding, minimum height or focus line. A `background` or a border given here
    /// is still drawn.
    #[props(default)]
    bare: bool,
    /// The line height as a multiple of the font size, as CSS's unitless `line-height`.
    /// Where both this and `line_height` are set, this one is used. Left out, nothing is
    /// sent.
    #[props(default)]
    line_height_em: Option<f32>,
    /// Draws the text as one mask character per character, for a password. Copy and cut
    /// are refused and assistive technology is not read the value; `on_change` still
    /// hears what was typed.
    #[props(default)]
    obscured: bool,
    /// Which soft keyboard the field asks for. `Number` and `Decimal` also keep out what
    /// is not a number. Left out, an ordinary text keyboard.
    #[props(default)]
    input_kind: Option<compose_rust::schema::TextInputKind>,
    /// Called when the field gains the keyboard focus. Left out, the Renderer is not asked
    /// to report it.
    #[props(default)]
    on_focus_gained: Option<EventHandler<()>>,
    /// Called when a key is let go in the field, with the same event a key going down
    /// brings. Left out, the Renderer is not asked to report it.
    #[props(default)]
    on_key_up: Option<EventHandler<KeyEvent>>,
    /// The colour of the placeholder text. Left out, the design system's.
    #[props(default)]
    placeholder_color: Option<Paint>,
    /// The colour of the caret. Left out, the design system's.
    #[props(default)]
    caret_color: Option<Paint>,
    /// When true, the field stays focusable and selectable (including copy) while rejecting edits.
    #[props(default)]
    read_only: bool,
    /// Makes the field a rich text field bound to this handle: the Renderer keeps character
    /// and paragraph formatting for its text, takes the handle's `format` and `load`, and
    /// reports back the formatting at the selection and the document. Left out, a plain
    /// field.
    #[props(default)]
    rich_text: Option<crate::RichTextHandle>,
    /// Called with the formatting at the selection of a rich field whenever it changes.
    #[props(default)]
    on_text_format: Option<EventHandler<compose_rust::rich_text::TextFormat>>,
    /// Called with a rich field's whole document after the reader pauses.
    #[props(default)]
    on_rich_text_change: Option<EventHandler<compose_rust::rich_text::RichDocument>>,
) -> Element {
    // A rich field always listens, so its handle keeps the field's last answers whether or
    // not the application has a handler of its own.
    let text_format = (rich_text.is_some() || on_text_format.is_some()).then(|| {
        dioxus_core::ListenerCallback::new(
            move |event: dioxus_core::Event<compose_rust::rich_text::TextFormat>| {
                let format = *event.data();
                if let Some(handle) = rich_text {
                    handle.heard_format(format);
                }
                if let Some(handler) = on_text_format {
                    handler.call(format);
                }
            },
        )
    });
    let rich_text_changed = (rich_text.is_some() || on_rich_text_change.is_some()).then(|| {
        dioxus_core::ListenerCallback::new(
            move |event: dioxus_core::Event<compose_rust::rich_text::RichDocument>| {
                let document = event.data().as_ref().clone();
                if let Some(handle) = rich_text {
                    handle.heard_document(document.clone());
                }
                if let Some(handler) = on_rich_text_change {
                    handler.call(document);
                }
            },
        )
    });
    rsx! {
        textfield {
            rich_text: rich_text.map(|_| true),
            editor: rich_text.map(|handle| i64::from(handle.token())),
            ontextformat: text_format,
            onrichtextchanged: rich_text_changed,
            placeholder_color: opt_paint(placeholder_color),
            caret_color: opt_paint(caret_color),
            read_only: read_only.then_some(true),
            onmotionfinished: optional_listener(on_motion_finished, |size: &MotionFinished| *size),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            placeholder,
            enabled,
            multiline,
            type_role: type_role.map(|role| i64::from(u16::from(role))),
            font: (!font.is_empty()).then(|| AttributeValue::any_value(font)),
            font_feature_settings: font_feature_settings.attribute(),
            onvaluechange: move |event| on_value_change.call((*event.data()).clone()),
            onsubmit: move |event| on_submit.call((*event.data()).clone()),
            onfocuslost: move |_| on_focus_lost.call(()),
            onkeydown: move |event| on_key_down.call((*event.data()).clone()),
            onpaste: optional_listener(on_paste, compose_rust::PasteRequest::clone),
            bare: bare.then_some(true),
            line_height_em: line_height_em.map(f64::from),
            text_field_obscured: obscured.then_some(true),
            text_field_input_kind: input_kind
                .filter(|kind| *kind != compose_rust::schema::TextInputKind::Text)
                .map(|kind| i64::from(kind as u8)),
            onfocusgained: optional_listener(on_focus_gained, |_: &()| ()),
            onkeyup: optional_listener(on_key_up, KeyEvent::clone),
        }
    }
}

/// The variant is the seam the design system's component rule attaches to.
/// The same rsx draws differently per system, and that is correct behaviour.
#[component]
pub fn Button(
    #[props(default)] match_parent_size: bool,
    #[props(default)] window_drag: Option<bool>,
    #[props(default)] press_feedback: Option<(f32, f32)>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(into)] text: String,
    /// The meaning of the glyph on it, never a picture: `IconRole::Search` comes out as
    /// this design system's search icon.
    ///
    /// With a `text` beside it the button shows both. With `text` empty it is the glyph
    /// alone, which is what every one of the reference toolbars is made of, and the role
    /// is what names it for assistive technology.
    #[props(default)]
    icon: Option<IconRole>,
    #[props(default = true)] enabled: bool,
    /// What the button is, apart from how loud its variant is: a plain button, or one key
    /// of a dense grid of them.
    #[props(default)]
    button_kind: Option<ButtonKind>,
    #[props(default)] variant: Option<ButtonVariant>,
    /// The label's colour, for the rare button whose meaning is not the variant's.
    /// A destructive action is the case that needs it: it is a plain button in every
    /// design system, and what marks it is that its label is the error colour.
    #[props(default)]
    color: Option<Paint>,
    /// How many lines the label may take. Left out, one: a Button label does not wrap, so
    /// a squeezed button keeps the whole word instead of breaking a Hangul label by syllable.
    #[props(default)]
    max_lines: Option<u32>,
    /// What happens to a label cut by `max_lines` or by a narrow button. Left out, an ellipsis.
    #[props(default)]
    overflow: Option<TextOverflow>,
    /// The key that does the same thing, as text shown at the trailing edge of a menu
    /// entry, such as "Ctrl+S". Only text: the key is not registered with the system,
    /// because the application already handles it and would otherwise hear it twice.
    /// Left out, nothing is sent.
    #[props(into, default)]
    shortcut_label: Option<String>,
    /// The line height as a multiple of the font size, as CSS's unitless `line-height`.
    /// Where both this and `line_height` are set, this one is used. Left out, nothing is
    /// sent.
    #[props(default)]
    line_height_em: Option<f32>,
    /// Makes the button an item of the `Menu` it is in, one that can be chosen. A menu
    /// made only of entries is one the operating system can put up as its own. Sent only
    /// when true.
    #[props(default)]
    menu_entry: bool,
    #[props(default)] on_click: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            match_parent_size: match_parent_size.then_some(true),
            window_drag,
            press_feedback: opt_press_feedback(press_feedback),
            button_kind: opt_role(button_kind),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            text,
            icon: opt_role(icon),
            enabled,
            variant: role(variant),
            color: opt_paint(color),
            max_lines: i64::from(max_lines.unwrap_or(0)),
            overflow: role(overflow),
            shortcut_label,
            line_height_em: line_height_em.map(f64::from),
            menu_entry: menu_entry.then_some(true),
            onclick: move |_| on_click.call(()),
        }
    }
}

/// A hairline between two rows of a grouped list.
///
/// One [`Divider`] under the name application code already uses. Nothing about the weight,
/// the colour or the inset is decided here: a Material rule, a Fluent layer stroke and an
/// Apple grouped-list separator are three different lines, and which one gets drawn is the
/// active design system's answer rather than a constant this library holds.
///
/// `color` overrides that answer for the rare case where a list rules itself in something
/// other than the quiet edge. Leaving it unset is the usual thing to do.
#[component]
pub fn Separator(#[props(default)] color: Option<Paint>) -> Element {
    rsx! {
        Divider { background: color }
    }
}

#[component]
pub fn Spacer(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
) -> Element {
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    rsx! {
        spacer {
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            cursor: opt_role(cursor),
            user_select: opt_role(user_select),
            pointer_kinds: pointer_gestures.kinds(pointer_kinds),
            onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
        }
    }
}

/// A windowed list. The Host declares `item_count` and a stable key per item, and
/// materialises **exactly** the range the Renderer last requested.
///
/// The read-ahead buffer belongs to the Renderer, which owns the scroll position and so
/// knows how far ahead to ask. Widening the range here would break the Renderer's placement:
/// `start` is the global index of the first child it receives, and that is what lets it draw
/// a real Compose `LazyColumn` of `item_count` items. The data stays in the Host, so
/// scrolling back re-materialises an identical subtree.
#[component]
pub fn LazyColumn(
    /// Called with where the container is, at most once a frame while it scrolls and once
    /// more when it comes to rest. Left out, the Renderer is not asked to report it.
    #[props(default)]
    on_scroll_changed: Option<EventHandler<ScrollChange>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    item_count: usize,
    #[props(default)] key_of: Option<Callback<usize, String>>,
    item: Callback<usize, Element>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
) -> Element {
    let mut range = use_signal(|| (0_usize, 0_usize));
    let (start, count) = range();
    let first = start.min(item_count);
    let last = first.saturating_add(count).min(item_count);
    rsx! {
        lazycolumn {
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onscrollchanged: optional_listener(on_scroll_changed, |change: &ScrollChange| *change),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            item_count: item_count as i64,
            onrangerequest: move |event: dioxus_core::Event<RangeRequest>| {
                let requested = event.data();
                range.set((requested.start(), requested.count()));
            },
            // The key sits on the loop's own element. Inside a nested block it would key
            // a fragment the loop does not see, and a reorder would rebuild every item.
            for (index, item_key) in (first..last).map(|index| {
                (index, key_of.map_or_else(|| index.to_string(), |key_of| key_of.call(index)))
            }) {
                composebox { key: "{item_key}", item_key, {item.call(index)} }
            }
        }
    }
}

/// A grouped container. What a card looks like, its background, corner and resting
/// elevation, is the design system's decision, so the widget carries no appearance of its
/// own. `Modifier::Elevation` overrides the resting height when the Host has a reason to.
#[component]
pub fn Card(
    #[props(default)] match_parent_size: bool,
    #[props(default)] window_drag: Option<bool>,
    #[props(default)] press_feedback: Option<(f32, f32)>,
    /// Asks the Renderer to report this node's measured size, under the name a
    /// screen gave it with `use_node_size`. Nothing is measured without it.
    #[props(default)]
    observe_size: Option<i64>,
    /// How important this node's changes are. The curve and the length are the design
    /// system's answer to that, and are never sent from here.
    #[props(default)]
    motion: Option<MotionRole>,
    /// What this node's surface is made of. Blur on the systems that blur, a lifted tone
    /// on the ones that lift, a flat fill on the rest.
    #[props(default)]
    material: Option<MaterialRole>,
    /// Called once when this node's size motion comes to rest, with the size it settled at
    /// in dp. The node needs a `motion` role for its size to move. Left out, the Renderer
    /// attaches nothing to the motion.
    #[props(default)]
    on_motion_finished: Option<EventHandler<MotionFinished>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    /// Background images over the `background` colour, in CSS order: the first is on top.
    /// A node carries up to four; a longer list keeps the four on top. An empty list sends
    /// nothing.
    #[props(default)]
    background_brush: Vec<BackgroundLayer>,
    /// Shadows cast behind the node, in CSS order: the first is on top. Each follows the
    /// node's corner radius. An empty list casts none.
    #[props(default)]
    shadow: Vec<ShadowLayer>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    children: Element,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
    /// Makes the node respond to a press. Left out, nothing is written for it and it takes
    /// no press. What a press looks like is the design system's, and press feedback for
    /// these nodes is not drawn yet (tracked as compose-rust #305).
    #[props(default)]
    on_click: Option<EventHandler<()>>,
    /// The `RestoreKey` of the window to open when this node is torn off by dragging.
    #[props(into, default)]
    tear_off_key: Option<String>,
    /// Called when a torn-off window is dragged over or dropped onto this node.
    #[props(default)]
    on_window_drag_over: Option<EventHandler<compose_rust::WindowDragOver>>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
) -> Element {
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    rsx! {
        card {
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onmotionfinished: optional_listener(on_motion_finished, |size: &MotionFinished| *size),
            match_parent_size: match_parent_size.then_some(true),
            window_drag,
            press_feedback: opt_press_feedback(press_feedback),
            cursor: opt_role(cursor),
            user_select: opt_role(user_select),
            pointer_kinds: pointer_gestures.kinds(pointer_kinds),
            onclickable: on_click.map(|handler| dioxus_core::ListenerCallback::new(move |_: dioxus_core::Event<()>| handler.call(()))),
            onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
            tear_off_key,
            onwindowdragover: on_window_drag_over.map(|handler| {
                dioxus_core::ListenerCallback::new(
                    move |event: dioxus_core::Event<compose_rust::WindowDragOver>| {
                        handler.call(*event.data())
                    },
                )
            }),
            observe_size,
            motion: opt_role(motion),
            material: opt_role(material),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            background_brush: background_attr(&background_brush),
            shadow: shadow_attr(&shadow),
            fill_max_width,
            fill_max_height,
            {children}
        }
    }
}

/// A plain background-and-elevation container. Use it where a `Card`'s grouping meaning
/// would be wrong and only the surface is wanted.
#[component]
pub fn Surface(
    #[props(default)] match_parent_size: bool,
    #[props(default)] window_drag: Option<bool>,
    #[props(default)] press_feedback: Option<(f32, f32)>,
    /// Asks the Renderer to report this node's measured size, under the name a
    /// screen gave it with `use_node_size`. Nothing is measured without it.
    #[props(default)]
    observe_size: Option<i64>,
    /// How important this node's changes are. The curve and the length are the design
    /// system's answer to that, and are never sent from here.
    #[props(default)]
    motion: Option<MotionRole>,
    /// What this node's surface is made of. Blur on the systems that blur, a lifted tone
    /// on the ones that lift, a flat fill on the rest.
    #[props(default)]
    material: Option<MaterialRole>,
    /// Called once when this node's size motion comes to rest, with the size it settled at
    /// in dp. The node needs a `motion` role for its size to move. Left out, the Renderer
    /// attaches nothing to the motion.
    #[props(default)]
    on_motion_finished: Option<EventHandler<MotionFinished>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    /// Background images over the `background` colour, in CSS order: the first is on top.
    /// A node carries up to four; a longer list keeps the four on top. An empty list sends
    /// nothing.
    #[props(default)]
    background_brush: Vec<BackgroundLayer>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    children: Element,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
    /// Makes the node respond to a press. Left out, nothing is written for it and it takes
    /// no press. What a press looks like is the design system's, and press feedback for
    /// these nodes is not drawn yet (tracked as compose-rust #305).
    #[props(default)]
    on_click: Option<EventHandler<()>>,
    /// The `RestoreKey` of the window to open when this node is torn off by dragging.
    #[props(into, default)]
    tear_off_key: Option<String>,
    /// Called when a torn-off window is dragged over or dropped onto this node.
    #[props(default)]
    on_window_drag_over: Option<EventHandler<compose_rust::WindowDragOver>>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
) -> Element {
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    rsx! {
        surface {
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onmotionfinished: optional_listener(on_motion_finished, |size: &MotionFinished| *size),
            match_parent_size: match_parent_size.then_some(true),
            window_drag,
            press_feedback: opt_press_feedback(press_feedback),
            cursor: opt_role(cursor),
            user_select: opt_role(user_select),
            pointer_kinds: pointer_gestures.kinds(pointer_kinds),
            onclickable: on_click.map(|handler| dioxus_core::ListenerCallback::new(move |_: dioxus_core::Event<()>| handler.call(()))),
            onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
            tear_off_key,
            onwindowdragover: on_window_drag_over.map(|handler| {
                dioxus_core::ListenerCallback::new(
                    move |event: dioxus_core::Event<compose_rust::WindowDragOver>| {
                        handler.call(*event.data())
                    },
                )
            }),
            observe_size,
            motion: opt_role(motion),
            material: opt_role(material),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            background_brush: background_attr(&background_brush),
            fill_max_width,
            fill_max_height,
            {children}
        }
    }
}

/// A modal. `open` seeds the Renderer's own open state and carries changes that came from
/// somewhere other than the Renderer; the Renderer runs the enter and exit itself so the
/// animation never round trips through the Host. `on_dismiss` fires when the user asks to
/// close it, and the Host decides whether to honour that by setting `open` to false.
#[component]
pub fn Dialog(
    /// The colour that dims the window behind it. Left out, the design system's.
    #[props(default)]
    scrim: Option<Paint>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] open: bool,
    #[props(default)] on_dismiss: EventHandler<()>,
    children: Element,
) -> Element {
    rsx! {
        dialog {
            scrim: opt_paint(scrim),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            open,
            ondismiss: move |_| on_dismiss.call(()),
            {children}
        }
    }
}

/// A popup anchored to `anchor`, which is the widget the menu hangs off. The anchor is the
/// first child on the wire and the entries follow it, so the Renderer can place the popup
/// without the Host knowing any screen coordinates.
///
/// Each entry supplies its own `on_click`, which is what tells the Host which one was
/// chosen. The Renderer closes the popup itself.
#[component]
pub fn Menu(
    /// The colour that dims the window behind it. Left out, the design system's.
    #[props(default)]
    scrim: Option<Paint>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] expanded: bool,
    /// Makes this menu a submenu: an entry of the menu it is in that opens the entries
    /// after its anchor, named by that anchor. Sent only when true.
    #[props(default)]
    menu_entry: bool,
    #[props(default)] on_dismiss: EventHandler<()>,
    anchor: Element,
    children: Element,
) -> Element {
    rsx! {
        menu {
            scrim: opt_paint(scrim),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            open: expanded,
            menu_entry: menu_entry.then_some(true),
            ondismiss: move |_| on_dismiss.call(()),
            {anchor}
            {children}
        }
    }
}

/// A floating box of any content attached to `anchor`, Compose's `Popup` with the place
/// said rather than computed.
///
/// The anchor is always drawn and is the first child on the wire; the children are the
/// content, drawn only while `open` is true. `open` is the application's: pressing outside
/// the box or pressing Escape calls `on_dismiss` once and changes nothing, so the handler
/// is where the screen closes it, or keeps it open to ask about unsaved work.
///
/// The Renderer places the box. It opens on the side `placement` names, lined up with the
/// edge `align` names, `offset` dp away, and moves to the opposite side or slides along the
/// edge when it would otherwise leave the window. The Modifier attributes here belong to
/// the floating box, not to the anchor.
#[component]
pub fn Popover(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] open: bool,
    /// The side of the anchor the box opens on. Left out, `Bottom`.
    #[props(default)]
    placement: Option<PopoverPlacement>,
    /// The edge of the anchor the box lines up with. Left out, `Start`.
    #[props(default)]
    align: Option<PopoverAlign>,
    /// The gap between the anchor and the box, in dp. Left out, the design system's.
    #[props(default)]
    offset: Option<f32>,
    /// Whether the window behind the box is dimmed while it is open. It is not, unless
    /// asked.
    #[props(default)]
    scrim: bool,
    /// Dims the window behind the box with this colour instead of the design system's.
    #[props(default)]
    scrim_color: Option<Paint>,
    #[props(default)] on_dismiss: EventHandler<()>,
    anchor: Element,
    children: Element,
    /// The `descendant_key` of the box the content opens beside, instead of the anchor.
    /// Along the side `placement` names the content stands `offset` away from that box and
    /// flips to its other side when there is no room; across that side it still lines up
    /// with the anchor. Left out, or naming no node, the content opens beside the anchor.
    #[props(into, default)]
    side_box: Option<String>,
) -> Element {
    // A colour says both that the window is dimmed and with what; `true` alone leaves the
    // colour to the design system.
    let scrim = match (scrim_color, scrim) {
        (Some(paint), _) => Some(AttributeValue::Int(paint.to_bits() as i64)),
        (None, true) => Some(AttributeValue::Bool(true)),
        (None, false) => None,
    };
    rsx! {
        popover {
            side_box,
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            open,
            placement: opt_role(placement),
            align: opt_role(align),
            offset_dp: opt_dp(offset),
            scrim,
            ondismiss: move |_| on_dismiss.call(()),
            {anchor}
            {children}
        }
    }
}

/// A row of tabs. Each child is one tab.
///
/// `selected_index` seeds the Renderer's selection and moves it when the Host changes it.
/// Tapping a tab changes the selection in the Renderer and reports it by firing that tab's
/// own `on_click`, so switching tabs costs one event and no re-render of the tab strip.
#[component]
pub fn Tabs(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    /// The colour of the mark that shows which tab is selected.
    ///
    /// The design system decides where this is unset, which is what an adaptive
    /// application wants. A unified one names it, because its reference may have no
    /// accent at all and a system asked the question answers with its own.
    #[props(default)]
    color: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] selected_index: usize,
    children: Element,
) -> Element {
    rsx! {
        tabs {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            color: opt_paint(color),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            selected_index: selected_index as i64,
            {children}
        }
    }
}

/// The bar across the top of a screen. Its children are its content, left to right. How the
/// bar is sized, spaced and separated from what is below it is the design system's rule.
#[component]
pub fn TopAppBar(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// The window's title, where this bar is the window's own caption.
    ///
    /// A property rather than a child, because the Renderer has to be able to find it.
    /// Three design systems centre the window title and put everything else at the
    /// leading edge, and a bar whose children are an arbitrary tree gives the Renderer no
    /// way to tell which of them is the title. Where the bar is not the caption, or the
    /// design system puts its title at the start, this draws in the same place a first
    /// child would.
    #[props(default)]
    title: String,
    /// Whether the design system's hairline is drawn under the bar. Left out, the design
    /// system decides: Cupertino, Fluent and GNOME draw one, Material 3 and Deepin do not.
    #[props(default)]
    separator: Option<bool>,
    children: Element,
) -> Element {
    rsx! {
        topappbar {
            separator,
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            text: title,
            {children}
        }
    }
}

/// The horizontal axis of the same windowing protocol `LazyColumn` uses, with the same
/// contract: the Host materialises exactly the range the Renderer last asked for, and the
/// read-ahead buffer belongs to the Renderer because the scroll position does.
#[component]
pub fn LazyRow(
    /// Called with where the container is, at most once a frame while it scrolls and once
    /// more when it comes to rest. Left out, the Renderer is not asked to report it.
    #[props(default)]
    on_scroll_changed: Option<EventHandler<ScrollChange>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    item_count: usize,
    #[props(default)] key_of: Option<Callback<usize, String>>,
    item: Callback<usize, Element>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
) -> Element {
    let mut range = use_signal(|| (0_usize, 0_usize));
    let (start, count) = range();
    let first = start.min(item_count);
    let last = first.saturating_add(count).min(item_count);
    rsx! {
        lazyrow {
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onscrollchanged: optional_listener(on_scroll_changed, |change: &ScrollChange| *change),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            item_count: item_count as i64,
            onrangerequest: move |event: dioxus_core::Event<RangeRequest>| {
                let requested = event.data();
                range.set((requested.start(), requested.count()));
            },
            // The key sits on the loop's own element. Inside a nested block it would key
            // a fragment the loop does not see, and a reorder would rebuild every item.
            for (index, item_key) in (first..last).map(|index| {
                (index, key_of.map_or_else(|| index.to_string(), |key_of| key_of.call(index)))
            }) {
                composebox { key: "{item_key}", item_key, {item.call(index)} }
            }
        }
    }
}

/// An explanation attached to its child. It is a description as much as a hover popup: the
/// Renderer also exposes the text to the accessibility tree, so a pointer is not the only
/// way to reach it.
#[component]
pub fn Tooltip(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(into)] text: String,
    children: Element,
) -> Element {
    rsx! {
        tooltip {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            text,
            {children}
        }
    }
}

/// Pixels the widget vocabulary cannot produce: charts, sparklines, signature pads, rings.
///
/// The list is a value, not a callback, because drawing code cannot cross the boundary into
/// an ahead-of-time compiled Renderer. Two equal lists are one attribute comparison, so a
/// frame that redraws the same chart sends nothing. Size comes from the Modifier chain, and
/// coordinates are dp from the widget's top-left corner.
///
/// Colour goes through `Paint`, so `Paint::Role(ColorRole::Primary)` draws in whatever the
/// active design system calls primary.
#[component]
pub fn Canvas(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    commands: DrawList,
) -> Element {
    rsx! {
        canvas {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            // A command list is neither a number nor text, so it travels as a value the
            // runtime compares and the tree writer reads back by type. An unchanged list
            // compares equal and costs no record.
            commands: AttributeValue::any_value(commands),
        }
    }
}

/// A registered asset drawn as a picture. The bytes reached the Renderer once, through
/// `Host::register_asset`, and what crosses per frame is the id.
#[component]
pub fn Image(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// How the picture is laid into the box: `Fit` shows all of it, `Crop` covers the box
    /// and `FillBounds` stretches it to the box. Left out, it is fitted and nothing is sent.
    #[props(default)]
    content_scale: Option<compose_rust::ContentScale>,
    /// Whether an animated GIF or WebP plays: `Paused` shows its first frame, `Once`
    /// plays it through one time. Left out, it plays as the file says.
    #[props(default)]
    playback: Option<compose_rust::schema::ImagePlayback>,
    asset_id: u32,
) -> Element {
    rsx! {
        image {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            asset: i64::from(asset_id),
            content_scale: opt_role(content_scale),
            image_playback: opt_role(
                playback.filter(|playback| *playback != compose_rust::schema::ImagePlayback::Auto),
            ),
        }
    }
}

/// A video the platform's own player draws in the node's box, with the platform's controls
/// unless `controls` is false. Children are drawn over the picture.
///
/// `playing` is what the application wants, and the player follows it: the reader pressing
/// pause in the platform's controls is reported to `on_state_changed`, and the application
/// says what `playing` is from then on. A [`crate::MediaHandle`] seeks and reads where the
/// player is.
#[component]
pub fn VideoPlayer(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// What plays: a URL, or a registered asset.
    #[props(into)]
    source: compose_rust::ui::MediaSource,
    #[props(default)] playing: bool,
    #[props(default)] muted: bool,
    /// From 0 to 1. Left out, the player's own volume and nothing is sent.
    #[props(default)]
    volume: Option<f32>,
    #[props(default)] looping: bool,
    /// How fast it plays, from 0.5 to 2. Left out, normal speed and nothing is sent.
    #[props(default)]
    rate: Option<f32>,
    /// Whether the platform's controls are drawn.
    #[props(default = true)]
    controls: bool,
    /// How often a playing player reports its position to `on_state_changed`. Left out, it
    /// reports changes of state only.
    #[props(default)]
    position_interval: Option<std::time::Duration>,
    /// A registered picture shown until the first frame is there.
    #[props(default)]
    poster: Option<u32>,
    /// How the picture is laid into the box. Left out, it is fitted and nothing is sent.
    #[props(default)]
    content_scale: Option<compose_rust::ContentScale>,
    /// What the player is, for a reader who cannot see or hear it.
    #[props(into, default)]
    description: Option<String>,
    /// Whether it keeps playing while the application is not in front.
    #[props(default)]
    plays_in_background: bool,
    /// The handle that seeks this player and keeps its state, position and length.
    #[props(default)]
    handle: Option<crate::MediaHandle>,
    /// Called when the player's state changes, and at `position_interval` while it plays.
    #[props(default)]
    on_state_changed: Option<EventHandler<compose_rust::ui::MediaEvent>>,
    /// Called when the player fails, with why.
    #[props(default)]
    on_error: Option<EventHandler<compose_rust::ui::MediaFailure>>,
    children: Element,
) -> Element {
    let (url, asset) = match source {
        compose_rust::ui::MediaSource::Url(url) => (Some(url), None),
        compose_rust::ui::MediaSource::Asset(id) => (None, Some(i64::from(id))),
    };
    // Out of range or not a number is the player's default, as the Renderer would refuse it.
    let volume = volume.map(|volume| {
        if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            1.0
        }
    });
    let rate = rate.map(|rate| {
        if rate.is_finite() {
            rate.clamp(0.5, 2.0)
        } else {
            1.0
        }
    });
    // The handle keeps what the player reports, so it listens whether or not the
    // application does.
    let state_listener = (handle.is_some() || on_state_changed.is_some()).then(|| {
        dioxus_core::ListenerCallback::new(
            move |event: dioxus_core::Event<compose_rust::ui::MediaEvent>| {
                let report = *event.data();
                if let Some(handle) = handle {
                    handle.read(&report);
                }
                if let Some(handler) = on_state_changed {
                    handler.call(report);
                }
            },
        )
    });
    let error_listener = (handle.is_some() || on_error.is_some()).then(|| {
        dioxus_core::ListenerCallback::new(
            move |event: dioxus_core::Event<compose_rust::ui::MediaFailure>| {
                if let Some(handle) = handle {
                    handle.failed();
                }
                if let Some(handler) = on_error {
                    handler.call((*event.data()).clone());
                }
            },
        )
    });
    rsx! {
        videoplayer {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            editor: handle.map(|handle| i64::from(handle.token())),
            media_url: url,
            media_asset: asset,
            // The booleans are written every time, so turning one off is a change the
            // Renderer sees.
            media_playing: playing,
            media_muted: muted,
            media_volume: opt_dp(volume),
            media_looping: looping,
            media_rate: opt_dp(rate),
            media_controls: controls,
            media_position_interval_ms: position_interval
                .map(|interval| i64::from(u32::try_from(interval.as_millis()).unwrap_or(u32::MAX))),
            video_poster: poster.map(i64::from),
            content_scale: opt_role(content_scale),
            media_description: description,
            media_background: plays_in_background.then_some(true),
            onmediastatechanged: state_listener,
            onmediaerror: error_listener,
            {children}
        }
    }
}

/// Sound the platform's own player plays, drawn as the platform's controls unless
/// `controls` is false, when the node draws nothing of its own. Children are drawn in its box.
///
/// `playing` is what the application wants, and the player follows it: the reader pressing
/// pause in the platform's controls is reported to `on_state_changed`, and the application
/// says what `playing` is from then on. A [`crate::MediaHandle`] seeks and reads where the
/// player is.
#[component]
pub fn AudioPlayer(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// What plays: a URL, or a registered asset.
    #[props(into)]
    source: compose_rust::ui::MediaSource,
    #[props(default)] playing: bool,
    #[props(default)] muted: bool,
    /// From 0 to 1. Left out, the player's own volume and nothing is sent.
    #[props(default)]
    volume: Option<f32>,
    #[props(default)] looping: bool,
    /// How fast it plays, from 0.5 to 2. Left out, normal speed and nothing is sent.
    #[props(default)]
    rate: Option<f32>,
    /// Whether the platform's controls are drawn.
    #[props(default = true)]
    controls: bool,
    /// How often a playing player reports its position to `on_state_changed`. Left out, it
    /// reports changes of state only.
    #[props(default)]
    position_interval: Option<std::time::Duration>,
    /// What the player is, for a reader who cannot see or hear it.
    #[props(into, default)]
    description: Option<String>,
    /// Whether it keeps playing while the application is not in front.
    #[props(default)]
    plays_in_background: bool,
    /// The handle that seeks this player and keeps its state, position and length.
    #[props(default)]
    handle: Option<crate::MediaHandle>,
    /// Called when the player's state changes, and at `position_interval` while it plays.
    #[props(default)]
    on_state_changed: Option<EventHandler<compose_rust::ui::MediaEvent>>,
    /// Called when the player fails, with why.
    #[props(default)]
    on_error: Option<EventHandler<compose_rust::ui::MediaFailure>>,
    children: Element,
) -> Element {
    let (url, asset) = match source {
        compose_rust::ui::MediaSource::Url(url) => (Some(url), None),
        compose_rust::ui::MediaSource::Asset(id) => (None, Some(i64::from(id))),
    };
    // Out of range or not a number is the player's default, as the Renderer would refuse it.
    let volume = volume.map(|volume| {
        if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            1.0
        }
    });
    let rate = rate.map(|rate| {
        if rate.is_finite() {
            rate.clamp(0.5, 2.0)
        } else {
            1.0
        }
    });
    // The handle keeps what the player reports, so it listens whether or not the
    // application does.
    let state_listener = (handle.is_some() || on_state_changed.is_some()).then(|| {
        dioxus_core::ListenerCallback::new(
            move |event: dioxus_core::Event<compose_rust::ui::MediaEvent>| {
                let report = *event.data();
                if let Some(handle) = handle {
                    handle.read(&report);
                }
                if let Some(handler) = on_state_changed {
                    handler.call(report);
                }
            },
        )
    });
    let error_listener = (handle.is_some() || on_error.is_some()).then(|| {
        dioxus_core::ListenerCallback::new(
            move |event: dioxus_core::Event<compose_rust::ui::MediaFailure>| {
                if let Some(handle) = handle {
                    handle.failed();
                }
                if let Some(handler) = on_error {
                    handler.call((*event.data()).clone());
                }
            },
        )
    });
    rsx! {
        audioplayer {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            editor: handle.map(|handle| i64::from(handle.token())),
            media_url: url,
            media_asset: asset,
            // The booleans are written every time, so turning one off is a change the
            // Renderer sees.
            media_playing: playing,
            media_muted: muted,
            media_volume: opt_dp(volume),
            media_looping: looping,
            media_rate: opt_dp(rate),
            media_controls: controls,
            media_position_interval_ms: position_interval
                .map(|interval| i64::from(u32::try_from(interval.as_millis()).unwrap_or(u32::MAX))),
            media_description: description,
            media_background: plays_in_background.then_some(true),
            onmediastatechanged: state_listener,
            onmediaerror: error_listener,
            {children}
        }
    }
}

/// What a `WebView` reported, handed to the listener for that report. The report is taken
/// out once, because a page's request comes with the one responder that answers it.
#[cfg(feature = "webview")]
pub struct WebReport(std::cell::RefCell<Option<compose_rust::web_view::WebEvent>>);

#[cfg(feature = "webview")]
impl WebReport {
    pub(crate) fn new(event: compose_rust::web_view::WebEvent) -> Self {
        Self(std::cell::RefCell::new(Some(event)))
    }

    /// The report, the first time it is asked for.
    pub fn take(&self) -> Option<compose_rust::web_view::WebEvent> {
        self.0.borrow_mut().take()
    }
}

/// A handle to the web view this component draws, the same one on every render.
#[cfg(feature = "webview")]
pub fn use_web_view() -> compose_rust::web_view::WebViewHandle {
    dioxus_core::use_hook(compose_rust::web_view::WebViewHandle::new)
}

/// Why a script run with [`WebViewEval::eval_js`] gave no value.
#[cfg(feature = "webview")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WebViewError {
    /// The handle is bound to no web view, so nothing was run.
    Unbound,
    /// The script ran and failed, in the page's own words.
    Script(String),
    /// The web view left the screen, or was given another handle, before the page answered.
    Gone,
}

#[cfg(feature = "webview")]
impl std::fmt::Display for WebViewError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unbound => formatter.write_str("the handle is bound to no web view"),
            Self::Script(reason) => write!(formatter, "the script failed: {reason}"),
            Self::Gone => formatter.write_str("the web view left before the page answered"),
        }
    }
}

#[cfg(feature = "webview")]
impl std::error::Error for WebViewError {}

/// One script whose answer is awaited: the answer once it is here, and who to wake for it.
#[cfg(feature = "webview")]
#[derive(Default)]
struct Evaluation {
    result: Option<Result<String, WebViewError>>,
    waker: Option<std::task::Waker>,
}

#[cfg(feature = "webview")]
impl Evaluation {
    fn finish(&mut self, result: Result<String, WebViewError>) {
        self.result = Some(result);
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// A script whose answer is awaited: the handle that ran it, the number the handle gave
/// it, and where the answer goes. A handle counts its own requests, so the number alone
/// does not name one.
#[cfg(feature = "webview")]
type Awaited = (
    compose_rust::web_view::WebViewHandle,
    u32,
    std::rc::Rc<std::cell::RefCell<Evaluation>>,
);

#[cfg(feature = "webview")]
thread_local! {
    /// The scripts whose answers are awaited.
    static EVALUATIONS: std::cell::RefCell<Vec<Awaited>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// What a script run with [`WebViewEval::eval_js`] gives, once the page has answered.
#[cfg(feature = "webview")]
pub struct EvalJs(std::rc::Rc<std::cell::RefCell<Evaluation>>);

#[cfg(feature = "webview")]
impl std::future::Future for EvalJs {
    type Output = Result<String, WebViewError>;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let mut evaluation = self.0.borrow_mut();
        match evaluation.result.take() {
            Some(result) => std::task::Poll::Ready(result),
            None => {
                evaluation.waker = Some(context.waker().clone());
                std::task::Poll::Pending
            }
        }
    }
}

/// Running a script in a web view's page and awaiting what it gives.
#[cfg(feature = "webview")]
pub trait WebViewEval {
    /// Runs `script` in the page's main frame and gives its value as JSON text.
    ///
    /// The script is sent by this call, in the batch of the event that made it, not when
    /// the future is first polled. The answer is the same report `on_script_result` hears,
    /// and the Host ends the future with it; nothing is queued across the boundary. The
    /// future ends with an error when the handle is bound to no web view, when the script
    /// fails, and when the web view leaves before the page answers.
    fn eval_js(&self, script: impl AsRef<str>) -> EvalJs;
}

#[cfg(feature = "webview")]
impl WebViewEval for compose_rust::web_view::WebViewHandle {
    fn eval_js(&self, script: impl AsRef<str>) -> EvalJs {
        let evaluation = std::rc::Rc::new(std::cell::RefCell::new(Evaluation::default()));
        match self.evaluate_javascript(script) {
            Some(request) => EVALUATIONS.with_borrow_mut(|awaited| {
                awaited.push((self.clone(), request, std::rc::Rc::clone(&evaluation)));
            }),
            None => evaluation.borrow_mut().result = Some(Err(WebViewError::Unbound)),
        }
        EvalJs(evaluation)
    }
}

/// Ends the future awaiting request `request` of `handle` with what the page gave.
#[cfg(feature = "webview")]
pub(crate) fn finish_evaluation(
    handle: &compose_rust::web_view::WebViewHandle,
    request: u32,
    result: &Result<String, String>,
) {
    let awaited = EVALUATIONS.with_borrow_mut(|awaited| {
        awaited
            .iter()
            .position(|(owner, number, _)| owner == handle && *number == request)
            .map(|index| awaited.swap_remove(index).2)
    });
    if let Some(evaluation) = awaited {
        evaluation
            .borrow_mut()
            .finish(result.clone().map_err(WebViewError::Script));
    }
}

/// Ends every future awaiting an answer through `handle`: its web view left, and no
/// answer comes from a page that is gone.
#[cfg(feature = "webview")]
pub(crate) fn abandon_evaluations(handle: &compose_rust::web_view::WebViewHandle) {
    let abandoned: Vec<_> = EVALUATIONS.with_borrow_mut(|awaited| {
        let (gone, kept) = std::mem::take(awaited)
            .into_iter()
            .partition(|(owner, _, _)| owner == handle);
        *awaited = kept;
        gone
    });
    for (_, _, evaluation) in abandoned {
        evaluation.borrow_mut().finish(Err(WebViewError::Gone));
    }
}

#[cfg(feature = "webview")]
fn web_listener(
    listens: bool,
    hear: impl Fn(compose_rust::web_view::WebEvent) + 'static,
) -> Option<dioxus_core::ListenerCallback<WebReport>> {
    listens.then(|| {
        dioxus_core::ListenerCallback::new(move |event: dioxus_core::Event<WebReport>| {
            if let Some(report) = event.data().take() {
                hear(report);
            }
        })
    })
}

#[cfg(feature = "webview")]
fn web_string_list(items: &[String]) -> Option<AttributeValue> {
    if items.is_empty() {
        return None;
    }
    let mut bytes = Vec::new();
    compose_rust::protocol::encode_string_list(items, &mut bytes);
    Some(AttributeValue::any_value(crate::renderer::PropertyBytes(
        bytes,
    )))
}

/// A web page in the window, in the platform's own web view. Behind the `webview` feature.
///
/// The node has no size of its own. Its children are what is drawn where the platform has
/// no web view, when `on_unavailable` says so. What `config` holds is read as the view is
/// made: changing it makes the view again, and the page loses its state. A
/// [`WebViewHandle`](compose_rust::web_view::WebViewHandle) from [`use_web_view`] posts
/// messages to the page, runs scripts in it and moves through its history.
#[cfg(feature = "webview")]
#[component]
pub fn WebView(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// What the view shows: a URL, or a document given as text.
    #[props(into)]
    source: compose_rust::ui::WebSource,
    /// Whether the view shows. A hidden view keeps its page.
    #[props(default = true)]
    visible: bool,
    #[props(default)] handle: Option<compose_rust::web_view::WebViewHandle>,
    #[props(default)] config: compose_rust::ui::WebViewConfig,
    /// Called before the page goes to another address. Consuming the navigation stops it.
    #[props(default)]
    on_navigation_starting: Option<EventHandler<compose_rust::web_view::WebNavigation>>,
    /// Called when the page asks for a new window, with the address and whether the
    /// reader asked. No window is opened: the application decides what the request means.
    #[props(default)]
    on_new_window_requested: Option<EventHandler<(String, bool)>>,
    /// Called when a page finished loading, with its address and whether it loaded.
    #[props(default)]
    on_load_finished: Option<EventHandler<(String, bool)>>,
    #[props(default)] on_title_changed: Option<EventHandler<String>>,
    /// Called with the JSON text the page posted to the application.
    #[props(default)]
    on_message: Option<EventHandler<String>>,
    /// Called when the page asks for something under one of `config.schemes`. The request
    /// carries the responder that answers it; dropping it unanswered fails the request.
    #[props(default)]
    on_resource_requested: Option<EventHandler<compose_rust::web_view::WebResourceRequest>>,
    /// Called with the number of a request the page gave up on.
    #[props(default)]
    on_resource_cancelled: Option<EventHandler<u32>>,
    /// Called with the number `evaluate_javascript` returned and what the script gave,
    /// as JSON text, or why it failed.
    #[props(default)]
    on_script_result: Option<EventHandler<(u32, Result<String, String>)>>,
    /// Called when the keyboard focus walks out of the page with Tab, with which way.
    #[props(default)]
    on_focus_leaving: Option<EventHandler<compose_rust::web_view::WebFocusDirection>>,
    /// Called when the view takes the keyboard focus (true) or loses it.
    #[props(default)]
    on_focus_change: Option<EventHandler<bool>>,
    /// Called when the page's process ended, with why.
    #[props(default)]
    on_process_gone: Option<EventHandler<String>>,
    /// Called when no web view can be made here, with why. The children are drawn then.
    #[props(default)]
    on_unavailable: Option<EventHandler<compose_rust::web_view::WebViewUnavailable>>,
    children: Element,
) -> Element {
    use compose_rust::ui::WebSource;
    use compose_rust::web_view::WebEvent;
    use std::hash::{Hash, Hasher};

    // As the root of a widget tree in an HTML page (`WidgetView { app: WebView, .. }`) the
    // view is a replaced element of that page: it takes the size the stylesheet gives the
    // box, and on a side the stylesheet leaves `auto` it is 300 by 150, as an `iframe` is.
    let (width, height) = match crate::html_widget::root_box() {
        Some(((box_width, box_height), (auto_width, auto_height))) => (
            width.or(Some(if auto_width { 300.0 } else { box_width })),
            height.or(Some(if auto_height { 150.0 } else { box_height })),
        ),
        None => (width, height),
    };

    let (url, html, base_url) = match source {
        WebSource::Url(url) => (Some(url), None, None),
        WebSource::Html { html, base_url } => (None, Some(html), base_url),
    };
    // The Renderer cannot see the Rust profile, so the Host decides: a release build never
    // opens the page's developer tools.
    let dev_tools = cfg!(debug_assertions) && config.dev_tools;
    let create_key = {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        dev_tools.hash(&mut hasher);
        config.profile.hash(&mut hasher);
        config.document_start_scripts.hash(&mut hasher);
        config.user_agent_suffix.hash(&mut hasher);
        config.schemes.hash(&mut hasher);
        config.allowed_origins.hash(&mut hasher);
        config.file_root.hash(&mut hasher);
        hasher.finish() as i64
    };
    // Heard whenever requests are answered, so the Host knows which requests the page let
    // go of and drops their answers, with or without the application listening.
    let hears_cancelled = on_resource_requested.is_some() || on_resource_cancelled.is_some();
    // Heard whenever the view has a handle, which may be awaiting a script's answer with
    // `eval_js`, with or without the application listening for results itself.
    let hears_script_result = on_script_result.is_some() || handle.is_some();
    rsx! {
        webview {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            web_handle: handle.map(AttributeValue::any_value),
            web_create_key: create_key,
            native_visible: (!visible).then_some(false),
            web_url: url,
            web_html: html,
            web_base_url: base_url,
            web_dev_tools: dev_tools.then_some(true),
            web_profile: config.profile.clone().filter(|name| !name.is_empty()),
            web_document_start_scripts: web_string_list(&config.document_start_scripts),
            web_user_agent_suffix: config.user_agent_suffix.clone(),
            web_schemes: web_string_list(&config.schemes),
            web_allowed_origins: web_string_list(&config.allowed_origins),
            web_file_root: config.file_root.as_ref().map(|root| root.to_string_lossy().into_owned()),
            onwebnavigationstarting: web_listener(on_navigation_starting.is_some(), move |event| {
                if let (WebEvent::Navigation(navigation), Some(handler)) = (event, on_navigation_starting) {
                    handler.call(navigation);
                }
            }),
            onwebnewwindowrequested: web_listener(on_new_window_requested.is_some(), move |event| {
                if let (WebEvent::NewWindow { url, user_initiated }, Some(handler)) =
                    (event, on_new_window_requested)
                {
                    handler.call((url, user_initiated));
                }
            }),
            onwebloadfinished: web_listener(on_load_finished.is_some(), move |event| {
                if let (WebEvent::LoadFinished { url, success }, Some(handler)) = (event, on_load_finished) {
                    handler.call((url, success));
                }
            }),
            onwebtitlechanged: web_listener(on_title_changed.is_some(), move |event| {
                if let (WebEvent::Title(title), Some(handler)) = (event, on_title_changed) {
                    handler.call(title);
                }
            }),
            onwebmessage: web_listener(on_message.is_some(), move |event| {
                if let (WebEvent::Message(json), Some(handler)) = (event, on_message) {
                    handler.call(json);
                }
            }),
            onwebresourcerequested: web_listener(on_resource_requested.is_some(), move |event| {
                if let (WebEvent::Resource(request), Some(handler)) = (event, on_resource_requested) {
                    handler.call(request);
                }
            }),
            onwebresourcecancelled: web_listener(hears_cancelled, move |event| {
                if let (WebEvent::Cancelled(request), Some(handler)) = (event, on_resource_cancelled) {
                    handler.call(request);
                }
            }),
            onwebscriptresult: web_listener(hears_script_result, move |event| {
                if let (WebEvent::ScriptResult(request, result), Some(handler)) = (event, on_script_result) {
                    handler.call((request, result));
                }
            }),
            onwebfocusleaving: web_listener(on_focus_leaving.is_some(), move |event| {
                if let (WebEvent::FocusLeaving(direction), Some(handler)) = (event, on_focus_leaving) {
                    handler.call(direction);
                }
            }),
            onwebprocessgone: web_listener(on_process_gone.is_some(), move |event| {
                if let (WebEvent::ProcessGone(reason), Some(handler)) = (event, on_process_gone) {
                    handler.call(reason);
                }
            }),
            onwebviewunavailable: web_listener(on_unavailable.is_some(), move |event| {
                if let (WebEvent::Unavailable(unavailable), Some(handler)) = (event, on_unavailable) {
                    handler.call(unavailable);
                }
            }),
            onnativeviewfocus: optional_listener(on_focus_change, |focused: &bool| *focused),
            {children}
        }
    }
}

/// A registered icon, tinted by a role. `Host::register_icon` registers the meaning rather
/// than a picture, so the same declaration comes out as the icon each design system draws.
#[component]
pub fn Icon(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// A registered icon, drawn as its asset says.
    #[props(default)]
    asset_id: u32,
    /// An SVG the application registered as `AssetKind::Svg`, drawn in the icon slot at
    /// the size a role icon has and in `color`: every fill and stroke takes that colour and
    /// keeps its own alpha. Given, it takes the place of `asset_id`.
    #[props(default)]
    icon_asset: Option<u32>,
    #[props(default)] color: Option<Paint>,
) -> Element {
    rsx! {
        icon {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            asset: icon_asset.is_none().then_some(i64::from(asset_id)),
            icon_asset: icon_asset.map(i64::from),
            color: color.map_or(0, |paint| paint.to_bits() as i64),
        }
    }
}

/// A place in the window for a platform view the application made: a web view, a video
/// surface or a map, as an `NSView`, an `HWND` or an X11 window.
///
/// Make the view against the handle the window reported
/// (`dioxus_compose::native_view::native_parent`), then hand it over as `handle`. The
/// Renderer puts it over this node's rectangle and keeps it there as the layout moves and
/// scrolls, cuts it to what the node's ancestors and anything drawn above it leave
/// showing, and hands keyboard focus to it and back. It never destroys the view: once the
/// node is gone, or `NativeHandle::NONE` has replaced the handle, and the frame saying so
/// has been applied, the view is the application's to destroy.
///
/// The node has no size of its own. Give it one with `width`, `height`, a fill or a
/// weight; what its background draws shows only where the view does not cover it.
#[component]
pub fn NativeView(
    /// The platform view. Left out, or `NativeHandle::NONE`, the node holds none. A
    /// handle that did not change is not handed over again.
    #[props(default)]
    handle: compose_rust::NativeHandle,
    /// Whether the view shows. A hidden view stays in the window with everything it
    /// holds, so showing it again shows the same page; only removing the node takes it
    /// out.
    #[props(default = true)]
    visible: bool,
    /// Called when the view takes the keyboard focus (true) or loses it (false): a click
    /// in it, a focus request, the window going to the background and coming back. Left
    /// out, the Renderer is not asked to report it.
    #[props(default)]
    on_focus_change: Option<EventHandler<bool>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
) -> Element {
    rsx! {
        nativeview {
            handle: handle.0 as i64,
            native_visible: (!visible).then_some(false),
            onnativeviewfocus: optional_listener(on_focus_change, |focused: &bool| *focused),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
        }
    }
}

/// A date, as whole days since 1970-01-01.
///
/// The widget says what the value is and what range is allowed. How it is picked, a
/// calendar grid, a wheel or a flyout, belongs to the design system, and there is no
/// property that lets the Host ask for one of them.
///
/// Time zone, locale, the first day of the week and the display format stay in the
/// Renderer, which is the only side that can read the platform's settings. A format string
/// crossing here would turn "follows the platform" into a claim the Renderer cannot keep.
#[component]
pub fn DatePicker(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// Days since 1970-01-01.
    value: i64,
    #[props(default)] min: Option<i64>,
    #[props(default)] max: Option<i64>,
    #[props(default = true)] enabled: bool,
    #[props(default)] on_change: EventHandler<i64>,
) -> Element {
    rsx! {
        datepicker {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            value,
            min: min.unwrap_or(i64::MIN),
            max: max.unwrap_or(i64::MAX),
            enabled,
            onchange: move |event: dioxus_core::Event<f64>| on_change.call(*event.data() as i64),
        }
    }
}

/// A time of day, as minutes since midnight.
///
/// Whether it is picked on a dial, a wheel or a list is the design system's decision, and
/// whether it reads as 12 or 24 hour is the platform's.
#[component]
pub fn TimePicker(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// Minutes since midnight.
    value: u32,
    #[props(default)] min: Option<u32>,
    #[props(default)] max: Option<u32>,
    #[props(default = true)] enabled: bool,
    #[props(default)] on_change: EventHandler<u32>,
) -> Element {
    rsx! {
        timepicker {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            value: i64::from(value),
            min: i64::from(min.unwrap_or(0)),
            max: i64::from(max.unwrap_or(MINUTES_IN_A_DAY - 1)),
            enabled,
            onchange: move |event: dioxus_core::Event<f64>| {
                on_change.call((*event.data() as i64).clamp(0, i64::from(MINUTES_IN_A_DAY - 1)) as u32)
            },
        }
    }
}

const MINUTES_IN_A_DAY: u32 = 24 * 60;

/// One choice out of a list. Each child is one option, and the Renderer reports the
/// position the user landed on.
#[component]
pub fn Dropdown(
    /// Drawn without the design system's frame, as a bare `TextField` is.
    #[props(default)]
    bare: bool,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] selected_index: usize,
    #[props(default = true)] enabled: bool,
    #[props(default)] on_change: EventHandler<usize>,
    children: Element,
) -> Element {
    rsx! {
        dropdown {
            bare: bare.then_some(true),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            selected_index: selected_index as i64,
            enabled,
            onchange: move |event: dioxus_core::Event<f64>| {
                on_change.call((*event.data() as i64).max(0) as usize)
            },
            {children}
        }
    }
}

/// A two-state box.
///
/// The widget is controlled: it draws exactly what `checked` says and reports what the
/// user asked for, so the value the Host holds and the box on screen cannot disagree.
/// What the mark looks like, and whether pressing it ripples or dims, is the design
/// system's rule.
#[component]
pub fn Checkbox(
    /// The box when it is checked. Left out, the design system's.
    #[props(default)]
    container_color: Option<Paint>,
    /// The check mark. Left out, the design system's.
    #[props(default)]
    check_color: Option<Paint>,
    /// The box's border, in every state alike. Left out, the design system's.
    #[props(default)]
    outline_color: Option<Paint>,
    /// The width of the box's border in dp, in every state. Zero is no border. Left out,
    /// the design system's width.
    #[props(default)]
    outline_width: Option<f32>,
    /// Whether the mixed box is filled. `false` leaves the inside as an unchecked box's
    /// and draws the border and the bar in the checked fill colour. Left out, filled.
    #[props(default)]
    mixed_fill: Option<bool>,
    /// The bar the mixed box draws: its thickness, its inset from the inner edge of the
    /// border on each side, and its corner radius, in dp. Left out, the design system's.
    #[props(default)]
    mixed_bar: Option<(f32, f32, f32)>,
    /// The mixed state: the box stands for a set of which only some are checked. It wins
    /// over `checked`, the box is drawn with a dash, and a press asks for checked.
    #[props(default)]
    indeterminate: bool,
    /// The length of the box's side in dp. Left out, the design system's.
    #[props(default)]
    size: Option<f32>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] checked: bool,
    #[props(default = true)] enabled: bool,
    #[props(default)] on_change: EventHandler<bool>,
) -> Element {
    rsx! {
        checkbox {
            indeterminate: indeterminate.then_some(true),
            container_color: opt_paint(container_color),
            check_color: opt_paint(check_color),
            outline_color: opt_paint(outline_color),
            outline_width: opt_dp(outline_width),
            mixed_fill: mixed_fill.filter(|filled| !*filled),
            mixed_bar: mixed_bar.map(|(thickness, inset, radius)| {
                let mut bytes = Vec::with_capacity(12);
                for value in [thickness, inset, radius] {
                    bytes.extend_from_slice(&value.to_bits().to_le_bytes());
                }
                AttributeValue::any_value(crate::renderer::PropertyBytes(bytes))
            }),
            control_size: size.map(|side| AttributeValue::any_value((side, side))),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            checked,
            enabled,
            onchange: move |event: dioxus_core::Event<f64>| on_change.call(is_on(*event.data())),
        }
    }
}

/// One choice out of several. Which siblings it excludes is the Host's business, so the
/// widget carries only whether this one is the chosen one.
///
/// `selected` is the Compose name for that state and is what the rsx attribute is called.
/// On the wire it is the same "is this on" boolean the other two toggles send, because a
/// selected radio button and a switch that is on are one fact.
#[component]
pub fn RadioButton(
    /// The ring around the button, selected or not. Where the design system fills a
    /// selected button, the fill takes this colour as well. Left out, the design system's.
    #[props(default)]
    ring_color: Option<Paint>,
    /// The dot inside a selected button. Left out, the design system's.
    #[props(default)]
    dot_color: Option<Paint>,
    /// The diameter of the ring in dp; the dot scales with it. Left out, the design
    /// system's.
    #[props(default)]
    size: Option<f32>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] selected: bool,
    #[props(default = true)] enabled: bool,
    #[props(default)] on_change: EventHandler<bool>,
) -> Element {
    rsx! {
        radiobutton {
            container_color: opt_paint(ring_color),
            check_color: opt_paint(dot_color),
            control_size: size.map(|side| AttributeValue::any_value((side, side))),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            checked: selected,
            enabled,
            onchange: move |event: dioxus_core::Event<f64>| on_change.call(is_on(*event.data())),
        }
    }
}

/// An on/off control. The same contract as `Checkbox`: the Host owns the value, and the
/// track, the thumb and the way the change is animated belong to the design system.
#[component]
pub fn Switch(
    /// The track, whichever state the switch is in. The Host owns the state, so it passes
    /// the colour that goes with it. Left out, the design system's.
    #[props(default)]
    track_color: Option<Paint>,
    /// The thumb that travels along the track. Left out, the design system's.
    #[props(default)]
    thumb_color: Option<Paint>,
    /// How high the thumb is lifted, in dp: a soft shadow under it that travels with it.
    /// Left out, the design system's; 0 is no shadow.
    #[props(default)]
    thumb_elevation: Option<f32>,
    /// A line around the track in both states: its width in dp and its paint. Left out,
    /// the design system's; a width of 0 is none.
    #[props(default)]
    track_border: Option<(f32, Paint)>,
    /// The track's width and height in dp; the thumb scales with the height. Left out, the
    /// design system's.
    #[props(default)]
    size: Option<(f32, f32)>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] checked: bool,
    #[props(default = true)] enabled: bool,
    #[props(default)] on_change: EventHandler<bool>,
) -> Element {
    rsx! {
        switch {
            track_color: opt_paint(track_color),
            thumb_color: opt_paint(thumb_color),
            thumb_elevation: opt_dp(thumb_elevation),
            track_border: track_border.map(AttributeValue::any_value),
            control_size: size.map(AttributeValue::any_value),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            checked,
            enabled,
            onchange: move |event: dioxus_core::Event<f64>| on_change.call(is_on(*event.data())),
        }
    }
}

/// A value picked from a range.
///
/// The position a drag is passing through stays in the Renderer, so following a finger
/// costs no boundary call, and `value` seeds that position and moves it when the change
/// came from elsewhere. `steps` is the number of stops between the two ends; zero leaves
/// the slider continuous.
#[component]
pub fn Slider(
    /// The part of the track that is not filled. Left out, the design system's.
    #[props(default)]
    track_color: Option<Paint>,
    /// The thumb. Left out, the design system's.
    #[props(default)]
    thumb_color: Option<Paint>,
    /// The part of the track up to the thumb. Left out, the design system's.
    #[props(default)]
    active_track_color: Option<Paint>,
    /// The diameter of the thumb in dp. Left out, the design system's. The track and the
    /// area that takes a press stay as they are.
    #[props(default)]
    thumb_size: Option<f32>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    /// The colour of the part of the track that has been filled in, and of the thumb.
    ///
    /// The design system decides where this is unset, which is what an adaptive
    /// application wants. A unified one names it, because its reference may have no
    /// accent at all and a system asked the question answers with its own.
    #[props(default)]
    color: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] value: f32,
    #[props(default = 0.0)] min: f32,
    #[props(default = 1.0)] max: f32,
    #[props(default)] steps: u32,
    #[props(default = true)] enabled: bool,
    #[props(default)] on_change: EventHandler<f32>,
) -> Element {
    rsx! {
        slider {
            track_color: opt_paint(track_color),
            thumb_color: opt_paint(thumb_color),
            active_track_color: opt_paint(active_track_color),
            thumb_size: opt_dp(thumb_size),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            color: opt_paint(color),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            value: f64::from(value),
            min: f64::from(min),
            max: f64::from(max),
            steps: i64::from(steps),
            enabled,
            onchange: move |event: dioxus_core::Event<f64>| on_change.call(*event.data() as f32),
        }
    }
}

/// Work in progress. `determinate` says whether `value` means anything, and `circular`
/// picks between the two forms every supported design system has.
///
/// There is no speed, no easing and no track colour here: how an indeterminate indicator
/// travels is motion, and motion is the design system's rule.
#[component]
pub fn ProgressIndicator(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] value: f32,
    #[props(default = true)] determinate: bool,
    #[props(default)] circular: bool,
) -> Element {
    rsx! {
        progressindicator {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            value: f64::from(value),
            determinate,
            circular,
        }
    }
}

/// A line between two things. The axis is the only decision the Host makes: the
/// thickness, the colour and the inset all come from the design system.
#[component]
pub fn Divider(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] vertical: bool,
) -> Element {
    rsx! {
        divider {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            vertical,
        }
    }
}

/// A toggle's new state, as it arrives on the wire: off is 0.0 and on is 1.0.
///
/// The comparison is against zero rather than against 1.0 so a Renderer that reports a
/// half-finished transition still reads as on.
fn is_on(value: f64) -> bool {
    value != 0.0
}

/// A set of destinations with one of them selected, plus the screen they lead to.
///
/// The children that are `NavigationItem` are the destinations; every other child is the
/// content of the selected screen. Splitting by kind rather than by index means a
/// destination that only exists under some condition does not force the Host to keep two
/// lists in step by hand.
///
/// **Nothing here says bar, rail or drawer.** The Renderer has already measured the window,
/// so it chooses: a bar across the bottom of a phone-shaped window, a rail down the side of
/// a tablet-shaped one, a drawer standing open on a desktop. Asking the Host to choose
/// would mean the width travelling up, a whole VirtualDom pass, and a tree of destinations
/// being destroyed and rebuilt every time the window crossed a boundary, to arrive at the
/// same three layouts the Renderer can reach by moving the nodes it already has.
///
/// `selected_index` counts destinations, not children. It seeds the Renderer's selection
/// and moves it when the change came from somewhere other than a tap; a tap moves the
/// selection in the Renderer and reports it by firing that destination's own `on_click`.
#[component]
pub fn Navigation(
    /// What the destinations become in a compact window: the put-away sidebar, a pill
    /// floating over the bottom of the page (`Floating`), or nothing at all so the screen
    /// reaches them its own way. Left out, or `Default`, the design system's answer.
    #[props(default)]
    compact: Option<CompactNavigation>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] selected_index: usize,
    /// What sits above the destinations in a strip: a mark, a name, a control.
    ///
    /// Drawn only where the destinations are a strip down the side. A bar along the bottom
    /// is five destinations standing side by side and has nowhere to put this.
    #[props(default)]
    head: Option<Element>,
    /// What sits below them. An account row, usually.
    #[props(default)]
    foot: Option<Element>,
    children: Element,
) -> Element {
    rsx! {
        navigation {
            compact_navigation: compact
                .filter(|compact| *compact != CompactNavigation::Default)
                .map(|compact| i64::from(u16::from(compact))),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            selected_index: selected_index as i64,
            // The same slot widget a Scaffold's bars arrive in, because it says the same
            // thing: where inside my parent this content goes.
            if let Some(head) = head {
                scaffoldslot { slot: i64::from(u16::from(SlotRole::TopBar)), {head} }
            }
            if let Some(foot) = foot {
                scaffoldslot { slot: i64::from(u16::from(SlotRole::BottomBar)), {foot} }
            }
            {children}
        }
    }
}

/// One destination inside a [`Navigation`].
///
/// The label and the icon are properties rather than a child tree, because the three
/// presentations disagree about how they go together: a bottom bar stacks a small label
/// under the icon, a rail may drop the label entirely, a drawer sets the label beside the
/// icon and left-aligns the row. A `Column { Icon, Text }` handed over as children would
/// have settled that question in the Host, where the window's width is not known.
///
/// The icon is a meaning, never a picture: `IconRole::Inbox` comes out as this design
/// system's inbox.
#[component]
pub fn NavigationItem(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] text: String,
    #[props(default)] icon: Option<IconRole>,
    /// The colour of this destination's icon and label, in both states.
    ///
    /// The design system decides what selected looks like where this is not set, which is
    /// what an adaptive application wants. A unified one names it, because its reference
    /// may have no accent in the bar at all and a system asked the question answers with
    /// its own.
    #[props(default)]
    color: Option<Paint>,
    #[props(default = true)] enabled: bool,
    /// The named group of the strip this destination belongs to.
    ///
    /// Neighbouring destinations carrying the same name are one group and the name is its
    /// heading. A destination that names none belongs to no group and is drawn where it
    /// always was. What a heading looks like is the design system's.
    #[props(default)]
    section: Option<String>,
    #[props(default)] on_click: EventHandler<()>,
) -> Element {
    rsx! {
        navigationitem {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            text,
            icon: opt_role(icon),
            color: opt_paint(color),
            enabled,
            section,
            onclick: move |_| on_click.call(()),
        }
    }
}

/// A temporary surface that slides in from an edge, holding whatever its children are.
///
/// It is a `Dialog` in every way that crosses the boundary: `open` seeds the Renderer's own
/// open state and carries a change that came from elsewhere, and `on_dismiss` says once
/// that the user asked to close it. The drag itself does not cross: while the sheet is
/// being pulled about, Rust hears nothing, and only a drag that ends in a dismissal is
/// reported, once.
///
/// Which edge it comes from is the Renderer's decision, made from the width it measured:
/// up from the bottom in a narrow window, in from the side in a wide one. There is no
/// property that could ask for one edge, for the same reason there is none that can ask
/// a date picker for a wheel. `presentation` can ask for no edge at all: a modal in the
/// centre of the window.
#[component]
pub fn Sheet(
    /// The colour that dims the window behind it. Left out, the design system's.
    #[props(default)]
    scrim: Option<Paint>,
    /// Whether the sheet enters from an edge (`SheetPresentation::Edge`) or appears in the
    /// centre of the window (`SheetPresentation::Centered`). Left out, or `Edge`, nothing
    /// is sent and it is an edge sheet.
    #[props(default)]
    presentation: Option<compose_rust::SheetPresentation>,
    /// The widest a centred sheet grows, in dp. Left out, or 0, the design system's
    /// (560 dp). An edge sheet takes its width from its edge and ignores it.
    #[props(default)]
    max_width: Option<u32>,
    /// The most of the window's height a bottom sheet may take, from 0 to 1. A value above
    /// 1 is taken as 1, and one of 0 or less as not given. Left out, the design system's.
    #[props(default)]
    max_height_fraction: Option<f32>,
    /// Whether a bottom sheet draws its drag handle. Left out, the design system decides.
    #[props(default)]
    sheet_handle: Option<bool>,
    /// The heights a bottom sheet may rest at: `SheetDetents::MEDIUM` is half the window,
    /// `SheetDetents::LARGE` nearly all of it, and `MEDIUM | LARGE` opens at half and is
    /// pulled up to nearly all. Which one it is at is the Renderer's and is never reported.
    /// Left out, or `SheetDetents::NONE`, nothing is sent and the sheet has the one height
    /// the design system gives it.
    #[props(default)]
    detents: compose_rust::SheetDetents,
    /// Whether pulling a bottom sheet down closes it. Escape, the platform's back and a
    /// press outside ask to close it either way. Left out, nothing is sent and it does.
    #[props(default)]
    drag_to_dismiss: Option<bool>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] open: bool,
    #[props(default)] on_dismiss: EventHandler<()>,
    children: Element,
) -> Element {
    rsx! {
        sheet {
            scrim: opt_paint(scrim),
            presentation: presentation
                .filter(|presentation| *presentation != compose_rust::SheetPresentation::Edge)
                .map(|presentation| i64::from(u16::from(presentation))),
            max_width: max_width.filter(|dp| *dp > 0).map(i64::from),
            max_height_fraction: opt_dp(
                max_height_fraction
                    .filter(|fraction| *fraction > 0.0)
                    .map(|fraction| fraction.min(1.0)),
            ),
            sheet_handle,
            sheet_detents: (detents != compose_rust::SheetDetents::NONE)
                .then(|| i64::from(detents.bits())),
            sheet_drag_to_dismiss: drag_to_dismiss,
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            open,
            ondismiss: move |_| on_dismiss.call(()),
            {children}
        }
    }
}

/// The screen's frame: a top bar, a bottom bar, a floating action and the page.
///
/// Shaped after Material's `Scaffold`, because that is the vocabulary people already
/// write, and for the same reason: a screen's frame is the same few parts every time, and
/// assembling it by hand in every application is how every application ends up with a
/// different one.
///
/// What it buys here is more than the layout. **The application says which slot it filled
/// and nothing about what the slot becomes.** A top bar is the window's caption on a
/// desktop that hands its caption to the application and an ordinary bar where it does
/// not; a bottom bar is a bar on a phone, a rail on a tablet and a permanent drawer on a
/// desktop; a floating action floats, or sits in the toolbar, or folds into a menu. Those
/// are decisions about the running platform and the measured window, and both of those
/// are known in the Renderer and not here.
///
/// The page is the children, and it is laid out clear of whatever the other slots took.
/// Nothing about that arithmetic reaches the application, which is the point: a screen
/// that computed its own inset would be wrong the moment the Renderer chose differently.
///
/// ```
/// use dioxus_compose::prelude::*;
///
/// fn screen() -> Element {
///     rsx! {
///         Scaffold {
///             top_bar: rsx! { TopAppBar { title: "Standard" } },
///             bottom_bar: rsx! {
///                 Navigation {
///                     NavigationItem { text: "Inbox", icon: IconRole::Inbox }
///                     NavigationItem { text: "Sent", icon: IconRole::Send }
///                 }
///             },
///             Column { Text { text: "The page" } }
///         }
///     }
/// }
/// # dioxus_compose::Host::new(screen).rebuild().unwrap();
/// ```
#[component]
pub fn Scaffold(
    /// The window's own colour, where this screen holds its own palette.
    ///
    /// Read off the root, so a frame that is the root is where it has to be said. A
    /// screen that says nothing gets the theme's page colour.
    #[props(default)]
    background: Option<Paint>,
    /// What the window itself is made of, where the screen wants it to be a material.
    ///
    /// Read off the root like the colour above, and asking for it is what stands the
    /// window up with something behind it to show. `MaterialRole::Chrome` is the window's
    /// own: on a platform that can put the system's material behind a window, the desktop
    /// shows through wherever the design system draws chrome; everywhere else the design
    /// system answers the role the way it answers it on any other node.
    #[props(default)]
    material: Option<MaterialRole>,
    /// The bar across the top, where this screen wants one.
    #[props(default)]
    top_bar: Option<Element>,
    /// The destinations, or the actions that belong at the bottom of a phone screen.
    #[props(default)]
    bottom_bar: Option<Element>,
    /// The one action a screen is mostly about, where it has one.
    #[props(default)]
    floating_action: Option<Element>,
    /// The page.
    children: Element,
) -> Element {
    rsx! {
        scaffold {
            background: opt_paint(background),
            material: opt_role(material),
            if let Some(bar) = top_bar {
                scaffoldslot { slot: i64::from(u16::from(SlotRole::TopBar)), {bar} }
            }
            if let Some(bar) = bottom_bar {
                scaffoldslot { slot: i64::from(u16::from(SlotRole::BottomBar)), {bar} }
            }
            if let Some(action) = floating_action {
                scaffoldslot {
                    slot: i64::from(u16::from(SlotRole::FloatingAction)),
                    {action}
                }
            }
            scaffoldslot { slot: i64::from(u16::from(SlotRole::Content)), {children} }
        }
    }
}

/// A grid that only builds the rows it can show.
///
/// The windowing protocol is `LazyColumn`'s, unchanged: the Renderer asks for a range of
/// items and this materialises exactly that range. What a grid adds is that the range
/// arrives rounded to whole rows, because a row is what the Renderer lays out.
///
/// How wide a column is can be said two ways, and they are different questions. `columns`
/// is a count the screen insists on. `min_column_width` is a width below which a column
/// may not fall, and the Renderer divides its own width by it: that is the same judgement
/// as a size class, made where the width is known, so the Host does not make it.
///
/// Saying both is saying the count, because a count leaves nothing for the width to
/// decide.
#[component]
pub fn LazyGrid(
    /// Called with where the container is, at most once a frame while it scrolls and once
    /// more when it comes to rest. Left out, the Renderer is not asked to report it.
    #[props(default)]
    on_scroll_changed: Option<EventHandler<ScrollChange>>,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// A fixed number of columns.
    #[props(default)]
    columns: Option<u32>,
    /// The narrowest a column may be, where the count is the Renderer's to work out.
    #[props(default)]
    min_column_width: Option<f32>,
    item_count: usize,
    #[props(default)] key_of: Option<Callback<usize, String>>,
    item: Callback<usize, Element>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
) -> Element {
    let mut range = use_signal(|| (0_usize, 0_usize));
    let (start, count) = range();
    let first = start.min(item_count);
    let last = first.saturating_add(count).min(item_count);
    rsx! {
        lazygrid {
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onscrollchanged: optional_listener(on_scroll_changed, |change: &ScrollChange| *change),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            item_count: item_count as i64,
            columns: columns.map(i64::from),
            min_column_width: min_column_width.map(f64::from),
            onrangerequest: move |event: dioxus_core::Event<RangeRequest>| {
                let requested = event.data();
                range.set((requested.start(), requested.count()));
            },
            // The key sits on the loop's own element. Inside a nested block it would key
            // a fragment the loop does not see, and a reorder would rebuild every item.
            for (index, item_key) in (first..last).map(|index| {
                (index, key_of.map_or_else(|| index.to_string(), |key_of| key_of.call(index)))
            }) {
                composebox { key: "{item_key}", item_key, {item.call(index)} }
            }
        }
    }
}

/// A place files may be dropped.
///
/// A widget rather than a property on every container, because willingness has to be
/// absent by default and a handler cannot be: a listener is attached whether or not a
/// screen supplied one, so four containers each grew three records for saying nothing.
/// Being this widget is the willingness, and nothing else in the tree carries any of it.
///
/// Desktop only in effect. A phone has no notion of letting a file go over a window, so
/// the events never arrive there and the same screen compiles and runs unchanged.
#[component]
pub fn FileDropTarget(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    #[props(default)] alignment: Option<Alignment>,
    /// Files have come over this node. Nothing about what they are: the platforms
    /// disagree about what is knowable before a drop, and a screen that only lights up
    /// does not need to know.
    #[props(default)]
    on_files_entered: EventHandler<()>,
    /// The files that came over this node left it without being dropped here: onto
    /// another node or empty space, out of the window, or because the drag was
    /// cancelled. Every `on_files_entered` is followed by this or by `on_files_dropped`.
    #[props(default)]
    on_files_left: EventHandler<()>,
    /// Files were let go here.
    #[props(default)]
    on_files_dropped: EventHandler<FileDrop>,
    children: Element,
) -> Element {
    rsx! {
        filedroptarget {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            alignment: opt_role(alignment),
            onfilesentered: move |_: dioxus_core::Event<()>| on_files_entered.call(()),
            onfilesleft: move |_: dioxus_core::Event<()>| on_files_left.call(()),
            onfilesdropped: move |event: dioxus_core::Event<FileDrop>| {
                on_files_dropped.call(event.data().as_ref().clone());
            },
            {children}
        }
    }
}

/// A small token that is chosen or filters: a row of them narrows a list, or picks one
/// option out of a few.
///
/// Whether it is chosen is the Host's. `selected` is what it draws, and the only thing that
/// changes it is the Host's own `on_click` changing the value it passes in, so the chip on
/// screen and the filter the Host is applying cannot disagree. A chip that is a filter
/// toggles its own value; a chip that is one of a set clears its neighbours'. Which of the
/// two it is is the Host's business, so the click carries nothing.
///
/// `selected` is the Compose name for that state. On the wire it is the same "is this on"
/// boolean the toggles send.
///
/// What it looks like is the design system's: a Material filter chip with a tick, a
/// rounded Apple filter pill, a Fluent tag button, a GNOME pill button, and the rest.
#[component]
pub fn Chip(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    /// What the application drew behind the chip, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] fill_max_width: bool,
    #[props(into)] text: String,
    /// The meaning of a glyph before the label, never a picture.
    #[props(default)]
    icon: Option<IconRole>,
    #[props(default)] selected: bool,
    #[props(default = true)] enabled: bool,
    /// The line height as a multiple of the font size, as CSS's unitless `line-height`.
    /// Where both this and `line_height` are set, this one is used. Left out, nothing is
    /// sent.
    #[props(default)]
    line_height_em: Option<f32>,
    #[props(default)] on_click: EventHandler<()>,
) -> Element {
    rsx! {
        chip {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            fill_max_width,
            text,
            icon: opt_role(icon),
            checked: selected,
            line_height_em: line_height_em.map(f64::from),
            enabled,
            onclick: move |_| on_click.call(()),
        }
    }
}

/// The one action a screen is about: compose, add, new.
///
/// It carries what the action means, what it is called and what happens when it is
/// pressed, and nothing else. **Floating is one design system's answer, not the concept.**
/// Material floats a disc over the bottom corner of the page; the Apple systems put a plus
/// at the trailing end of the bar; Fluent sets an accent button at the head of the command
/// bar. Which one this is, and where it goes, is decided where the design system is, so
/// there is no modifier here that could place it and no property that could ask for a
/// shape.
///
/// Put it in a [`Scaffold`]'s `floating_action` slot, or as a child of the [`Box`] that
/// holds the page. Either way the frame it is in asks the design system where it goes.
/// Anywhere else, inside a row of a bar for example, it stays where it was declared.
///
/// The label is always sent. A system that draws the glyph alone still names the action
/// with it, so assistive technology never meets an unnamed control.
///
/// [`Box`]: crate::Box
#[component]
pub fn FloatingAction(
    #[props(default)] icon: Option<IconRole>,
    #[props(into)] text: String,
    #[props(default)] on_click: EventHandler<()>,
) -> Element {
    rsx! {
        floatingaction {
            text,
            icon: opt_role(icon),
            onclick: move |_| on_click.call(()),
        }
    }
}

/// A small mark on something else that says how many, that there is something new, or one
/// short word.
///
/// With one child it is attached to that child: an icon, an avatar, a destination. With no
/// child it stands on its own, the count at the end of a list row. Compose calls the first
/// a `BadgedBox` and the second a `Badge`; here they are one widget, because whether there
/// is something to attach to is already said by the children.
///
/// `value` is a count and `text` is a short word. With neither it is a dot. Where it sits
/// on its child, what shape it is, and whether 120 is written out or shortened to `99+`
/// are the design system's, so there is no property for a corner or a ceiling.
///
/// The colour is a role and never a literal, and it defaults to the error role the way
/// every one of these systems draws an unread count. The content is read out as part of
/// the child it is attached to, and never on its own.
#[component]
pub fn Badge(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// How many. Leave it out for a dot or a word: no count is not the same as a count of
    /// nothing, and only the screen knows which one it means.
    #[props(default)]
    value: Option<u32>,
    /// One short word, shown where a count would be. A count wins where both are given.
    #[props(default)]
    text: Option<String>,
    /// The role the mark is filled with. The error role where it is not given.
    #[props(default)]
    color: Option<ColorRole>,
    #[props(default)] children: Element,
) -> Element {
    rsx! {
        badge {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            count: value.map(i64::from),
            text,
            color: opt_paint(color.map(Paint::Role)),
            {children}
        }
    }
}

/// A region whose text can be dragged over and copied as one selection.
///
/// Every `Text` inside it, however deep and however many, is part of the same selection,
/// so a whole message of paragraphs, list items and code can be picked up in one drag and
/// copied with a line break between each block. Text outside one cannot be selected at all,
/// which is what keeps button labels and destinations from being dragged over as though
/// the screen were a document.
///
/// Buttons, checkboxes and the other controls inside it are left out of the selection and
/// keep working as they always do.
///
/// Nothing about selecting or copying reaches this side. What is selected, the copy
/// shortcut, the context menu and the clipboard all belong to the Renderer, so there is no
/// event to handle and no way to read or set the selection from here.
#[component]
pub fn SelectionContainer(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    children: Element,
    /// The shape of the pointer over this node. Left out, the widget under it decides.
    #[props(default)]
    cursor: Option<Cursor>,
    /// Whether text under this node can be selected. Left out, it follows the parent.
    #[props(default)]
    user_select: Option<UserSelect>,
    /// The kinds of pointer input `on_pointer` is called for. Left out, or empty, the
    /// node takes no pointer input at all.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`. Calling `consume` on
    /// the event keeps it from the nearest subscribed ancestor and from the Renderer's
    /// own handling.
    #[props(default)]
    on_pointer: EventHandler<PointerEvent>,
    /// Called when a pointer enters this node. Subscribes to `PointerKinds::ENTER`.
    #[props(default)]
    on_pointer_enter: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer leaves this node. Subscribes to `PointerKinds::LEAVE`.
    #[props(default)]
    on_pointer_leave: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer moves within this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_pointer_move: Option<EventHandler<PointerEvent>>,
    /// Called on a long-press pointer down on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_long_press: Option<EventHandler<PointerEvent>>,
    /// Called on a secondary click or context menu gesture. Subscribes to `PointerKinds::CONTEXT_MENU`.
    #[props(default)]
    on_context_menu: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag begins on this node. Subscribes to `PointerKinds::DOWN`.
    #[props(default)]
    on_drag_start: Option<EventHandler<PointerEvent>>,
    /// Called as a pointer moves during a drag on this node. Subscribes to `PointerKinds::MOVE`.
    #[props(default)]
    on_drag_move: Option<EventHandler<PointerEvent>>,
    /// Called when a pointer drag ends or cancels on this node. Subscribes to `PointerKinds::UP | PointerKinds::CANCEL`.
    #[props(default)]
    on_drag_end: Option<EventHandler<PointerEvent>>,
    /// Called on wheel or trackpad scroll over this node. Subscribes to `PointerKinds::WHEEL`.
    #[props(default)]
    on_scroll: Option<EventHandler<PointerEvent>>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
) -> Element {
    let pointer_gestures = PointerGestures {
        on_pointer_enter,
        on_pointer_leave,
        on_pointer_move,
        on_long_press,
        on_context_menu,
        on_drag_start,
        on_drag_move,
        on_drag_end,
        on_scroll,
    };
    rsx! {
        selectioncontainer {
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            cursor: opt_role(cursor),
            user_select: opt_role(user_select),
            pointer_kinds: pointer_gestures.kinds(pointer_kinds),
            onpointer: move |event: dioxus_core::Event<PointerEvent>| pointer_gestures.dispatch(on_pointer, (*event.data()).clone()),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            {children}
        }
    }
}

/// A side pane and a body, with a divider between them the user drags to change the side
/// pane's width.
///
/// Exactly two children: the side pane first, the body second. The side pane sits at the
/// start of the reading direction, so it is on the right in a right to left locale.
///
/// **The drag is not reported while it happens.** The divider follows the pointer on the
/// Renderer's side, like a scroll position, and `on_change` is called once, when it is let
/// go, with the side pane's width in dp. The same happens once when the width was changed
/// from the keyboard, when the keys are released. Narrowing the window shrinks the side
/// pane without telling anyone, and widening it again brings back the width the user chose.
///
/// `value` is the width the side pane opens at and the way to change it from here. Leave it
/// out to open at the design system's own sidebar width. Write what `on_change` reports back
/// into the signal that feeds `value`, the way a slider's value is kept: otherwise sending
/// the same width again later is not a change and nothing moves.
///
/// `min` and `max` bound the drag, in dp; left out, the design system's bounds apply.
/// With `collapsible`, dragging past `min` folds the side pane away and `on_change` reports
/// `0.0`; `value: Some(0.0)` opens it folded; a non-zero value, a drag back out or the
/// keyboard unfolds it to the width it had before, which is reported once. A sidebar toggle
/// is a button that sends `0.0` or the last width, with `IconRole::Sidebar` on it.
///
/// In a narrow place, measured by the split pane's own width rather than the window's, the
/// design system may show one pane at a time. `selected_index` then says which: `0` for the
/// side pane, `1` for the body. Choosing something in the side pane is the application's
/// event, so it is the application that sends `1`. Going back (the platform's back gesture
/// or the back button the design system draws) shows the side pane at once and calls
/// `on_dismiss` once, and the application answers by sending `0` and clearing its selection.
///
/// `label` names the divider for a screen reader, which reads it with the current width as
/// an adjustable control. Left out, the Renderer uses the platform's own word for a sidebar.
#[component]
pub fn SplitPane(
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// The side pane's width in dp, or `0.0` to open it folded. Left out, the design
    /// system's sidebar width.
    #[props(default)]
    value: Option<f32>,
    /// The narrowest the side pane may be dragged, in dp.
    #[props(default)]
    min: Option<f32>,
    /// The widest the side pane may be dragged, in dp.
    #[props(default)]
    max: Option<f32>,
    /// The width in dp below which the split pane shows one pane at a time instead of two.
    /// Left out, the design system's breakpoint.
    #[props(default)]
    collapse_below: Option<f32>,
    /// Whether the side pane may be folded away.
    #[props(default)]
    collapsible: bool,
    /// Which pane shows when only one fits: `0` the side pane, `1` the body.
    #[props(default)]
    selected_index: usize,
    /// What a screen reader calls the divider.
    #[props(default)]
    label: Option<String>,
    /// The side pane's width once a drag or a key press has finished, or `0.0` once folded.
    #[props(default)]
    on_change: EventHandler<f32>,
    /// The user went back from the body to the side pane while one pane shows at a time.
    #[props(default)]
    on_dismiss: EventHandler<()>,
    children: Element,
) -> Element {
    rsx! {
        splitpane {
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            value: value.map(f64::from),
            min: min.map(f64::from),
            max: max.map(f64::from),
            collapsible,
            collapse_below: opt_dp(collapse_below),
            selected_index: selected_index as i64,
            text: label,
            onchange: move |event: dioxus_core::Event<f64>| on_change.call(*event.data() as f32),
            ondismiss: move |_| on_dismiss.call(()),
            {children}
        }
    }
}

/// Several lines of code that the reader edits.
///
/// The document belongs to the Renderer from the moment it opens. The caret, the selection,
/// the scroll position, the undo history and anything an input method is still composing
/// stay there, exactly as a text field's do, and `on_change` hears about every committed
/// edit with the version of the document it produced. Give that to a language server as it
/// is: the range is in the document as it stood before the edit and columns are UTF-16
/// units, which is what a language server counts.
///
/// `text` is what the editor opens with, as version 0. Giving it text that differs from
/// what the editor holds replaces the whole document and starts again from version 0,
/// which is opening a file. Giving it the text it already holds does nothing, so an
/// application that writes each change back into the signal it passes here keeps the
/// reader's caret and undo history. To open the same text afresh, give the editor a new
/// key: a new node is a new document.
///
/// `document_key` names the document, and then its undo history moves with it: to an editor in
/// another window, or back to this one after it showed something else.
///
/// `syntax_spans` colour the text and `decorations` draw over it. Each run and each
/// decoration names the version its range was written against, and the editor moves it
/// along with whatever the reader typed since, dropping it where its text was deleted. So a
/// list computed while the reader kept typing still lands on the text it was about, and
/// the application has nothing to do until it has a newer list.
///
/// `handle` addresses the editor for edits the application makes itself: formatting,
/// accepting a completion, reloading a file. See [`crate::CodeEditorHandle`].
///
/// The weight of an underline and how faint a suggestion is are the design system's. The
/// gutter, the line numbers and the colours of the editor's parts are too, unless
/// `line_numbers`, the gutter sizes and `colors` say otherwise, and the text is set in its
/// monospace rung unless `type_role`, `font_size`, `line_height` or `font` do.
#[component]
pub fn CodeEditor(
    /// Called with where the container is, at most once a frame while it scrolls and once
    /// more when it comes to rest. Left out, the Renderer is not asked to report it.
    #[props(default)]
    on_scroll_changed: Option<EventHandler<ScrollChange>>,
    /// Whether the line numbers are drawn. Left out, they are.
    #[props(default)]
    line_numbers: Option<bool>,
    /// The least width of the line number column with its padding, in dp.
    #[props(default)]
    gutter_min_width: Option<f32>,
    /// The padding on each side of a line number, in dp.
    #[props(default)]
    gutter_padding: Option<f32>,
    /// The space between the gutter and the text, in dp.
    #[props(default)]
    text_inset: Option<f32>,
    /// The width of the fold column, in dp, while folds or fixed gutter columns are shown.
    /// Left out, the column is one row wide.
    #[props(default)]
    fold_column_width: Option<f32>,
    /// Whether Tab inserts spaces to the next tab stop (`true`) or a tab character
    /// (`false`). Left out, it inserts spaces.
    #[props(default)]
    insert_spaces: Option<bool>,
    /// The colours of the editor's own parts. A part not named keeps the design system's.
    #[props(default)]
    colors: compose_rust::code::CodeEditorColors,
    /// Called with the height of one row in physical pixels when the editor is first drawn
    /// and whenever it changes. Left out, the Renderer is not asked to report it.
    #[props(default)]
    on_code_metrics: Option<EventHandler<compose_rust::code::CodeMetrics>>,
    /// Called with how far the editor is scrolled down, in physical pixels, at most once a
    /// frame. The handle's `set_scroll_offset` takes the same unit. Left out, the Renderer
    /// is not asked to report it.
    #[props(default)]
    on_code_scrolled: Option<EventHandler<compose_rust::code::CodeScroll>>,
    /// Called with where the caret is drawn, its place in the document and its rectangle in
    /// the window's dp, when the caret moves or the view scrolls, at most once a frame. A
    /// suggestion list is placed under it. Left out, the Renderer is not asked to report it.
    #[props(default)]
    on_caret_rect: Option<EventHandler<compose_rust::code::CaretRect>>,
    /// Offered every key press before the editor handles it, except while an input method
    /// is composing. Calling `consume` on the event keeps the key from the editor, as
    /// `TextField`'s `on_key_down` does: Down does not move the caret and Enter inserts no
    /// line. Left out, the editor hears every key itself.
    #[props(default)]
    on_key_preview: Option<EventHandler<KeyEvent>>,
    /// The kinds of pointer input `on_code_pointer` is called for. Left out, or empty, none
    /// is reported.
    #[props(default)]
    pointer_kinds: Option<PointerKinds>,
    /// Called for each pointer event of the kinds in `pointer_kinds`, with the character
    /// under the pointer, or none over the gutter, past the end of a line or below the last
    /// one. Calling `consume` on its `event` keeps a press from moving the caret, which is
    /// what Cmd or Ctrl and a click needs to go to a definition. Left out, nothing is
    /// announced.
    #[props(default)]
    on_code_pointer: Option<EventHandler<compose_rust::code::CodePointer>>,
    /// Which side the minimap is drawn on: the whole document shrunk, with the part on
    /// screen marked, which a press or a drag scrolls to. `MinimapSide::Off` draws none.
    /// Left out, none is drawn and nothing is sent.
    #[props(default)]
    minimap: Option<compose_rust::MinimapSide>,
    /// Room left after lines that is not text, the way a diff lines its two sides up. A
    /// zone follows its line through edits and the caret passes over it. An empty list
    /// sends nothing.
    #[props(default)]
    view_zones: compose_rust::code::ViewZones,
    /// Where a line too long for the editor is broken onto the rows below: at the edge of
    /// the view, at a number of columns, or at whichever comes first. Left out, no line is
    /// broken and nothing is sent.
    #[props(default)]
    word_wrap: Option<compose_rust::code::WordWrap>,
    /// Room above the first line and below the last, in dp, as `(top, bottom)`. It lies
    /// inside the scrolled content, so it scrolls away with the text, while the gutter and
    /// its divider still fill the view. Left out, or both 0, nothing is sent.
    #[props(default)]
    content_padding_dp: Option<(f32, f32)>,
    /// Room above the first line alone, in dp: `content_padding_dp` with no room below.
    /// `content_padding_dp` takes its place when both are given.
    #[props(default)]
    content_padding_top_dp: Option<f32>,
    /// Keeps the fold column and the change bar column in the gutter whether or not the
    /// file has folds or changes, so the text starts at the same place in every file.
    #[props(default)]
    fixed_gutter_columns: bool,
    /// Called once for every grouped edit asked of the handle with
    /// [`crate::CodeEditorHandle::edit_group`], with whether it went in whole or why it
    /// stayed out. Left out, the Renderer is not asked to report it.
    #[props(default)]
    on_edit_group_result: Option<EventHandler<compose_rust::code::EditGroupResult>>,
    /// Called with every selection, the primary first, while the editor holds more than
    /// one, and once more when it is back to one. `on_selection_change` goes on hearing the
    /// primary selection alone.
    #[props(default)]
    on_selections_change: Option<EventHandler<compose_rust::code::SelectionsChange>>,
    /// The rung of the type ladder the text is set in. Left out, the design system's
    /// monospace rung.
    #[props(default)]
    type_role: Option<TypeRole>,
    /// The size of the text in sp, over the rung's.
    #[props(default)]
    font_size: Option<f32>,
    /// The height of a row in sp, over the rung's.
    #[props(default)]
    line_height: Option<f32>,
    /// The fonts to try, in order, for an editor set in the application's own monospace
    /// list. An empty list sends nothing.
    #[props(default)]
    font: compose_rust::fonts::FontRefs,
    /// The OpenType features the editor's text asks its font for, such as `liga` 0 and
    /// `calt` 0 to draw `->` as two glyphs. The line numbers keep the design system's.
    /// Left out, or empty, nothing is sent.
    #[props(into, default)]
    font_feature_settings: FontFeatures,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] width: Option<f32>,
    #[props(default)] height: Option<f32>,
    #[props(default)] padding: Option<f32>,
    #[props(default)] padding_role: Option<SpaceRole>,
    #[props(default)] background: Option<Paint>,
    #[props(default)] shape_role: Option<ShapeRole>,
    #[props(default)] corner_radius: Option<f32>,
    #[props(default)] corner_curve: Option<f32>,
    #[props(default)] size_in: Option<SizeIn>,
    /// What the application drew behind the node, blurred, desaturated and tinted
    /// inside its outline. Left out, nothing is sent.
    #[props(default)]
    backdrop: Option<Backdrop>,
    /// A registered brush the node and its children are seen through, as CSS
    /// `mask-image`: where the brush is clear, so is the node. Left out, nothing is sent.
    #[props(default)]
    mask: Option<compose_rust::ui::Mask>,
    /// Moves the node's size to the size it is laid out at, while its children keep
    /// theirs and are cut by the moving bounds. Left out, a change of size is at once.
    #[props(default)]
    size_motion: Option<compose_rust::ui::SizeMotion>,
    #[props(default)] aspect_ratio: Option<f32>,
    #[props(default)] match_height_constraints_first: bool,
    #[props(default)] min_touch_target: Option<f32>,
    #[props(default)] overlay: Option<Paint>,
    #[props(default)] sticky: bool,
    #[props(default)] unbounded_width: bool,
    #[props(default)] semantics: Option<Semantics>,
    #[props(into, default)] accessible_name: Option<String>,
    #[props(into, default)] descendant_key: Option<String>,
    #[props(into, default)] active_descendant: Option<String>,
    #[props(default)] border_width: Option<f32>,
    #[props(default)] border_color: Option<Paint>,
    #[props(default)] elevation: Option<f32>,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
    /// A name for the document, so its undo history and its selection belong to it rather than
    /// to this editor. An editor in another window given the same name and the same text takes
    /// them over, and an editor that shows another document finds them again when it comes
    /// back. Text that changed in between starts afresh.
    ///
    /// One name is one document in the whole application. A path alone also names the same path
    /// on another computer or in another folder, so put those in the name too. Left out, the
    /// history ends with the editor.
    #[props(into, default)]
    document_key: Option<String>,
    /// The document the editor opens with.
    #[props(into, default)]
    text: String,
    /// Colour runs for the syntax, usually in the code colour roles.
    #[props(default)]
    syntax_spans: compose_rust::code::SyntaxSpans,
    /// Underlines, lenses, hover anchors and inline suggestions.
    #[props(default)]
    decorations: compose_rust::code::Decorations,
    /// The stretches of lines that can be folded, and which of them are folded now.
    #[props(default)]
    folds: compose_rust::code::Folds,
    /// The marks drawn beside the line numbers.
    #[props(default)]
    gutter_decorations: compose_rust::code::GutterDecorations,
    /// How many columns a tab advances. Left to the design system where it is not given.
    #[props(default)]
    tab_width: Option<u32>,
    /// What edits asked of the application's own handle are addressed to.
    #[props(default)]
    handle: Option<crate::CodeEditorHandle>,
    /// Every committed edit, in order.
    #[props(default)]
    on_change: EventHandler<compose_rust::code::CodeChange>,
    /// An edit asked of the handle that the editor did not apply, because the reader had
    /// changed the same place in the meantime.
    #[props(default)]
    on_edit_rejected: EventHandler<compose_rust::code::EditRejected>,
    /// A pointer came to rest over a place in the editor, or left it.
    #[props(default)]
    on_hover: EventHandler<compose_rust::code::CodeHover>,
    /// The reader pressed the platform's save shortcut.
    #[props(default)]
    on_save: EventHandler<compose_rust::code::SaveRequest>,
    /// A lens was pressed or a suggestion accepted, named by the id it was given.
    #[props(default)]
    on_decoration_click: EventHandler<u64>,
    /// The selection moved.
    #[props(default)]
    on_selection_change: EventHandler<compose_rust::code::SelectionChange>,
    /// The lines on screen changed.
    #[props(default)]
    on_visible_range_change: EventHandler<compose_rust::code::VisibleRange>,
    /// The editor gained (true) or lost (false) the keyboard focus.
    #[props(default)]
    on_editor_focus_change: EventHandler<bool>,
    /// The reader folded or unfolded a stretch.
    #[props(default)]
    on_fold_change: EventHandler<compose_rust::code::FoldChange>,
    /// An input method started (true) or ended (false) a composition.
    #[props(default)]
    on_composition_change: EventHandler<bool>,
    /// The phases of the scrolls inside this node that `on_nested_scroll` hears. Left out,
    /// or empty, the node hears none.
    #[props(default)]
    nested_scroll_kinds: Option<NestedScrollKinds>,
    /// Called for each step, in the phases `nested_scroll_kinds` names, of this node's own
    /// scroll and of every scroll inside it. Calling `consume` on the step takes that much
    /// of it before it is applied.
    #[props(default)]
    on_nested_scroll: Option<EventHandler<NestedScroll>>,
) -> Element {
    rsx! {
        codeeditor {
            nested_scroll_kinds: nested_scroll_kinds.map(|kinds| i64::from(kinds.bits())),
            onnestedscroll: optional_listener(on_nested_scroll, NestedScroll::clone),
            onscrollchanged: optional_listener(on_scroll_changed, |change: &ScrollChange| *change),
            line_numbers,
            gutter_min_width_dp: opt_dp(gutter_min_width),
            gutter_padding_dp: opt_dp(gutter_padding),
            text_inset_dp: opt_dp(text_inset),
            fold_column_width_dp: opt_dp(fold_column_width),
            insert_spaces,
            code_editor_colors: (!colors.is_empty()).then(|| AttributeValue::any_value(colors)),
            oncodemetrics: optional_listener(on_code_metrics, |metrics: &compose_rust::code::CodeMetrics| *metrics),
            oncodescrolled: optional_listener(on_code_scrolled, |scroll: &compose_rust::code::CodeScroll| *scroll),
            oncaretrect: optional_listener(on_caret_rect, |caret: &compose_rust::code::CaretRect| *caret),
            onkeypreview: optional_listener(on_key_preview, |key: &KeyEvent| key.clone()),
            pointer_kinds: pointer_kinds.filter(|kinds| *kinds != PointerKinds::NONE).map(|kinds| i64::from(kinds.bits())),
            oncodepointer: optional_listener(on_code_pointer, |pointer: &compose_rust::code::CodePointer| pointer.clone()),
            minimap: opt_role(minimap),
            view_zones: (!view_zones.is_empty()).then(|| AttributeValue::any_value(view_zones)),
            word_wrap: word_wrap.map(compose_rust::code::WordWrap::to_value),
            content_padding_dp: content_padding_dp
                .or(content_padding_top_dp.map(|top| (top, 0.0)))
                .map(|(top, bottom)| compose_rust::code::ContentPadding::new(top, bottom))
                .filter(|padding| !padding.is_empty())
                .map(AttributeValue::any_value),
            fixed_gutter_columns: fixed_gutter_columns.then_some(true),
            oneditgroupresult: optional_listener(on_edit_group_result, |result: &compose_rust::code::EditGroupResult| *result),
            onselectionschange: optional_listener(on_selections_change, |change: &compose_rust::code::SelectionsChange| change.clone()),
            type_role: opt_role(type_role),
            font_size: opt_dp(font_size),
            line_height: opt_dp(line_height),
            font: (!font.is_empty()).then(|| AttributeValue::any_value(font)),
            font_feature_settings: font_feature_settings.attribute(),
            weight: opt_dp(weight.filter(|_| weight_fill)),
            weight_unfilled: opt_dp(weight.filter(|_| !weight_fill)),
            width: opt_dp(width),
            height: opt_dp(height),
            padding: opt_dp(padding),
            padding_role: opt_role(padding_role),
            background: opt_paint(background),
            shape_role: opt_role(shape_role),
            corner_radius: opt_dp(corner_radius),
            corner_curve: opt_dp(corner_curve),
            size_in: size_in.map(SizeIn::attribute),
            backdrop: backdrop.map(Backdrop::attribute),
            mask: mask.map(AttributeValue::any_value),
            size_motion: size_motion.map(AttributeValue::any_value),
            aspect_ratio: aspect_ratio_attr(aspect_ratio, match_height_constraints_first),
            min_touch_target: opt_dp(min_touch_target),
            overlay: opt_paint(overlay),
            sticky: sticky.then_some(true),
            unbounded_width: unbounded_width.then_some(true),
            semantics: semantics.map(Semantics::attribute),
            accessible_name,
            descendant_key,
            active_descendant,
            border_width: opt_dp(border_width),
            border_color: opt_paint(border_color),
            elevation: opt_dp(elevation),
            fill_max_width,
            fill_max_height,
            editor: handle.map(|handle| i64::from(handle.token())),
            document_key,
            text,
            // Left out entirely while there are none, so an editor without them sends
            // nothing for them at all.
            syntax_spans: (!syntax_spans.is_empty()).then(|| AttributeValue::any_value(syntax_spans)),
            decorations: (!decorations.is_empty()).then(|| AttributeValue::any_value(decorations)),
            folds: (!folds.is_empty()).then(|| AttributeValue::any_value(folds)),
            gutter_decorations: (!gutter_decorations.is_empty()).then(|| AttributeValue::any_value(gutter_decorations)),
            tab_width: tab_width.map(i64::from),
            oncodechange: move |event: dioxus_core::Event<compose_rust::code::CodeChange>| {
                on_change.call(event.data().as_ref().clone());
            },
            oneditrejected: move |event: dioxus_core::Event<compose_rust::code::EditRejected>| {
                on_edit_rejected.call(*event.data());
            },
            onhover: move |event: dioxus_core::Event<compose_rust::code::CodeHover>| {
                on_hover.call(*event.data());
            },
            onsave: move |event: dioxus_core::Event<compose_rust::code::SaveRequest>| {
                on_save.call(*event.data());
            },
            ondecorationclick: move |event: dioxus_core::Event<u64>| {
                on_decoration_click.call(*event.data());
            },
            onselectionchange: move |event: dioxus_core::Event<compose_rust::code::SelectionChange>| {
                on_selection_change.call(*event.data());
            },
            onvisiblerangechange: move |event: dioxus_core::Event<compose_rust::code::VisibleRange>| {
                on_visible_range_change.call(*event.data());
            },
            oneditorfocuschange: move |event: dioxus_core::Event<bool>| {
                on_editor_focus_change.call(*event.data());
            },
            onfoldchange: move |event: dioxus_core::Event<compose_rust::code::FoldChange>| {
                on_fold_change.call(*event.data());
            },
            oncompositionchange: move |event: dioxus_core::Event<bool>| {
                on_composition_change.call(*event.data());
            },
        }
    }
}

/// How wide one column of a [`Table`] is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColumnWidth {
    /// A width in dp.
    Fixed(f32),
    /// A share of the width left over once the other columns are placed. These are the
    /// columns that give way when the table is narrow.
    Weight(f32),
    /// As wide as the widest of the header and the cells drawn so far.
    Content,
}

/// One column of a [`Table`]: what its header says and how wide it is.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnSpec {
    label: String,
    width: ColumnWidth,
}

impl ColumnSpec {
    /// A column as wide as its widest drawn cell or its header, whichever is wider.
    pub fn content(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            width: ColumnWidth::Content,
        }
    }

    /// A column taking `weight` shares of the width the other columns leave.
    pub fn weight(label: impl Into<String>, weight: f32) -> Self {
        Self {
            label: label.into(),
            width: ColumnWidth::Weight(weight),
        }
    }

    /// A column `width` dp wide.
    pub fn fixed(label: impl Into<String>, width: f32) -> Self {
        Self {
            label: label.into(),
            width: ColumnWidth::Fixed(width),
        }
    }

    /// What the header says.
    pub fn label(&self) -> String {
        self.label.clone()
    }

    /// How wide the column is.
    pub fn width(&self) -> ColumnWidth {
        self.width
    }
}

/// Rows with the same columns, over a windowed list, with a header that stays put.
///
/// The body is a [`LazyColumn`], so only the rows the Renderer asked for exist, and row
/// `i` carries `row_key(i)` as its key: a row whose key moves is moved rather than rebuilt.
/// Each row is one `Row` whose cell `j` is as wide as `columns[j]` says, and the header's
/// cell `j` is given the same width, so the header and every row line up.
///
/// A `Content` column is measured. Each drawn cell in it and its header report their
/// width, and the column keeps the largest it has seen, so it does not shrink when the
/// widest row scrolls out. Changing `source` says the data was replaced, and the column
/// is measured again from the rows drawn after that. A cell is measured inside the width
/// the column already has, so a later cell wider than that is clipped to it.
///
/// With `sticky_header: false` the header is the list's first item and scrolls with the
/// rows. There is no horizontal scrolling: when the width runs short, the `Weight`
/// columns give way.
///
/// ```
/// use dioxus_compose::prelude::*;
///
/// #[derive(Clone, PartialEq)]
/// struct Job {
///     id: u32,
///     name: String,
///     status: String,
/// }
///
/// impl Job {
///     fn cell(&self, col: usize) -> String {
///         if col == 0 { self.name.clone() } else { self.status.clone() }
///     }
/// }
///
/// fn jobs() -> Element {
///     let rows = use_signal(|| {
///         vec![Job { id: 1, name: "build".into(), status: "running".into() }]
///     })();
///     let keys = rows.clone();
///     rsx! {
///         Table {
///             columns: vec![ColumnSpec::content("name"), ColumnSpec::weight("status", 1.0)],
///             row_count: rows.len(),
///             row_key: move |i: usize| keys[i].id.to_string(),
///             cell: move |(row, col): (usize, usize)| rsx! { Text { text: rows[row].cell(col) } },
///         }
///     }
/// }
/// # dioxus_compose::Host::new(jobs).rebuild().unwrap();
/// ```
#[component]
pub fn Table(
    columns: Vec<ColumnSpec>,
    row_count: usize,
    /// The key of row `i`, stable across reorders.
    row_key: Callback<usize, String>,
    /// The cell at `(row, column)`.
    cell: Callback<(usize, usize), Element>,
    /// The header cell of a column. Left out, the column's label as text.
    #[props(default)]
    header: Option<Callback<ColumnSpec, Element>>,
    /// Called with the row's index when a row is pressed. Left out, rows take no press.
    #[props(default)]
    on_row_click: Option<EventHandler<usize>>,
    /// Whether the header stays put above the scrolling rows.
    #[props(default = true)]
    sticky_header: bool,
    /// Names the data the rows come from. A different value means the data was replaced,
    /// and the `Content` columns are measured again.
    #[props(default)]
    source: u64,
    #[props(default)] weight: Option<f32>,
    /// With `false`, `weight` takes up to its share of the room left without stretching a
    /// shorter child to fill it, as Compose's `weight(w, fill = false)`.
    #[props(default = true)]
    weight_fill: bool,
    #[props(default)] fill_max_width: bool,
    #[props(default)] fill_max_height: bool,
) -> Element {
    let mut widths = use_signal(|| vec![0.0_f32; columns.len()]);
    let mut last_source = use_signal(|| source);
    if *dioxus_signals::ReadableExt::peek(&last_source) != source {
        last_source.set(source);
        widths.set(vec![0.0; columns.len()]);
    } else if dioxus_signals::ReadableExt::peek(&widths).len() != columns.len() {
        widths.set(vec![0.0; columns.len()]);
    }
    let header_cells = {
        let columns = columns.clone();
        move || {
            rsx! {
                Row {
                    fill_max_width: true,
                    for (index, column) in columns.iter().enumerate() {
                        TableCell {
                            key: "{index}",
                            width: column.width(),
                            column: index,
                            widths,
                            match header {
                                Some(header) => header.call(column.clone()),
                                None => rsx! { Text { text: column.label() } },
                            }
                        }
                    }
                }
            }
        }
    };
    let offset = usize::from(!sticky_header);
    let body_columns = columns.clone();
    let body_header = header_cells.clone();
    let item = Callback::new(move |index: usize| {
        if index < offset {
            return body_header();
        }
        let row = index - offset;
        rsx! {
            Row {
                fill_max_width: true,
                on_click: on_row_click.map(|handler| EventHandler::new(move |_: ()| handler.call(row))),
                for (index, column) in body_columns.iter().enumerate() {
                    TableCell {
                        key: "{index}",
                        width: column.width(),
                        column: index,
                        widths,
                        {cell.call((row, index))}
                    }
                }
            }
        }
    });
    let key_of = Callback::new(move |index: usize| {
        if index < offset {
            // Row keys are the application's, so the header's must be one no row has.
            "\u{0}header".to_string()
        } else {
            row_key.call(index - offset)
        }
    });
    rsx! {
        Column {
            weight,
            weight_fill,
            fill_max_width,
            fill_max_height,
            if sticky_header {
                {header_cells()}
            }
            LazyColumn {
                weight: 1.0,
                fill_max_width: true,
                item_count: row_count + offset,
                key_of,
                item,
            }
        }
    }
}

/// One cell of a [`Table`], given its column's width. A `Content` cell also measures what
/// it holds and raises the column's width when it is the widest seen.
#[component]
fn TableCell(
    width: ColumnWidth,
    column: usize,
    widths: dioxus_signals::Signal<Vec<f32>>,
    children: Element,
) -> Element {
    let size = use_node_size();
    let content = width == ColumnWidth::Content;
    let measured = size.measured().width_dp;
    let mut widths = widths;
    // Read with a subscription, so a reset of the column measures this cell again.
    let seen = dioxus_signals::ReadableExt::read(&widths)
        .get(column)
        .copied()
        .unwrap_or(0.0);
    if content
        && measured > seen
        && let Some(slot) = widths.write().get_mut(column)
    {
        *slot = measured;
    }
    let (fixed, share) = match width {
        ColumnWidth::Fixed(dp) => (Some(dp), None),
        ColumnWidth::Weight(share) => (None, Some(share)),
        ColumnWidth::Content => (Some(seen.max(measured)).filter(|dp| *dp > 0.0), None),
    };
    rsx! {
        ComposeBox {
            width: fixed,
            weight: share,
            if content {
                ComposeBox { observe_size: size.token(), {children} }
            } else {
                {children}
            }
        }
    }
}
