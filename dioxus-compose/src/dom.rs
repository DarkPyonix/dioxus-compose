//! A Dioxus app over a blitz-dom document: mutations in, display lists out, pointers routed
//! back to handlers.
//!
//! The form controls' behaviour (what a click on a checkbox or a submit button does, and
//! the values a form event carries) is in [`form`], and the writer that applies Dioxus
//! mutations to the document in `writer`.

mod drag;
pub(crate) mod form;
mod pointer;
mod resize;
mod scroll;
mod semantics;
mod writer;

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::sync::{Arc, Once};
use std::task::{Context, RawWaker, RawWakerVTable, Waker};

use blitz_dom::{BaseDocument, DocumentConfig, NodeData, UserAgentStylesheet};
use blitz_html::HtmlProvider;
use blitz_traits::net::{DummyNetProvider, Url};
use blitz_traits::shell::{ColorScheme, Viewport};
use compose_rust::RangeRequest;
use dioxus_core::{Element, ElementId, Event, VirtualDom};
use dioxus_html::geometry::euclid::{Point2D, Size2D, Vector2D};
use dioxus_html::geometry::{
    ClientPoint, ElementPoint, PagePoint, PixelsRect, PixelsSize, PixelsVector2D, ScreenPoint,
};
use dioxus_html::input_data::{MouseButton, MouseButtonSet};
use dioxus_html::point_interaction::{
    InteractionElementOffset, InteractionLocation, ModifiersInteraction, PointerInteraction,
};
use dioxus_html::{
    AnimationData, Code, CompositionData, FocusData, HasAnimationData, HasCancelData,
    HasClipboardData, HasCompositionData, HasFocusData, HasImageData, HasKeyboardData,
    HasMediaData, HasMouseData, HasSelectionData, HasToggleData, HasTouchData, HasTransitionData,
    HasVisibleData, HtmlEventConverter, Key, KeyboardData, Location, Modifiers, MountedData,
    MountedError, MouseData, PlatformEventData, RenderedElementBacking, ScrollBehavior,
    ScrollToOptions, TouchPoint, TransitionData,
};

use crate::html::NodeId;
use crate::layout::font_face::{self, FontFaces};
use crate::layout::image::{ImageLookup, ResourceResolver, UNRESOLVED_BASE, apply_natural_sizes};
use crate::layout::measure::TextMeasurer;
use crate::layout::renderer_measure::RendererMeasurer;
use crate::layout::{
    LayoutState, local, resolve_styles, resolve_styles_incremental, run_layout,
    run_layout_incremental,
};
use crate::paint::bridge::ClickTargets;
use crate::paint::build::{Placements, Prior, PriorChanges, build_display_list_from};
use crate::paint::display_list::{
    AnimatedProperty, DisplayList, DisplayListDiff, FlattenedSpace, InputKind, Rect, Sides,
};
use crate::paint::motion::{
    MotionState, Playing, SETTLE_MARGIN, Scan, rewrite_reduced_motion, transitions,
};
#[cfg(feature = "frame-phases")]
use crate::paint::plan::PlanStats;
use crate::paint::plan::{ColourResolver, IncrementalPlan, Plan, PlanChange, plan_from_images};
pub(crate) use pointer::PressFocus;
pub use pointer::{
    AppRegion, Cursor, PointerInput, PointerKind, PointerSubscription, PointerType, UserSelect,
    WheelMode,
};
pub use scroll::ScrollPosition;
pub(crate) use scroll::{LazyPlace, ScrollRequest};
pub(crate) use semantics::NodeSemantics;
use writer::{DomWriter, WriterState, attribute_name, element_name};

/// What a browser's own stylesheet says about form controls and blitz-dom's does not.
///
/// - A `<select>` is a box of its own, and its options are not drawn in the page, since
///   the renderer's dropdown lists them.
/// - Buttons, inputs, selects and text areas do not inherit the page's font or its text
///   settings. Chromium gives them `font: -webkit-small-control`, which is 13.333px of the
///   system font on a `normal` line, and resets the spacing, transform, indent and shadow
///   of their text. A page that wants its own font on a control says so (`font: inherit`),
///   and its rule wins over these.
/// - A button's label is centred across (`text-align: center`); the layout centres it top
///   to bottom. A button's `width` and `height` are its border box (`box-sizing:
///   border-box`), as in Chromium.
/// - A checkbox and a radio button are Chromium's: 13 by 13, `border-box`, with Chromium's
///   margins, and without the padding, border and background blitz-dom's `input` rule gives
///   every input. The renderer's control fills the box, so neither is drawn around it. Their
///   `appearance` is `auto`, where the property itself starts as `none`.
/// - The label of a control is not text to select, unless the page says so.
pub(crate) fn form_controls_sheet() -> UserAgentStylesheet {
    static SHEET: std::sync::LazyLock<UserAgentStylesheet> =
        std::sync::LazyLock::new(|| UserAgentStylesheet::parse(FORM_CONTROLS_CSS));
    SHEET.clone()
}

/// The CSS text of [`form_controls_sheet`].
const FORM_CONTROLS_CSS: &str = "\
select { display: inline-block; }
select option, select optgroup { display: none; }
input, textarea, select, button {
    font: 13.333333px system-ui;
    letter-spacing: normal;
    word-spacing: normal;
    line-height: normal;
    text-transform: none;
    text-indent: 0;
    text-shadow: none;
    text-align: start;
}
button, input[type=\"button\"], input[type=\"submit\"], input[type=\"reset\"] {
    text-align: center;
    box-sizing: border-box;
}
input[type=\"checkbox\"], input[type=\"radio\"] {
    box-sizing: border-box; width: 13px; height: 13px;
    padding: initial; border: initial; border-radius: initial; background-color: initial;
}
input[type=\"checkbox\"], input[type=\"radio\"] { appearance: auto; }
button, select, option, optgroup,
input:is([type=\"button\"], [type=\"submit\"], [type=\"reset\"], [type=\"checkbox\"],
    [type=\"radio\"], [type=\"color\"], [type=\"file\"], [type=\"image\"], [type=\"range\"]) {
    user-select: none;
}
input[type=\"checkbox\"] { margin: 3px 3px 3px 4px; }
input[type=\"radio\"] { margin: 3px 3px 0 5px; }
";

/// Replaces each `env()` that names a window variable the Host knows with its value in
/// pixels: `safe-area-inset-*` when `insets` is set and `titlebar-area-*` when `titlebar` is
/// set. Any other `env()` is left as written, with the ones inside its fallback rewritten.
pub(crate) fn rewrite_env(css: &str, insets: Option<Sides<f32>>, titlebar: Option<Rect>) -> String {
    if insets.is_none() && titlebar.is_none() {
        return css.to_string();
    }
    let lower = css.to_ascii_lowercase();
    let mut out = String::with_capacity(css.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find("env(") {
        let start = at + found;
        let args = start + 4;
        // The matching close parenthesis, and the first comma outside nested ones.
        let mut depth = 1;
        let mut comma = None;
        let mut close = None;
        for (index, byte) in lower.as_bytes()[args..].iter().enumerate() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(args + index);
                        break;
                    }
                }
                b',' if depth == 1 && comma.is_none() => comma = Some(args + index),
                _ => {}
            }
        }
        let value = close.and_then(|close| {
            let name = lower[args..comma.unwrap_or(close)].trim();
            match name {
                "safe-area-inset-top" => insets.map(|sides| sides.top),
                "safe-area-inset-right" => insets.map(|sides| sides.right),
                "safe-area-inset-bottom" => insets.map(|sides| sides.bottom),
                "safe-area-inset-left" => insets.map(|sides| sides.left),
                "titlebar-area-x" => titlebar.map(|area| area.x),
                "titlebar-area-y" => titlebar.map(|area| area.y),
                "titlebar-area-width" => titlebar.map(|area| area.width),
                "titlebar-area-height" => titlebar.map(|area| area.height),
                _ => None,
            }
        });
        match (value, close) {
            (Some(value), Some(close)) => {
                out.push_str(&css[at..start]);
                out.push_str(&format!("{value}px"));
                at = close + 1;
            }
            _ => {
                out.push_str(&css[at..args]);
                at = args;
            }
        }
    }
    out.push_str(&css[at..]);
    out
}

/// What changed from the display list of the layout before to the current one: known once
/// it is first asked for, from the list it replaced, unless the build already knew.
enum ListChange {
    Known(DisplayListDiff),
    /// The list the current one replaced, `None` when there was none.
    Since(Option<DisplayList>),
}

/// What the last display list build did, counted in entries. Reached as
/// `dioxus_compose::frame_phases::DisplayListStats`, with the `frame-phases` feature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayListStats {
    /// The entries in the list.
    pub entries: usize,
    /// The entries built, rather than taken unchanged from the list before. Zero for a
    /// layout that found nothing to do.
    pub entries_built: usize,
}

/// The nodes whose display list entries can have changed because the styles in
/// `restyled` changed: those nodes and their ancestors (a box's text runs read the styles
/// of the inline elements inside it), and the descendants of the nodes in `text_restyled`
/// (text decoration reaches the text inside a box without restyling it). A change to an
/// inherited property restyles the descendants it reaches, so they are in `restyled`
/// themselves; a node restyled to the same text style passes nothing down.
fn touched_nodes(
    doc: &BaseDocument,
    restyled: &[NodeId],
    text_restyled: &[NodeId],
) -> HashSet<NodeId> {
    let mut touched = HashSet::new();
    let mut below: Vec<NodeId> = Vec::new();
    for &id in restyled {
        let mut current = Some(id);
        while let Some(at) = current {
            if !touched.insert(at) && at != id {
                break;
            }
            current = doc
                .get_node(at)
                .and_then(|node| node.layout_parent.get().or(node.parent));
        }
    }
    below.extend_from_slice(text_restyled);
    let mut seen = HashSet::new();
    while let Some(id) = below.pop() {
        if !seen.insert(id) {
            continue;
        }
        touched.insert(id);
        if let Some(node) = doc.get_node(id) {
            below.extend(node.children.iter().copied());
            if let Some(children) = node.layout_children.borrow().as_ref() {
                below.extend(children.iter().copied());
            }
        }
    }
    touched
}

/// Draws checkboxes and radio buttons the way their `appearance` says.
///
/// With `appearance: auto` the renderer's control is the whole picture, as a browser's
/// native control is: the border, background and corner rounding of the box (the
/// user-agent `input` rule's or an author's) are not drawn, and the control fills the
/// border box. With `appearance: none` the element is the author's box and no control is
/// drawn in it; a click on the box still checks it.
fn apply_appearance(list: &mut DisplayList, appearance_is_none: impl Fn(NodeId) -> bool) {
    for entry in &mut list.entries {
        let Some(input) = entry.input.as_mut() else {
            continue;
        };
        if !matches!(
            input.kind,
            InputKind::Checkbox { .. } | InputKind::Radio { .. }
        ) {
            continue;
        }
        if appearance_is_none(entry.node) {
            entry.input = None;
            continue;
        }
        input.content_rect = entry.rect;
        entry.background = None;
        entry.backgrounds.clear();
        entry.border = None;
        entry.radii = None;
        entry
            .animations
            .retain(|animation| animation.property != AnimatedProperty::BackgroundColor);
    }
}

/// Says on each entry whether the page does something with a press on it, which the document
/// does not know: listeners are the page's.
fn mark_presses(list: &mut DisplayList, takes_press: impl Fn(NodeId) -> bool) {
    for entry in &mut list.entries {
        entry.takes_press = takes_press(entry.node);
    }
}

/// How an [`HtmlDom`] is set up.
pub struct HtmlConfig {
    /// Author stylesheets, applied in order after the user-agent sheet, as if each were a
    /// `<style>` element in `<head>`.
    pub stylesheets: Vec<String>,
    /// Replaces blitz-dom's default user-agent stylesheet (an HTML default sheet much like
    /// a browser's, with `body { margin: 8px }`) when set.
    pub user_agent_stylesheet: Option<String>,
    /// Sizes text during layout. [`RendererMeasurer`] when `None`: the renderer's measure call, and Parley where there is no renderer to ask.
    pub measurer: Option<Box<dyn TextMeasurer>>,
    /// Answers `prefers-color-scheme` media queries.
    pub color_scheme: ColorScheme,
    /// The URL relative `src` attributes and CSS `url()` values resolve against. When
    /// `None`, or when it is not a URL relative ones can be resolved against, they are
    /// recorded as written.
    pub base_url: Option<String>,
    /// What the application knows about the images and fonts the document names: the
    /// natural sizes of images during layout, the assets that draw them when
    /// [`HtmlDom::plan`] builds a plan, and the bytes of the fonts `@font-face` rules name.
    /// Without one, an `<img>` has no natural size, no image draws anything, and only
    /// `data:` fonts load.
    pub resources: Option<Box<dyn ResourceResolver>>,
    /// The user's `prefers-reduced-motion` setting: `true` for `reduce`. The author
    /// stylesheets are rewritten so that `@media (prefers-reduced-motion: reduce)` matches
    /// exactly when this is set and `(prefers-reduced-motion: no-preference)` when it is
    /// not, since the style engine has no such media feature of its own. Only
    /// [`HtmlConfig::stylesheets`] are rewritten.
    pub reduced_motion: bool,
    /// The window's safe-area insets in CSS pixels, which `env(safe-area-inset-top)`,
    /// `-right`, `-bottom` and `-left` read. Author stylesheets are rewritten so that each
    /// such `env()` becomes the value. When `None` the style engine's own value applies,
    /// which is zero.
    pub safe_area_insets: Option<Sides<f32>>,
    /// The part of the window's title bar the page may use, in CSS pixels, which
    /// `env(titlebar-area-x)`, `-y`, `-width` and `-height` read. The style engine does not
    /// know these names, so author stylesheets are rewritten. When `None` the fallback of
    /// each `env()` is used, as a browser without a title bar area does, until
    /// [`HtmlDom::set_titlebar_area`] names one. A page that fills the window and is given
    /// `None` here follows the window instead: the area is the part of the window's title
    /// band beside its buttons, as the renderer last reported it, and it changes with each
    /// report. An area named here is kept whatever the window reports.
    pub titlebar_area: Option<Rect>,
}

impl Default for HtmlConfig {
    fn default() -> Self {
        Self {
            stylesheets: Vec::new(),
            user_agent_stylesheet: None,
            measurer: None,
            color_scheme: ColorScheme::Light,
            base_url: None,
            resources: None,
            reduced_motion: false,
            safe_area_insets: None,
            titlebar_area: None,
        }
    }
}

/// A Dioxus app whose screen is HTML elements and CSS, laid out inside the Host.
///
/// The app's root renders into `<body>`. Nothing is executed from the document: a
/// `<script>` element is an inert element that the user-agent stylesheet hides. Nothing is
/// fetched either: the document's network provider drops every request blitz-dom makes for
/// an image, a stylesheet or a font.
pub struct HtmlDom {
    vdom: VirtualDom,
    doc: BaseDocument,
    state: WriterState,
    measurer: Box<dyn TextMeasurer>,
    images: Option<Box<dyn ResourceResolver>>,
    /// The faces the document's `@font-face` rules declare, and the font URLs loaded.
    font_faces: FontFaces,
    /// The base URL the document was given: the application's, or [`UNRESOLVED_BASE`].
    base_url: String,
    color_scheme: ColorScheme,
    current: Option<DisplayList>,
    /// What changed from the list of `previous_revision` to `current`.
    change: ListChange,
    /// Where the build of `current` placed each box, for the next build to take the entries
    /// of unchanged boxes from `current`.
    placements: Placements,
    /// What the build of `current` did, read only with the `frame-phases` feature.
    #[cfg_attr(not(feature = "frame-phases"), allow(dead_code))]
    list_stats: DisplayListStats,
    /// Whether a build takes unchanged entries from the list before. Off, every list is
    /// built and planned from nothing, which a test compares the other way against.
    incremental_paint: bool,
    /// The time CSS transitions and animations are resolved at, in seconds.
    now: f64,
    /// The `now` value at the most recent layout pass.
    last_layout_now: Option<f64>,
    motion: MotionState,
    /// The `<html>` element, which carries the theme's custom properties.
    root: NodeId,
    /// The declarations last written to `root`, so an unchanged theme touches nothing.
    theme_variables: String,
    /// The application's own declarations for `root`.
    root_style: String,
    /// What the pointer reports have left: `:hover`, `:active` and the captures.
    pointer: pointer::PointerState,
    /// The factor the page is drawn at, which its text is measured at too.
    zoom: f32,
    /// Cached styles and measured text runs across incremental layout passes.
    layout_state: LayoutState,
    /// Incremented each time `layout_at` recomputes the display list.
    layout_revision: u64,
    /// What the last layout touched, counted in nodes.
    #[cfg(feature = "frame-phases")]
    layout_work: crate::layout::LayoutWork,
    /// The layout revision of the list `current` replaced.
    previous_revision: u64,
    /// The layout revision of the last plan made, and that plan when the planner does not
    /// hold it (it was made with colours that are not literal).
    last_plan: Option<(u64, Option<Plan>)>,
    /// Plans each list with literal colours from the plan of the list before it.
    planner: IncrementalPlan,
    /// The layout revision the planner's plan was made for.
    planned_revision: Option<u64>,
    /// The revision of the plan the planner's plan was made from, while its changes from
    /// that plan have not been taken.
    planned_from: Option<u64>,
    /// What the last layout may have changed in the answers a [`ClickTargets`] gives
    /// (listeners, clicks, keys, semantics, cursor, user-select). Holds only for a bridge
    /// whose previous plan was made at `layout_revision` `from`.
    answers_changed: AnswersChanged,
    /// Whether a render since the last layout added or removed a listener. An entry of the
    /// display list says whether its box takes presses, so none is reused then.
    listeners_changed: bool,
    /// Focus requests queued from `MountedData::set_focus`.
    focus_requests: Rc<RefCell<Vec<(NodeId, bool)>>>,
    /// `showModal()` (true) and `close()` (false) calls queued from [`DialogElement`].
    dialog_requests: Rc<RefCell<Vec<(NodeId, bool)>>>,
    /// The `<dialog>` elements opened with `showModal()` and not closed since. One is modal
    /// while it also still has its `open` attribute.
    modal_dialogs: std::collections::HashSet<NodeId>,
    /// Shared snapshot of node client rectangles for `MountedData::get_client_rect`.
    mounted_rects: Rc<RefCell<std::collections::HashMap<NodeId, Rect>>>,
    /// The scroll moves `MountedData` asked for, and the positions it reads back.
    scrolls: Rc<RefCell<scroll::Scrolls>>,
    /// The content box sizes `onresize` handlers were last told about.
    resize: resize::ResizeObservers,
    /// The drag a press on a draggable element has become, or may become.
    drag: drag::DragState,
    /// How many layouts in a row ended with text sized by an estimate the measurer could
    /// not resolve yet ([`TextMeasurer::unsettled`]). While it is not zero, the next frame
    /// lays the page out again from scratch, up to [`UNSETTLED_RELAYOUTS`] times.
    unsettled: u32,
    /// The text node of each author stylesheet and its CSS before `prefers-reduced-motion`
    /// and `env()` are replaced, so the sheets can be written again when a window variable
    /// or the reduced-motion setting changes.
    author_sheets: Vec<(NodeId, String)>,
    /// Whether `prefers-reduced-motion: reduce` matches in author stylesheets.
    reduced_motion: bool,
    /// The values `env(safe-area-inset-*)` and `env(titlebar-area-*)` read.
    safe_area_insets: Option<Sides<f32>>,
    titlebar_area: Option<Rect>,
    /// Nodes dropped from `blitz-dom` in the most recent `render` pass, for the runtime to
    /// clear its own per-node state.
    last_removed: Vec<NodeId>,
    /// The focusable box an input method is composing in, between the renderer's report
    /// that a composition started there and its report that it ended. Only that a
    /// composition is open is kept: the composed text belongs to the renderer and passes
    /// through to the page's handlers without being stored.
    text_input_composing: Option<NodeId>,
}

/// How many frames in a row a page whose text could not be measured yet is laid out
/// again. A renderer answers from its first composed frame on, a frame or two after the
/// page is first laid out; the limit stops a page that never gets an answer (a build with
/// no renderer) from asking for frames forever.
const UNSETTLED_RELAYOUTS: u32 = 120;

impl HtmlDom {
    /// Builds the app's first render into a fresh document.
    pub fn new(app: fn() -> Element) -> Self {
        Self::with_config(app, HtmlConfig::default())
    }

    pub fn with_config(app: fn() -> Element, config: HtmlConfig) -> Self {
        Self::with_config_in(app, config, None)
    }

    /// [`HtmlDom::with_config`] for a page made inside a Dioxus tree that sits in a
    /// compose-rust composition: the page's root knows the tree's window from its first
    /// render on, since the first render runs here.
    pub(crate) fn with_config_in(
        app: fn() -> Element,
        config: HtmlConfig,
        window: Option<crate::dioxus_view::TreeWindow>,
    ) -> Self {
        register_event_converter();
        crate::layout::enable_style_preferences();
        // A base that relative URLs cannot be resolved against (`data:`, `about:blank`)
        // would make blitz-dom panic on the first relative `<img src>`.
        let base_url = config
            .base_url
            .filter(|base| Url::parse(base).is_ok_and(|url| !url.cannot_be_a_base()))
            .unwrap_or_else(|| UNRESOLVED_BASE.to_string());
        let mut doc = BaseDocument::new(DocumentConfig {
            ua_stylesheets: match config.user_agent_stylesheet {
                Some(sheet) => vec![UserAgentStylesheet::parse(&sheet)],
                None => vec![UserAgentStylesheet::default_sheet()],
            },
            // `dangerous_inner_html` is parsed as HTML; scripts in it stay inert.
            html_parser_provider: Some(Arc::new(HtmlProvider)),
            viewport: Some(Viewport::new(0, 0, 1.0, config.color_scheme)),
            base_url: Some(base_url.clone()),
            // blitz-dom asks its provider for every `<img src>`, background image, linked
            // stylesheet and web font. This one drops each request: loading is the
            // application's business, through its image resolver.
            net_provider: Some(Arc::new(DummyNetProvider)),
            ..DocumentConfig::default()
        });
        doc.add_user_agent_stylesheet(form_controls_sheet());

        let mut author_sheets = Vec::with_capacity(config.stylesheets.len());
        let (body, root) = {
            let mut mutator = doc.mutate();
            let html = mutator.create_element(element_name("html", None), Vec::new());
            let head = mutator.create_element(element_name("head", None), Vec::new());
            let body = mutator.create_element(element_name("body", None), Vec::new());
            mutator.append_children(html, &[head, body]);
            for css in &config.stylesheets {
                let style = mutator.create_element(element_name("style", None), Vec::new());
                let rewritten = rewrite_reduced_motion(css, config.reduced_motion);
                let text = mutator.create_text_node(&rewrite_env(
                    &rewritten,
                    config.safe_area_insets,
                    config.titlebar_area,
                ));
                mutator.append_children(style, &[text]);
                mutator.append_children(head, &[style]);
                author_sheets.push((text, css.clone()));
            }
            let document = mutator.doc.root_node().id;
            mutator.append_children(document, &[html]);
            (body, html)
        };

        let mut dom = Self {
            vdom: VirtualDom::new(app),
            doc,
            state: WriterState::new(body),
            measurer: config
                .measurer
                .unwrap_or_else(|| Box::new(RendererMeasurer::new())),
            images: config.resources,
            font_faces: FontFaces::default(),
            base_url,
            color_scheme: config.color_scheme,
            current: None,
            change: ListChange::Since(None),
            placements: Placements::default(),
            list_stats: DisplayListStats::default(),
            incremental_paint: true,
            now: 0.0,
            last_layout_now: None,
            motion: MotionState::default(),
            root,
            theme_variables: String::new(),
            root_style: String::new(),
            pointer: pointer::PointerState::default(),
            zoom: 1.0,
            layout_state: LayoutState::default(),
            layout_revision: 0,
            #[cfg(feature = "frame-phases")]
            layout_work: crate::layout::LayoutWork::default(),
            previous_revision: 0,
            last_plan: None,
            planner: IncrementalPlan::new(),
            planned_revision: None,
            planned_from: None,
            answers_changed: AnswersChanged::default(),
            listeners_changed: false,
            focus_requests: Rc::default(),
            dialog_requests: Rc::default(),
            modal_dialogs: std::collections::HashSet::new(),
            mounted_rects: Rc::default(),
            scrolls: Rc::default(),
            resize: resize::ResizeObservers::default(),
            drag: drag::DragState::default(),
            unsettled: 0,
            author_sheets,
            reduced_motion: config.reduced_motion,
            safe_area_insets: config.safe_area_insets,
            titlebar_area: config.titlebar_area,
            last_removed: Vec::new(),
            text_input_composing: None,
        };
        if let Some(window) = window {
            dom.vdom.provide_root_context(window);
        }
        let mut writer = DomWriter::new(&mut dom.doc, &mut dom.state, &mut dom.layout_state);
        dom.vdom.rebuild(&mut writer);
        drop(writer);
        dom.flush_mounts();
        dom
    }

    /// Runs pending work (handlers that wrote signals, scopes marked dirty) and applies
    /// the resulting mutations to the document.
    pub fn render(&mut self) {
        self.last_removed.clear();
        let mut writer = DomWriter::new(&mut self.doc, &mut self.state, &mut self.layout_state);
        self.vdom.render_immediate(&mut writer);
        drop(writer);
        if !self.state.removed_nodes.is_empty() {
            let removed_vec = std::mem::take(&mut self.state.removed_nodes);
            let removed: std::collections::HashSet<NodeId> = removed_vec.iter().copied().collect();
            self.pointer.prune_removed(&removed);
            self.focus_requests
                .borrow_mut()
                .retain(|(id, _)| !removed.contains(id));
            self.dialog_requests
                .borrow_mut()
                .retain(|(id, _)| !removed.contains(id));
            self.modal_dialogs.retain(|id| !removed.contains(id));
            // A composition never outlives its box, so a slab id reused for a new node does
            // not start out composing.
            if self
                .text_input_composing
                .is_some_and(|node| removed.contains(&node))
            {
                self.text_input_composing = None;
            }
            self.scrolls
                .borrow_mut()
                .reported
                .retain(|id, _| !removed.contains(id));
            self.last_removed = removed_vec;
        }
        if self.state.listeners_dirty {
            self.pointer.kinds.borrow_mut().take();
            self.state.listeners_dirty = false;
            self.listeners_changed = true;
        }
        self.flush_mounts();
    }

    /// Takes the node ids dropped from `blitz-dom` during the most recent [`HtmlDom::render`].
    pub(crate) fn take_removed_nodes(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.last_removed)
    }

    /// Applies any queued `autofocus` attribute, fires `onmounted` on newly mounted nodes,
    /// polls any immediate `onmounted` async tasks once, and applies queued `set_focus`
    /// requests.
    fn flush_mounts(&mut self) {
        if let Some(node) = self.state.pending_autofocus.take()
            && is_connected(&self.doc, node)
        {
            self.focus(node);
        }
        let mounts = std::mem::take(&mut self.state.pending_mounts);
        if mounts.is_empty()
            && self.focus_requests.borrow().is_empty()
            && self.dialog_requests.borrow().is_empty()
        {
            return;
        }
        for node in mounts {
            if !is_connected(&self.doc, node) {
                continue;
            }
            if self.state.listeners(node).contains(&"mounted")
                && let Some(element) = self.state.element_of(node)
            {
                let backing = MountedElement {
                    node,
                    focus_requests: self.focus_requests.clone(),
                    dialog_requests: self.dialog_requests.clone(),
                    rects: self.mounted_rects.clone(),
                    scrolls: self.scrolls.clone(),
                };
                self.send(element, "mounted", Box::new(backing), false);
            }
        }
        // Poll the VirtualDom once with a noop waker so an `onmounted` async handler that
        // calls `evt.set_focus(true).await` runs its immediate future to completion.
        {
            let waker = noop_waker();
            let mut cx = Context::from_waker(&waker);
            let fut = self.vdom.wait_for_work();
            let mut fut = pin!(fut);
            let _ = fut.as_mut().poll(&mut cx);
        }

        let requests = std::mem::take(&mut *self.focus_requests.borrow_mut());
        for (node, focus) in requests {
            if !is_connected(&self.doc, node) {
                continue;
            }
            if focus {
                self.focus(node);
            } else {
                self.blur(node);
            }
        }

        let requests = std::mem::take(&mut *self.dialog_requests.borrow_mut());
        for (node, show) in requests {
            if !is_connected(&self.doc, node) {
                continue;
            }
            if show {
                self.show_modal(node);
            } else {
                self.close_dialog(node);
            }
        }
    }

    /// `showModal()` on the `<dialog>` element `node`: opens it, as its `open` attribute, and
    /// makes it a modal, so that while it stays open the accessibility tree holds only what
    /// is inside it. A dialog opened by its `open` attribute alone is not modal. Any other
    /// element is left alone.
    pub fn show_modal(&mut self, node: NodeId) {
        if !self.is_dialog(node) {
            return;
        }
        self.doc
            .mutate()
            .set_attribute(node, attribute_name("open", None), "");
        self.modal_dialogs.insert(node);
        self.state.mark_style_dirty(node);
    }

    /// `close()` on the `<dialog>` element `node`: takes its `open` attribute away and it is
    /// no longer modal. Any other element is left alone.
    pub fn close_dialog(&mut self, node: NodeId) {
        if !self.is_dialog(node) {
            return;
        }
        self.doc
            .mutate()
            .clear_attribute(node, attribute_name("open", None));
        self.modal_dialogs.remove(&node);
        self.state.mark_style_dirty(node);
    }

    fn is_dialog(&self, node: NodeId) -> bool {
        self.doc
            .get_node(node)
            .and_then(|node| node.data.downcast_element())
            .is_some_and(|element| str::eq_ignore_ascii_case(&element.name.local, "dialog"))
    }

    /// Monotonic counter incremented whenever [`HtmlDom::layout`] recomputes the display list.
    pub(crate) fn layout_revision(&self) -> u64 {
        self.layout_revision
    }

    /// How many nodes the last call to [`HtmlDom::layout`] or [`HtmlDom::tick`] restyled
    /// and laid out. Zero for a call that found nothing to do. Only with the
    /// `frame-phases` feature.
    #[cfg(feature = "frame-phases")]
    pub fn last_layout_work(&self) -> crate::frame_phases::LayoutWork {
        self.layout_work
    }

    /// Marks `node` as having changed its intrinsic style/size (such as an embedded widget
    /// measured by the renderer) so the next [`HtmlDom::layout`] recomputes its box and
    /// ancestors.
    pub(crate) fn mark_node_style_dirty(&mut self, node: NodeId) {
        self.state.mark_style_dirty(node);
    }

    /// Lays the document out in a viewport of `width` by `height` CSS pixels at `scale`
    /// device pixels per CSS pixel, and returns what to draw.
    ///
    /// CSS transitions and animations are resolved at the document's clock
    /// ([`HtmlDom::set_time`]). A transition or animation starts at the clock of the layout
    /// that first sees it.
    ///
    /// How a motion reaches the renderer depends on what it changes. `opacity`,
    /// `transform`, `color` and `background-color` change nothing about layout, so a
    /// transition of them is a [`TransitionStart`](crate::html::TransitionStart) in the
    /// returned list and an `@keyframes` animation of them is on its entry's
    /// [`animations`](crate::html::NodeEntry::animations), both described for a renderer
    /// to play by itself, with the entry holding the value the motion settles at or
    /// starts from. Anything else that moves (`width`, `margin`, `all`) is ticked by the
    /// Host: see [`HtmlDom::tick`].
    pub fn layout(&mut self, width: f32, height: f32, scale: f32) -> &DisplayList {
        self.layout_at(width, height, scale, false)
    }

    fn layout_at(&mut self, width: f32, height: f32, scale: f32, ticked: bool) -> &DisplayList {
        #[cfg(feature = "frame-phases")]
        {
            crate::layout::reset_work();
            self.layout_work = crate::layout::LayoutWork::default();
        }
        let viewport_changed = self.set_viewport(width, height, scale);
        let dirty = std::mem::take(&mut self.state.dirty);
        let tree_dirty = std::mem::take(&mut self.state.tree_dirty);
        let dirty_nodes = std::mem::take(&mut self.state.dirty_nodes);
        let dirty_children_nodes = std::mem::take(&mut self.state.dirty_children_nodes);
        let dirty_style_nodes = std::mem::take(&mut self.state.dirty_style_nodes);
        let non_inherited_style_nodes = std::mem::take(&mut self.state.non_inherited_style_nodes);
        let pointer_restyle = std::mem::take(&mut self.pointer.restyle);
        let time_changed = self.last_layout_now != Some(self.now);
        // Text that was sized by a stand-in because the renderer could not answer yet is
        // measured again, and with it every box it moved: the whole page is laid out from
        // scratch, so no cached size made with an estimate survives.
        let unsettled = self.wants_relayout();
        if unsettled {
            self.layout_state.invalidate_all();
        }
        #[allow(clippy::unnecessary_unwrap)]
        if !unsettled
            && !dirty
            && !tree_dirty
            && dirty_nodes.is_empty()
            && dirty_children_nodes.is_empty()
            && dirty_style_nodes.is_empty()
            && !viewport_changed
            && !pointer_restyle
            && !time_changed
            && !ticked
            && !self.motion.ticking
            && self.current.is_some()
        {
            let current = self
                .current
                .as_ref()
                .expect("checked `self.current.is_some()` above");
            // The list before is the current one, so nothing changed but the transitions,
            // which a diff always lists.
            self.change = ListChange::Known(DisplayListDiff {
                transitions: current.transitions.clone(),
                ..DisplayListDiff::default()
            });
            self.list_stats = DisplayListStats {
                entries: current.entries.len(),
                entries_built: 0,
            };
            self.previous_revision = self.layout_revision;
            return current;
        }
        self.last_layout_now = Some(self.now);
        // While the Host ticks a motion, a layout whose one cause is the clock is a tick,
        // whichever entry point asked for it: the runtime moves the clock with `set_time`
        // and calls `layout`. A tick knows the motion is still running from the deadline
        // its start set, and has no need to look a moment ahead to find out, which would
        // resolve the document twice more.
        let clock_only = !unsettled
            && !dirty
            && !tree_dirty
            && dirty_nodes.is_empty()
            && dirty_children_nodes.is_empty()
            && dirty_style_nodes.is_empty()
            && !viewport_changed
            && !pointer_restyle
            && !self.state.stylesheet_dirty
            && !self.state.listeners_dirty;
        let ticked = ticked || (clock_only && self.motion.ticking);
        // Only a layout whose one cause is the clock, or a change to styles that are not
        // inherited on particular elements, leaves the answers of every other element as
        // they were. Anything else (a node, an attribute or a listener added or taken away,
        // a stylesheet, the viewport, hover, a style that inherits) may change any of them.
        let narrow = !unsettled
            && self.layout_state.initialized
            && !tree_dirty
            && dirty_nodes.is_empty()
            && dirty_children_nodes.is_empty()
            && !viewport_changed
            && !pointer_restyle
            && !self.state.stylesheet_dirty
            && !self.state.listeners_dirty
            && (!dirty || !dirty_style_nodes.is_empty())
            && dirty_style_nodes
                .iter()
                .all(|node| non_inherited_style_nodes.contains(node));
        self.answers_changed.from = None;
        self.answers_changed.narrow = narrow;
        self.answers_changed.nodes.clear();
        if narrow {
            self.answers_changed
                .collect(&self.doc, dirty_style_nodes.iter().copied());
        }
        let style_span = frame_phase!(StyleResolve);
        let stylesheet_dirty = std::mem::take(&mut self.state.stylesheet_dirty);
        let listeners_changed =
            std::mem::take(&mut self.listeners_changed) || self.state.listeners_dirty;
        // Only styles changed, on particular nodes: the boxes are the ones of the last
        // build, and an entry whose node and the nodes around it kept their styles, and
        // whose box sits where it did, can be taken from the last list.
        let mut styles_only = !unsettled
            && !tree_dirty
            && dirty_nodes.is_empty()
            && dirty_children_nodes.is_empty()
            && !viewport_changed
            && !pointer_restyle
            && !stylesheet_dirty
            && self.layout_state.initialized;
        if stylesheet_dirty || viewport_changed {
            self.forget_author_styles();
        } else if tree_dirty || pointer_restyle {
            self.invalidate_author_regions();
            if self.state.listeners_dirty {
                self.pointer.kinds.borrow_mut().take();
                self.state.listeners_dirty = false;
            }
        } else if self.state.listeners_dirty {
            self.pointer.kinds.borrow_mut().take();
            self.state.listeners_dirty = false;
        }
        let now = self.now;
        let was_initialized = self.layout_state.initialized;
        let mut invalidated = resolve_styles_incremental(
            &mut self.doc,
            now,
            tree_dirty,
            &dirty_nodes,
            &dirty_children_nodes,
            &dirty_style_nodes,
            &non_inherited_style_nodes,
            &mut self.layout_state,
        );
        // The fonts the stylesheets declare are read after the cascade, whose data holds
        // the `@custom-media` definitions a `@media` block around a face may name, and
        // before anything is measured, so the first measure of a text in a declared family
        // already names the face. A viewport change can change which `@media` blocks
        // apply, and so which faces.
        if stylesheet_dirty || tree_dirty || viewport_changed || !was_initialized {
            self.motion.read_keyframes(&mut self.doc);
            let resolver = self
                .images
                .as_deref_mut()
                .map(|images| images as &mut dyn ResourceResolver);
            if self.font_faces.collect(&mut self.doc, resolver) && was_initialized {
                self.layout_state.invalidate_all();
                styles_only = false;
            }
        }
        // The measurer builds its font lists against this document's faces for the rest of
        // this pass, and whatever was current before is current again when the pass ends.
        let _fonts = font_face::enter_layout(self.font_faces.families());
        let resolver = self
            .images
            .as_deref_mut()
            .map(|images| images as &mut dyn ResourceResolver);
        let mut lookup = ImageLookup::new(resolver, Some(&self.base_url));
        styles_only = styles_only && !self.layout_state.boxes_rebuilt;
        let scan = self.motion.scan(&self.doc, now);
        styles_only = styles_only && scan.catch_up == 0;
        for _ in 0..scan.catch_up {
            resolve_styles(&mut self.doc, now);
            self.layout_state.invalidate_all();
        }
        let animating = self.doc.is_animating();
        // A page can declare a transition of `width` and leave it idle for as long as it
        // runs, and loops that a renderer plays beside it. The declaration alone does not
        // make the Host tick: a motion that changes layout has to be running, which is
        // true while the Host is already ticking, while a declared delay may be hiding it,
        // and while the boxes that declare one are seen to move.
        let layout_running = scan.layout_motion
            && animating
            && ((ticked && self.motion.ticking)
                || scan.layout_delayed
                || layout_moves(&mut self.doc, &scan, now));
        let ticking = self
            .motion
            .decide_ticking(&scan, layout_running, now, ticked);
        // A motion a renderer plays is described, not ticked. A transition is described
        // from the values before and after it, so when one is running the document is
        // resolved a second time, past the end of every transition, and the styles read
        // for the display list hold the values the transitions settle at.
        let described = !ticking && !scan.nodes.is_empty();
        if described && animating && scan.needs_settling() {
            resolve_styles(&mut self.doc, now + f64::from(scan.horizon + SETTLE_MARGIN));
            self.layout_state.invalidate_all();
        }
        frame_phase_end!(style_span);
        let layout_span = frame_phase!(Layout);
        apply_natural_sizes(&mut self.doc, &mut lookup);
        let listening = self
            .state
            .listening()
            .filter_map(|(id, names)| (!names.is_empty()).then_some(id))
            .collect();
        crate::layout::set_listening(listening);
        if !was_initialized || !self.layout_state.initialized {
            if !self.layout_state.initialized {
                resolve_styles_incremental(
                    &mut self.doc,
                    now,
                    true,
                    &dirty_nodes,
                    &dirty_children_nodes,
                    &dirty_style_nodes,
                    &non_inherited_style_nodes,
                    &mut self.layout_state,
                );
            }
            let viewport = self.doc.viewport();
            self.layout_state.viewport = Some((
                viewport.window_size.0,
                viewport.window_size.1,
                viewport.scale().to_bits(),
            ));
            // The styles are kept as stylo gave them, before layout writes the sizes it
            // works out (a widget's measured size, a `fit-content` width) into them. The
            // next frame compares freshly converted styles against these, and a written
            // size would read as a style change on every such box.
            for (id, node) in self.doc.tree().iter() {
                if (node.flags.is_in_document() || node.layout_parent.get().is_some())
                    && let Some(style) = crate::layout::taffy_style(node)
                {
                    self.layout_state.styles.insert(id, style);
                }
            }
            let texts = run_layout(&mut self.doc, &mut *self.measurer);
            self.layout_state.texts = texts;
            self.layout_state.initialized = true;
        } else {
            if ticked || layout_running {
                invalidated.extend(scan.layout_nodes.iter().copied());
            }
            run_layout_incremental(
                &mut self.doc,
                &mut *self.measurer,
                &mut self.layout_state,
                &invalidated,
            );
        }
        self.unsettled = if self.measurer.unsettled() {
            self.unsettled.saturating_add(1)
        } else {
            0
        };
        frame_phase_end!(layout_span);
        let _list_span = frame_phase!(DisplayList);
        let scroll_offsets: HashMap<NodeId, (f32, f32)> = self
            .scrolls
            .borrow()
            .reported
            .iter()
            .map(|(&id, pos)| (id, (pos.x as f32, pos.y as f32)))
            .collect();
        // Motions a renderer plays are described anew on every build, so a build that
        // describes them takes nothing from the list before.
        let reuse = styles_only
            // An entry says whether its box takes presses.
            && !listeners_changed
            && !described
            && was_initialized
            && self.incremental_paint
            && self.current.is_some();
        let touched = if reuse {
            touched_nodes(
                &self.doc,
                &self.layout_state.restyled,
                &self.layout_state.text_restyled,
            )
        } else {
            HashSet::new()
        };
        let texts = &self.layout_state.texts;
        let (list, change, placements, entries_built) = if described {
            self.motion.begin_frame();
            let mut playing = Playing {
                scan: &scan,
                state: &mut self.motion,
                prior: self.current.as_ref(),
                now,
            };
            let built = build_display_list_from(
                &self.doc,
                texts,
                &mut lookup,
                Some(&mut playing),
                &scroll_offsets,
                None,
            );
            let mut list = built.list;
            // After the last use of `playing`, which holds the motion state mutably.
            apply_appearance(&mut list, |node| self.appearance_is_none(node));
            mark_presses(&mut list, |node| self.takes_press(node));
            if animating {
                list.transitions = transitions(&scan, self.current.as_ref(), &list);
            }
            self.motion.end_frame();
            let change = ListChange::Since(self.current.take());
            (list, change, built.placements, built.entries_built)
        } else {
            let (prior, before) = match self.current.take() {
                Some(list) if reuse => (
                    Some(Prior {
                        list,
                        placements: std::mem::take(&mut self.placements),
                        touched: &touched,
                    }),
                    None,
                ),
                before => (None, before),
            };
            let built = build_display_list_from(
                &self.doc,
                texts,
                &mut lookup,
                None,
                &scroll_offsets,
                prior,
            );
            let mut list = built.list;
            apply_appearance(&mut list, |node| self.appearance_is_none(node));
            mark_presses(&mut list, |node| self.takes_press(node));
            let change = match built.prior {
                PriorChanges::Taken(taken) => ListChange::Known(taken.diff(&list)),
                PriorChanges::Whole(whole) => ListChange::Since(Some(whole)),
                PriorChanges::Nothing => ListChange::Since(before),
            };
            (list, change, built.placements, built.entries_built)
        };
        self.placements = placements;
        self.list_stats = DisplayListStats {
            entries: list.entries.len(),
            entries_built,
        };
        {
            let mut rects = self.mounted_rects.borrow_mut();
            match &change {
                // The same nodes in the same order: only the entries that changed can
                // have moved.
                ListChange::Known(diff) if diff.order.is_none() && diff.removed.is_empty() => {
                    for entry in &diff.changed {
                        rects.insert(entry.node, entry.rect);
                    }
                }
                _ => {
                    rects.clear();
                    for entry in &list.entries {
                        rects.insert(entry.node, entry.rect);
                    }
                }
            }
        }
        {
            // A container's size before the renderer has reported it, and nothing kept for
            // a node that is no longer a scroll container.
            let mut scrolls = self.scrolls.borrow_mut();
            scrolls.laid_out.clear();
            for entry in &list.entries {
                if let Some(scroll) = &entry.scroll {
                    let viewport = scroll.viewport;
                    scrolls.laid_out.insert(
                        entry.node,
                        ScrollPosition {
                            x: 0.0,
                            y: 0.0,
                            scroll_width: f64::from(scroll.content_width.max(viewport.width)),
                            scroll_height: f64::from(scroll.content_height.max(viewport.height)),
                            client_width: f64::from(viewport.width),
                            client_height: f64::from(viewport.height),
                        },
                    );
                }
            }
            let scroll::Scrolls {
                reported,
                laid_out,
                lazy,
                ..
            } = &mut *scrolls;
            reported.retain(|node, _| laid_out.contains_key(node));
            lazy.retain(|node, _| laid_out.contains_key(node));
            for (node, place) in lazy.iter() {
                if let Some(position) = reported.get_mut(node)
                    && let Some(offset) = scroll::lazy_offset(&list, *node, *place)
                {
                    position.y = offset;
                    position.scroll_height = laid_out[node].scroll_height;
                }
            }
        }
        self.report_skipped(&list);
        self.current = Some(list);
        self.change = change;
        self.previous_revision = self.layout_revision;
        self.answers_changed.from = Some(self.layout_revision);
        self.layout_revision += 1;
        #[cfg(feature = "frame-phases")]
        {
            self.layout_work = crate::layout::work();
        }
        self.send_resizes();
        if std::mem::take(&mut self.pointer.look_again) {
            self.follow_pointer();
        }
        self.current
            .as_ref()
            .expect("the display list was stored above")
    }

    /// Delivers `resize` to each element whose content box size changed in the layout
    /// pass that just ran. It does not bubble.
    fn send_resizes(&mut self) {
        let mut pending = std::mem::take(self.resize.collect(&self.doc, &self.state));
        for (element, data) in pending.drain(..) {
            self.send(element, "resize", Box::new(data), false);
        }
        // Hand the buffer back so the next pass reuses its capacity.
        *self.resize.collect_buffer() = pending;
    }

    /// Says on stderr, once for each, which element's `transform-style: preserve-3d` is
    /// drawn flat. The display list carries them all in
    /// [`flattened_spaces`](DisplayList::flattened_spaces).
    fn report_skipped(&mut self, list: &DisplayList) {
        for FlattenedSpace { node, tag } in &list.flattened_spaces {
            if self
                .motion
                .warned
                .insert((*node, "transform-style: preserve-3d".to_string()))
            {
                eprintln!(
                    "dioxus-compose: <{tag}> (node {node}) has `transform-style: \
                     preserve-3d`. Its children do not share a 3D space here: each is drawn \
                     flat into the element's plane, as with `transform-style: flat`."
                );
            }
        }
    }

    /// Sets the clock CSS transitions and animations are resolved at, in seconds from any
    /// fixed moment. It only moves forward in a running app: a transition that has
    /// started is measured from the clock of the layout that saw it.
    pub fn set_time(&mut self, seconds: f64) {
        self.now = seconds;
    }

    /// The clock set by [`HtmlDom::set_time`].
    pub fn time(&self) -> f64 {
        self.now
    }

    /// Whether the document has a CSS transition or animation running.
    pub fn is_animating(&self) -> bool {
        self.doc.is_animating()
    }

    /// Whether the Host has to call [`HtmlDom::tick`] each frame: a motion that changes
    /// layout (or something a renderer does not play by itself) is running. When this is
    /// `false` the Host has nothing to do per frame, even while a renderer plays an
    /// `opacity`, `transform` or `background-color` motion.
    pub fn needs_frames(&self) -> bool {
        self.motion.ticking
    }

    /// Whether the last layout sized text with an estimate the measurer could not resolve
    /// then, so the next frame has to lay the page out again even if nothing changed.
    pub(crate) fn wants_relayout(&self) -> bool {
        self.unsettled > 0 && self.unsettled <= UNSETTLED_RELAYOUTS
    }

    /// One frame of a motion that changes layout: moves the clock to `seconds`, resolves
    /// the document there, lays it out again, and returns only what changed since the
    /// last layout. Does nothing, and returns an empty diff, when
    /// [`HtmlDom::needs_frames`] is `false`.
    ///
    /// The Host's own frame is the clock, so frame times are whatever the caller's
    /// frame loop reports; this crate never reads a clock of its own.
    pub fn tick(&mut self, seconds: f64, width: f32, height: f32, scale: f32) -> DisplayListDiff {
        if !self.motion.ticking {
            return DisplayListDiff::default();
        }
        self.now = seconds;
        self.layout_at(width, height, scale, true);
        self.diff_from_previous()
    }

    /// Lays the document out and returns only what changed since the previous layout.
    /// The first call reports every entry as changed.
    pub fn layout_diff(&mut self, width: f32, height: f32, scale: f32) -> DisplayListDiff {
        self.layout(width, height, scale);
        self.diff_from_previous()
    }

    fn diff_from_previous(&mut self) -> DisplayListDiff {
        self.list_change().clone()
    }

    /// What changed from the list of `previous_revision` to the current one, worked out
    /// now if the build did not already know.
    fn list_change(&mut self) -> &DisplayListDiff {
        if let ListChange::Since(before) = &mut self.change {
            let current = self
                .current
                .as_ref()
                .expect("layout stores the display list it returns");
            let diff = match before.take() {
                Some(before) => current.diff_from(&before),
                None => current.diff_from(&DisplayList::default()),
            };
            self.change = ListChange::Known(diff);
        }
        match &self.change {
            ListChange::Known(diff) => diff,
            ListChange::Since(_) => unreachable!("worked out on the lines above"),
        }
    }

    /// The display list of the last [`HtmlDom::layout`].
    pub fn display_list(&self) -> Option<&DisplayList> {
        self.current.as_ref()
    }

    /// What building the display list of the last [`HtmlDom::layout`] did. Only with the
    /// `frame-phases` feature.
    #[cfg(feature = "frame-phases")]
    pub fn display_list_stats(&self) -> DisplayListStats {
        self.list_stats
    }

    /// What making the last plan with [`LiteralColours`](crate::html::LiteralColours) did.
    /// Only with the `frame-phases` feature.
    #[cfg(feature = "frame-phases")]
    pub fn plan_stats(&self) -> PlanStats {
        self.planner.stats()
    }

    /// Builds every display list and plan from nothing when `on` is false, rather than from
    /// the ones before. The output is the same either way; a test compares the two. Only
    /// with the `frame-phases` feature.
    #[cfg(feature = "frame-phases")]
    pub fn set_incremental_paint(&mut self, on: bool) {
        self.incremental_paint = on;
    }

    /// The plan for the last [`HtmlDom::layout`], with colours expressed through
    /// `colours` and images drawn with the assets the configured
    /// [`ResourceResolver`] names. `None` before the first layout.
    pub fn plan(&mut self, colours: &mut dyn ColourResolver) -> Option<Plan> {
        let reused = self.make_plan(colours)?;
        let mut plan = self
            .last_plan()
            .expect("a plan was just made for the last layout")
            .clone();
        if reused {
            plan.transitions.clear();
            plan.unchanged = true;
        }
        Some(plan)
    }

    /// Makes the plan for the last layout and keeps it, for [`HtmlDom::last_plan`] to lend.
    /// `Some(true)` when the last layout found nothing to change and the plan before is
    /// still the one; `None` before the first layout.
    pub(crate) fn make_plan(&mut self, colours: &mut dyn ColourResolver) -> Option<bool> {
        self.current.as_ref()?;
        if self
            .last_plan
            .as_ref()
            .is_some_and(|(revision, _)| *revision == self.layout_revision)
        {
            return Some(true);
        }
        let plan = if colours.is_literal() {
            // The planner's last plan is of the list of `previous_revision` exactly when it
            // was made at that revision; then only what changed between the two is planned.
            let from = self.planned_revision;
            if from == Some(self.previous_revision) && self.incremental_paint {
                self.list_change();
            }
            let list = self.current.as_ref().expect("checked above");
            let images = self
                .images
                .as_deref_mut()
                .map(|images| images as &mut dyn ResourceResolver);
            match (&self.change, from) {
                (ListChange::Known(list_diff), Some(from))
                    if from == self.previous_revision && self.incremental_paint =>
                {
                    self.planner.update(list, list_diff, colours, images);
                }
                _ => self.planner.rebuild(list, colours, images),
            }
            self.planned_revision = Some(self.layout_revision);
            self.planned_from = from;
            let plan = self
                .planner
                .plan_mut()
                .expect("the planner was just handed a list");
            if plan.fonts != *self.font_faces.families() {
                plan.fonts = self.font_faces.families().clone();
            }
            plan.revision = self.layout_revision;
            None
        } else {
            let list = self.current.as_ref().expect("checked above");
            let images = self
                .images
                .as_deref_mut()
                .map(|images| images as &mut dyn ResourceResolver);
            let mut plan = plan_from_images(list, colours, images);
            plan.fonts = self.font_faces.families().clone();
            plan.revision = self.layout_revision;
            Some(plan)
        };
        self.last_plan = Some((self.layout_revision, plan));
        Some(false)
    }

    /// The plan made last for this document, by [`HtmlDom::plan`] or by the runtime that
    /// draws it, read where the document keeps it. `None` before the first.
    pub(crate) fn last_plan(&self) -> Option<&Plan> {
        match self.last_plan.as_ref()? {
            (_, Some(plan)) => Some(plan),
            (_, None) => self.planner.plan(),
        }
    }

    /// What changed from the plan of layout revision `from` to the plan of revision `to`,
    /// when the last [`HtmlDom::plan`] with [`LiteralColours`](crate::html::LiteralColours)
    /// made the one from the other and its changes have not been taken yet: [`diff`] of the
    /// two plans, made from what the planner placed again rather than by comparing every
    /// node. `None` otherwise, and the caller diffs the plans itself.
    ///
    /// [`diff`]: crate::paint::plan::diff
    pub fn take_plan_changes(&mut self, from: u64, to: u64) -> Option<Vec<PlanChange>> {
        if self.planned_from != Some(from) || self.planned_revision != Some(to) {
            return None;
        }
        self.planned_from = None;
        self.planner.changes()
    }

    /// Replaces the resource resolver; the next layout and plan use it.
    pub fn set_resource_resolver(&mut self, images: Option<Box<dyn ResourceResolver>>) {
        self.images = images;
        self.last_plan = None;
        self.planner = IncrementalPlan::new();
        self.planned_revision = None;
        self.planned_from = None;
        self.state.dirty = true;
        self.state.tree_dirty = true;
        self.layout_state.invalidate_all();
    }

    /// The topmost node at a point of the last layout, in document coordinates.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<NodeId> {
        let list = self.current.as_ref()?;
        let scrolls = self.scrolls.borrow();
        if scrolls.reported.is_empty() {
            list.hit_test(x, y)
        } else {
            list.hit_test_scrolled(x, y, |container| scrolls.offset(container))
        }
    }

    /// The node an `event` at `node` is delivered to: `node` itself or its nearest
    /// ancestor with a listener for that event, with the Dioxus element that owns the
    /// listener.
    pub fn listener_target(&self, node: NodeId, event: &str) -> Option<(NodeId, ElementId)> {
        let mut current = Some(node);
        while let Some(id) = current {
            if self.state.listeners(id).contains(&event)
                && let Some(element) = self.state.element_of(id)
            {
                return Some((id, element));
            }
            current = self
                .doc
                .get_node(id)
                .and_then(|node| node.parent.or(node.layout_parent.get()));
        }
        None
    }

    /// The event names `node` has listeners for.
    pub fn listeners(&self, node: NodeId) -> &[&'static str] {
        self.state.listeners(node)
    }

    /// Delivers a primary-button click at a point of the last layout to the Dioxus
    /// handler of the element under it, bubbling the way Dioxus bubbles, and then does what
    /// a browser does after a click: a checkbox or radio button under the point changes
    /// state and sends `input` and `change`, a submit button submits its form, and a
    /// `<label>` clicks the control it is for. Returns the node whose click handler
    /// received it, or `None` when nothing under the point listens for clicks (the checkbox
    /// still changes, the form is still submitted).
    ///
    /// The checkbox or radio button changes before the click handlers run, so they see the
    /// new state, and changes back if one of them prevents the default.
    ///
    /// Handlers run immediately; call [`HtmlDom::render`] to apply what they changed.
    pub fn click(&mut self, x: f32, y: f32) -> Option<NodeId> {
        let hit = self.hit_test(x, y)?;
        if self.drag_swallows_click(hit) {
            return None;
        }
        self.activate(hit, Some((x, y)))
    }

    /// Delivers a primary-button click on `node` itself, at the centre of its box, and does
    /// what the click activates, as [`HtmlDom::click`] does for a point. What a renderer
    /// calls when the user clicked a box it drew for `node`: the renderer has already
    /// decided which box was under the pointer, so nothing is hit-tested again.
    ///
    /// A press that became a drag does not click: the click a renderer reports for the
    /// dragged element at the end of that press is dropped, and `None` returned.
    pub fn click_node(&mut self, node: NodeId) -> Option<NodeId> {
        if self.drag_swallows_click(node) {
            return None;
        }
        self.activate(node, None)
    }

    /// Whether a click on `node` does anything of its own: it has a click handler, or it
    /// is a `<label>`, a `<button>` or a submit `<input>`, which a click activates. A
    /// renderer makes the boxes of these nodes clickable. Checkboxes, radio buttons, text
    /// fields and selects are drawn as controls with events of their own.
    pub fn is_click_target(&self, node: NodeId) -> bool {
        if self.state.listeners(node).contains(&"click") {
            return true;
        }
        let Some(element) = self.doc.get_node(node) else {
            return false;
        };
        match form::tag(element) {
            Some("label" | "button") => true,
            Some("input") => match form::activation_target(&self.doc, node) {
                Some(form::Activation::Submit { .. }) => true,
                // With `appearance: none` there is no renderer control to report the
                // click, only the author's box.
                Some(form::Activation::Checkbox(_) | form::Activation::Radio(_)) => {
                    self.appearance_is_none(node)
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// The text the field `node` holds for the page: what the user last committed in it,
    /// or its `value` before that.
    pub(crate) fn field_text(&self, node: NodeId) -> String {
        form::field_value(&self.doc, self.state.committed_values(), node)
    }

    /// What a renderer calls when the user commits text to the field `node` (an
    /// `<input>` or `<textarea>`): delivers an `input` event carrying `value` to the
    /// nearest handler at or around the field. Returns the node whose handler received it.
    ///
    /// The renderer owns the field's text while the user edits it. Only committed text
    /// comes here, never text an input method is still composing. The field holds `value`
    /// from now on, for the form it belongs to and for later events, until the app sets
    /// its value again. Nothing is written into the document: the app decides whether its
    /// `value` follows.
    pub fn input(&mut self, node: NodeId, value: &str) -> Option<NodeId> {
        self.state.commit(node, value);
        self.send_form_event(node, "input")
    }

    /// What a renderer calls when the user is done changing a field: delivers `change`
    /// to the nearest handler at or around `node`. Returns the node whose handler
    /// received it.
    ///
    /// For an `<input>` or `<textarea>`, `value` is the committed text (see
    /// [`HtmlDom::input`]). For a `<select>`, it is the value of the option the user chose;
    /// as in a browser, `input` is delivered first, then `change`. For a checkbox or radio
    /// button use [`HtmlDom::check`] instead, which also delivers the click a browser
    /// sends.
    pub fn change(&mut self, node: NodeId, value: &str) -> Option<NodeId> {
        self.state.commit(node, value);
        let is_select = self.doc.get_node(node).and_then(form::tag) == Some("select");
        if is_select {
            let input = self.send_form_event(node, "input");
            return self.send_form_event(node, "change").or(input);
        }
        self.send_form_event(node, "change")
    }

    /// What a renderer calls when the user picks the option at `index` of the `<select>`
    /// `node`, counting every `<option>` in document order: [`HtmlDom::change`] with that
    /// option's value. `None`, and nothing delivered, when there is no such option.
    pub fn select(&mut self, node: NodeId, index: usize) -> Option<NodeId> {
        let value = form::select_options(&self.doc, node)
            .get(index)?
            .value
            .clone();
        self.change(node, &value)
    }

    /// What a renderer calls when the user ticks or clears the checkbox `node`, or picks
    /// the radio button `node` (`checked` true): the click a browser delivers for it, at
    /// its centre, then `input` and `change`. Nothing happens when the control already is
    /// in that state. Returns the node whose click handler received the click.
    pub fn check(&mut self, node: NodeId, checked: bool) -> Option<NodeId> {
        if form::checkedness(&self.doc, node) == checked {
            return None;
        }
        self.activate(node, None)
    }

    /// What a renderer calls when the user presses Enter in a single-line field: submits
    /// the form the field belongs to, as a browser does. When the form has a submit
    /// button, that button is clicked, so its click handler runs first; otherwise the form
    /// is submitted directly. Returns the node whose handler received the click or the
    /// `submit`, or `None` when `node` is in no form.
    ///
    /// `node` may also be the form itself.
    pub fn submit(&mut self, node: NodeId) -> Option<NodeId> {
        let is_form = self.doc.get_node(node).and_then(form::tag) == Some("form");
        let form = if is_form {
            node
        } else {
            form::form_owner(&self.doc, node)?
        };
        match form::default_button(&self.doc, form) {
            Some(button) => self.activate(button, None),
            None => self.submit_form(form, None),
        }
    }

    /// What a renderer calls when the user presses a key while `node` has the focus:
    /// delivers `keydown` to the nearest handler at or around `node`, bubbling the way
    /// Dioxus bubbles, and then, when the key produces a character (Enter does) and no
    /// handler prevented the default, `keypress` the same way. Returns whether a handler
    /// prevented the default, which for Enter in a field means the field neither submits
    /// its form nor starts a new line.
    ///
    /// A key an input method is still composing with is never delivered: it belongs to the
    /// composition, and the renderer keeps it.
    pub fn key_down(&mut self, node: NodeId, key: Key, code: Code, modifiers: Modifiers) -> bool {
        let input = KeyInput::new(key, code, modifiers);
        self.key_down_input(Some(node), &input)
    }

    /// Delivers a `keydown` (and `keypress` for character keys when not prevented or
    /// composing) carrying full [`KeyInput`] metadata (`location`, `repeat`, `is_composing`,
    /// `modifiers`). When `node` is `None`, routes to the currently focused element (or the
    /// `<html>` root if no element is focused). When `key` is `Key::Tab` without Ctrl, Alt,
    /// or Meta and no handler prevents the default, advances keyboard focus to the next (or
    /// previous with Shift) focusable element in document order.
    ///
    /// While an input method is composing in a focusable box (see
    /// [`HtmlDom::text_input`]), the key carries `is_composing` whatever `input` says.
    ///
    /// Escape while a drag is on cancels the drag and goes no further, as in a browser.
    pub fn key_down_input(&mut self, node: Option<NodeId>, input: &KeyInput) -> bool {
        if input.key == Key::Escape && self.cancel_drag() {
            return true;
        }
        let target = node
            .or_else(|| self.doc.get_focussed_node_id())
            .unwrap_or(self.root);
        let is_composing = input.is_composing || self.text_input_composing.is_some();
        let data = KeyEventData {
            key: input.key.clone(),
            code: input.code,
            location: input.location,
            modifiers: input.modifiers,
            repeat: input.repeat,
            is_composing,
        };
        if self.send_key(target, "keydown", &data) {
            return true;
        }
        let produces_character =
            !is_composing && matches!(data.key, Key::Enter | Key::Character(_));
        if produces_character && self.send_key(target, "keypress", &data) {
            return true;
        }
        if input.key == Key::Tab
            && !is_composing
            && !input
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META)
        {
            let backward = input.modifiers.contains(Modifiers::SHIFT);
            if self.advance_tab_focus(backward).is_some() {
                return true;
            }
        }
        false
    }

    /// What a renderer calls when the user lets go of a key while `node` has the focus:
    /// delivers `keyup` to the nearest handler at or around `node`. Returns whether a
    /// handler prevented the default.
    pub fn key_up(&mut self, node: NodeId, key: Key, code: Code, modifiers: Modifiers) -> bool {
        let input = KeyInput::new(key, code, modifiers);
        self.key_up_input(Some(node), &input)
    }

    /// Delivers a `keyup` carrying full [`KeyInput`] metadata to `node`, or to the currently
    /// focused element (falling back to the `<html>` root) when `node` is `None`. Like
    /// `keydown`, it carries `is_composing` while a focusable box is composing.
    pub fn key_up_input(&mut self, node: Option<NodeId>, input: &KeyInput) -> bool {
        let target = node
            .or_else(|| self.doc.get_focussed_node_id())
            .unwrap_or(self.root);
        let data = KeyEventData {
            key: input.key.clone(),
            code: input.code,
            location: input.location,
            modifiers: input.modifiers,
            repeat: input.repeat,
            is_composing: input.is_composing || self.text_input_composing.is_some(),
        };
        self.send_key(target, "keyup", &data)
    }

    /// Delivers `compositionstart` with `data` to the nearest handler at or around `node`.
    pub fn composition_start(&mut self, node: NodeId, data: &str) -> Option<NodeId> {
        self.send_composition(node, "compositionstart", data)
    }

    /// Delivers `compositionupdate` with `data` to the nearest handler at or around `node`.
    pub fn composition_update(&mut self, node: NodeId, data: &str) -> Option<NodeId> {
        self.send_composition(node, "compositionupdate", data)
    }

    /// Delivers `compositionend` with `data` to the nearest handler at or around `node`.
    pub fn composition_end(&mut self, node: NodeId, data: &str) -> Option<NodeId> {
        self.send_composition(node, "compositionend", data)
    }

    fn send_composition(&mut self, node: NodeId, name: &'static str, text: &str) -> Option<NodeId> {
        let (target, element) = self.listener_target(node, name)?;
        let data = CompositionEventData {
            data: text.to_string(),
        };
        self.send(element, name, Box::new(data), true);
        Some(target)
    }

    /// Whether the renderer should run an input method on the box drawn for `node` while
    /// it has the focus: `node` is focusable (it has a `tabindex` attribute, whatever its
    /// value, `-1` included), is not a field that runs its own input method (`<input>`,
    /// `<textarea>`, `<select>`), and listens for `compositionstart`, `compositionupdate`
    /// or `compositionend` itself.
    ///
    /// A browser composes only in editable elements. A page that listens for composition
    /// on a focusable box asks for it there, the way a terminal or a canvas editor does,
    /// while the text stays the renderer's. `contenteditable` is not the signal: it says
    /// the document owns and edits the text.
    pub fn takes_text_input(&self, node: NodeId) -> bool {
        let Some(element) = self.doc.get_node(node) else {
            return false;
        };
        if !matches!(element.data, NodeData::Element(_))
            || matches!(form::tag(element), Some("input" | "textarea" | "select"))
            || element.attr(local("tabindex")).is_none()
        {
            return false;
        }
        self.state.listeners(node).iter().any(|name| {
            matches!(
                *name,
                "compositionstart" | "compositionupdate" | "compositionend"
            )
        })
    }

    /// What a renderer calls when the input method running on the focusable box `node`
    /// (see [`HtmlDom::takes_text_input`]) reports something. The events bubble from
    /// `node` the way Dioxus bubbles:
    ///
    /// - [`TextInputPhase::Start`]: `compositionstart` with no text. A browser's carries
    ///   the selection the composition replaces, and a box has none.
    /// - [`TextInputPhase::Update`]: `compositionupdate` with `text`, the string being
    ///   composed now. An update with no composition open opens one first, so the page
    ///   always hears `compositionstart` before it.
    /// - [`TextInputPhase::End`]: `compositionend` with `text`, the string committed, or
    ///   empty when the composition was cancelled.
    /// - [`TextInputPhase::Commit`]: text the input method committed without composing,
    ///   as `input` whose `value()` is `text`.
    ///
    /// From `Start` to `End`, keys carry `is_composing`. The composition also ends, for
    /// keys, when `node` loses the focus or leaves the document; the `compositionend` the
    /// renderer reports then still reaches the page. Nothing of `text` is kept.
    ///
    /// A node that does not take text input hears nothing, and any composition open in it
    /// is closed. Returns the node whose handler received the event.
    pub fn text_input(
        &mut self,
        node: NodeId,
        phase: TextInputPhase,
        text: &str,
    ) -> Option<NodeId> {
        if !self.takes_text_input(node) {
            if self.text_input_composing == Some(node) {
                self.text_input_composing = None;
            }
            return None;
        }
        match phase {
            TextInputPhase::Start => {
                self.text_input_composing = Some(node);
                self.composition_start(node, "")
            }
            TextInputPhase::Update => {
                let started = if self.text_input_composing == Some(node) {
                    None
                } else {
                    self.text_input_composing = Some(node);
                    self.composition_start(node, "")
                };
                self.composition_update(node, text).or(started)
            }
            TextInputPhase::End => {
                if self.text_input_composing == Some(node) {
                    self.text_input_composing = None;
                }
                self.composition_end(node, text)
            }
            TextInputPhase::Commit => self.send_committed_text(node, text),
        }
    }

    /// The focusable box an input method is composing in now, if any: from the report
    /// that a composition started there until the one that it ended, the box losing the
    /// focus, or the box leaving the document.
    pub fn text_input_composing(&self) -> Option<NodeId> {
        self.text_input_composing
    }

    /// Delivers `input` whose value is `text` to the nearest handler at or around `node`,
    /// keeping nothing: a box holds no value of its own the way a field does.
    fn send_committed_text(&mut self, node: NodeId, text: &str) -> Option<NodeId> {
        let (target, element) = self.listener_target(node, "input")?;
        let values = form::form_owner(&self.doc, node)
            .map(|owner| form::form_values(&self.doc, self.state.committed_values(), owner, None))
            .unwrap_or_default();
        let data = form::FormEventData {
            value: text.to_owned(),
            values,
        };
        self.send(element, "input", Box::new(data), true);
        Some(target)
    }

    /// Delivers `paste` carrying `text` to the nearest handler at or around `node`, bubbling
    /// the way Dioxus bubbles.
    ///
    /// When not prevented by a handler, and `node` is an editable `<input>` or `<textarea>`,
    /// the pasted text is inserted into the control's value and an `input` event is delivered
    /// to the control, matching browser default paste behavior.
    /// Returns the target node whose handler received the event, or `Some(node)`.
    pub fn paste(&mut self, node: NodeId, text: &str) -> Option<NodeId> {
        let (target, prevented) = self.send_paste(node, text);
        if !prevented {
            self.apply_default_paste(node, text);
        }
        target.or(Some(node))
    }

    /// Delivers `paste` carrying `text` the way [`HtmlDom::paste`] does, without inserting
    /// the text anywhere: for a native field that has already pasted it at its own caret.
    /// Returns the node whose handler received the event.
    pub(crate) fn paste_event(&mut self, node: NodeId, text: &str) -> Option<NodeId> {
        self.send_paste(node, text).0
    }

    /// Sends `paste` to the nearest handler at or around `node`: the node that received
    /// it, and whether a handler prevented the default.
    fn send_paste(&mut self, node: NodeId, text: &str) -> (Option<NodeId>, bool) {
        let Some((target, element)) = self.listener_target(node, "paste") else {
            return (None, false);
        };
        let data = ClipboardEventData::new(text);
        let prevented = self.send(element, "paste", Box::new(data), true);
        (Some(target), prevented)
    }

    /// Delivers `copy` to the nearest handler at or around `node`, bubbling the way Dioxus
    /// bubbles. Returns the target node whose handler received the event.
    pub fn copy(&mut self, node: NodeId) -> Option<NodeId> {
        let (target, element) = self.listener_target(node, "copy")?;
        let data = ClipboardEventData::new("");
        self.send(element, "copy", Box::new(data), true);
        Some(target)
    }

    /// Delivers `cut` to the nearest handler at or around `node`, bubbling the way Dioxus
    /// bubbles. Returns the target node whose handler received the event.
    pub fn cut(&mut self, node: NodeId) -> Option<NodeId> {
        let (target, element) = self.listener_target(node, "cut")?;
        let data = ClipboardEventData::new("");
        self.send(element, "cut", Box::new(data), true);
        Some(target)
    }

    fn apply_default_paste(&mut self, node: NodeId, text: &str) {
        let Some(element) = self.doc.get_node(node) else {
            return;
        };
        if element.attr(local("disabled")).is_some() || element.attr(local("readonly")).is_some() {
            return;
        }
        let is_editable = match form::tag(element) {
            Some("textarea") => true,
            Some("input") => !matches!(
                form::input_type(element).as_str(),
                "checkbox" | "radio" | "button" | "submit" | "image" | "hidden"
            ),
            _ => false,
        };
        if is_editable {
            let mut value = form::field_value(&self.doc, self.state.committed_values(), node);
            value.push_str(text);
            self.input(node, &value);
        }
    }

    /// The node that currently holds the document's focus, if any.
    pub fn focused(&self) -> Option<NodeId> {
        self.doc.get_focussed_node_id()
    }

    /// The explicitly focused element, or `None` when focus has fallen back to the document
    /// root element.
    pub(crate) fn explicit_focused(&self) -> Option<NodeId> {
        let focused = self.doc.get_focussed_node_id()?;
        let root = self.doc.try_root_element().map(|el| el.id);
        (Some(focused) != root).then_some(focused)
    }

    /// Moves keyboard focus to the next (or previous when `backward` is true) focusable
    /// element in document order.
    fn advance_tab_focus(&mut self, backward: bool) -> Option<NodeId> {
        let candidates = self.focusable_nodes();
        if candidates.is_empty() {
            return None;
        }
        let current = self.doc.get_focussed_node_id();
        let next = match current.and_then(|cur| candidates.iter().position(|&id| id == cur)) {
            Some(idx) => {
                if backward {
                    if idx == 0 {
                        candidates[candidates.len() - 1]
                    } else {
                        candidates[idx - 1]
                    }
                } else {
                    candidates[(idx + 1) % candidates.len()]
                }
            }
            None => {
                if backward {
                    *candidates.last()?
                } else {
                    candidates[0]
                }
            }
        };
        self.focus_by_keyboard(next);
        Some(next)
    }

    /// Connected elements that participate in sequential keyboard focus navigation (`Tab`),
    /// in document tree order.
    fn focusable_nodes(&self) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.collect_focusable(self.root, &mut out);
        out
    }

    fn collect_focusable(&self, id: NodeId, out: &mut Vec<NodeId>) {
        let Some(node) = self.doc.get_node(id) else {
            return;
        };
        if node.taffy_display() == taffy::Display::None
            || node.attr(local("hidden")).is_some()
            || node.attr(local("disabled")).is_some()
        {
            return;
        }
        if matches!(node.data, NodeData::Element(_)) && is_tab_focusable(&self.doc, id, node) {
            out.push(id);
        }
        let children = node.children.clone();
        for child in children {
            self.collect_focusable(child, out);
        }
    }

    /// What a renderer calls when `node` gains the focus: `focus` to the node's own
    /// handler, which does not bubble, then `focusin` to the nearest handler at or around
    /// it, which does, in the order a browser sends them.
    ///
    /// The node also takes the document's focus state, so `:focus`, and `:focus-within` on
    /// its ancestors, apply on the next layout. A focus that
    /// arrives here does not show `:focus-visible`: that is for focus that came from the
    /// keyboard, which is [`HtmlDom::focus_by_keyboard`].
    pub fn focus(&mut self, node: NodeId) {
        #[cfg(feature = "patched-blitz")]
        self.doc.set_focus_from_keyboard(false);
        self.focus_node(node);
    }

    /// [`HtmlDom::focus`] for focus that came from the keyboard, such as Tab: the node
    /// also matches `:focus-visible`, which a browser shows for keyboard focus and not for
    /// a pointer press. Without the `patched-blitz` feature the pinned blitz-dom never
    /// matches `:focus-visible`, so this and `focus` do the same.
    pub fn focus_by_keyboard(&mut self, node: NodeId) {
        #[cfg(feature = "patched-blitz")]
        self.doc.set_focus_from_keyboard(true);
        self.focus_node(node);
    }

    /// What a renderer calls when it reports where the scroll container `node` is, in the
    /// page's CSS pixels: keeps the position for `MountedData::get_scroll_offset` and
    /// `get_scroll_size`, moves `:hover` to what is under a resting pointer now, and sends
    /// `scroll` to the element's own handler. Like a browser's `scroll` on an element, it
    /// does not bubble.
    pub fn scroll_changed(&mut self, node: NodeId, position: ScrollPosition) {
        self.pointer.forget_touch();
        let previous = self.scrolls.borrow_mut().reported.insert(node, position);
        if previous != Some(position) {
            if self.layout_state.positions.values().any(|&pos| {
                pos == style::properties::generated::longhands::position::computed_value::T::Sticky
            }) {
                self.state.dirty = true;
                self.pointer.look_again = true;
            }
            self.follow_pointer();
        }
        if self.state.listeners(node).contains(&"scroll")
            && let Some(element) = self.state.element_of(node)
        {
            self.send(
                element,
                "scroll",
                Box::new(scroll::ScrollEventData(position)),
                false,
            );
        }
    }

    /// Keeps the place the renderer reported for the lazy list `node`, and gives its
    /// position down the rows it holds: how far they have moved up, and how tall they are
    /// together. `None` for a container that is not a lazy list.
    pub(crate) fn lazy_scrolled(&self, node: NodeId, place: LazyPlace) -> Option<(f64, f64)> {
        let list = self.current.as_ref()?;
        list.get(node)?.scroll?.lazy?;
        let mut scrolls = self.scrolls.borrow_mut();
        scrolls.lazy.insert(node, place);
        let before = scrolls.position(node).unwrap_or_default();
        Some((
            scroll::lazy_offset(list, node, place).unwrap_or(before.y),
            before.scroll_height,
        ))
    }

    /// What a renderer calls when the [`LazyRows`](crate::html::LazyRows) drawn as `node` needs
    /// other rows: the next render makes the rows asked for and the one that has the focus,
    /// and no others. An element that is not such a list is left alone.
    pub fn range_requested(&mut self, node: NodeId, request: RangeRequest) {
        if let Some(element) = self.state.element_of(node) {
            self.vdom.runtime().handle_event(
                "rangerequest",
                Event::new(Rc::new(request), false).into_any(),
                element,
            );
        }
    }

    /// Where the scroll container `node` is: the renderer's last report, or its laid-out
    /// size at offset zero before the first one. `None` for an element that does not
    /// scroll.
    pub fn scroll_position(&self, node: NodeId) -> Option<ScrollPosition> {
        self.scrolls.borrow().position(node)
    }

    /// Moves the scroll moves `MountedData` asked for since the last call into `into`, in
    /// the order they were asked for.
    pub(crate) fn take_scroll_requests(&mut self, into: &mut Vec<ScrollRequest>) {
        into.append(&mut self.scrolls.borrow_mut().requests);
    }

    /// What making `node` visible moves, from the last layout: the boxes it can be found
    /// by, its own and then each box around it out to the page (an element that has no
    /// box of its own is found by the nearest one around it), and the scroll containers
    /// that move it, innermost first.
    pub(crate) fn scroll_chain(&self, node: NodeId) -> Option<(Vec<NodeId>, Vec<NodeId>)> {
        let list = self.current.as_ref()?;
        let mut current = Some(node);
        let entry = loop {
            let id = current?;
            if let Some(entry) = list.get(id) {
                break entry;
            }
            current = self.doc.get_node(id).and_then(|node| node.parent);
        };
        let mut boxes = vec![entry.node];
        let mut parent = entry.parent;
        while let Some(id) = parent {
            boxes.push(id);
            parent = list.get(id).and_then(|entry| entry.parent);
        }
        let mut containers = Vec::new();
        let mut container = entry.scroll_parent;
        while let Some(id) = container {
            containers.push(id);
            container = list.get(id).and_then(|entry| entry.scroll_parent);
        }
        Some((boxes, containers))
    }

    fn focus_node(&mut self, node: NodeId) {
        if self.doc.get_node(node).is_none() {
            return;
        }
        let previous = self.doc.get_focussed_node_id();
        if previous == Some(node) {
            return;
        }
        if let Some(prev) = previous {
            if self.doc.get_node(prev).is_some() {
                self.end_text_input_in(prev);
                self.state.mark_style_dirty(prev);
                self.send_focus(prev, "blur", "focusout");
            } else {
                return;
            }
        }
        if self.doc.get_node(node).is_none() {
            return;
        }
        self.doc.set_focus_to(node);
        self.state.mark_style_dirty(node);
        self.send_focus(node, "focus", "focusin");
    }

    /// What a renderer calls when `node` loses the focus: `blur` to the node's own handler,
    /// then `focusout` bubbling from it. A field whose text changed gets its `change`
    /// before this, from [`HtmlDom::change`].
    /// A node that is not the focused one leaves the focus where it is.
    pub fn blur(&mut self, node: NodeId) {
        self.end_text_input_in(node);
        if self.doc.get_focussed_node_id() == Some(node) && self.doc.get_node(node).is_some() {
            self.doc.clear_focus();
            self.state.mark_style_dirty(node);
        }
        self.send_focus(node, "blur", "focusout");
    }

    /// Closes the composition open in `node`, which is losing the focus, so the keys that
    /// follow are not composing. The input method's own end is still delivered when the
    /// renderer reports it.
    fn end_text_input_in(&mut self, node: NodeId) {
        if self.text_input_composing == Some(node) {
            self.text_input_composing = None;
        }
    }

    /// Whether a key pressed in or under `node` is for the page: `node` has a `keydown`,
    /// `keypress` or `keyup` handler. A renderer routes the keys of these nodes' boxes back
    /// here.
    pub fn takes_keys(&self, node: NodeId) -> bool {
        self.state
            .listeners(node)
            .iter()
            .any(|name| matches!(*name, "keydown" | "keypress" | "keyup"))
    }

    /// Clicks `hit`, at `point` or else at the centre of its box, and does what the click
    /// activates. See [`HtmlDom::click`].
    fn activate(&mut self, hit: NodeId, point: Option<(f32, f32)>) -> Option<NodeId> {
        let activation = form::activation_target(&self.doc, hit);
        let toggled = activation.and_then(|activation| form::toggle(&mut self.doc, activation));

        let (x, y) = point.unwrap_or_else(|| {
            // The centre of the box, where the box is drawn.
            self.current
                .as_ref()
                .and_then(|list| {
                    let entry = list.get(hit)?;
                    list.project(
                        hit,
                        entry.rect.x + entry.rect.width / 2.0,
                        entry.rect.y + entry.rect.height / 2.0,
                    )
                })
                .unwrap_or((0.0, 0.0))
        });
        let clicked = self.send_click(hit, x, y);
        let prevented = clicked.is_some_and(|(_, prevented)| prevented);

        if let Some(toggled) = toggled {
            if prevented {
                toggled.undo(&mut self.doc);
            } else if toggled.target_changed(&self.doc) {
                let target = toggled.target;
                self.state.mark_style_dirty(target);
                self.send_form_event(target, "input");
                self.send_form_event(target, "change");
            }
        } else if !prevented {
            match activation {
                Some(form::Activation::Submit { button, form }) => {
                    let submitted = self.submit_form(form, Some(button));
                    if clicked.is_none() {
                        return submitted;
                    }
                }
                Some(form::Activation::Label(control)) => {
                    // The control a label is for is clicked in turn, so a checkbox ticks
                    // when its label's text is clicked.
                    let activated = self.activate(control, None);
                    if clicked.is_none() {
                        return activated;
                    }
                }
                _ => {}
            }
        }
        clicked.map(|(target, _)| target)
    }

    /// Delivers a click at a point to the nearest click handler at or around `hit`.
    /// Returns that handler's node and whether a handler prevented the default.
    fn send_click(&mut self, hit: NodeId, x: f32, y: f32) -> Option<(NodeId, bool)> {
        let (target, element) = self.listener_target(hit, "click")?;
        // The point in the coordinates the target was laid out in: a transformed target
        // sees the pointer where it would be if the box were not transformed.
        let (local_x, local_y) = self
            .current
            .as_ref()
            .and_then(|list| list.local_point(target, x, y))
            .unwrap_or((x, y));
        let origin = self
            .current
            .as_ref()
            .and_then(|list| list.get(target))
            .map_or((0.0, 0.0), |entry| (entry.rect.x, entry.rect.y));
        let data = PointerData {
            client: (x as f64, y as f64),
            element: ((local_x - origin.0) as f64, (local_y - origin.1) as f64),
        };
        Some((target, self.send(element, "click", Box::new(data), true)))
    }

    /// Delivers `name` (`input` or `change`) to the nearest handler at or around the
    /// field `node`, with the field's value and its form's values.
    fn send_form_event(&mut self, node: NodeId, name: &'static str) -> Option<NodeId> {
        let (target, element) = self.listener_target(node, name)?;
        let committed = self.state.committed_values();
        let value = form::event_value(&self.doc, committed, node);
        let values = form::form_owner(&self.doc, node)
            .map(|owner| form::form_values(&self.doc, committed, owner, None))
            .unwrap_or_default();
        let data = form::FormEventData { value, values };
        self.send(element, name, Box::new(data), true);
        Some(target)
    }

    /// Delivers `submit` to the handler of `form` or the nearest one around it, with what
    /// the form submits. A form has nowhere to go from here, so the app's handler is the
    /// whole of the submission.
    fn submit_form(&mut self, form: NodeId, submitter: Option<NodeId>) -> Option<NodeId> {
        let (target, element) = self.listener_target(form, "submit")?;
        let values = form::form_values(&self.doc, self.state.committed_values(), form, submitter);
        let data = form::FormEventData {
            value: String::new(),
            values,
        };
        self.send(element, "submit", Box::new(data), true);
        Some(target)
    }

    /// Delivers the key event `name` to the nearest handler at or around `node`. Returns
    /// whether a handler prevented the default.
    fn send_key(&mut self, node: NodeId, name: &'static str, data: &KeyEventData) -> bool {
        let Some((_, element)) = self.listener_target(node, name) else {
            return false;
        };
        self.send(element, name, Box::new(data.clone()), true)
    }

    /// Delivers `own` to the handler of `node` itself, then `bubbling` to the nearest
    /// handler at or around it.
    fn send_focus(&mut self, node: NodeId, own: &'static str, bubbling: &'static str) {
        if self.state.listeners(node).contains(&own)
            && let Some(element) = self.state.element_of(node)
        {
            self.send(element, own, Box::new(FocusEventData), false);
        }
        if let Some((_, element)) = self.listener_target(node, bubbling) {
            self.send(element, bubbling, Box::new(FocusEventData), true);
        }
    }

    /// What a renderer calls when it reports a moment of a `@keyframes` animation playing
    /// on `node`: delivers `name` (`animationstart`, `animationiteration`,
    /// `animationend` or `animationcancel`) to the nearest handler at or around it, bubbling as a browser's
    /// does. `elapsed` is the active time in seconds, without the delay. Returns the node
    /// whose handler received it.
    pub fn animation_event(
        &mut self,
        node: NodeId,
        name: &'static str,
        animation_name: &str,
        elapsed: f32,
    ) -> Option<NodeId> {
        let (target, element) = self.listener_target(node, name)?;
        let data = AnimationEventData {
            name: animation_name.to_owned(),
            elapsed,
        };
        self.send(element, name, Box::new(data), true);
        Some(target)
    }

    /// What a renderer calls when it reports that a transition of `property` (a CSS name
    /// such as `opacity`) on `node` ended: delivers `transitionend` to the nearest handler
    /// at or around it. `elapsed` is the transition's duration in seconds. Returns the
    /// node whose handler received it.
    pub fn transition_event(
        &mut self,
        node: NodeId,
        property: &str,
        elapsed: f32,
    ) -> Option<NodeId> {
        self.transition_moment(node, "transitionend", property, elapsed)
    }

    /// Delivers the transition event `name` (`transitionrun`, `transitionstart`,
    /// `transitionend` or `transitioncancel`) for `property` on `node`, to the nearest
    /// handler at or around it. `elapsed` is the transition's time in seconds, without the
    /// delay. Returns the node whose handler received it.
    pub fn transition_moment(
        &mut self,
        node: NodeId,
        name: &'static str,
        property: &str,
        elapsed: f32,
    ) -> Option<NodeId> {
        let (target, element) = self.listener_target(node, name)?;
        let data = TransitionEventData {
            property: property.to_owned(),
            elapsed,
        };
        self.send(element, name, Box::new(data), true);
        Some(target)
    }

    /// Runs the handlers for `name` at `element`, and from there up when `bubbles`, the way
    /// Dioxus bubbles. Returns whether one of them prevented the default.
    fn send(&mut self, element: ElementId, name: &str, data: Box<dyn Any>, bubbles: bool) -> bool {
        let event = Event::new(Rc::new(PlatformEventData::new(data)), bubbles);
        let probe = event.clone();
        self.vdom
            .runtime()
            .handle_event(name, event.into_any(), element);
        !probe.default_action_enabled()
    }

    /// The first element whose `id` attribute is `id`.
    pub fn element_by_id(&self, id: &str) -> Option<NodeId> {
        element_by_id(&self.doc, id)
    }

    pub fn document(&self) -> &BaseDocument {
        &self.doc
    }

    pub fn virtual_dom(&self) -> &VirtualDom {
        &self.vdom
    }

    pub fn virtual_dom_mut(&mut self) -> &mut VirtualDom {
        &mut self.vdom
    }

    /// The scheme `prefers-color-scheme` media queries are answered with.
    pub fn color_scheme(&self) -> ColorScheme {
        self.color_scheme
    }

    /// The title bar area `env(titlebar-area-x)`, `-y`, `-width` and `-height` read, in CSS
    /// pixels, or `None` when each such `env()` takes its fallback.
    pub fn titlebar_area(&self) -> Option<Rect> {
        self.titlebar_area
    }

    /// Sets the title bar area `env(titlebar-area-*)` reads, as a window reports a new one.
    /// The author stylesheets are written again with the new values and every style is
    /// resolved again at the next layout. An unchanged area touches nothing. Returns whether
    /// the area changed.
    pub fn set_titlebar_area(&mut self, area: Option<Rect>) -> bool {
        if self.titlebar_area == area {
            return false;
        }
        self.titlebar_area = area;
        self.rewrite_author_sheets();
        true
    }

    /// Whether `prefers-reduced-motion: reduce` matches in author stylesheets.
    pub fn reduced_motion(&self) -> bool {
        self.reduced_motion
    }

    /// Sets whether `prefers-reduced-motion: reduce` matches in author stylesheets.
    /// The author stylesheets are written again with the new setting and every style is
    /// resolved again at the next layout. An unchanged setting touches nothing. Returns
    /// whether the setting changed.
    pub fn set_reduced_motion(&mut self, reduced: bool) -> bool {
        if self.reduced_motion == reduced {
            return false;
        }
        self.reduced_motion = reduced;
        self.rewrite_author_sheets();
        true
    }

    /// Writes each author stylesheet again with the current `prefers-reduced-motion`
    /// setting and window variables in its `env()`s. The style engine reads a changed
    /// `<style>` as a new sheet.
    fn rewrite_author_sheets(&mut self) {
        if self.author_sheets.is_empty() {
            return;
        }
        {
            let mut mutator = self.doc.mutate();
            for (text, css) in &self.author_sheets {
                let css = rewrite_reduced_motion(css, self.reduced_motion);
                let css = rewrite_env(&css, self.safe_area_insets, self.titlebar_area);
                // A text node that is unchanged is left alone, and its sheet with it.
                mutator.set_node_text(*text, &css);
            }
        }
        self.state.stylesheet_dirty = true;
        self.state.mark_style_dirty(self.root);
        self.layout_state.invalidate_all();
    }

    /// Answers `prefers-color-scheme` media queries with `scheme` from the next layout on.
    /// The styles that depend on it are resolved again then; nothing else is.
    pub fn set_color_scheme(&mut self, scheme: ColorScheme) {
        self.color_scheme = scheme;
    }

    /// Sets the custom properties `declarations` names on the document root, as its inline
    /// style, so `var(--dxc-primary)` in a rule resolves to them. The styles that read them
    /// are resolved again at the next layout; an unchanged set touches nothing.
    pub fn set_root_variables(&mut self, declarations: &str) {
        if self.theme_variables == declarations {
            return;
        }
        self.theme_variables = declarations.to_string();
        self.write_root_style();
    }

    /// The application's own declarations for the document root, such as `color: red`.
    /// They are kept when the theme's custom properties are rewritten, and come after
    /// them, so the application's declaration wins where both name a property.
    pub fn set_root_style(&mut self, style: &str) {
        if self.root_style == style {
            return;
        }
        self.root_style = style.to_string();
        self.write_root_style();
    }

    fn write_root_style(&mut self) {
        let merged = format!("{} {}", self.theme_variables, self.root_style);
        self.doc
            .mutate()
            .set_attribute(self.root, attribute_name("style", None), merged.trim());
        self.state.mark_style_dirty(self.root);
    }

    /// Tells the text measurer that what its answers depend on changed, so it drops the
    /// answers it kept and the next layout measures again.
    pub fn invalidate_text_measurements(&mut self) {
        self.measurer.invalidate();
        self.state.dirty = true;
        self.layout_state.invalidate_all();
    }

    /// The factor the page is zoomed by. One until [`HtmlDom::set_zoom`] says otherwise.
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Zooms the page by `zoom`: the factor it is drawn at, which is the system's text size
    /// times the application's zoom. The text is measured at it from the next layout on,
    /// and the answers kept from another zoom are dropped. Returns whether the zoom changed.
    ///
    /// This does not move the viewport or the resolution a media query sees; those are
    /// the arguments of [`HtmlDom::layout`].
    pub fn set_zoom(&mut self, zoom: f32) -> bool {
        let zoom = if zoom.is_finite() && zoom > 0.0 {
            zoom
        } else {
            1.0
        };
        if zoom.to_bits() == self.zoom.to_bits() {
            return false;
        }
        self.zoom = zoom;
        self.measurer.set_zoom(zoom);
        self.state.dirty = true;
        self.layout_state.invalidate_all();
        true
    }

    /// Replaces the text measurer; the next layout uses it.
    pub fn set_measurer(&mut self, measurer: Box<dyn TextMeasurer>) {
        self.measurer = measurer;
        self.measurer.set_zoom(self.zoom);
        self.state.dirty = true;
        self.layout_state.invalidate_all();
    }

    fn set_viewport(&mut self, width: f32, height: f32, scale: f32) -> bool {
        let physical = (
            (width * scale).round().max(0.0) as u32,
            (height * scale).round().max(0.0) as u32,
        );
        let current = self.doc.viewport();
        let scheme_changed = !same_scheme(current.color_scheme, self.color_scheme);
        if current.window_size != physical || current.hidpi_scale != scale || scheme_changed {
            self.doc.set_viewport(Viewport::new(
                physical.0,
                physical.1,
                scale,
                self.color_scheme,
            ));
            // A new size or scheme can change which `@media` blocks apply, and a box whose
            // rules change that way has to be laid out as a fresh document would lay it out.
            // The incremental path keeps boxes, flushed styles and parked subtrees from the
            // last size, and a flex item could keep the width it was shrunk to below a
            // breakpoint after a resize took the window above it. Stylo restyles the whole
            // document on a device change and every box is measured again at a new size
            // anyway, so starting from scratch costs only the boxes being built again.
            self.layout_state.invalidate_all();
            return true;
        }
        false
    }
}

impl ClickTargets for HtmlDom {
    fn takes_clicks(&self, node: NodeId) -> bool {
        self.is_click_target(node)
    }

    fn takes_keys(&self, node: NodeId) -> bool {
        HtmlDom::takes_keys(self, node)
    }

    fn takes_text_input(&self, node: NodeId) -> bool {
        HtmlDom::takes_text_input(self, node)
    }

    fn listens(&self, node: NodeId, event: &str) -> bool {
        self.listener_target(node, event).is_some()
    }

    fn pointer_root(&self) -> Option<NodeId> {
        Some(self.root)
    }

    fn pointer_kinds(&self, node: NodeId) -> u32 {
        self.subscribed_kinds(node)
    }

    fn pointer_cursor(&self, node: NodeId) -> u32 {
        self.cursor(node) as u32
    }

    fn node_semantics(&self, node: NodeId, takes_clicks: bool) -> Option<NodeSemantics> {
        HtmlDom::node_semantics(self, node, takes_clicks)
    }

    fn answers_changed_since(&self, revision: u64) -> Option<&[NodeId]> {
        let changed = &self.answers_changed;
        (changed.narrow && changed.from == Some(revision)).then_some(changed.nodes.as_slice())
    }

    fn pointer_app_region(&self, node: NodeId) -> u8 {
        match self.app_region(node) {
            AppRegion::Auto => 0,
            AppRegion::Drag => 1,
            AppRegion::NoDrag => 2,
        }
    }

    fn pointer_user_select(&self, node: NodeId) -> u32 {
        self.user_select(node) as u32
    }

    fn run_target(&self, owner: NodeId, container: NodeId) -> Option<NodeId> {
        let mut current = Some(owner);
        while let Some(id) = current {
            if id == container {
                return None;
            }
            if self.is_click_target(id) {
                return Some(id);
            }
            current = self.doc.get_node(id).and_then(|node| node.parent);
        }
        None
    }
}

/// The elements whose clicks, keys, semantics, cursor or user-select the last layout may
/// have changed, for a bridge that would otherwise ask about every element it drew.
#[derive(Default)]
struct AnswersChanged {
    /// The revision of the layout before the last one: the answers below are what changed
    /// since a plan made then. `None` while a layout is under way.
    from: Option<u64>,
    /// Whether `nodes` is the whole of it. When `false`, anything may have changed.
    narrow: bool,
    /// The elements whose own styles changed and everything inside them, sorted. What is
    /// inside is there because `user-select` and `cursor` are read through the ancestors.
    nodes: Vec<NodeId>,
}

impl AnswersChanged {
    /// Puts `roots` and every node inside them, in the document and in the layout tree,
    /// into `nodes`, sorted and without repeats. The list is its own work queue, so a
    /// frame reuses its capacity and allocates nothing once it has grown.
    ///
    /// Gives up, and says anything may have changed, if the walk reaches more nodes than
    /// the document holds, which only a cycle in the tree would make it do.
    fn collect(&mut self, doc: &BaseDocument, roots: impl Iterator<Item = NodeId>) {
        self.nodes.extend(roots);
        let limit = doc.tree().len() * 2 + 16;
        let mut at = 0;
        while at < self.nodes.len() {
            if self.nodes.len() > limit {
                self.narrow = false;
                self.nodes.clear();
                return;
            }
            if let Some(node) = doc.get_node(self.nodes[at]) {
                self.nodes.extend_from_slice(&node.children);
                if let Some(children) = node.layout_children.borrow().as_deref() {
                    for &child in children {
                        if !node.children.contains(&child) {
                            self.nodes.push(child);
                        }
                    }
                }
            }
            at += 1;
        }
        self.nodes.sort_unstable();
        self.nodes.dedup();
    }
}

/// Whether any box that declares a motion of layout changes its style in the next moment.
/// Resolves the styles a thousandth of a second on, which a motion that is running shows
/// and one that is not does not.
///
/// Only stylo's restyle runs, which restyles the elements that animate and nothing else,
/// and only the boxes that declare a motion have their layout styles brought up to date
/// to be compared. Running blitz-dom's whole resolve here instead rebuilt every box and
/// dropped every cached layout in the document, so the layout after it started over.
fn layout_moves(doc: &mut BaseDocument, scan: &Scan, now: f64) -> bool {
    let before = layout_styles(doc, &scan.layout_nodes);
    doc.resolve_stylist(now + 0.001);
    let after = layout_styles(doc, &scan.layout_nodes);
    // The probe is not the frame: put the styles back at the frame's own time.
    doc.resolve_stylist(now);
    before != after
}

/// The Taffy style the layout pass starts each of `nodes` from: the same conversion it
/// uses, so a comparison with the previous frame's styles sees no change where layout sees
/// none.
fn layout_styles(
    doc: &BaseDocument,
    nodes: &[NodeId],
) -> Vec<Option<taffy::Style<blitz_dom::Atom>>> {
    crate::layout::note_styled_nodes(nodes.len());
    nodes
        .iter()
        .map(|&id| doc.get_node(id).and_then(crate::layout::taffy_style))
        .collect()
}

/// `ColorScheme` does not implement `PartialEq`.
fn same_scheme(a: ColorScheme, b: ColorScheme) -> bool {
    matches!(
        (a, b),
        (ColorScheme::Light, ColorScheme::Light) | (ColorScheme::Dark, ColorScheme::Dark)
    )
}

/// The first element in the document tree whose `id` attribute is `id`.
///
/// Only elements connected to the document count. Each Dioxus template is built once as a
/// detached prototype and cloned for every use, and the prototype carries the same
/// attributes as its clones, so a search of every node would find the prototype, which is
/// never laid out.
pub fn element_by_id(doc: &BaseDocument, id: &str) -> Option<NodeId> {
    let name = local("id");
    doc.tree()
        .iter()
        .filter(|(_, node)| matches!(node.data, NodeData::Element(_)))
        .filter(|(node_id, _)| is_connected(doc, *node_id))
        .find(|(_, node)| node.attr(name.clone()) == Some(id))
        .map(|(node_id, _)| node_id)
}

/// Whether `node` hangs from the document node through its parents.
fn is_connected(doc: &BaseDocument, mut node: NodeId) -> bool {
    loop {
        if node == doc.root_node().id {
            return true;
        }
        match doc.get_node(node).and_then(|n| n.parent) {
            Some(parent) => node = parent,
            None => return false,
        }
    }
}

/// The pointer data a click carries to its handler.
#[derive(Clone)]
struct PointerData {
    client: (f64, f64),
    element: (f64, f64),
}

impl InteractionLocation for PointerData {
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

impl InteractionElementOffset for PointerData {
    fn element_coordinates(&self) -> ElementPoint {
        ElementPoint::new(self.element.0, self.element.1)
    }
}

impl ModifiersInteraction for PointerData {
    fn modifiers(&self) -> Modifiers {
        Modifiers::empty()
    }
}

impl PointerInteraction for PointerData {
    fn held_buttons(&self) -> MouseButtonSet {
        MouseButtonSet::default()
    }

    fn trigger_button(&self) -> Option<MouseButton> {
        Some(MouseButton::Primary)
    }
}

impl HasMouseData for PointerData {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// One keyboard input report for [`HtmlDom::key_down_input`] and [`HtmlDom::key_up_input`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyInput {
    pub key: Key,
    pub code: Code,
    pub location: Location,
    pub modifiers: Modifiers,
    pub repeat: bool,
    pub is_composing: bool,
}

impl KeyInput {
    /// A non-repeating key input at [`Location::Standard`] outside IME composition.
    pub fn new(key: Key, code: Code, modifiers: Modifiers) -> Self {
        Self {
            key,
            code,
            location: Location::Standard,
            modifiers,
            repeat: false,
            is_composing: false,
        }
    }
}

/// What the input method running on a focusable box reported, for
/// [`HtmlDom::text_input`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextInputPhase {
    /// A composition started.
    Start,
    /// The string being composed changed.
    Update,
    /// The composition was committed, or cancelled.
    End,
    /// Text was committed without a composition.
    Commit,
}

impl TextInputPhase {
    /// The phase a renderer's report carries as a number: 0 start, 1 update, 2 end,
    /// 3 commit without a composition. `None` for any other number.
    pub fn from_wire(phase: u32) -> Option<Self> {
        match phase {
            0 => Some(Self::Start),
            1 => Some(Self::Update),
            2 => Some(Self::End),
            3 => Some(Self::Commit),
            _ => None,
        }
    }
}

/// The key data a key event carries to its handler.
#[derive(Clone)]
struct KeyEventData {
    key: Key,
    code: Code,
    location: Location,
    modifiers: Modifiers,
    repeat: bool,
    is_composing: bool,
}

impl ModifiersInteraction for KeyEventData {
    fn modifiers(&self) -> Modifiers {
        self.modifiers
    }
}

impl HasKeyboardData for KeyEventData {
    fn key(&self) -> Key {
        self.key.clone()
    }

    fn code(&self) -> Code {
        self.code
    }

    fn location(&self) -> Location {
        self.location
    }

    fn is_auto_repeating(&self) -> bool {
        self.repeat
    }

    fn is_composing(&self) -> bool {
        self.is_composing
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// What an IME composition event (`compositionstart`, `compositionupdate`, `compositionend`)
/// carries to its handler.
#[derive(Clone)]
struct CompositionEventData {
    data: String,
}

impl HasCompositionData for CompositionEventData {
    fn data(&self) -> String {
        self.data.clone()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// What a clipboard event (`copy`, `cut`, `paste`) carries to its handler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardEventData {
    pub text: String,
}

impl ClipboardEventData {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

impl HasClipboardData for ClipboardEventData {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Backing for `onmounted` (`MountedData`), allowing handlers to call `set_focus` or
/// `get_client_rect` on the mounted DOM node.
#[derive(Clone)]
struct MountedElement {
    node: NodeId,
    focus_requests: Rc<RefCell<Vec<(NodeId, bool)>>>,
    dialog_requests: Rc<RefCell<Vec<(NodeId, bool)>>>,
    rects: Rc<RefCell<std::collections::HashMap<NodeId, Rect>>>,
    scrolls: Rc<RefCell<scroll::Scrolls>>,
}

/// `showModal()` and `close()` of a `<dialog>`, on the element an `onmounted` handler was
/// given. Dioxus's `MountedData` has no such methods, and a page drawn here runs no
/// script, so this is how one opens a dialog as a modal. Both take effect when the
/// handler that called them returns. On an element that is not a `<dialog>`, and on a
/// `MountedData` that did not come from an HTML page drawn here, they do nothing.
pub trait DialogElement {
    /// Opens the dialog as a modal: it gets its `open` attribute, and while it keeps it,
    /// nothing outside it is in the accessibility tree.
    fn show_modal(&self);
    /// Closes the dialog: its `open` attribute goes, and it is no longer modal.
    fn close(&self);
}

impl DialogElement for MountedData {
    fn show_modal(&self) {
        if let Some(element) = self.downcast::<MountedElement>() {
            element
                .dialog_requests
                .borrow_mut()
                .push((element.node, true));
        }
    }

    fn close(&self) {
        if let Some(element) = self.downcast::<MountedElement>() {
            element
                .dialog_requests
                .borrow_mut()
                .push((element.node, false));
        }
    }
}

/// Asks for the row at `index` of the lazy list `list` was mounted as, aligned as `options`
/// says on the vertical axis.
pub(crate) fn scroll_to_row(list: &MountedData, index: usize, options: &ScrollToOptions) {
    if let Some(element) = list.downcast::<MountedElement>()
        && let Ok(index) = u32::try_from(index)
    {
        let (_, align) = scroll::alignments(options);
        element
            .scrolls
            .borrow_mut()
            .requests
            .push(scroll::ScrollRequest::ToRow {
                node: element.node,
                index,
                align,
                animate: scroll::animated(options.behavior),
            });
    }
}

impl RenderedElementBacking for MountedElement {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn get_client_rect(&self) -> Pin<Box<dyn Future<Output = Result<PixelsRect, MountedError>>>> {
        let rect = self
            .rects
            .borrow()
            .get(&self.node)
            .copied()
            .unwrap_or_default();
        let pixels = PixelsRect::new(
            Point2D::new(f64::from(rect.x), f64::from(rect.y)),
            Size2D::new(f64::from(rect.width), f64::from(rect.height)),
        );
        Box::pin(async move { Ok(pixels) })
    }

    fn set_focus(&self, focus: bool) -> Pin<Box<dyn Future<Output = Result<(), MountedError>>>> {
        self.focus_requests.borrow_mut().push((self.node, focus));
        Box::pin(async { Ok(()) })
    }

    /// `scrollTop` and `scrollLeft`: the position the renderer last reported for this
    /// container, zero before the first report and for an element that does not scroll.
    fn get_scroll_offset(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<PixelsVector2D, MountedError>>>> {
        let position = self.scrolls.borrow().reported.get(&self.node).copied();
        let offset = position.map_or(Vector2D::new(0.0, 0.0), |position| {
            Vector2D::new(position.x, position.y)
        });
        Box::pin(async move { Ok(offset) })
    }

    /// `scrollWidth` and `scrollHeight`: the size of the content of a scroll container,
    /// and the element's own size for one that does not scroll.
    fn get_scroll_size(&self) -> Pin<Box<dyn Future<Output = Result<PixelsSize, MountedError>>>> {
        let size = match self.scrolls.borrow().position(self.node) {
            Some(position) => Size2D::new(position.scroll_width, position.scroll_height),
            None => {
                let rect = self
                    .rects
                    .borrow()
                    .get(&self.node)
                    .copied()
                    .unwrap_or_default();
                Size2D::new(f64::from(rect.width), f64::from(rect.height))
            }
        };
        Box::pin(async move { Ok(size) })
    }

    /// `scrollIntoView`: one request for each scroll container around the element,
    /// written into the next batch.
    fn scroll_to(
        &self,
        options: ScrollToOptions,
    ) -> Pin<Box<dyn Future<Output = Result<(), MountedError>>>> {
        let (align_x, align_y) = scroll::alignments(&options);
        self.scrolls
            .borrow_mut()
            .requests
            .push(scroll::ScrollRequest::IntoView {
                node: self.node,
                align_x,
                align_y,
                animate: scroll::animated(options.behavior),
            });
        Box::pin(async { Ok(()) })
    }

    /// `scrollTo` on a scroll container: moves it to `coordinates`, in CSS pixels. An
    /// element that does not scroll is left alone.
    fn scroll(
        &self,
        coordinates: PixelsVector2D,
        behavior: ScrollBehavior,
    ) -> Pin<Box<dyn Future<Output = Result<(), MountedError>>>> {
        if coordinates.x.is_finite() && coordinates.y.is_finite() {
            self.scrolls
                .borrow_mut()
                .requests
                .push(scroll::ScrollRequest::To {
                    node: self.node,
                    x: coordinates.x,
                    y: coordinates.y,
                    animate: scroll::animated(behavior),
                });
        }
        Box::pin(async { Ok(()) })
    }
}

/// Whether an element of the kind of `node` can take the focus: one with a `tabindex` of any
/// value, or a control. Whether it is disabled is not asked.
fn can_take_focus(node: &blitz_dom::Node) -> bool {
    node.attr(local("tabindex"))
        .is_some_and(|value| value.trim().parse::<i32>().is_ok())
        || is_focusable_control(node)
}

fn is_tab_focusable(doc: &BaseDocument, _id: NodeId, node: &blitz_dom::Node) -> bool {
    if let Some(tabindex) = node
        .attr(local("tabindex"))
        .and_then(|v| v.trim().parse::<i32>().ok())
    {
        return tabindex >= 0;
    }
    let _ = doc;
    is_focusable_control(node)
}

/// Whether `node` is an element that takes the focus without a `tabindex`.
fn is_focusable_control(node: &blitz_dom::Node) -> bool {
    match form::tag(node) {
        Some("input") => !node
            .attr(local("type"))
            .is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
        Some("button" | "select" | "textarea") => true,
        Some("a") => node.attr(local("href")).is_some(),
        _ => false,
    }
}

fn noop_waker() -> Waker {
    const VTABLE: RawWakerVTable = RawWakerVTable::new(
        |_| RawWaker::new(std::ptr::null(), &VTABLE),
        |_| {},
        |_| {},
        |_| {},
    );
    // Safety: the noop vtable never dereferences its data pointer.
    unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) }
}

/// What a focus event carries: nothing beyond which element it is for.
#[derive(Clone)]
struct FocusEventData;

impl HasFocusData for FocusEventData {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// What an animation event carries: the `@keyframes` name and the active time. Pseudo
/// elements are not animated, so that name is empty.
#[derive(Clone)]
struct AnimationEventData {
    name: String,
    elapsed: f32,
}

impl HasAnimationData for AnimationEventData {
    fn animation_name(&self) -> String {
        self.name.clone()
    }
    fn pseudo_element(&self) -> String {
        String::new()
    }
    fn elapsed_time(&self) -> f32 {
        self.elapsed
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// What a transition event the Host sends carries: the CSS property and the time it ran.
///
/// `dioxus-html` gives a page no accessors on its `TransitionData`, so a page reads these
/// by downcasting the event's data to this type:
///
/// ```
/// use dioxus_compose::html::prelude::*;
///
/// fn page() -> Element {
///     rsx! {
///         div {
///             style: "transition: opacity 0.2s",
///             ontransitionend: move |evt| {
///                 if let Some(data) = evt.data().downcast::<TransitionEventData>() {
///                     let (property, seconds) = (data.property_name(), data.elapsed_time());
///                     println!("{property} ran for {seconds}s");
///                 }
///             },
///         }
///     }
/// }
/// # let mut dom = HtmlDom::new(page);
/// # dom.layout(800.0, 600.0, 1.0);
/// ```
///
/// [`transition`](crate::html::transition) does the downcast. It returns `None` for an
/// event that did not come from the Host, which carries some other type.
#[derive(Clone)]
pub struct TransitionEventData {
    property: String,
    elapsed: f32,
}

impl TransitionEventData {
    /// The CSS name of the property, such as `opacity`.
    pub fn property_name(&self) -> &str {
        &self.property
    }

    /// The time in seconds the transition had run, without its delay.
    pub fn elapsed_time(&self) -> f32 {
        self.elapsed
    }

    /// The pseudo element the transition ran on. Pseudo elements are not transitioned, so
    /// this is always empty.
    pub fn pseudo_element(&self) -> &str {
        ""
    }
}

impl HasTransitionData for TransitionEventData {
    fn property_name(&self) -> String {
        self.property.clone()
    }
    fn pseudo_element(&self) -> String {
        String::new()
    }
    fn elapsed_time(&self) -> f32 {
        self.elapsed
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Dioxus listeners receive a [`PlatformEventData`] and turn it into the event type the
/// handler takes through one process-wide converter. Registered on the first [`HtmlDom`];
/// registering it again would replace it with an identical one, so it is done once.
fn register_event_converter() {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| dioxus_html::set_event_converter(Box::new(Converter)));
}

/// Event data for HTML `cancel` events.
#[derive(Clone, Default)]
struct CancelEventData;

impl HasCancelData for CancelEventData {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Event data for HTML image `load` and `error` events.
#[derive(Clone, Default)]
struct ImageEventData {
    load_error: bool,
}

impl HasImageData for ImageEventData {
    fn load_error(&self) -> bool {
        self.load_error
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Event data for HTML media events.
#[derive(Clone, Default)]
struct MediaEventData;

impl HasMediaData for MediaEventData {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Event data for HTML selection events.
#[derive(Clone, Default)]
struct SelectionEventData;

impl HasSelectionData for SelectionEventData {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Event data for HTML `toggle` events.
#[derive(Clone, Default)]
struct ToggleEventData;

impl HasToggleData for ToggleEventData {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Event data for HTML touch events.
#[derive(Clone, Default)]
struct TouchEventData;

impl ModifiersInteraction for TouchEventData {
    fn modifiers(&self) -> Modifiers {
        Modifiers::empty()
    }
}

impl HasTouchData for TouchEventData {
    fn touches(&self) -> Vec<TouchPoint> {
        Vec::new()
    }

    fn touches_changed(&self) -> Vec<TouchPoint> {
        Vec::new()
    }

    fn target_touches(&self) -> Vec<TouchPoint> {
        Vec::new()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Event data for HTML intersection visibility events.
#[derive(Clone, Default)]
struct VisibleEventData;

impl HasVisibleData for VisibleEventData {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Turns the events this document sends into Dioxus event data: clicks, keys, focus, the
/// `input`, `change` and `submit` events of form controls, animation and transition
/// events, resize events, and drag events. Event kinds this document does not yet emit
/// fall back to empty default payloads instead of panicking.
struct Converter;

impl HtmlEventConverter for Converter {
    fn convert_mouse_data(&self, event: &PlatformEventData) -> MouseData {
        if let Some(input) = event.downcast::<pointer::EventData>() {
            return MouseData::new(input.clone());
        }
        let pointer = event
            .downcast::<PointerData>()
            .expect("every mouse event this document sends carries PointerData")
            .clone();
        MouseData::new(pointer)
    }
    fn convert_animation_data(&self, event: &PlatformEventData) -> AnimationData {
        let data = event
            .downcast::<AnimationEventData>()
            .expect("every animation event this document sends carries AnimationEventData")
            .clone();
        AnimationData::new(data)
    }
    fn convert_cancel_data(&self, event: &PlatformEventData) -> dioxus_html::CancelData {
        let data = event
            .downcast::<CancelEventData>()
            .cloned()
            .unwrap_or_default();
        dioxus_html::CancelData::new(data)
    }
    fn convert_clipboard_data(&self, event: &PlatformEventData) -> dioxus_html::ClipboardData {
        let data = event
            .downcast::<ClipboardEventData>()
            .expect("every clipboard event this document sends carries ClipboardEventData")
            .clone();
        dioxus_html::ClipboardData::new(data)
    }
    fn convert_composition_data(&self, event: &PlatformEventData) -> CompositionData {
        let data = event
            .downcast::<CompositionEventData>()
            .expect("every composition event this document sends carries CompositionEventData")
            .clone();
        CompositionData::new(data)
    }
    fn convert_drag_data(&self, event: &PlatformEventData) -> dioxus_html::DragData {
        let data = event
            .downcast::<drag::DragEventData>()
            .expect("every drag event this document sends carries DragEventData")
            .clone();
        dioxus_html::DragData::new(data)
    }
    fn convert_focus_data(&self, event: &PlatformEventData) -> FocusData {
        let data = event
            .downcast::<FocusEventData>()
            .expect("every focus event this document sends carries FocusEventData")
            .clone();
        FocusData::new(data)
    }
    fn convert_form_data(&self, event: &PlatformEventData) -> dioxus_html::FormData {
        let data = event
            .downcast::<form::FormEventData>()
            .expect("every form event this document sends carries FormEventData")
            .clone();
        dioxus_html::FormData::new(data)
    }
    fn convert_image_data(&self, event: &PlatformEventData) -> dioxus_html::ImageData {
        let data = event
            .downcast::<ImageEventData>()
            .cloned()
            .unwrap_or_default();
        dioxus_html::ImageData::new(data)
    }
    fn convert_keyboard_data(&self, event: &PlatformEventData) -> KeyboardData {
        let data = event
            .downcast::<KeyEventData>()
            .expect("every key event this document sends carries KeyEventData")
            .clone();
        KeyboardData::new(data)
    }
    fn convert_media_data(&self, event: &PlatformEventData) -> dioxus_html::MediaData {
        let data = event
            .downcast::<MediaEventData>()
            .cloned()
            .unwrap_or_default();
        dioxus_html::MediaData::new(data)
    }
    fn convert_mounted_data(&self, event: &PlatformEventData) -> MountedData {
        let data = event
            .downcast::<MountedElement>()
            .expect("every mounted event this document sends carries MountedElement")
            .clone();
        MountedData::new(data)
    }
    fn convert_pointer_data(&self, event: &PlatformEventData) -> dioxus_html::PointerData {
        let data = event
            .downcast::<pointer::EventData>()
            .expect("every pointer event this document sends carries the pointer event data")
            .clone();
        dioxus_html::PointerData::new(data)
    }
    fn convert_resize_data(&self, event: &PlatformEventData) -> dioxus_html::ResizeData {
        let data = *event
            .downcast::<resize::ResizeEventData>()
            .expect("every resize event this document sends carries ResizeEventData");
        dioxus_html::ResizeData::new(data)
    }
    fn convert_scroll_data(&self, event: &PlatformEventData) -> dioxus_html::ScrollData {
        let data = *event
            .downcast::<scroll::ScrollEventData>()
            .expect("every scroll event this document sends carries ScrollEventData");
        dioxus_html::ScrollData::new(data)
    }
    fn convert_selection_data(&self, event: &PlatformEventData) -> dioxus_html::SelectionData {
        let data = event
            .downcast::<SelectionEventData>()
            .cloned()
            .unwrap_or_default();
        dioxus_html::SelectionData::new(data)
    }
    fn convert_toggle_data(&self, event: &PlatformEventData) -> dioxus_html::ToggleData {
        let data = event
            .downcast::<ToggleEventData>()
            .cloned()
            .unwrap_or_default();
        dioxus_html::ToggleData::new(data)
    }
    fn convert_touch_data(&self, event: &PlatformEventData) -> dioxus_html::TouchData {
        let data = event
            .downcast::<TouchEventData>()
            .cloned()
            .unwrap_or_default();
        dioxus_html::TouchData::new(data)
    }
    fn convert_transition_data(&self, event: &PlatformEventData) -> TransitionData {
        let data = event
            .downcast::<TransitionEventData>()
            .expect("every transition event this document sends carries TransitionEventData")
            .clone();
        TransitionData::new(data)
    }
    fn convert_visible_data(&self, event: &PlatformEventData) -> dioxus_html::VisibleData {
        let data = event
            .downcast::<VisibleEventData>()
            .cloned()
            .unwrap_or_default();
        dioxus_html::VisibleData::new(data)
    }
    fn convert_wheel_data(&self, event: &PlatformEventData) -> dioxus_html::WheelData {
        let data = event
            .downcast::<pointer::EventData>()
            .expect("every wheel event this document sends carries the pointer event data")
            .clone();
        dioxus_html::WheelData::new(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dioxus_html::{
        CancelData, ImageData, MediaData, SelectionData, ToggleData, TouchData, VisibleData,
        VisibleError,
    };

    #[test]
    fn fr34_event_converter_converts_all_fallback_events_without_panicking() {
        register_event_converter();
        let empty = PlatformEventData::new(Box::new(()));

        let cancel = CancelData::from(&empty);
        assert!(cancel.downcast::<CancelEventData>().is_some());

        let image = ImageData::from(&empty);
        assert!(!image.load_error());

        let media = MediaData::from(&empty);
        assert!(media.downcast::<MediaEventData>().is_some());

        let selection = SelectionData::from(&empty);
        assert!(selection.downcast::<SelectionEventData>().is_some());

        let toggle = ToggleData::from(&empty);
        assert!(toggle.downcast::<ToggleEventData>().is_some());

        let touch = TouchData::from(&empty);
        assert!(touch.modifiers().is_empty());
        assert!(touch.touches().is_empty());
        assert!(touch.touches_changed().is_empty());
        assert!(touch.target_touches().is_empty());

        let visible = VisibleData::from(&empty);
        assert!(matches!(
            visible.is_intersecting(),
            Err(VisibleError::NotSupported)
        ));
        assert!(matches!(
            visible.get_bounding_client_rect(),
            Err(VisibleError::NotSupported)
        ));
        assert!(matches!(
            visible.get_intersection_ratio(),
            Err(VisibleError::NotSupported)
        ));
        assert!(matches!(
            visible.get_intersection_rect(),
            Err(VisibleError::NotSupported)
        ));
        assert!(matches!(
            visible.get_root_bounds(),
            Err(VisibleError::NotSupported)
        ));
        assert!(matches!(
            visible.get_time(),
            Err(VisibleError::NotSupported)
        ));
    }

    #[test]
    fn fr34_event_converter_preserves_image_load_error() {
        let event = PlatformEventData::new(Box::new(ImageEventData { load_error: true }));
        let image = Converter.convert_image_data(&event);
        assert!(image.load_error());
    }
}
