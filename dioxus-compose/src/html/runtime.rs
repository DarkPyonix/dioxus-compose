//! A screen written with HTML elements and CSS, as a compose-rust runtime.
//!
//! The Host drives it like any other runtime: build the tree, write what changed, run the
//! handler an event names. Every frame that renders goes the whole way: the `VirtualDom`
//! writes into the [`HtmlDom`]'s document, the document is laid out at the window's size,
//! the display list becomes a [`Plan`](crate::html::Plan), and the [`PlanBridge`] writes what
//! differs from the last plan into the batch. Events come back through the handlers the
//! bridge gave out and reach the DOM node's Dioxus handler: a click through
//! [`HtmlDom::click_node`], text through [`HtmlDom::input`] and [`HtmlDom::change`], Enter
//! through [`HtmlDom::submit`], a checkbox through [`HtmlDom::check`] and a select through
//! [`HtmlDom::select`]. Keys go through [`HtmlDom::key_down_input`] and
//! [`HtmlDom::key_up_input`], from the field they were pressed or released in or from the
//! box of an element that listens for keys, carrying modifiers, physical key code,
//! location, repeat and IME composition state. A field's focus goes through
//! [`HtmlDom::focus`] and [`HtmlDom::blur`].
//!
//! compose-rust reports both focus gain and focus loss, so focusing and leaving a field
//! without typing delivers `focus` followed by `blur`. Programmatic focus changes in the
//! DOM (from `autofocus`, `MountedData::set_focus` or `Tab` traversal) are forwarded to
//! the renderer via `RequestFocus`.
//!
//! `prefers-color-scheme` follows the theme's colour scheme when the application says
//! light or dark. When it follows the system, it follows the light or dark appearance the
//! renderer reports, and the scheme the configuration names until the first report.
//!
//! Text is measured by the configured [`TextMeasurer`](crate::html::TextMeasurer), the
//! renderer's measure call by default ([`RendererMeasurer`](crate::html::RendererMeasurer)),
//! and the renderer draws each run at the width that came out of it. The page asks for all
//! the runs a layout pass needs in one call. Parley answers while there is no renderer to
//! ask. The measure call also sizes the Compose widgets the page holds
//! ([`WidgetView`](crate::html::WidgetView)), whose content only the renderer knows.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll};

use std::cell::RefCell;
use std::rc::Rc;

use compose_rust::animation::{AnimationEventSubscription, on_animation_event};
use compose_rust::protocol::{HostEvent, ProtocolError};
use compose_rust::schema::{
    AnimationEventKind, ColorScheme as ThemeScheme, EventPayload, Key as WireKey,
    PointerKind as WirePointerKind, PointerType as WirePointerType,
    WheelDeltaMode as WireWheelMode,
};
use compose_rust::{AnimationMoment, Batch, RangeRequest, Runtime, WindowSize};
use dioxus_core::{Element, ScopeId};
use dioxus_html::{Code, Key, Location, Modifiers};

use crate::dom::{
    HtmlConfig, HtmlDom, KeyInput, PointerInput, PointerKind, PointerType, PressFocus,
    TextInputPhase, WheelMode,
};
use crate::html::scroll::{Report, ScrollSync};
use crate::html::{ColorScheme, NodeId, PlanKey, Rect};
use crate::paint::animate;
use crate::paint::bridge::{BridgeEvent, HostMomentKind, PlanBridge};
use crate::paint::plan::LiteralColours;

/// The viewport a page is laid out in before the renderer has said how large the window
/// is. The renderer reports the size of the page's box when it first lays it out, and the
/// page is laid out again at that size.
const FALLBACK_VIEWPORT: (f32, f32) = (800.0, 600.0);

thread_local! {
    /// The time of the frame the renderer is drawing on this thread, in nanoseconds, while
    /// a runtime renders it. `None` outside a frame and for a render an event started,
    /// which has no frame time. A page that is one island of a widget tree reads it here,
    /// since the tree's runtime is the one the renderer hands the time to.
    static FRAME_TIME: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Records the time of the frame being rendered, for the pages drawn in it.
pub(crate) fn set_frame_time(frame_time_nanos: Option<u64>) {
    FRAME_TIME.with(|time| time.set(frame_time_nanos));
}

fn frame_time() -> Option<u64> {
    FRAME_TIME.with(std::cell::Cell::get)
}

/// The clock CSS motions that change layout are resolved at, driven by the renderer's
/// frame times.
///
/// The document's clock moves only while such a motion runs, so a page at rest, or one
/// whose motions the renderer plays by itself (`opacity`, `transform`, colours), does no
/// work in a frame that changed nothing. A motion starts at whatever the document's clock
/// says when the change that starts it is laid out, which can be long after the last
/// frame the clock saw. The first frame after the start is therefore tied to that moment,
/// and every later frame moves the clock by the time that passed since it: the motion
/// begins at the frame after the change, from its start value, and never jumps ahead by
/// the time the page spent idle.
#[derive(Default)]
struct MotionClock {
    /// A frame time and the document time it stands for, from the first frame of the
    /// motion running now. `None` while nothing runs.
    anchor: Option<(u64, f64)>,
}

impl MotionClock {
    /// Moves the document's clock to the frame's time, when a motion the Host has to tick
    /// is running and the render has a frame time.
    fn advance(&mut self, dom: &mut HtmlDom, frame_time_nanos: Option<u64>) {
        let Some(nanos) = frame_time_nanos else {
            return;
        };
        if !dom.needs_frames() {
            self.anchor = None;
            return;
        }
        let (at, seconds) = *self.anchor.get_or_insert((nanos, dom.time()));
        let elapsed = nanos.saturating_sub(at) as f64 / 1e9;
        let now = seconds + elapsed;
        // The clock only moves forward, even if the renderer's frame times do not.
        if now > dom.time() {
            dom.set_time(now);
        }
    }

    /// Forgets the anchor once nothing runs, so the next motion is tied to its own start.
    fn settle(&mut self, dom: &HtmlDom) {
        if !dom.needs_frames() {
            self.anchor = None;
        }
    }
}

/// The factor the page is drawn at: what the renderer reported, kept to a number a page can
/// be laid out at. One before the renderer has said anything.
pub(crate) fn page_zoom() -> f32 {
    let k = compose_rust::zoom().k;
    if k.is_finite() && k > 0.0 { k } else { 1.0 }
}

/// A length the renderer measured, as the page's CSS pixels.
///
/// Window and box sizes arrive in zoomed dp: the units widgets are drawn in, which already
/// carry the application's share of the zoom, `1.2^level`. The page is drawn at
/// `k = os * 1.2^level`, so zoomed dp over the system's text size `os` is the width the
/// page is laid out in and the one a `width` media query is answered with.
pub(crate) fn css_extent(dp: f32) -> f32 {
    let os = compose_rust::zoom().os;
    if os.is_finite() && os > 0.0 {
        dp / os
    } else {
        dp
    }
}

/// The part of the window's title band beside its buttons, in CSS pixels, which
/// `env(titlebar-area-*)` reads: from the window's leading edge past the buttons there to
/// the buttons at its trailing edge, and the band's height from the window's top. `None`
/// for a window with no band, where each `env()` takes its fallback as in a browser that
/// draws no title bar overlay.
pub(crate) fn titlebar_area(window: WindowSize) -> Option<Rect> {
    let safe = window.safe_area;
    if !(safe.top > 0.0 && window.width_dp > 0.0) {
        return None;
    }
    let leading = safe.leading.max(0.0);
    let trailing = safe.trailing.max(0.0);
    let width = (window.width_dp - leading - trailing).max(0.0);
    Some(Rect::new(
        css_extent(leading),
        0.0,
        css_extent(width),
        css_extent(safe.top),
    ))
}

/// See [`HtmlRuntime::leaving`].
struct LeavingField {
    field: NodeId,
    /// The element pressed, or `None` when the press was on nothing that takes the focus.
    to: Option<NodeId>,
    /// Whether the renderer has been asked.
    asked: bool,
}

/// One HTML and CSS application, running as the Host's runtime.
pub struct HtmlRuntime {
    /// The name the page's widgets are registered under.
    owner: u32,
    dom: HtmlDom,
    bridge: PlanBridge,
    batch: Batch,
    /// The text each field last delivered to the page.
    typed: HashMap<NodeId, String>,
    /// Fields whose text changed since they last delivered `change`.
    edited: HashSet<NodeId>,
    /// The field that has the focus, as far as the page has been told.
    focused: Option<NodeId>,
    /// The renderer node that last received or reported keyboard focus.
    renderer_focused: Option<u32>,
    /// A press that is moving the focus out of a text field, until the field reports it.
    leaving: Option<LeavingField>,
    /// The scheme the configuration names, for an application whose theme follows the
    /// system, until the renderer has reported the system's.
    configured_scheme: ColorScheme,
    /// The reduced-motion setting the configuration names, until the renderer reports one.
    configured_reduced_motion: bool,
    /// The theme and design system the text sizes were measured under. A change of either
    /// makes the renderer's earlier answers wrong.
    measured_under: Option<(
        compose_rust::schema::Theme,
        compose_rust::schema::DesignSystem,
    )>,
    /// The animation moments the renderer reported since the last frame, which the next
    /// frame delivers to the page before it renders.
    moments: Rc<RefCell<Vec<AnimationMoment>>>,
    /// Keeps the registration for animation events for as long as the runtime lives.
    _moments: AnimationEventSubscription,
    /// Keeps the registration for the renderer's zoom reports for as long as the runtime
    /// lives. A report is answered with a frame only when something reads it, and the page
    /// does: it is laid out in a viewport and a resolution that depend on it.
    _zoom: compose_rust::zoom::ZoomSubscription,
    /// Keeps the registration for the renderer's display density reports, so a density
    /// report wakes a frame to flush any scroll offset request held before the first report.
    _density: compose_rust::density::DensitySubscription,
    /// Keeps the registration for the system's light or dark appearance, for the same
    /// reason: a page whose theme follows the system answers `prefers-color-scheme` with it.
    _scheme: compose_rust::theme::SystemColorSchemeSubscription,
    /// Keeps the registration for the platform's reduced-motion setting, so a change wakes a
    /// frame and updates `prefers-reduced-motion` media rules.
    _reduced_motion: compose_rust::animation::ReducedMotionSubscription,
    /// The `(layout_revision, viewport_w_bits, viewport_h_bits, zoom_bits)` last applied to
    /// `self.bridge`, so an unchanged frame skips `dom.plan` and `bridge.apply`.
    applied_revision: Option<(u64, u32, u32, u32)>,
    /// The registration under which the renderer reports the size of the box a
    /// whole-screen page is drawn in. `None` for a page that is one island in a tree, whose
    /// viewport the tree hands it.
    island_size: Option<compose_rust::window::NodeSizeSubscription>,
    /// The two reports the viewport is taken from, as they were last read, so the one that
    /// changed most recently is the one that counts.
    seen_island: WindowSize,
    seen_window: WindowSize,
    /// The size of the area the page is drawn in, in zoomed dp, from whichever report said
    /// so last. `None` until the renderer has reported anything.
    content_size: Option<(f32, f32)>,
    /// The page's scroll requests and what the renderer's scroll reports taught it.
    scroll: ScrollSync,
    /// Whether `env(titlebar-area-*)` follows the window's reports. It does for a
    /// whole-screen page whose configuration names no title bar area of its own.
    titlebar_follows_window: bool,
    /// Fields composing with an IME, each with the text it held when the composition
    /// started, so the composed part can be told apart from the text around it.
    composing: HashMap<NodeId, String>,
    /// The key last left to the input method of a box, and that box, until the next event.
    /// The renderer offers such a key to the boxes around it as well.
    passed_key: Option<(NodeId, KeyInput)>,
    /// Clipboard text waiting to be delivered as a `paste` event.
    pending_pastes: Rc<RefCell<Vec<PendingPaste>>>,
    /// The clock the page's layout motions run on, which follows the renderer's frames.
    clock: MotionClock,
}

/// A clipboard read a paste shortcut asked for, answered and waiting for the page.
struct PendingPaste {
    /// The element the shortcut was pressed in.
    node: NodeId,
    text: String,
    /// Whether the shortcut was pressed in a native field. The field pastes the text
    /// itself, at its caret, and reports the result as its new text, so the page only
    /// hears the `paste` event and inserts nothing.
    into_field: bool,
}

impl HtmlRuntime {
    pub fn new(app: fn() -> Element) -> Self {
        Self::with_config(app, HtmlConfig::default())
    }

    pub fn with_config(app: fn() -> Element, config: HtmlConfig) -> Self {
        // The page is the whole screen, so it names its own factor on a root of its own.
        let mut bridge = PlanBridge::new();
        bridge.wrap_in_island();
        // The renderer is asked to measure the island box, which fills the area the window
        // gives its content. That report comes with the first layout of the box, whatever
        // the window's size class is, so the page is laid out at its real size from the
        // first frame the renderer draws.
        let token = compose_rust::window::next_node_token();
        bridge.observe_island(token);
        let follows = config.titlebar_area.is_none();
        let mut runtime = Self::with_bridge(app, config, bridge, None);
        runtime.titlebar_follows_window = follows;
        runtime.island_size = Some(compose_rust::window::subscribe_node(
            token,
            std::sync::Arc::new(|| {}),
        ));
        runtime
    }

    /// A runtime whose page is one island inside a tree some other writer owns: its
    /// renderer node ids and handler ids start at the given bases, so they never collide
    /// with that writer's. It is driven with `render_into`, and the events the island's
    /// handlers name go to `Runtime::handle_event`.
    pub(crate) fn embedded(
        app: fn() -> Element,
        config: HtmlConfig,
        first_node: u32,
        first_handler: u64,
        window: Option<crate::dioxus_view::TreeWindow>,
    ) -> Self {
        let mut bridge = PlanBridge::with_id_bases(first_node, first_handler);
        bridge.size_scroll_to_viewport();
        Self::with_bridge(app, config, bridge, window)
    }

    fn with_bridge(
        app: fn() -> Element,
        config: HtmlConfig,
        bridge: PlanBridge,
        window: Option<crate::dioxus_view::TreeWindow>,
    ) -> Self {
        let configured_scheme = config.color_scheme;
        let configured_reduced_motion = config.reduced_motion;
        let moments: Rc<RefCell<Vec<AnimationMoment>>> = Rc::default();
        let sink = moments.clone();
        let subscription = on_animation_event(Rc::new(move |moment: AnimationMoment| {
            sink.borrow_mut().push(moment)
        }));
        let owner = crate::html_widget::new_owner();
        let scroll = ScrollSync::new();
        let density_subscription = scroll.subscribe_density();
        // The page's first render runs inside the constructor, and its widgets belong to it.
        let _owner = crate::html_widget::OwnerScope::enter(owner);
        Self {
            owner,
            moments,
            measured_under: None,
            _moments: subscription,
            _zoom: compose_rust::zoom::subscribe(std::sync::Arc::new(|| {})),
            _density: density_subscription,
            _scheme: compose_rust::subscribe_system_color_scheme(std::sync::Arc::new(|| {})),
            _reduced_motion: compose_rust::animation::subscribe_reduced_motion(
                std::sync::Arc::new(|| {}),
            ),
            focused: None,
            renderer_focused: None,
            leaving: None,
            configured_scheme,
            configured_reduced_motion,
            dom: HtmlDom::with_config_in(app, config, window),
            bridge,
            batch: Batch::new(),
            typed: HashMap::new(),
            edited: HashSet::new(),
            applied_revision: None,
            island_size: None,
            seen_island: WindowSize::default(),
            seen_window: WindowSize::default(),
            content_size: None,
            scroll,
            titlebar_follows_window: false,
            composing: HashMap::new(),
            passed_key: None,
            pending_pastes: Rc::default(),
            clock: MotionClock::default(),
        }
    }

    /// The document the application renders into.
    pub fn dom(&self) -> &HtmlDom {
        &self.dom
    }

    /// Builds every display list and plan from nothing when `on` is false. See
    /// [`HtmlDom::set_incremental_paint`]. Only with the `frame-phases` feature.
    #[cfg(feature = "frame-phases")]
    pub fn set_incremental_paint(&mut self, on: bool) {
        self.dom.set_incremental_paint(on);
    }

    /// The viewport the page is laid out in, in CSS pixels: the area the window draws it in.
    ///
    /// Two reports say how large that is. The island box's own is exact: the box fills the
    /// window's content area, which starts below the window's title band when the window
    /// has one. The window's report measures the whole window, title band included, and
    /// carries the band's height as `safe_area.top`, which the renderer pads the page down
    /// by, unless the window draws its content under the title bar, where nothing pads the
    /// page and the band is not taken out of its height. The box is observed on every dp
    /// change, so once it has reported it is the only one that counts. The window's report,
    /// less the band, stands in only until then.
    fn viewport(&mut self) -> (f32, f32) {
        let window = compose_rust::window_size();
        let island = self
            .island_size
            .as_ref()
            .map(|subscription| compose_rust::window::node_size(subscription.token()))
            .unwrap_or_default();
        let island_changed = island != self.seen_island;
        let window_changed = window != self.seen_window;
        self.seen_island = island;
        self.seen_window = window;
        let island_known = island.width_dp > 0.0 && island.height_dp > 0.0;
        if island_known {
            if island_changed || self.content_size.is_none() {
                self.content_size = Some((island.width_dp, island.height_dp));
            }
        } else if window_changed && window.width_dp > 0.0 && window.height_dp > 0.0 {
            let band = window.safe_area.top.max(0.0);
            let height = if window.height_dp > band {
                window.height_dp - band
            } else {
                window.height_dp
            };
            self.content_size = Some((window.width_dp, height));
        }
        match self.content_size {
            Some((width, height)) => (css_extent(width), css_extent(height)),
            None => FALLBACK_VIEWPORT,
        }
    }

    /// Lays the document out at the window's size and writes what changed on screen.
    fn draw(&mut self) {
        let viewport = self.viewport();
        if self.titlebar_follows_window {
            self.dom
                .set_titlebar_area(titlebar_area(compose_rust::window_size()));
        }
        let _owner = crate::html_widget::OwnerScope::enter(self.owner);
        crate::html_widget::render_islands(self.owner, &mut self.batch);
        for place in crate::html_widget::refresh(self.owner, viewport.0) {
            self.dom.mark_node_style_dirty(place);
        }
        if let Some(unchanged) = self.plan_at(viewport) {
            Self::apply_plan(
                &mut self.dom,
                &mut self.bridge,
                unchanged,
                viewport,
                &mut self.batch,
            );
        }
        self.scroll
            .write(&mut self.dom, &self.bridge, &mut self.batch);
        Self::sync_focus(
            &self.dom,
            &self.bridge,
            &mut self.focused,
            &mut self.renderer_focused,
            &mut self.leaving,
            crate::html_widget::take_focus(self.owner),
            &mut self.batch,
        );
        {
            let dom = &self.dom;
            crate::html_widget::set_boxes(self.owner, &|node| {
                let rect = dom.display_list()?.get(node)?.rect;
                Some((rect.width, rect.height))
            });
        }
        let bridge = &self.bridge;
        crate::html_widget::attach(
            self.owner,
            &|node| bridge.node_id(PlanKey::Node(node)),
            &mut self.batch,
        );
    }

    /// Writes into `batch` what turns the renderer's tree into the plan the document made
    /// last. The bridge reads the plan where the document keeps it, and is told what changed
    /// from the plan it drew last when the document made the one from the other, so it
    /// compares no plans itself.
    fn apply_plan(
        dom: &mut HtmlDom,
        bridge: &mut PlanBridge,
        unchanged: bool,
        viewport: (f32, f32),
        batch: &mut Batch,
    ) {
        let _span = frame_phase!(BridgeApply);
        let revision = dom.layout_revision();
        let changes = bridge
            .applied_revision()
            .and_then(|from| dom.take_plan_changes(from, revision));
        let dom = &*dom;
        let Some(plan) = dom.last_plan() else {
            return;
        };
        bridge.apply_lent(plan, unchanged, changes, viewport, dom, batch);
    }

    /// Lays the document out in `viewport`, in dp, and plans what to draw. `Some(true)` when
    /// the plan is the one drawn last, `Some(false)` for a new one, `None` when there is
    /// nothing to write.
    fn plan_at(&mut self, viewport: (f32, f32)) -> Option<bool> {
        // A media query that asks for the scheme is answered with the theme's, so a page
        // switched to dark with the rest of the application is restyled with it.
        let scheme = match compose_rust::theme::current_theme().color_scheme {
            ThemeScheme::Light => ColorScheme::Light,
            ThemeScheme::Dark => ColorScheme::Dark,
            ThemeScheme::FollowSystem => match compose_rust::system_color_scheme() {
                Some(compose_rust::SystemColorScheme::Light) => ColorScheme::Light,
                Some(compose_rust::SystemColorScheme::Dark) => ColorScheme::Dark,
                None => self.configured_scheme,
            },
        };
        self.dom.set_color_scheme(scheme);
        let reduced = match compose_rust::reduced_motion() {
            compose_rust::ReducedMotion::On => true,
            compose_rust::ReducedMotion::Off => false,
            compose_rust::ReducedMotion::Unknown => self.configured_reduced_motion,
        };
        self.dom.set_reduced_motion(reduced);
        let under = (
            compose_rust::theme::current_theme(),
            compose_rust::design_system(),
        );
        if self.measured_under.replace(under) != Some(under) {
            self.dom.invalidate_text_measurements();
        }
        // The theme's colour roles, as `--dxc-*` custom properties, set before the styles
        // are resolved so a switch restyles the page in the frame that changed the theme.
        self.dom
            .set_root_variables(&crate::theme_variables::theme_variable_declarations(
                &under.0,
                under.1,
                match scheme {
                    ColorScheme::Dark => ThemeScheme::Dark,
                    _ => ThemeScheme::Light,
                },
            ));
        // The page is drawn at `k`, so its text is measured at `k` and the layout is told
        // the resolution it is drawn at: a CSS pixel is one dp of the island's own
        // density, which the renderer scales by `k`. The viewport is already in CSS pixels.
        let zoom = page_zoom();
        self.dom.set_zoom(zoom);
        self.bridge.set_zoom(zoom);
        self.dom.layout(viewport.0, viewport.1, zoom);
        #[cfg(feature = "frame-phases")]
        crate::frame_phases::count(
            crate::frame_phases::Counter::EntriesBuilt,
            self.dom.display_list_stats().entries_built,
        );
        let rev_key = (
            self.dom.layout_revision(),
            viewport.0.to_bits(),
            viewport.1.to_bits(),
            zoom.to_bits(),
        );
        if self.applied_revision == Some(rev_key) {
            return None;
        }
        self.applied_revision = Some(rev_key);
        let _span = frame_phase!(Plan);
        let unchanged = self.dom.make_plan(&mut LiteralColours);
        #[cfg(feature = "frame-phases")]
        if unchanged == Some(false) {
            crate::frame_phases::count(
                crate::frame_phases::Counter::PlanNodesPlaced,
                self.dom.plan_stats().slots_placed,
            );
        }
        unchanged
    }

    /// Runs the page's pending work when `run_dom` says so, lays it out in `viewport` and
    /// writes what changed into `batch`, which belongs to the tree the page is an island
    /// of. Returns the node the page hangs from the first time it is written, for the
    /// caller to insert, and `None` on every later call.
    pub(crate) fn render_into(
        &mut self,
        viewport: (f32, f32),
        run_dom: bool,
        batch: &mut Batch,
    ) -> Option<u32> {
        let _owner = crate::html_widget::OwnerScope::enter(self.owner);
        if run_dom {
            self.clock.advance(&mut self.dom, frame_time());
            self.deliver_moments();
            self.deliver_pastes();
            {
                let _span = frame_phase!(VirtualDom);
                self.dom.render();
            }
            self.prune_removed_nodes();
        }
        let first = self.bridge.root_node().is_none();
        let _owner = crate::html_widget::OwnerScope::enter(self.owner);
        crate::html_widget::render_islands(self.owner, batch);
        for place in crate::html_widget::refresh(self.owner, viewport.0) {
            self.dom.mark_node_style_dirty(place);
        }
        if let Some(unchanged) = self.plan_at(viewport) {
            Self::apply_plan(&mut self.dom, &mut self.bridge, unchanged, viewport, batch);
        }
        self.scroll.write(&mut self.dom, &self.bridge, batch);
        Self::sync_focus(
            &self.dom,
            &self.bridge,
            &mut self.focused,
            &mut self.renderer_focused,
            &mut self.leaving,
            crate::html_widget::take_focus(self.owner),
            batch,
        );
        self.deliver_host_moments();
        // The page's layout gave every widget tree its box, which the tree reads with
        // `use_widget_box`, exactly as it does when the page is the root. Without this a
        // tree that waits for its box (a code editor must be told its size) never draws.
        {
            let dom = &self.dom;
            crate::html_widget::set_boxes(self.owner, &|node| {
                let rect = dom.display_list()?.get(node)?.rect;
                Some((rect.width, rect.height))
            });
        }
        let bridge = &self.bridge;
        crate::html_widget::attach(
            self.owner,
            &|node| bridge.node_id(PlanKey::Node(node)),
            batch,
        );
        self.clock.settle(&self.dom);
        if first { self.bridge.root_node() } else { None }
    }

    /// The name this page gives the widget trees it holds.
    pub(crate) fn owner(&self) -> u32 {
        self.owner
    }

    /// Whether `handler_id` was given out by this page.
    pub(crate) fn owns_handler(&self, handler_id: u64) -> bool {
        self.bridge.handler(handler_id).is_some()
    }

    /// Delivers the animation moments the renderer reported to the page, as the DOM events a
    /// browser sends for them: `animationstart`, `animationiteration` and `animationend`
    /// for a `@keyframes` animation, `transitionend` for a transition. The renderer reports
    /// only the moments the bridge asked for, which are the ones the page listens to.
    fn deliver_moments(&mut self) {
        let moments = std::mem::take(&mut *self.moments.borrow_mut());
        for moment in moments {
            let ended = moment.kind == AnimationEventKind::End;
            let Some(target) =
                self.bridge
                    .animation_target(moment.node_id, moment.animation_id, ended)
            else {
                continue;
            };
            let elapsed = moment.elapsed_ms / 1000.0;
            match (&target.name, moment.kind) {
                (Some(name), AnimationEventKind::Active) => {
                    self.dom
                        .animation_event(target.node, "animationstart", name, elapsed);
                }
                (Some(name), AnimationEventKind::Iteration) => {
                    self.dom
                        .animation_event(target.node, "animationiteration", name, elapsed);
                }
                (Some(name), AnimationEventKind::End) => {
                    self.dom
                        .animation_event(target.node, "animationend", name, elapsed);
                }
                (None, AnimationEventKind::Active) => {
                    let property = animate::css_name(target.property);
                    self.dom
                        .transition_moment(target.node, "transitionstart", property, elapsed);
                }
                (None, AnimationEventKind::End) => {
                    let property = animate::css_name(target.property);
                    self.dom.transition_event(target.node, property, elapsed);
                }
                _ => {}
            }
        }
    }

    /// Delivers the moments only the Host knows, which the last frame produced:
    /// `transitionrun` when it sent a transition, and `transitioncancel` or
    /// `animationcancel` when an animation that had not ended was replaced, cancelled or
    /// removed with its node. The page hears them in the order they happened, and a run
    /// always comes before the renderer's `transitionstart`, which only arrives later.
    fn deliver_host_moments(&mut self) {
        for moment in self.bridge.take_host_moments() {
            let property = animate::css_name(moment.property);
            let node = moment.node;
            let event = match (&moment.name, moment.kind) {
                (None, HostMomentKind::Run) => "transitionrun",
                (None, HostMomentKind::Cancel) => "transitioncancel",
                (Some(_), HostMomentKind::Cancel) => "animationcancel",
                (Some(_), HostMomentKind::Run) => continue,
            };
            // A removed node's handlers are gone with it. Dispatch would climb to the
            // elements around it, so the event is dropped unless the node still has its own.
            if moment.removed && !self.dom.listeners(node).contains(&event) {
                continue;
            }
            let _ = {
                match (&moment.name, moment.kind) {
                    (None, HostMomentKind::Run) => {
                        self.dom
                            .transition_moment(node, "transitionrun", property, moment.elapsed)
                    }
                    (None, HostMomentKind::Cancel) => self.dom.transition_moment(
                        node,
                        "transitioncancel",
                        property,
                        moment.elapsed,
                    ),
                    (Some(name), HostMomentKind::Cancel) => {
                        self.dom
                            .animation_event(node, "animationcancel", name, moment.elapsed)
                    }
                    (Some(_), HostMomentKind::Run) => None,
                }
            };
        }
    }

    /// The user did something in the field `node`, so it has the focus: `focus`, if the
    /// page has not been told yet, after `blur` for a field it still thinks has it.
    fn deliver_focus(&mut self, node: NodeId) {
        if self.focused == Some(node) {
            return;
        }
        if let Some(previous) = self.focused.take() {
            self.dom.blur(previous);
        }
        self.focused = Some(node);
        self.dom.focus(node);
    }

    /// The field `node` lost the focus: `change` if its text changed, then `blur`, in the
    /// order a browser sends them.
    fn deliver_blur(&mut self, node: NodeId) {
        if let Some(base) = self.composing.remove(&node) {
            let data = self.composed_text(node, &base);
            self.dom.composition_end(node, &data);
        }
        self.deliver_change(node);
        if self.focused == Some(node) {
            self.focused = None;
        }
        self.dom.blur(node);
    }

    /// Moves the focus to where a press took it.
    ///
    /// A text field takes the focus from a press by itself and reports it, and it reports
    /// losing it, so nothing is asked for one and leaving one waits for its report. No other
    /// box reports either: the page moves its own focus at once and asks the renderer again
    /// on every press, since the renderer's focus may have left the box unannounced.
    fn move_press_focus(&mut self, press: PressFocus) {
        self.leaving = None;
        let from = self.dom.explicit_focused();
        let to = match press {
            PressFocus::Element(node) if self.bridge.reports_focus(node) => return,
            PressFocus::Element(node) => Some(node),
            PressFocus::Nothing => None,
            PressFocus::Renderer => {
                if let Some(from) = from
                    && !self.bridge.reports_focus(from)
                {
                    self.dom.blur(from);
                    self.renderer_focused = None;
                }
                return;
            }
        };
        if let Some(field) = from
            && self.bridge.reports_focus(field)
        {
            self.leaving = Some(LeavingField {
                field,
                to,
                asked: false,
            });
            // The request is written with the next frame, so there has to be one.
            self.dom.mark_node_style_dirty(field);
            return;
        }
        match (to, from) {
            (Some(to), _) => {
                self.dom.focus(to);
                self.renderer_focused = None;
                self.dom.mark_node_style_dirty(to);
            }
            (None, Some(from)) => self.dom.blur(from),
            (None, None) => {}
        }
    }

    /// The text of a field reached the page: `input`, once per distinct text.
    fn deliver_text(&mut self, node: NodeId, text: &str) {
        self.deliver_focus(node);
        self.bridge.user_typed(node, text);
        if self.typed.get(&node).is_some_and(|typed| typed == text) {
            return;
        }
        self.typed.insert(node, text.to_owned());
        self.edited.insert(node);
        if let Some(base) = self.composing.get(&node) {
            let data = composed_part(base, text).to_owned();
            self.dom.composition_update(node, &data);
        }
        self.dom.input(node, text);
    }

    /// Whether the element `outer` is around `inner`.
    fn is_around(&self, outer: NodeId, inner: NodeId) -> bool {
        let document = self.dom.document();
        let parent = |node: &NodeId| document.get_node(*node).and_then(|node| node.parent);
        std::iter::successors(parent(&inner), parent).any(|node| node == outer)
    }

    /// What the IME has composed in `node` since its composition started from `base`.
    fn composed_text(&self, node: NodeId, base: &str) -> String {
        composed_part(base, &self.dom.field_text(node)).to_owned()
    }

    /// The user is done with a field: `change`, if its text changed since the last one.
    fn deliver_change(&mut self, node: NodeId) {
        if !self.edited.remove(&node) {
            return;
        }
        let text = self.typed.get(&node).cloned().unwrap_or_default();
        self.dom.change(node, &text);
    }

    /// Delivers pending clipboard paste events to their target DOM elements.
    fn deliver_pastes(&mut self) {
        let pastes = self.pending_pastes.borrow_mut().split_off(0);
        for paste in pastes {
            if paste.into_field {
                self.dom.paste_event(paste.node, &paste.text);
            } else {
                self.dom.paste(paste.node, &paste.text);
            }
        }
    }

    /// Drops per-node input state for DOM nodes removed in the last render so a reused
    /// slab id never inherits a removed node's focus, typed text or composition state.
    fn prune_removed_nodes(&mut self) {
        for node in self.dom.take_removed_nodes() {
            if self.focused == Some(node) {
                self.focused = None;
            }
            if let Some(leaving) = self.leaving.take_if(|leaving| leaving.field == node)
                && let Some(to) = leaving.to
            {
                // The field went away before it could report that it lost the focus.
                self.dom.focus(to);
            }
            self.typed.remove(&node);
            self.edited.remove(&node);
            self.composing.remove(&node);
            self.pending_pastes
                .borrow_mut()
                .retain(|paste| paste.node != node);
        }
    }

    /// Forwards DOM focus changes (from `autofocus`, programmatic focus calls or Tab
    /// traversal) to the renderer via `RequestFocus`. `editor` is a code editor in the page
    /// that was asked to take the keyboard: it goes out in place of the page's own change, so a
    /// field that is removed in the same frame does not take the keyboard from it.
    fn sync_focus(
        dom: &HtmlDom,
        bridge: &PlanBridge,
        focused: &mut Option<NodeId>,
        renderer_focused: &mut Option<u32>,
        leaving: &mut Option<LeavingField>,
        editor: Option<u32>,
        batch: &mut Batch,
    ) {
        let own = Self::own_focus(dom, bridge, focused, renderer_focused, leaving);
        if let Some(node_id) = editor.or(own) {
            batch.write(compose_rust::protocol::Mutation::RequestFocus { node_id });
        }
    }

    /// The node the page's own focus moved to since the last frame, 0 for none.
    fn own_focus(
        dom: &HtmlDom,
        bridge: &PlanBridge,
        focused: &mut Option<NodeId>,
        renderer_focused: &mut Option<u32>,
        leaving: &mut Option<LeavingField>,
    ) -> Option<u32> {
        let dom_focused = dom.explicit_focused();
        *focused = dom_focused;
        match leaving {
            // The page keeps the field focused until the field says it lost the focus, so
            // that `change`, `blur` and the new element's `focus` come in that order.
            Some(leaving) if dom_focused == Some(leaving.field) => {
                if leaving.asked {
                    return None;
                }
                leaving.asked = true;
                *renderer_focused = leaving.to.and_then(|node| bridge.focus_target_id(node));
                return Some(renderer_focused.unwrap_or(0));
            }
            _ => *leaving = None,
        }
        let desired = dom_focused.and_then(|node| bridge.focus_target_id(node));
        if desired == *renderer_focused {
            return None;
        }
        *renderer_focused = desired;
        Some(desired.unwrap_or(0))
    }
}

impl HtmlRuntime {
    /// What `Runtime::handle_event` does, apart from timing it.
    fn dispatch_event(&mut self, event: &HostEvent<'_>) -> Result<i64, ProtocolError> {
        // A widget answers for itself and does not consume a click, so the renderer offers
        // it to the clickable box around the widget, which arrives here as an ordinary
        // click on the page.
        if let Some(result) = crate::html_widget::route_event(event) {
            return result;
        }
        let Some(handler) = self.bridge.handler(event.handler_id) else {
            return Err(ProtocolError::InvalidValueKind(0));
        };
        if handler.node_id != event.node_id {
            return Err(ProtocolError::InvalidValueKind(0));
        }
        let node = handler.node;
        let passed_key = self.passed_key.take();
        match (handler.event, &event.payload) {
            (BridgeEvent::Click, EventPayload::Clicked) => {
                self.dom.click_node(node);
            }
            (BridgeEvent::TextChange, EventPayload::TextChanged(text)) => {
                self.deliver_text(node, text);
            }
            // Enter commits the text, ends the edit and submits the form, in the order a
            // browser does them. That is all Enter does in a single-line field, so the key
            // is answered as used and goes no further up the renderer's tree, where the
            // boxes around the field would deliver its `keydown` a second time.
            (BridgeEvent::TextSubmit, EventPayload::TextSubmitted(text)) => {
                self.deliver_text(node, text);
                self.deliver_change(node);
                self.dom.submit(node);
                return Ok(1);
            }
            (BridgeEvent::FocusLost, EventPayload::FocusLost) => {
                if self.renderer_focused == Some(event.node_id) {
                    self.renderer_focused = None;
                }
                self.deliver_blur(node);
                if let Some(leaving) = self.leaving.take_if(|leaving| leaving.field == node)
                    && let Some(to) = leaving.to
                {
                    self.dom.focus(to);
                }
            }
            (BridgeEvent::FocusGained, EventPayload::FocusGained) => {
                self.leaving = None;
                self.renderer_focused = Some(event.node_id);
                self.deliver_focus(node);
            }
            (
                kind @ (BridgeEvent::KeyDown | BridgeEvent::FieldKeyDown),
                EventPayload::KeyDown {
                    key,
                    shift_key,
                    ctrl_key,
                    alt_key,
                    meta_key,
                    repeat,
                    code,
                    text,
                },
            ) => {
                let modifiers = wire_modifiers(*shift_key, *ctrl_key, *alt_key, *meta_key);
                let is_composing =
                    self.composing.contains_key(&node) || self.dom.text_input_composing().is_some();
                let input = wire_key_input(*key, modifiers, *repeat, *code, text, is_composing);
                let dom_code = input.code;
                // A key left to an input method goes on up the renderer's tree. The page
                // heard it at every element around the box when it bubbled there.
                if let Some((from, passed)) = passed_key
                    && passed == input
                    && self.is_around(node, from)
                {
                    self.passed_key = Some((from, passed));
                    return Ok(0);
                }
                let from_field = kind == BridgeEvent::FieldKeyDown;
                if from_field {
                    self.deliver_focus(node);
                }
                let prevented = self.dom.key_down_input(Some(node), &input);
                if !prevented
                    && !is_composing
                    && shortcut_modifier(*ctrl_key, *meta_key)
                    && !*alt_key
                {
                    let is_v = text.eq_ignore_ascii_case("v") || matches!(dom_code, Code::KeyV);
                    let is_c = text.eq_ignore_ascii_case("c") || matches!(dom_code, Code::KeyC);
                    let is_x = text.eq_ignore_ascii_case("x") || matches!(dom_code, Code::KeyX);
                    if is_v {
                        let target = self.focused.unwrap_or(node);
                        let pending = self.pending_pastes.clone();
                        compose_rust::clipboard::read_text(move |result| {
                            if let Ok(Some(text)) = result {
                                pending.borrow_mut().push(PendingPaste {
                                    node: target,
                                    text,
                                    into_field: from_field,
                                });
                            }
                        });
                    } else if is_c {
                        let target = self.focused.unwrap_or(node);
                        self.dom.copy(target);
                    } else if is_x {
                        let target = self.focused.unwrap_or(node);
                        self.dom.cut(target);
                    }
                }
                self.deliver_pastes();
                // In a field, a key nobody prevented goes on to the field: Enter submits
                // or starts a line. From a box, the key has been offered to the element
                // and, by bubbling, to every element around it, so the boxes around this
                // one must not offer it again. A box the renderer runs an input method on
                // is like a field: a key nobody prevented goes on to the input method,
                // and one the page prevented does not, so no character arrives twice.
                let to_input_method = self.bridge.runs_input_method(node);
                if to_input_method && !prevented {
                    self.passed_key = Some((node, input));
                }
                let goes_on = from_field || to_input_method;
                return Ok(i64::from(prevented || !goes_on));
            }
            (
                kind @ (BridgeEvent::KeyUp | BridgeEvent::FieldKeyUp),
                EventPayload::KeyUp {
                    key,
                    shift_key,
                    ctrl_key,
                    alt_key,
                    meta_key,
                    repeat,
                    code,
                    text,
                },
            ) => {
                let modifiers = wire_modifiers(*shift_key, *ctrl_key, *alt_key, *meta_key);
                let is_composing =
                    self.composing.contains_key(&node) || self.dom.text_input_composing().is_some();
                let input = wire_key_input(*key, modifiers, *repeat, *code, text, is_composing);
                let from_field = kind == BridgeEvent::FieldKeyUp;
                let prevented = self.dom.key_up_input(Some(node), &input);
                return Ok(i64::from(prevented || !from_field));
            }
            (
                BridgeEvent::Pointer,
                EventPayload::Pointer {
                    kind,
                    pointer_id,
                    pointer_type,
                    x,
                    y,
                    buttons,
                    button,
                    modifiers,
                    click_count,
                    delta_x,
                    delta_y,
                    delta_mode,
                    ..
                },
            ) => {
                let input = PointerInput {
                    kind: match kind {
                        WirePointerKind::Move => PointerKind::Move,
                        WirePointerKind::Enter => PointerKind::Enter,
                        WirePointerKind::Leave => PointerKind::Leave,
                        WirePointerKind::Down => PointerKind::Down,
                        WirePointerKind::Up => PointerKind::Up,
                        WirePointerKind::Cancel => PointerKind::Cancel,
                        WirePointerKind::Wheel => PointerKind::Wheel,
                        WirePointerKind::ContextMenu => PointerKind::ContextMenu,
                    },
                    pointer_id: *pointer_id,
                    pointer_type: match pointer_type {
                        WirePointerType::Mouse => PointerType::Mouse,
                        WirePointerType::Touch => PointerType::Touch,
                        WirePointerType::Pen => PointerType::Pen,
                    },
                    x: *x,
                    y: *y,
                    buttons: *buttons,
                    button: *button,
                    modifiers: *modifiers,
                    click_count: *click_count,
                    delta_x: *delta_x,
                    delta_y: *delta_y,
                    delta_mode: match delta_mode {
                        WireWheelMode::Pixel => WheelMode::Pixel,
                        WireWheelMode::Line => WheelMode::Line,
                        WireWheelMode::Page => WheelMode::Page,
                    },
                };
                // A handler that prevents the default consumes the event, which keeps it
                // from the boxes around this one. The frame that restyles `:hover` and
                // `:active` is asked for by `poll_work`, as a handler's write is.
                let consumed = self.dom.pointer_event(node, &input);
                if let Some(focus) = self.dom.take_press_focus() {
                    self.move_press_focus(focus);
                }
                return Ok(i64::from(consumed));
            }
            (
                BridgeEvent::RangeRequested,
                EventPayload::RangeRequested {
                    start,
                    count,
                    first_visible,
                    focused,
                },
            ) => {
                self.dom.range_requested(
                    node,
                    RangeRequest::new(*start, *count, *first_visible, *focused),
                );
            }
            (
                kind @ (BridgeEvent::VerticalScroll | BridgeEvent::HorizontalScroll),
                EventPayload::ScrollChanged {
                    item,
                    x_px,
                    y_px,
                    max_x_px,
                    max_y_px,
                    viewport_width_px,
                    viewport_height_px,
                    ..
                },
            ) => {
                self.scroll.report(
                    &mut self.dom,
                    &self.bridge,
                    node,
                    kind == BridgeEvent::HorizontalScroll,
                    Report {
                        item: *item as usize,
                        x: *x_px,
                        y: *y_px,
                        max_x: *max_x_px,
                        max_y: *max_y_px,
                        width: *viewport_width_px,
                        height: *viewport_height_px,
                    },
                );
            }
            (BridgeEvent::CompositionChange, EventPayload::CompositionChanged { composing }) => {
                if *composing {
                    if !self.composing.contains_key(&node) {
                        let base = self.dom.field_text(node);
                        self.composing.insert(node, base);
                        // A browser's `compositionstart` carries the selected text the
                        // composition replaces. The field keeps its selection to itself, so
                        // the composition starts from nothing here.
                        self.dom.composition_start(node, "");
                    }
                } else if let Some(base) = self.composing.remove(&node) {
                    let data = self.composed_text(node, &base);
                    self.dom.composition_end(node, &data);
                }
            }
            (BridgeEvent::TextInput, payload) => {
                let Some((phase, text)) = text_input_report(payload) else {
                    return Err(ProtocolError::InvalidValueKind(0));
                };
                let Some(phase) = TextInputPhase::from_wire(phase) else {
                    return Err(ProtocolError::InvalidValueKind(0));
                };
                self.dom.text_input(node, phase, text);
            }
            (BridgeEvent::Toggle, EventPayload::ValueChanged(value)) => {
                self.dom.check(node, *value != 0.0);
            }
            (BridgeEvent::Choose, EventPayload::ValueChanged(value)) => {
                if *value < 0.0 {
                    return Err(ProtocolError::InvalidValueKind(0));
                }
                self.dom.select(node, *value as usize);
            }
            // A payload the handler was not given out for.
            _ => return Err(ProtocolError::InvalidValueKind(0)),
        }
        Ok(0)
    }
}

impl Runtime for HtmlRuntime {
    fn batch(&self) -> &Batch {
        &self.batch
    }

    fn batch_mut(&mut self) -> &mut Batch {
        &mut self.batch
    }

    /// The island box is the one node a whole-screen page asks to have measured, so its
    /// size reaches [`compose_rust::window::node_size`] and the page is laid out again.
    fn size_token(&self, node_id: u32) -> Option<u32> {
        let subscription = self.island_size.as_ref()?;
        (self.bridge.island_node() == Some(node_id)).then_some(subscription.token())
    }

    fn rebuild(&mut self) {
        self.draw();
        self.deliver_host_moments();
    }

    fn render(&mut self, frame_time_nanos: Option<u64>) {
        let _call = frame_call!(Render);
        let _owner = crate::html_widget::OwnerScope::enter(self.owner);
        set_frame_time(frame_time_nanos);
        self.clock.advance(&mut self.dom, frame_time_nanos);
        self.deliver_moments();
        self.deliver_pastes();
        {
            let _span = frame_phase!(VirtualDom);
            self.dom.render();
        }
        self.prune_removed_nodes();
        self.draw();
        self.deliver_host_moments();
        self.clock.settle(&self.dom);
        set_frame_time(None);
    }

    fn handle_event(&mut self, event: &HostEvent<'_>) -> Result<i64, ProtocolError> {
        let _call = frame_call!(Event);
        let result = {
            let _span = frame_phase!(EventHandler);
            self.dispatch_event(event)
        };
        frame_event_failed!(result);
        result
    }

    fn poll_work(&mut self, context: &mut Context<'_>) -> Poll<()> {
        let _call = frame_call!(Poll);
        // The Host closes the batch after this call, and this is the last place the frame
        // can see it.
        frame_probe_batch!(&mut self.batch);
        let _span = frame_phase!(PollWork);
        // A pointer that moved `:hover` or `:active` changed no signal, but the page has to
        // be restyled, so it asks for a frame as a handler's write does.
        let restyled = self.dom.take_pointer_restyle();
        // Text measured before the renderer could answer is measured again next frame.
        let relayout = self.dom.wants_relayout();
        // A motion that changes layout is drawn by the Host, a frame at a time, so the
        // next frame is asked for as long as one runs. Nothing is asked for once it ends.
        let moving = self.dom.needs_frames();
        let future = self.dom.virtual_dom_mut().wait_for_work();
        let mut future = pin!(future);
        let outer = future.as_mut().poll(context);
        // Every widget tree is polled whether or not the page has work, so each one has
        // registered the waker.
        if crate::html_widget::poll_islands(self.owner, context) {
            return Poll::Ready(());
        }
        if restyled {
            return Poll::Ready(());
        }
        if relayout {
            return Poll::Ready(());
        }
        if !self.pending_pastes.borrow().is_empty() {
            return Poll::Ready(());
        }
        if moving {
            return Poll::Ready(());
        }
        outer
    }

    /// A message's action runs in the root scope, so it can write signals and spawn tasks
    /// the way an event handler can.
    fn run_in_context(&mut self, action: &mut dyn FnMut()) {
        self.dom.virtual_dom_mut().in_scope(ScopeId::ROOT, action);
    }
}

/// Whether the modifiers held are the ones the platform's clipboard shortcuts use:
/// Command on Apple systems, Control elsewhere, alone either way.
///
/// A page built for the web runs on every system in one binary and cannot tell at compile
/// time which one it is on, so there either key alone counts: a browser on macOS sends
/// Command V, one on Windows or Linux sends Control V, and neither hands the page the
/// other combination for a paste.
fn shortcut_modifier(ctrl_key: bool, meta_key: bool) -> bool {
    if cfg!(target_arch = "wasm32") {
        ctrl_key != meta_key
    } else if cfg!(any(target_os = "macos", target_os = "ios")) {
        meta_key && !ctrl_key
    } else {
        ctrl_key && !meta_key
    }
}

/// The part of `text` an IME composed into a field that held `base` when the composition
/// started: what is left once the text both share at the start and at the end is taken
/// away. Composing types at one place, so the rest of the field is the same on both sides.
fn composed_part<'a>(base: &str, text: &'a str) -> &'a str {
    let prefix = base
        .char_indices()
        .zip(text.char_indices())
        .find(|((_, a), (_, b))| a != b)
        .map_or(base.len().min(text.len()), |((at, _), _)| at);
    let suffix = base[prefix..]
        .chars()
        .rev()
        .zip(text[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>();
    &text[prefix..text.len() - suffix]
}

fn wire_modifiers(shift_key: bool, ctrl_key: bool, alt_key: bool, meta_key: bool) -> Modifiers {
    let mut modifiers = Modifiers::empty();
    modifiers.set(Modifiers::SHIFT, shift_key);
    modifiers.set(Modifiers::CONTROL, ctrl_key);
    modifiers.set(Modifiers::ALT, alt_key);
    modifiers.set(Modifiers::META, meta_key);
    modifiers
}

/// The phase number and the text of a report from the input method running on a focusable
/// box: 0 a composition started, 1 the composing string changed, 2 it was committed or
/// cancelled, 3 text was committed without a composition. `None` for any other payload.
fn text_input_report<'a>(payload: &EventPayload<'a>) -> Option<(u32, &'a str)> {
    match payload {
        EventPayload::TextInput { phase, text } => Some((*phase, text)),
        _ => None,
    }
}

/// Converts a wire key event payload into a DOM [`KeyInput`], resolving the W3C `Code`
/// and `Location` from the USB HID usage ID when present and falling back to the wire
/// `Key` variant or ASCII character otherwise.
fn wire_key_input(
    key: WireKey,
    modifiers: Modifiers,
    repeat: bool,
    hid_code: u32,
    text: &str,
    is_composing: bool,
) -> KeyInput {
    let dom_key = match key {
        WireKey::Enter => Key::Enter,
        WireKey::Escape => Key::Escape,
        WireKey::Tab => Key::Tab,
        WireKey::Backspace => Key::Backspace,
        WireKey::Delete => Key::Delete,
        WireKey::ArrowUp => Key::ArrowUp,
        WireKey::ArrowDown => Key::ArrowDown,
        WireKey::ArrowLeft => Key::ArrowLeft,
        WireKey::ArrowRight => Key::ArrowRight,
        WireKey::Home => Key::Home,
        WireKey::End => Key::End,
        WireKey::PageUp => Key::PageUp,
        WireKey::PageDown => Key::PageDown,
        WireKey::F1 => Key::F1,
        WireKey::F2 => Key::F2,
        WireKey::F3 => Key::F3,
        WireKey::F4 => Key::F4,
        WireKey::F5 => Key::F5,
        WireKey::F6 => Key::F6,
        WireKey::F7 => Key::F7,
        WireKey::F8 => Key::F8,
        WireKey::F9 => Key::F9,
        WireKey::F10 => Key::F10,
        WireKey::F11 => Key::F11,
        WireKey::F12 => Key::F12,
        WireKey::ContextMenu => Key::ContextMenu,
        WireKey::Other => match text {
            "" | "Unidentified" => Key::Unidentified,
            "CapsLock" => Key::CapsLock,
            "Insert" => Key::Insert,
            "Control" => Key::Control,
            "Shift" => Key::Shift,
            "Alt" => Key::Alt,
            "Meta" => Key::Meta,
            "NumLock" => Key::NumLock,
            "ScrollLock" => Key::ScrollLock,
            "Pause" => Key::Pause,
            "PrintScreen" => Key::PrintScreen,
            other => Key::Character(other.to_string()),
        },
    };
    let (dom_code, location) = hid_code_and_location(hid_code).unwrap_or_else(|| {
        let fallback = wire_key_fallback_code(key)
            .or_else(|| fallback_code_for_char(text))
            .unwrap_or(Code::Unidentified);
        (fallback, Location::Standard)
    });
    KeyInput {
        key: dom_key,
        code: dom_code,
        location,
        modifiers,
        repeat,
        is_composing,
    }
}

/// Maps a USB HID Keyboard/Keypad page (0x07) usage ID to its W3C `Code` and `Location`.
fn hid_code_and_location(code: u32) -> Option<(Code, Location)> {
    let pair = match code {
        0x04 => (Code::KeyA, Location::Standard),
        0x05 => (Code::KeyB, Location::Standard),
        0x06 => (Code::KeyC, Location::Standard),
        0x07 => (Code::KeyD, Location::Standard),
        0x08 => (Code::KeyE, Location::Standard),
        0x09 => (Code::KeyF, Location::Standard),
        0x0A => (Code::KeyG, Location::Standard),
        0x0B => (Code::KeyH, Location::Standard),
        0x0C => (Code::KeyI, Location::Standard),
        0x0D => (Code::KeyJ, Location::Standard),
        0x0E => (Code::KeyK, Location::Standard),
        0x0F => (Code::KeyL, Location::Standard),
        0x10 => (Code::KeyM, Location::Standard),
        0x11 => (Code::KeyN, Location::Standard),
        0x12 => (Code::KeyO, Location::Standard),
        0x13 => (Code::KeyP, Location::Standard),
        0x14 => (Code::KeyQ, Location::Standard),
        0x15 => (Code::KeyR, Location::Standard),
        0x16 => (Code::KeyS, Location::Standard),
        0x17 => (Code::KeyT, Location::Standard),
        0x18 => (Code::KeyU, Location::Standard),
        0x19 => (Code::KeyV, Location::Standard),
        0x1A => (Code::KeyW, Location::Standard),
        0x1B => (Code::KeyX, Location::Standard),
        0x1C => (Code::KeyY, Location::Standard),
        0x1D => (Code::KeyZ, Location::Standard),
        0x1E => (Code::Digit1, Location::Standard),
        0x1F => (Code::Digit2, Location::Standard),
        0x20 => (Code::Digit3, Location::Standard),
        0x21 => (Code::Digit4, Location::Standard),
        0x22 => (Code::Digit5, Location::Standard),
        0x23 => (Code::Digit6, Location::Standard),
        0x24 => (Code::Digit7, Location::Standard),
        0x25 => (Code::Digit8, Location::Standard),
        0x26 => (Code::Digit9, Location::Standard),
        0x27 => (Code::Digit0, Location::Standard),
        0x28 => (Code::Enter, Location::Standard),
        0x29 => (Code::Escape, Location::Standard),
        0x2A => (Code::Backspace, Location::Standard),
        0x2B => (Code::Tab, Location::Standard),
        0x2C => (Code::Space, Location::Standard),
        0x2D => (Code::Minus, Location::Standard),
        0x2E => (Code::Equal, Location::Standard),
        0x2F => (Code::BracketLeft, Location::Standard),
        0x30 => (Code::BracketRight, Location::Standard),
        0x31 => (Code::Backslash, Location::Standard),
        0x33 => (Code::Semicolon, Location::Standard),
        0x34 => (Code::Quote, Location::Standard),
        0x35 => (Code::Backquote, Location::Standard),
        0x36 => (Code::Comma, Location::Standard),
        0x37 => (Code::Period, Location::Standard),
        0x38 => (Code::Slash, Location::Standard),
        0x39 => (Code::CapsLock, Location::Standard),
        0x3A => (Code::F1, Location::Standard),
        0x3B => (Code::F2, Location::Standard),
        0x3C => (Code::F3, Location::Standard),
        0x3D => (Code::F4, Location::Standard),
        0x3E => (Code::F5, Location::Standard),
        0x3F => (Code::F6, Location::Standard),
        0x40 => (Code::F7, Location::Standard),
        0x41 => (Code::F8, Location::Standard),
        0x42 => (Code::F9, Location::Standard),
        0x43 => (Code::F10, Location::Standard),
        0x44 => (Code::F11, Location::Standard),
        0x45 => (Code::F12, Location::Standard),
        0x46 => (Code::PrintScreen, Location::Standard),
        0x47 => (Code::ScrollLock, Location::Standard),
        0x48 => (Code::Pause, Location::Standard),
        0x49 => (Code::Insert, Location::Standard),
        0x4A => (Code::Home, Location::Standard),
        0x4B => (Code::PageUp, Location::Standard),
        0x4C => (Code::Delete, Location::Standard),
        0x4D => (Code::End, Location::Standard),
        0x4E => (Code::PageDown, Location::Standard),
        0x4F => (Code::ArrowRight, Location::Standard),
        0x50 => (Code::ArrowLeft, Location::Standard),
        0x51 => (Code::ArrowDown, Location::Standard),
        0x52 => (Code::ArrowUp, Location::Standard),
        0x53 => (Code::NumLock, Location::Standard),
        0x54 => (Code::NumpadDivide, Location::Numpad),
        0x55 => (Code::NumpadMultiply, Location::Numpad),
        0x56 => (Code::NumpadSubtract, Location::Numpad),
        0x57 => (Code::NumpadAdd, Location::Numpad),
        0x58 => (Code::NumpadEnter, Location::Numpad),
        0x59 => (Code::Numpad1, Location::Numpad),
        0x5A => (Code::Numpad2, Location::Numpad),
        0x5B => (Code::Numpad3, Location::Numpad),
        0x5C => (Code::Numpad4, Location::Numpad),
        0x5D => (Code::Numpad5, Location::Numpad),
        0x5E => (Code::Numpad6, Location::Numpad),
        0x5F => (Code::Numpad7, Location::Numpad),
        0x60 => (Code::Numpad8, Location::Numpad),
        0x61 => (Code::Numpad9, Location::Numpad),
        0x62 => (Code::Numpad0, Location::Numpad),
        0x63 => (Code::NumpadDecimal, Location::Numpad),
        0x64 => (Code::IntlBackslash, Location::Standard),
        0x65 => (Code::ContextMenu, Location::Standard),
        0x67 => (Code::NumpadEqual, Location::Numpad),
        0x68 => (Code::F13, Location::Standard),
        0x69 => (Code::F14, Location::Standard),
        0x6A => (Code::F15, Location::Standard),
        0x6B => (Code::F16, Location::Standard),
        0x6C => (Code::F17, Location::Standard),
        0x6D => (Code::F18, Location::Standard),
        0x6E => (Code::F19, Location::Standard),
        0x6F => (Code::F20, Location::Standard),
        0x70 => (Code::F21, Location::Standard),
        0x71 => (Code::F22, Location::Standard),
        0x72 => (Code::F23, Location::Standard),
        0x73 => (Code::F24, Location::Standard),
        0x85 => (Code::NumpadComma, Location::Numpad),
        0xE0 => (Code::ControlLeft, Location::Left),
        0xE1 => (Code::ShiftLeft, Location::Left),
        0xE2 => (Code::AltLeft, Location::Left),
        0xE3 => (Code::MetaLeft, Location::Left),
        0xE4 => (Code::ControlRight, Location::Right),
        0xE5 => (Code::ShiftRight, Location::Right),
        0xE6 => (Code::AltRight, Location::Right),
        0xE7 => (Code::MetaRight, Location::Right),
        _ => return None,
    };
    Some(pair)
}

fn wire_key_fallback_code(key: WireKey) -> Option<Code> {
    let code = match key {
        WireKey::Enter => Code::Enter,
        WireKey::Escape => Code::Escape,
        WireKey::Tab => Code::Tab,
        WireKey::Backspace => Code::Backspace,
        WireKey::Delete => Code::Delete,
        WireKey::ArrowUp => Code::ArrowUp,
        WireKey::ArrowDown => Code::ArrowDown,
        WireKey::ArrowLeft => Code::ArrowLeft,
        WireKey::ArrowRight => Code::ArrowRight,
        WireKey::Home => Code::Home,
        WireKey::End => Code::End,
        WireKey::PageUp => Code::PageUp,
        WireKey::PageDown => Code::PageDown,
        WireKey::F1 => Code::F1,
        WireKey::F2 => Code::F2,
        WireKey::F3 => Code::F3,
        WireKey::F4 => Code::F4,
        WireKey::F5 => Code::F5,
        WireKey::F6 => Code::F6,
        WireKey::F7 => Code::F7,
        WireKey::F8 => Code::F8,
        WireKey::F9 => Code::F9,
        WireKey::F10 => Code::F10,
        WireKey::F11 => Code::F11,
        WireKey::F12 => Code::F12,
        WireKey::ContextMenu => Code::ContextMenu,
        WireKey::Other => return None,
    };
    Some(code)
}

fn fallback_code_for_char(text: &str) -> Option<Code> {
    let mut chars = text.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let code = match ch.to_ascii_lowercase() {
        'a' => Code::KeyA,
        'b' => Code::KeyB,
        'c' => Code::KeyC,
        'd' => Code::KeyD,
        'e' => Code::KeyE,
        'f' => Code::KeyF,
        'g' => Code::KeyG,
        'h' => Code::KeyH,
        'i' => Code::KeyI,
        'j' => Code::KeyJ,
        'k' => Code::KeyK,
        'l' => Code::KeyL,
        'm' => Code::KeyM,
        'n' => Code::KeyN,
        'o' => Code::KeyO,
        'p' => Code::KeyP,
        'q' => Code::KeyQ,
        'r' => Code::KeyR,
        's' => Code::KeyS,
        't' => Code::KeyT,
        'u' => Code::KeyU,
        'v' => Code::KeyV,
        'w' => Code::KeyW,
        'x' => Code::KeyX,
        'y' => Code::KeyY,
        'z' => Code::KeyZ,
        '0' => Code::Digit0,
        '1' => Code::Digit1,
        '2' => Code::Digit2,
        '3' => Code::Digit3,
        '4' => Code::Digit4,
        '5' => Code::Digit5,
        '6' => Code::Digit6,
        '7' => Code::Digit7,
        '8' => Code::Digit8,
        '9' => Code::Digit9,
        ' ' => Code::Space,
        '-' => Code::Minus,
        '=' => Code::Equal,
        '[' => Code::BracketLeft,
        ']' => Code::BracketRight,
        '\\' => Code::Backslash,
        ';' => Code::Semicolon,
        '\'' => Code::Quote,
        '`' => Code::Backquote,
        ',' => Code::Comma,
        '.' => Code::Period,
        '/' => Code::Slash,
        _ => return None,
    };
    Some(code)
}

/// The runtime factory for one HTML and CSS application.
///
/// `config` is called for each runtime the Host makes: once at start, and again when the
/// renderer asks for the whole tree after losing it. A function rather than a value,
/// because a configuration holds the measurer and the image resolver, which belong to one
/// document.
pub fn runtime_for(
    app: fn() -> Element,
    config: fn() -> HtmlConfig,
) -> impl Fn() -> Box<dyn Runtime> + Send + Sync + 'static {
    move || Box::new(HtmlRuntime::with_config(app, config())) as Box<dyn Runtime>
}

/// Runs an HTML and CSS application in a window, with the default configuration. Does not
/// return while it is running. [`LaunchBuilder::with_html`](crate::LaunchBuilder::with_html)
/// takes a configuration, a theme or a window.
pub fn launch(app: fn() -> Element) {
    crate::LaunchBuilder::new()
        .with_html(HtmlConfig::default)
        .launch(app);
}
