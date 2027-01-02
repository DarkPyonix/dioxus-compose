//! Dioxus screens written with HTML elements and CSS, laid out inside the Host.
//!
//! `blitz-dom` runs headless here: stylo resolves the CSS, Taffy lays out blocks, flex and
//! grid. The renderer never sees CSS. What it gets is a [`DisplayList`]: absolute
//! rectangles, colours, borders, radii, shadows, clips, text runs and form fields, in paint
//! order, keyed by node, with [`DisplayListDiff`] carrying only what changed after an
//! update.
//!
//! [`plan_from`] turns a display list into a tree of drawing elements (boxes placed at
//! offsets inside their containers, scroll containers, text, fields and images), and
//! [`diff`] says what changed between two such trees, node by node and modifier by
//! modifier.
//!
//! Nothing is fetched. An `<img src>` or a CSS `url()` is recorded as written, resolved
//! against the document's base URL when there is one, and what it draws is up to the
//! application's [`ResourceResolver`]: it names the asset for a URL when the plan is built,
//! and may tell layout an image's natural size. Without one, an image draws nothing.
//!
//! Text is sized by a [`TextMeasurer`], so the engine that draws the text can also be the
//! one that decides how much room it takes. The default is [`RendererMeasurer`], which asks
//! the renderer with the measure call, once per layout pass for every run the pass needs,
//! and answers with [`ParleyMeasurer`] where no renderer is there to ask.
//!
//! A list of thousands of rows is written with [`LazyRows`]: the page hands the renderer's
//! own lazy list the rows it asks for, and no other row exists in the DOM, the layout or the
//! plan.
//!
//! JavaScript is never run. A `<script>` element is an ordinary element that the
//! user-agent stylesheet hides.
//!
//! CSS `transform` is carried as a 2D matrix about `transform-origin` on the entry
//! ([`NodeEntry::transform`]) and as a modifier of the plan node ([`PlanModifier::Transform`]);
//! a pointer is hit-tested against the transformed shape. A 3D transform is one 4x4 matrix
//! with its perspective inside it ([`NodeEntry::transform_3d`],
//! [`PlanModifier::Transform3D`]), with `backface-visibility` beside it, and is hit-tested
//! the same way. `transform-style: preserve-3d` is drawn flat, and the elements that ask
//! for it are named in [`DisplayList::flattened_spaces`]. A motion of `transform` that
//! passes through a 3D transform is played as 4x4 matrices
//! ([`AnimatedValue::Transform3D`]). A CSS transition or `@keyframes` animation
//! of `opacity`, `transform` or `background-color` is described for the renderer to play
//! ([`TransitionStart`], [`NodeEntry::animations`]), and one that changes layout is ticked by
//! the Host ([`HtmlDom::set_time`], [`HtmlDom::needs_frames`], [`HtmlDom::tick`]).
//!
//! Events go back to the Dioxus handlers of the DOM nodes they land on: clicks through
//! [`HtmlDom::click`], with what a browser does after a click (a checkbox ticks, a submit
//! button submits its form), and the `input`, `change` and `submit` events of form controls
//! through [`HtmlDom::input`], [`HtmlDom::change`], [`HtmlDom::select`],
//! [`HtmlDom::check`] and [`HtmlDom::submit`], which a renderer calls with what the user
//! committed in its own fields. Keys go to the focused element's `keydown`, `keypress` and
//! `keyup` handlers through [`HtmlDom::key_down`] and [`HtmlDom::key_up`], and focus to its
//! `focus`, `blur`, `focusin` and `focusout` handlers through [`HtmlDom::focus`] and
//! [`HtmlDom::blur`]. `prefers-color-scheme` is answered with the configured scheme until
//! [`HtmlDom::set_color_scheme`] changes it.
//!
//! [`launch`] runs such an app in a window, the way [`crate::launch`] runs one written with
//! the Compose widgets: every frame that changes something is laid out, planned, and
//! written to compose-rust by a [`PlanBridge`], which sends only what differs from the
//! frame before. [`HtmlRuntime`] is that path as a compose-rust runtime, for a Host built
//! by hand.
//!
//! The names live here rather than at the crate root because the Compose widget path
//! already uses some of them there for something else: [`Brush`], [`ColorScheme`] and
//! [`TextAlign`] are the HTML path's own, and the crate root's are the widgets'. The code
//! behind them is in the crate's `dom`, `layout` and `paint` modules.
//!
//! ```ignore
//! use dioxus_compose::html::prelude::*;
//!
//! fn app() -> Element {
//!     rsx! { div { style: "display: flex; gap: 8px", span { "Hello" } } }
//! }
//!
//! let mut dom = HtmlDom::new(app);
//! let list = dom.layout(800.0, 600.0, 2.0);
//! ```

use crate::dom;
use crate::layout::{self, image};
use crate::paint::build;

mod lazy;
mod motion_events;
mod runtime;
mod scroll;

/// A node in the blitz-dom document: blitz-dom's own versioned id. Stable for as long as
/// the node is in the document, and never equal to the id of a node that later takes its
/// slot.
pub type NodeId = blitz_dom::NodeId;

pub use crate::dom::{
    AppRegion, ClipboardEventData, Cursor, DialogElement, HtmlConfig, HtmlDom, KeyInput,
    PointerInput, PointerKind, PointerSubscription, PointerType, ScrollPosition, TextInputPhase,
    TransitionEventData, UserSelect, WheelMode, element_by_id,
};
pub use crate::html_widget::{WidgetView, WidgetViewProps};
pub use crate::layout::image::{AssetId, ImageSize, ResourceResolver};
pub use crate::layout::measure::{
    OverflowWrap, ParleyMeasurer, SpanRun, TextLineHeight, TextMeasureRequest, TextMeasurer,
    TextMetrics, TextStyle, TextWhiteSpace, WhiteSpaceCollapse, WidthConstraint, WordBreak,
};
pub use crate::layout::renderer_measure::RendererMeasurer;
pub use crate::paint::bridge::{
    AnimationTarget, BridgeEvent, BridgeHandler, ClickTargets, PlanBridge, widget_for,
};
pub use crate::paint::display_list::{
    AnimatedProperty, AnimatedValue, Animation, BackgroundImage, BackgroundLayer, Border,
    BorderLine, BoxShadow, CanvasBackground, Corners, DisplayList, DisplayListDiff, Easing,
    FillMode, FlattenedSpace, GradientStop, ImageFallback, InputField, InputKind, Iterations,
    Keyframe, LazyItem, LinearGradient, MarkerShape, MarkerSymbol, Matrix2D, Matrix3D, NodeEntry,
    ObjectFit, Outline, PlaneMap, PlayDirection, RadialGradient, Radius, Rect, ReplacedImage, Rgba,
    RunMarker, ScrollContainer, Sides, SkippedTransform, StepPosition, TextAlign, TextDecoration,
    TextRun, TileRepeat, Transform2D, Transform3D, TransformFunction, TransformFunction3D,
    TransitionStart,
};
pub use crate::paint::plan::{
    BorderSide, Brush, BrushId, ColourResolver, ColourUse, IncrementalPlan, LiteralColours,
    ModifierSlot, Plan, PlanChange, PlanDropdown, PlanImage, PlanKey, PlanKind, PlanModifier,
    PlanNode, PlanStats, PlanText, PlanTextField, diff, plan_from, plan_from_images,
    plan_from_with,
};
pub use blitz_dom::BaseDocument;
pub use blitz_traits::shell::ColorScheme;
pub use lazy::{LazyRows, LazyRowsProps, LazyRowsState, use_lazy_rows_state};
pub use motion_events::{
    onanimationcancel, ontransitioncancel, ontransitionrun, ontransitionstart, transition,
};
pub use runtime::{HtmlRuntime, launch, runtime_for};
pub(crate) use runtime::{css_extent, page_zoom, set_frame_time};

/// Adds the user-agent rules this crate relies on for form controls to a document that
/// did not come from an [`HtmlDom`]: a `<select>` is a box of its own, and its options are
/// listed by the renderer's dropdown rather than drawn in the page; controls take the font
/// Chromium gives them (13.333px of the system font) rather than the page's; a button's
/// label is centred; a checkbox and a radio button are 13 by 13 with Chromium's margins and
/// no `input` padding, border or background. Call it once, before the first layout. An
/// [`HtmlDom`] does this for its own document.
pub fn add_form_control_styles(doc: &mut BaseDocument) {
    doc.add_user_agent_stylesheet(dom::form_controls_sheet());
}

/// Lays out a document that did not come from Dioxus (one parsed by `blitz-html`, say) at
/// the viewport it was configured with, and returns what to draw.
///
/// No image has a natural size, and `<img src>` is recorded as written. See
/// [`layout_document_with`].
pub fn layout_document(doc: &mut BaseDocument, measurer: &mut dyn TextMeasurer) -> DisplayList {
    layout_document_with(doc, measurer, None, None)
}

/// [`layout_document`], with natural image sizes from `images` and `<img src>` resolved
/// against `base_url`.
///
/// `base_url` should be the base the document was configured with, which blitz-dom does
/// not give back; CSS `url()` values have already been resolved against that by stylo.
/// Nothing is fetched here. Whether the document's own network provider fetches anything
/// is up to whoever configured it.
pub fn layout_document_with(
    doc: &mut BaseDocument,
    measurer: &mut dyn TextMeasurer,
    images: Option<&mut dyn ResourceResolver>,
    base_url: Option<&str>,
) -> DisplayList {
    let mut lookup = image::ImageLookup::new(images, base_url);
    layout::resolve_styles(doc, 0.0);
    image::apply_natural_sizes(doc, &mut lookup);
    // A bare document has no page behind it to listen.
    layout::set_listening(Default::default());
    let texts = layout::run_layout(doc, measurer);
    let no_scroll = std::collections::HashMap::new();
    build::build_display_list(doc, &texts, &mut lookup, None, &no_scroll)
}

/// What an app needs in scope to write `rsx!` with HTML elements.
///
/// This is not the crate's own [`prelude`](crate::prelude): that one names the Compose
/// widgets as `dioxus_elements`, and this one names the HTML elements, so an `rsx!` block
/// takes one or the other.
pub mod prelude {
    pub use super::{
        AssetId, ClipboardEventData, DialogElement, HtmlConfig, HtmlDom, ImageSize, KeyInput,
        LazyRows, LazyRowsState, ResourceResolver, TransitionEventData, WidgetView, launch,
        onanimationcancel, ontransitioncancel, ontransitionrun, ontransitionstart, transition,
        use_lazy_rows_state,
    };
    pub use crate::hooks::use_zoom;
    pub use compose_rust::{Zoom, ZoomHandle};
    pub use dioxus_core::{Element, VirtualDom};
    pub use dioxus_core_macro::rsx;
    pub use dioxus_html as dioxus_elements;
    // The crates `rsx!` expands into references to, under the names it expands into, for
    // the same reason the crate's own prelude carries them: an application that added only
    // `dioxus-compose` has neither in its dependency graph by name.
    pub use dioxus_core;
    pub use dioxus_signals;
}
