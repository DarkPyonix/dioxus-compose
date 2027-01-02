//! Dioxus on compose-rust: screens written with HTML and CSS, or with Compose widgets.
//!
//! An application written with `rsx!`, components and hooks depends on this crate alone.
//! compose-rust is underneath and re-exported whole: the boundary, the protocol, the
//! records, the schema and the theme are its, unchanged. What this crate adds is the part
//! that is Dioxus: the elements `rsx!` resolves, the typed widget components, the hooks,
//! and a `VirtualDom` that runs as the Host's runtime. Screens written with HTML elements
//! and CSS are laid out here as well, and their names are gathered in [`html`].

#![deny(unsafe_op_in_unsafe_fn)]

// Everything compose-rust exports, under the paths an application has always written. An
// item defined below with the same name (`Host`, `LaunchBuilder`, `launch`) replaces the
// one from here: that is the Dioxus-shaped version of it.
pub use compose_rust::*;
// Named as well, so the one entry macro that is not this crate's own is plainly here: an
// iOS application starts at the C `main` it exports, whatever builds its tree.
pub use compose_rust::ios_main;

// Timers at the boundaries of the Host's frame phases. With the `frame-phases` feature off
// each of these expands to a unit struct with no `Drop`, or to nothing, so the frame pays
// nothing for them. Defined before the modules that use them, as a `macro_rules!` has to be.
#[cfg(feature = "frame-phases")]
macro_rules! frame_phase {
    ($phase:ident) => {
        $crate::frame_phases::Span::enter($crate::frame_phases::Phase::$phase)
    };
}
#[cfg(not(feature = "frame-phases"))]
macro_rules! frame_phase {
    ($phase:ident) => {
        $crate::NoFramePhase
    };
}

#[cfg(feature = "frame-phases")]
macro_rules! frame_phase_end {
    ($span:ident) => {
        drop($span)
    };
}
#[cfg(not(feature = "frame-phases"))]
macro_rules! frame_phase_end {
    ($span:ident) => {
        let _ = $span;
    };
}

#[cfg(feature = "frame-phases")]
macro_rules! frame_call {
    ($kind:ident) => {
        $crate::frame_phases::Call::enter($crate::frame_phases::CallKind::$kind)
    };
}
#[cfg(not(feature = "frame-phases"))]
macro_rules! frame_call {
    ($kind:ident) => {
        $crate::NoFramePhase
    };
}

#[cfg(feature = "frame-phases")]
macro_rules! frame_event_failed {
    ($result:ident) => {
        if $result.is_err() {
            $crate::frame_phases::event_failed();
        }
    };
}
#[cfg(not(feature = "frame-phases"))]
macro_rules! frame_event_failed {
    ($result:ident) => {};
}

#[cfg(feature = "frame-phases")]
macro_rules! frame_measure_call {
    ($items:expr) => {
        $crate::frame_phases::measure_call($items)
    };
}
#[cfg(not(feature = "frame-phases"))]
macro_rules! frame_measure_call {
    ($items:expr) => {};
}

#[cfg(feature = "frame-phases")]
macro_rules! frame_probe_batch {
    ($batch:expr) => {
        $crate::frame_phases::probe_batch($batch)
    };
}
#[cfg(not(feature = "frame-phases"))]
macro_rules! frame_probe_batch {
    ($batch:expr) => {};
}

/// What the frame phase timers are without the `frame-phases` feature: nothing to hold.
#[cfg(not(feature = "frame-phases"))]
pub(crate) struct NoFramePhase;

/// Where the Host's frame time goes, phase by phase: the VirtualDom, style resolution,
/// layout, the display list, the plan, the records, the measure calls the renderer answers
/// inside the frame. Only with the `frame-phases` feature, which is off by default; without
/// it this module does not exist and nothing is timed.
#[cfg(feature = "frame-phases")]
pub mod frame_phases;

// Screens written with HTML elements and CSS: the blitz-dom document and its events
// (`dom`), styles and the layout pass (`layout`), and the display list and plan the
// renderer draws (`paint`). Their public names are gathered in `html`, apart from the
// crate root, because some of them (`Brush`, `TextAlign`) already mean a widget's here.
mod animated_visibility;
mod dioxus_view;
mod dom;
mod extensions;
mod hooks;
pub mod host;
mod hover;
pub mod html;
mod html_view;
mod html_widget;
mod layout;
mod lazy;
mod list_detail;
mod paint;
pub mod renderer;
pub mod theme_variables;
mod widgets;

pub use dioxus_core::{Element, VirtualDom};
// `Props` goes out with `component` because `#[component]` expands into a
// `#[derive(Props)]`. Without it an application that writes a component of its own fails
// to compile on a macro it never typed, and the fix is to add `dioxus-core-macro` as a
// second dependency, which defeats the promise that one dependency is enough.
pub use animated_visibility::{AnimatedVisibility, Enter, Exit};
pub use compose_rust::schema::TitleBar;
// A `FlowRow`'s two alignments. compose-rust keeps them in its schema only, and a screen
// that writes a `FlowRow` needs them by name.
pub use compose_rust::schema::{HorizontalAlignment, VerticalAlignment};
// Escapes plain text for `CodeEditorHandle::insert_snippet`, so a `$` or a `}` in it is
// inserted as itself and not read as a tab stop.
pub use compose_rust::code::escape_snippet_text;
pub use compose_rust::ui::SemanticsState;
// A mask a node is seen through, and a node's size moving on the Renderer's clock.
pub use compose_rust::ui::{Mask, MaskRepeat, MaskSize, SizeMotion};
// A paste a text field asks about before it makes it.
pub use compose_rust::PasteRequest;
/// Without the `webview` feature the crate has no `WebView` to write.
///
/// ```compile_fail
/// use dioxus_compose::WebView;
/// ```
#[cfg(not(feature = "webview"))]
#[doc(hidden)]
pub mod fr92_webview_needs_the_feature {}
// A web view: what it shows, how it is made, its handle, and what it reports.
#[cfg(feature = "webview")]
pub use compose_rust::ui::{WebSource, WebViewConfig};
#[cfg(feature = "webview")]
pub use compose_rust::web_view::{
    WebEvent, WebFocusDirection, WebNavigation, WebResourceRequest, WebResourceResponder,
    WebViewHandle, WebViewUnavailable,
};
#[cfg(feature = "webview")]
pub use widgets::{
    EvalJs, WebReport, WebView, WebViewError, WebViewEval, WebViewProps, use_web_view,
};
// What a media player plays, reports and fails with.
pub use compose_rust::schema::{MediaErrorCode, MediaState};
// Why a picture could not be drawn.
pub use compose_rust::schema::ImageErrorCode;
pub use compose_rust::ui::ImageFailure;
pub use compose_rust::ui::{MediaEvent, MediaFailure, MediaSource};
// What an input method gives a container that takes text without being a text field.
pub use compose_rust::{TextInput, TextInputPhase};
// One step of a nested scroll, the phases a node asks to hear, and what a step says of itself.
pub use compose_rust::{
    NestedScroll, NestedScrollKinds, NestedScrollPhase, NestedScrollPointer, NestedScrollSource,
};
// A Canvas path and how it is stroked and filled. compose-rust keeps them in `drawing`, and a
// chart written in `rsx!` builds its `DrawList` from them. `Path` stays out of the prelude
// because it would clash with `std::path::Path` in a file that globs both.
pub use compose_rust::drawing::{Path, PathFillType, Stroke};
pub use dioxus_core_macro::{Props, component, rsx};
pub use elements::window;
pub use elements::*;
pub use extensions::LinearProgressIndicator;

/// Marker types for `IntoAttributeValue` implementations on window element properties.
pub mod window_attr_markers {
    use dioxus_core::{AttributeValue, IntoAttributeValue};

    pub struct PairF32;
    pub struct PairF64;
    pub struct PairI32;
    pub struct ChromeAttr;
    pub struct TitleBarAttr;
    pub struct DragAttr;
    pub struct DragTupleAttr;
    pub struct ThemeAttr;

    macro_rules! impl_attr {
        ($marker:ty, $ty:ty, |$val:ident| $body:expr) => {
            impl IntoAttributeValue<$marker> for $ty {
                fn into_value(self) -> AttributeValue {
                    let $val = self;
                    $body
                }
            }

            impl IntoAttributeValue<$marker> for Option<$ty> {
                fn into_value(self) -> AttributeValue {
                    match self {
                        Some($val) => $body,
                        None => AttributeValue::None,
                    }
                }
            }
        };
    }

    impl_attr!(PairF32, (f32, f32), |v| AttributeValue::any_value(v));
    impl_attr!(PairF64, (f64, f64), |v| AttributeValue::any_value((
        v.0 as f32, v.1 as f32
    )));
    impl_attr!(PairI32, (i32, i32), |v| AttributeValue::any_value((
        v.0 as f32, v.1 as f32
    )));
    impl_attr!(ChromeAttr, compose_rust::schema::Chrome, |v| {
        AttributeValue::Int(i64::from(v as u16))
    });
    impl_attr!(TitleBarAttr, compose_rust::schema::TitleBar, |v| {
        AttributeValue::Int(i64::from(v as u16))
    });
    impl_attr!(DragAttr, compose_rust::windows::DragFromPointer, |v| {
        AttributeValue::any_value(v)
    });
    impl_attr!(DragTupleAttr, (u32, f32, f32), |v| {
        AttributeValue::any_value(compose_rust::windows::DragFromPointer {
            pointer_id: v.0,
            anchor_x: v.1,
            anchor_y: v.2,
        })
    });
    impl_attr!(ThemeAttr, compose_rust::schema::Theme, |v| {
        AttributeValue::any_value(v)
    });
    pub struct ModifierAttr;
    impl_attr!(ModifierAttr, compose_rust::Modifier, |v| {
        AttributeValue::any_value(v)
    });
    // A list of background image layers, in CSS order, for `background_brush`.
    pub struct BackgroundLayersAttr;
    impl_attr!(BackgroundLayersAttr, Vec<crate::BackgroundLayer>, |v| {
        AttributeValue::any_value(v)
    });
}
pub use dioxus_view::{CompositionRuntime, DioxusView, composition_runtime};
pub use hooks::{
    Animated, CodeEditorHandle, MediaHandle, RichTextHandle, WindowHandle, ZoomHandle,
    animate_color_as_state, animate_float_as_state, animate_offset_as_state, current_window,
    use_animation_event, use_application_reopen, use_code_editor, use_design_system, use_media,
    use_node_size, use_notification_activated, use_notification_permission, use_reduced_motion,
    use_rich_text, use_system_color_scheme, use_theme, use_window_requested, use_window_safe_area,
    use_window_size, use_zoom,
};
pub use host::{DioxusRuntime, Host, LaunchBuilder, launch, runtime_for};
pub use hover::{HoverHandle, use_hover};
pub use html_view::HtmlView;
pub use html_widget::use_widget_box;
pub use list_detail::ListDetail;
pub use widgets::{
    AbsoluteBox, AudioPlayer, BackRequest, Backdrop, BackgroundLayer, Badge, Button, Canvas, Card,
    Checkbox, Chip, CodeEditor, Column, ColumnSpec, ColumnWidth, ComposeBox as Box, DatePicker,
    Dialog, Divider, Dropdown, FileDropTarget, FloatingAction, FlowRow, FontFeatures, Icon, Image,
    LazyColumn, LazyGrid, LazyRow, Menu, NativeView, Navigation, NavigationItem, Popover,
    ProgressIndicator, RadioButton, Row, Scaffold, ScrollChange, ScrollColumn, ScrollRow,
    SelectionContainer, Semantics, Separator, ShadowLayer, Sheet, SizeIn, Slider, Spacer,
    SplitPane, Surface, Switch, Table, Tabs, Text, TextField, TimePicker, Tooltip, TopAppBar,
    VideoPlayer,
};

#[cfg(target_family = "wasm")]
#[doc(hidden)]
pub use host::web_start as __web_start;

/// Declares the Android entry point for an application's cdylib.
///
/// Android has no `main`: the Kotlin Activity owns the process and the frame loop, so the
/// root component is registered from `JNI_OnLoad`, which the generated shims reach through
/// the symbol this macro defines.
///
/// ```ignore
/// dioxus_compose::android_main!(app);
/// ```
///
/// The export exists only in a build for Android. Anywhere else nothing calls it, and an
/// unconditional export would collide with the same name in every other application
/// linked into one binary, which is what a benchmark that drives several of them does.
#[macro_export]
macro_rules! android_main {
    ($app:path) => {
        $crate::android_main!($crate::LaunchBuilder::new(), $app);
    };
    ($builder:expr, $app:path) => {
        #[cfg(target_os = "android")]
        #[unsafe(no_mangle)]
        pub extern "C" fn compose_rust_android_main() {
            $builder.with_mode($crate::LoopMode::Platform).launch($app);
        }
    };
}

/// Declares the browser entry point for an application's wasm module.
///
/// A page has no library loader and no `main` of its own to run: the Renderer's module
/// owns the loop and calls this once both wasm modules exist, and it answers with the
/// address of the block the Host lends the Renderer.
///
/// The export is here rather than in this crate because a wasm module cannot be linked
/// with an undefined symbol the way an ELF shared library can. Android's cdylib imports
/// `compose_rust_android_main` from the application and the dynamic linker resolves it
/// at load time; a browser refuses to instantiate a module whose imports are not all
/// supplied, so the entry point is defined where the root component is.
///
/// ```ignore
/// dioxus_compose::web_main!(app);
/// ```
#[macro_export]
macro_rules! web_main {
    ($app:path) => {
        $crate::web_main!($crate::LaunchBuilder::new(), $app);
    };
    ($builder:expr, $app:path) => {
        #[cfg(target_family = "wasm")]
        #[unsafe(no_mangle)]
        pub extern "C" fn compose_rust_host_web_start() -> u32 {
            $crate::__web_start($builder, $app)
        }

        /// Off the web there is no page to call this and no shared memory to report an
        /// address in, but the builder and the component are still type checked, so a
        /// build for the machine you are working on catches what a wasm build would. Not
        /// exported: an export here would collide with the same name in every other
        /// application linked into one binary.
        #[cfg(not(target_family = "wasm"))]
        #[allow(dead_code)]
        fn __compose_rust_web_start_unused() -> u32 {
            let _: fn() -> $crate::Element = $app;
            let _ = $builder;
            0
        }
    };
}

pub mod prelude {
    pub use crate as dioxus_elements;
    // dioxus-core 0.7's rsx! expansion uses unqualified `Box<T>`.
    // Exporting the Compose `Box` through this glob prelude shadows it. Use
    // `dioxus_compose::Box { ... }` in RSX until upstream qualifies std::boxed::Box.
    pub use crate::{
        AbsoluteBox, Alignment, AnimatedVisibility, Arrangement, AssetKind, Badge, Brush, Button,
        ButtonKind, ButtonVariant, Canvas, Card, Checkbox, Chip, Color, ColorRole, ColorScheme,
        Column, ColumnSpec, ColumnWidth, Cursor, DatePicker, DesignSystem, Dialog, Divider,
        DrawCommand, DrawList, Dropdown, Element, Enter, Exit, FileDrop, FileDropTarget,
        FloatingAction, HoverHandle, HtmlView, Icon, IconRole, Image, Key, KeyEvent, LaunchBuilder,
        LazyColumn, LazyGrid, LazyRow, LinearProgressIndicator, ListDetail, LoopMode, MaterialRole,
        Menu, Message, MessageDuration, Modifier, MotionRole, Navigation, NavigationItem, Paint,
        Palette, PathFillType, PointerEvent, PointerKind, PointerKinds, PointerType,
        ProgressIndicator, Props, RadioButton, RangeRequest, Row, Scaffold, ScrollColumn,
        ScrollRow, SelectionContainer, Separator, ShadowLayer, ShapeRole, Sheet, Slider, SpaceRole,
        Spacer, SplitPane, Stop, Stroke, Surface, Switch, Table, Tabs, Text, TextAlign, TextField,
        TextOverflow, Theme, TileMode, TimePicker, TitleBar, Tooltip, TopAppBar, TypeRole,
        UserSelect, WheelDeltaMode, WindowDragEvent, WindowDragOver, WindowDragOverKind,
        WindowDragPhase, WindowEvent, WindowFrame, WindowHandle, WindowHeightClass, WindowMode,
        WindowRequest, WindowSafeArea, WindowSize, WindowSizeClass, Zoom, ZoomHandle, asset, brush,
        component, current_window, launch, rsx, show_message, use_application_reopen,
        use_design_system, use_hover, use_node_size, use_theme, use_window_requested,
        use_window_safe_area, use_window_size, use_zoom,
    };
    // Under its own name, and the one thing in this list that could shadow something a
    // reader already has: an application that draws its own `Window` component would find
    // this one instead. It is here because the alternative is a fully qualified path in
    // every `main`, and because `Chrome` beside it is meaningless on its own.
    pub use crate::schema::{Chrome, Window};
    pub use crate::windows::{DragFromPointer, LastWindowClosed};
    // The widgets and values the schema gained with compose-rust 0.0.7: a wrapping row, a
    // box attached to an anchor, what a node is to assistive technology, where a scroll
    // container is, and what a navigation becomes in a compact window.
    // compose-rust 0.0.8: the size a motion settled at, how a scroll container stops,
    // and the OpenType features a text asks its font for.
    pub use crate::{
        CodeEditorColors, CompactNavigation, FlowRow, HorizontalAlignment, Popover, PopoverAlign,
        PopoverPlacement, ScrollChange, Semantics, SemanticsRole, SemanticsState,
        VerticalAlignment,
    };
    pub use crate::{FontFeature, FontFeatures, MotionFinished, Snap};
    // compose-rust 0.0.9: where a code editor's caret is and where any position of it is,
    // its pointer events with the text under them, its row height and scroll offset, and
    // where a transient message is drawn.
    pub use crate::{
        CaretRect, CodeMetrics, CodePointer, CodeRect, CodeScroll, MessageHorizontal,
        MessagePlacement, MessageVertical,
    };
    // compose-rust 0.0.10: how an image is laid into its box, a node's background image
    // layers, a code editor's minimap, view zones, word wrap, grouped edits and multiple
    // selections, and the system's light or dark appearance.
    pub use crate::{
        BackgroundLayer, BackgroundRepeat, ContentScale, EditGroupResult, EditGroupStatus,
        MinimapSide, SelectionsChange, SystemColorScheme, ViewZone, ViewZones, WordWrap,
        escape_snippet_text, use_system_color_scheme,
    };
    // compose-rust 0.0.11: a place for a platform view, the bounds a node's size is kept
    // within, a centred sheet, and a code editor's room above and below its text.
    pub use crate::{ContentPadding, NativeHandle, NativeView, SheetPresentation, SizeIn};
    // compose-rust 9171cd5c: a request to go back and where it came from, the heights a
    // bottom sheet rests at, and a backdrop with values of the application's own.
    pub use crate::{BackRequest, BackSource, Backdrop, SheetDetents};
    // compose-rust a3942164 and after: a mask a node is seen through and a size that moves.
    pub use crate::{Mask, MaskRepeat, MaskSize, PasteRequest, SizeMotion};
    pub use crate::{
        NestedScroll, NestedScrollKinds, NestedScrollPhase, NestedScrollPointer, NestedScrollSource,
    };
    pub use crate::{TextInput, TextInputPhase};
    // A code editor, its handle, and the ranges and events it speaks in.
    pub use crate::{
        CodeChange, CodeEditor, CodeEditorHandle, CodeHover, CodeRange, Decoration, Decorations,
        EditRejected, HoverPhase, Position, SaveRequest, SelectionChange, Severity, SyntaxSpan,
        SyntaxSpans, use_code_editor,
    };
    // A rich text field's handle, and the formatting and document it speaks in.
    pub use crate::{ImageErrorCode, ImageFailure};
    pub use crate::{RichTextHandle, use_rich_text};
    #[cfg(feature = "webview")]
    pub use crate::{
        WebFocusDirection, WebNavigation, WebResourceRequest, WebSource, WebView, WebViewConfig,
        WebViewError, WebViewEval, WebViewHandle, WebViewUnavailable, use_web_view,
    };
    // The media players, their handle, and what they play and report.
    pub use crate::{
        AudioPlayer, MediaErrorCode, MediaEvent, MediaFailure, MediaHandle, MediaSource,
        MediaState, VideoPlayer, use_media,
    };
    pub use compose_rust::rich_text::{
        CharacterRun, Format, ParagraphFormat, RichDocument, TextFormat, Toggle, Tri,
    };
    // Notifications, from a component or from a worker thread.
    pub use crate::{
        Notification, NotificationActivation, NotificationImportance, NotificationPermission,
        NotificationPresentation, NotificationSender, notification_permission,
        request_notification_permission, use_notification_activated, use_notification_permission,
        withdraw_notification,
    };
    // The crates `rsx!` expands into references to, under the names it expands into. A
    // consumer who added only this crate does not have `dioxus_core` or
    // `dioxus_signals` in their dependency graph by name, so without these the macro
    // fails to resolve them and the crate cannot be used at all with one dependency,
    // which is the whole promise.
    pub use dioxus_core;
    pub use dioxus_signals;

    // `use_hook` is how a component starts something once and keeps it: a worker thread,
    // a connection, a subscription. Domain work runs on worker threads, so a consumer who
    // added only this crate needs it by name.
    pub use dioxus_core::{Callback, Event, EventHandler, Properties, VirtualDom, use_hook};
    pub use dioxus_hooks::*;
    pub use dioxus_signals::*;
}

pub mod elements {
    #![allow(non_upper_case_globals)]

    pub type AttributeDescription = (&'static str, Option<&'static str>, bool);

    pub use crate::extensions::elements::*;

    /// The Modifier attributes every widget accepts.
    ///
    /// In Compose a Modifier applies to any composable, and the same has to be true here
    /// or an application cannot give a widget padding, a background, a corner or a border.
    /// Without them a sample can only place bare text and buttons against the window edge,
    /// which is what these samples looked like before this existed.
    ///
    /// They are declared once, on every widget, rather than listed per element, because
    /// the set that applies to a Card and to a Text is the same set.
    macro_rules! modifier_attributes {
        () => {
            pub const weight: AttributeDescription = ("weight", None, false);
            pub const weight_unfilled: AttributeDescription = ("weight_unfilled", None, false);
            pub const fill_max_width: AttributeDescription = ("fill_max_width", None, false);
            pub const fill_max_height: AttributeDescription = ("fill_max_height", None, false);
            pub const width: AttributeDescription = ("width", None, false);
            pub const height: AttributeDescription = ("height", None, false);
            pub const padding: AttributeDescription = ("padding", None, false);
            pub const padding_role: AttributeDescription = ("padding_role", None, false);
            pub const background: AttributeDescription = ("background", None, false);
            pub const shape_role: AttributeDescription = ("shape_role", None, false);
            pub const corner_radius: AttributeDescription = ("corner_radius", None, false);
            pub const border_width: AttributeDescription = ("border_width", None, false);
            pub const border_color: AttributeDescription = ("border_color", None, false);
            pub const elevation: AttributeDescription = ("elevation", None, false);
            pub const onclickable: AttributeDescription = ("onclickable", None, false);
            pub const observe_size: AttributeDescription = ("observe_size", None, false);
            // How important this node's changes are. Every widget takes it, because
            // anything that appears, moves or resizes has changes to run.
            pub const motion: AttributeDescription = ("motion", None, false);
            // What this node's surface is made of, where it has one.
            pub const material: AttributeDescription = ("material", None, false);
            // What the application drew behind the node, blurred, desaturated and tinted
            // with values of its own, as one `Modifier::Backdrop`.
            pub const backdrop: AttributeDescription = ("backdrop", None, false);
            // A registered brush the node is seen through, as one `Modifier::Mask`.
            pub const mask: AttributeDescription = ("mask", None, false);
            // The node's size moving to the size it is laid out at, as one
            // `Modifier::SizeMotion`.
            pub const size_motion: AttributeDescription = ("size_motion", None, false);
            // Willingness to have files dropped, said by having somewhere to report them.
            // A node without a handler is never told files are over it, which is what
            // keeps a screen from lighting up every container it has.
            pub const onfilesentered: AttributeDescription = ("onfilesentered", None, false);
            pub const onfilesleft: AttributeDescription = ("onfilesleft", None, false);
            pub const onfilesdropped: AttributeDescription = ("onfilesdropped", None, false);
            // Pointer input is subscribed to by naming the kinds, and a handler is only
            // announced to the Renderer for a node that names some.
            pub const pointer_kinds: AttributeDescription = ("pointer_kinds", None, false);
            pub const onpointer: AttributeDescription = ("onpointer", None, false);
            // The scrolls inside a node are subscribed to the same way: the phases as a
            // mask, and the handler that hears them.
            pub const nested_scroll_kinds: AttributeDescription =
                ("nested_scroll_kinds", None, false);
            pub const onnestedscroll: AttributeDescription = ("onnestedscroll", None, false);
            // A container that draws its own text takes it from the input method by having
            // somewhere to report it, and says where its caret is drawn.
            pub const ontextinput: AttributeDescription = ("ontextinput", None, false);
            pub const text_input_caret: AttributeDescription = ("text_input_caret", None, false);
            // What the Host resolved from CSS for the node, or the application chose.
            pub const cursor: AttributeDescription = ("cursor", None, false);
            pub const user_select: AttributeDescription = ("user_select", None, false);
            // The elements an HTML and CSS screen is drawn with. The ones with more than one
            // number carry the whole `compose_rust::Modifier`, so the numbers of one box
            // arrive together as one record.
            pub const offset: AttributeDescription = ("offset", None, false);
            pub const required_size: AttributeDescription = ("required_size", None, false);
            pub const border_each: AttributeDescription = ("border_each", None, false);
            pub const corner_each: AttributeDescription = ("corner_each", None, false);
            pub const shadow: AttributeDescription = ("shadow", None, false);
            pub const clip: AttributeDescription = ("clip", None, false);
            pub const alpha: AttributeDescription = ("alpha", None, false);
            pub const transform: AttributeDescription = ("transform", None, false);
            // Values the Renderer animates to on its own clock whenever they change.
            pub const animated_alpha: AttributeDescription = ("animated_alpha", None, false);
            pub const animated_background: AttributeDescription =
                ("animated_background", None, false);
            pub const animated_offset: AttributeDescription = ("animated_offset", None, false);
            pub const tear_off_key: AttributeDescription = ("tear_off_key", None, false);
            pub const onwindowdragover: AttributeDescription = ("onwindowdragover", None, false);
            #[cfg(feature = "webview")]
            pub const onwebnavigationstarting: AttributeDescription =
                ("onwebnavigationstarting", None, false);
            #[cfg(feature = "webview")]
            pub const onwebnewwindowrequested: AttributeDescription =
                ("onwebnewwindowrequested", None, false);
            #[cfg(feature = "webview")]
            pub const onwebloadfinished: AttributeDescription = ("onwebloadfinished", None, false);
            #[cfg(feature = "webview")]
            pub const onwebtitlechanged: AttributeDescription = ("onwebtitlechanged", None, false);
            #[cfg(feature = "webview")]
            pub const onwebmessage: AttributeDescription = ("onwebmessage", None, false);
            #[cfg(feature = "webview")]
            pub const onwebresourcerequested: AttributeDescription =
                ("onwebresourcerequested", None, false);
            #[cfg(feature = "webview")]
            pub const onwebresourcecancelled: AttributeDescription =
                ("onwebresourcecancelled", None, false);
            #[cfg(feature = "webview")]
            pub const onwebscriptresult: AttributeDescription = ("onwebscriptresult", None, false);
            #[cfg(feature = "webview")]
            pub const onwebfocusleaving: AttributeDescription = ("onwebfocusleaving", None, false);
            #[cfg(feature = "webview")]
            pub const onwebprocessgone: AttributeDescription = ("onwebprocessgone", None, false);
            #[cfg(feature = "webview")]
            pub const onwebviewunavailable: AttributeDescription =
                ("onwebviewunavailable", None, false);
            pub const on_window_drag_over: AttributeDescription = ("onwindowdragover", None, false);
            pub const match_parent_size: AttributeDescription = ("match_parent_size", None, false);
            pub const window_drag: AttributeDescription = ("window_drag", None, false);
            pub const press_feedback: AttributeDescription = ("press_feedback", None, false);
            // A CSS 3D transform, carried as the whole `Modifier::Transform3D`. It takes the
            // chain position a 2D `transform` takes, so a node has one or the other.
            pub const transform_3d: AttributeDescription = ("transform_3d", None, false);
            // What the node is to assistive technology, as a `Modifier::Semantics`, and the
            // name it reads, which is a property because a string does not fit a modifier.
            pub const semantics: AttributeDescription = ("semantics", None, false);
            pub const accessible_name: AttributeDescription = ("accessible_name", None, false);
            // The option a combobox's keys point at while focus stays on the combobox, as
            // `aria-activedescendant` does on a page: the option names itself with
            // `descendant_key`, and the combobox names that key with `active_descendant`.
            pub const descendant_key: AttributeDescription = ("descendant_key", None, false);
            pub const active_descendant: AttributeDescription = ("active_descendant", None, false);
            // How the node's rounded corners curve, from 0 to 1.
            pub const corner_curve: AttributeDescription = ("corner_curve", None, false);
            // Background image layers over the background colour, up to four, each a
            // `BackgroundBrush` modifier of its own.
            pub const background_brush: AttributeDescription = ("background_brush", None, false);
            // The bounds the node's size is kept within, as a `Modifier::SizeIn`, and the
            // width over height it is sized to, as a number or a `Modifier::AspectRatio`.
            pub const size_in: AttributeDescription = ("size_in", None, false);
            pub const aspect_ratio: AttributeDescription = ("aspect_ratio", None, false);
            // The least size in dp of the area that takes the node's presses.
            pub const min_touch_target: AttributeDescription = ("min_touch_target", None, false);
            // A paint laid over the node and its content, in its background's outline.
            pub const overlay: AttributeDescription = ("overlay", None, false);
            // Pinned to the start edge of the scrolling container it is in.
            pub const sticky: AttributeDescription = ("sticky", None, false);
            // Measured with no maximum width, so an observed size is what its content asks.
            pub const unbounded_width: AttributeDescription = ("unbounded_width", None, false);
        };
    }

    macro_rules! element {
        // A widget with no attributes of its own still takes Modifiers, so this arm is the
        // same as the one below with an empty list rather than a smaller module.
        ($module:ident, $tag:literal, []) => {
            pub mod $module {
                use super::AttributeDescription;

                pub const TAG_NAME: &str = $tag;
                pub const NAME_SPACE: Option<&str> = None;
                modifier_attributes!();
            }
        };
        ($module:ident, $tag:literal, [$($attribute:ident),* $(,)?]) => {
            pub mod $module {
                use super::AttributeDescription;

                pub const TAG_NAME: &str = $tag;
                pub const NAME_SPACE: Option<&str> = None;
                $(pub const $attribute: AttributeDescription = (stringify!($attribute), None, false);)*
                modifier_attributes!();
            }
        };
    }

    // Layout containers carry arrangement, spacing and cross-axis alignment.
    // A column or a row may gather the radio buttons inside it into one group.
    element!(
        column,
        "Column",
        [arrangement, spacing, space_role, alignment, radio_group]
    );
    element!(
        row,
        "Row",
        [arrangement, spacing, space_role, alignment, radio_group]
    );
    element!(composebox, "Box", [item_key, item_index, alignment]);
    // The type role plus one attribute per override axis, so changing one axis is one
    // SetProp and the rest of the text's styling is not resent.
    element!(
        text,
        "Text",
        [
            text,
            spans,
            type_role,
            font_size,
            font_weight,
            line_height,
            letter_spacing,
            color,
            text_align,
            max_lines,
            overflow,
            font,
            span_fonts,
            word_break,
            overflow_wrap,
            tab_size,
            absolute_size,
            soft_wrap,
            font_feature_settings,
            span_font_features,
            span_metrics,
            line_height_em
        ]
    );
    element!(
        textfield,
        "TextField",
        [
            placeholder,
            enabled,
            multiline,
            read_only,
            type_role,
            font,
            bare,
            font_feature_settings,
            placeholder_color,
            caret_color,
            editor,
            rich_text,
            line_height_em,
            text_field_obscured,
            text_field_input_kind
        ]
    );
    // `icon` is the meaning of the glyph on it and never a picture. A button is the
    // second place a role icon reaches the tree, because a toolbar is a row of icon
    // buttons and nothing else in the vocabulary can place one.
    element!(
        button,
        "Button",
        [
            text,
            icon,
            enabled,
            variant,
            color,
            button_kind,
            max_lines,
            overflow,
            shortcut_label,
            menu_entry,
            line_height_em
        ]
    );
    // Spacer has no attributes of its own: its size comes from the Modifier attributes
    // every widget carries, which is also how a Compose Spacer is sized.
    element!(spacer, "Spacer", []);
    element!(lazycolumn, "LazyColumn", [item_count]);
    // Widget tags 10 and 11. An asset id is the whole of what they carry: the bytes were
    // copied into the Renderer's cache once, at registration.
    // `content_scale` says how the picture is laid into the box, sent only when set.
    // `image_playback` says whether an animated picture plays, sent only when set.
    element!(image, "Image", [asset, content_scale, image_playback]);
    // The platform's player. One source or the other; `editor` is the Host's own name for
    // the handle that seeks it and is never sent.
    element!(
        videoplayer,
        "VideoPlayer",
        [
            editor,
            media_url,
            media_asset,
            media_playing,
            media_muted,
            media_volume,
            media_looping,
            media_rate,
            media_controls,
            media_position_interval_ms,
            video_poster,
            content_scale,
            media_description,
            media_background
        ]
    );
    element!(
        audioplayer,
        "AudioPlayer",
        [
            editor,
            media_url,
            media_asset,
            media_playing,
            media_muted,
            media_volume,
            media_looping,
            media_rate,
            media_controls,
            media_position_interval_ms,
            media_description,
            media_background
        ]
    );
    // An Icon takes a tint as well, through the same Paint attribute Text uses.
    // `icon_asset` is an SVG drawn in the icon slot and tinted with `color`, in place of
    // `asset`.
    element!(icon, "Icon", [asset, icon_asset, color]);
    // Widget tags 12 to 17. A toggle is controlled: `checked` is the whole of what it
    // draws, so the box on screen and the value the Host holds can never disagree.
    // A control's colours and size are each sent only when set, so one that sets none
    // draws as the design system draws it.
    // `indeterminate` is the mixed state, sent only when true, and wins over `checked`.
    // `outline_color` is the box's border in every state.
    element!(
        checkbox,
        "Checkbox",
        [
            checked,
            enabled,
            indeterminate,
            container_color,
            check_color,
            outline_color,
            control_size,
            outline_width,
            mixed_fill,
            mixed_bar
        ]
    );
    // A radio button's ring is its container colour and its dot its check colour.
    element!(
        radiobutton,
        "RadioButton",
        [checked, enabled, container_color, check_color, control_size]
    );
    element!(
        switch,
        "Switch",
        [
            checked,
            enabled,
            track_color,
            thumb_color,
            control_size,
            thumb_elevation,
            track_border
        ]
    );
    // The position a drag is passing through is the Renderer's, like scroll and focus, so
    // following a finger costs no boundary call. `value` seeds it and carries a change
    // that came from somewhere else.
    element!(
        slider,
        "Slider",
        [
            value,
            min,
            max,
            steps,
            enabled,
            color,
            track_color,
            thumb_color,
            active_track_color,
            thumb_size
        ]
    );
    // `determinate` says whether `value` means anything and `circular` picks the form. How
    // fast an indeterminate indicator travels is motion, and motion is the design system's.
    element!(
        progressindicator,
        "ProgressIndicator",
        [value, determinate, circular]
    );
    // The thickness, the colour and the inset come from the design system. The axis is the
    // only decision left to make.
    element!(divider, "Divider", [vertical]);
    // Widget tags 18 to 25. Each one emits roles and children only: how a card, a bar or a
    // popup is drawn belongs to the design system, not to the Host that declared it.
    element!(card, "Card", []);
    element!(surface, "Surface", []);
    // `open` seeds the Renderer's own open state rather than driving it frame by frame: the
    // Renderer owns the enter and exit so neither crosses the boundary.
    element!(dialog, "Dialog", [open, scrim]);
    // `menu_entry` makes a menu a submenu of the menu it is in, and a button an item.
    element!(menu, "Menu", [open, scrim, menu_entry]);
    // The selection is the Renderer's too. `selected_index` seeds it and moves it when the
    // change came from outside the Renderer.
    element!(tabs, "Tabs", [selected_index, color]);
    // `separator` says whether the design system's hairline is drawn under the bar.
    element!(topappbar, "TopAppBar", [text, separator]);
    element!(lazyrow, "LazyRow", [item_count]);
    element!(tooltip, "Tooltip", [text]);
    // The command list is a byte blob, so it is one attribute and one SetProp. An
    // unchanged list compares equal and produces no mutation at all.
    element!(canvas, "Canvas", [commands]);
    // Widget tags 27 to 29. A picker carries a value, a range and a change event, and
    // nothing that says how the user should pick: a calendar grid, a dial, a wheel or a
    // flyout is the design system's decision.
    element!(datepicker, "DatePicker", [value, min, max, enabled]);
    element!(timepicker, "TimePicker", [value, min, max, enabled]);
    element!(dropdown, "Dropdown", [selected_index, enabled, bare]);
    // Whole content plus a vertical scroll. The position stays in the Renderer.
    // `snap` stops a fling with a child at the start of the visible area. Sent only when
    // set, so a container that says nothing scrolls freely.
    element!(scrollcolumn, "ScrollColumn", [snap, scrollbar_width]);
    // Widget tags 30 to 32. `Navigation` carries the selection and nothing about whether
    // it is a bar, a rail or a drawer: the Renderer has measured the window and chooses.
    // The destinations are the `NavigationItem` children and the rest is the screen.
    element!(
        navigation,
        "Navigation",
        [selected_index, compact_navigation]
    );
    // A destination's label and icon are properties, not a child tree. A child tree would
    // fix the arrangement, and the three presentations exist because it differs: a bar
    // stacks the label under the icon, a drawer sets it beside.
    element!(
        navigationitem,
        "NavigationItem",
        [text, icon, color, enabled, section]
    );
    // Like a Dialog on the wire: `open` seeds the Renderer's own state and `on_dismiss`
    // says once that the user asked to close it. Which edge it enters from is the
    // Renderer's, because it is the side that knows how wide the window is.
    // `max_height_fraction` caps a bottom sheet at that share of the window's height.
    // `presentation` asks for a centred modal in place of an edge drawer, and `max_width`
    // caps the width of a centred one in dp.
    element!(
        sheet,
        "Sheet",
        [
            open,
            scrim,
            max_height_fraction,
            presentation,
            max_width,
            sheet_handle,
            sheet_detents,
            sheet_drag_to_dismiss
        ]
    );
    // The screen's frame. It carries nothing of its own: what it is made of arrives as
    // slots, and what each slot becomes is decided where the window's width is known.
    element!(scaffold, "Scaffold", []);
    element!(scaffoldslot, "ScaffoldSlot", [slot]);
    // A grid whose window is the list's, unchanged. The two ways of saying how wide a column is
    // are separate attributes because they are separate questions: a count the screen
    // insists on, or a width below which the Renderer drops one.
    element!(
        lazygrid,
        "LazyGrid",
        [item_count, columns, min_column_width]
    );
    element!(filedroptarget, "FileDropTarget", [alignment]);
    // Whole content plus a horizontal scroll, the same contract as the vertical one: every
    // child is sent and the position stays in the Renderer.
    element!(scrollrow, "ScrollRow", [snap, scrollbar_width]);
    // Widget tags 38 and 39. A chip is a label, an optional icon and whether it is chosen,
    // on the same boolean the toggles use: a chosen chip and a ticked box are one fact.
    // The chosen state is the Host's, so the chip draws exactly what `checked` says.
    element!(chip, "Chip", [text, icon, checked, enabled, line_height_em]);
    // The one action a screen is about: what it means, what it is called, and a click.
    // Nothing that could say where it goes, because that is the design system's answer.
    element!(floatingaction, "FloatingAction", [text, icon]);
    // A count, a word, or with neither a dot. The colour is a role. Where it sits on its
    // child and how a large count is written are the design system's, so there is nothing
    // here that could ask for a corner or a ceiling.
    element!(badge, "Badge", [count, text, color]);
    // Nothing of its own. Being this widget is the whole of what it says: the text inside
    // may be selected and copied, and the selection never crosses the boundary.
    element!(selectioncontainer, "SelectionContainer", []);
    // A side pane and a body. `value` seeds the side pane's width and carries a change from
    // outside; the drag itself is the Renderer's, and only the width it ends on comes
    // back. `selected_index` says which pane shows when the two are shown one at a time.
    // `text` names the divider for a screen reader. How the divider looks and when the
    // panes stack are the design system's, so nothing here can ask for either.
    element!(
        splitpane,
        "SplitPane",
        [
            value,
            min,
            max,
            collapsible,
            selected_index,
            text,
            collapse_below
        ]
    );
    // Children laid where the Host put them, each at its own `offset`: where a child goes is
    // the child's modifier, not the box's property. `observe_size_every_dp` is
    // `observe_size` reported at every dp the box changes by rather than at a change of size
    // class, for a box whose content is laid out at the exact width, as an `HtmlView` is.
    element!(
        absolutebox,
        "AbsoluteBox",
        [island_zoom, observe_size_every_dp]
    );
    // The editor's own attributes. Its text and its colouring cross the boundary as the
    // Host writes them, and its events are declared on the element in widgets.rs.
    element!(
        codeeditor,
        "CodeEditor",
        [
            editor,
            document_key,
            text,
            syntax_spans,
            decorations,
            folds,
            gutter_decorations,
            tab_width,
            line_numbers,
            gutter_min_width_dp,
            gutter_padding_dp,
            text_inset_dp,
            code_editor_colors,
            type_role,
            font_size,
            line_height,
            font,
            font_feature_settings,
            minimap,
            view_zones,
            word_wrap,
            content_padding_dp,
            fixed_gutter_columns,
            fold_column_width_dp,
            insert_spaces
        ]
    );
    // A row that wraps: the gaps on a line and between lines, where a line's children sit
    // along it and inside its height, and the most one line may hold.
    element!(
        flowrow,
        "FlowRow",
        [
            horizontal_spacing,
            vertical_spacing,
            horizontal_alignment,
            vertical_alignment,
            max_items_in_each_row
        ]
    );
    // A box attached to its first child. `open` is the Host's, read every time; the side,
    // the edge and the gap are said here and the Renderer keeps the box in the window.
    // `scrim` is `true` for the design system's dimming or a paint for a colour of its own.
    element!(
        popover,
        "Popover",
        [open, placement, align, offset_dp, scrim, side_box]
    );
    // A place for a platform view the application made: `handle` is the view, which goes
    // out as a command rather than a property, and `native_visible` hides it without
    // taking it out of the window.
    element!(nativeview, "NativeView", [handle, native_visible]);
    // A web page in the platform's own web view. `web_handle` and `web_create_key` are the
    // Host's own and are never sent: the handle that talks to the page, and a number that
    // changes when a property read only as the view is made does.
    #[cfg(feature = "webview")]
    element!(
        webview,
        "WebView",
        [
            web_handle,
            web_create_key,
            native_visible,
            web_url,
            web_html,
            web_base_url,
            web_dev_tools,
            web_profile,
            web_document_start_scripts,
            web_user_agent_suffix,
            web_schemes,
            web_allowed_origins,
            web_file_root
        ]
    );
    // A platform window in a multi-window application, valid only directly under the root.
    pub mod window {
        use super::AttributeDescription;
        pub use compose_rust::window::{
            NodeSize, NodeSizeSubscription, WindowSize, WindowSizeSubscription, WindowSubscription,
            next_node_token, node_size, reset_window_size, subscribe, subscribe_node,
            subscribe_window,
        };

        pub const TAG_NAME: &str = "Window";
        pub const NAME_SPACE: Option<&str> = None;
        pub const title: AttributeDescription = ("title", None, false);
        pub const size: AttributeDescription = ("size", None, false);
        pub const min_size: AttributeDescription = ("min_size", None, false);
        pub const resizable: AttributeDescription = ("resizable", None, false);
        pub const chrome: AttributeDescription = ("chrome", None, false);
        pub const title_bar: AttributeDescription = ("title_bar", None, false);
        // The height in dp of the bar the application draws at the top of a full size window.
        // macOS centres the window buttons in it; the other platforms ignore it.
        pub const title_bar_height: AttributeDescription = ("title_bar_height", None, false);
        pub const icon: AttributeDescription = ("icon", None, false);
        pub const position: AttributeDescription = ("position", None, false);
        pub const restore_key: AttributeDescription = ("restore_key", None, false);
        pub const zoom_level: AttributeDescription = ("zoom_level", None, false);
        pub const drag_from_pointer: AttributeDescription = ("drag_from_pointer", None, false);
        pub const theme: AttributeDescription = ("theme", None, false);
        // Ask for a size report on every whole-dp change, not only when the size class does.
        pub const report_size: AttributeDescription = ("report_size", None, false);
        pub const window_title: AttributeDescription = ("window_title", None, false);
        pub const window_size: AttributeDescription = ("window_size", None, false);
        pub const window_min_size: AttributeDescription = ("window_min_size", None, false);
        pub const window_resizable: AttributeDescription = ("window_resizable", None, false);
        pub const window_chrome: AttributeDescription = ("window_chrome", None, false);
        pub const window_title_bar: AttributeDescription = ("window_title_bar", None, false);
        pub const window_title_bar_height: AttributeDescription =
            ("window_title_bar_height", None, false);
        pub const window_icon: AttributeDescription = ("window_icon", None, false);
        pub const window_position: AttributeDescription = ("window_position", None, false);
        pub const window_restore_key: AttributeDescription = ("window_restore_key", None, false);
        pub const window_zoom_level: AttributeDescription = ("window_zoom_level", None, false);
        modifier_attributes!();
    }

    #[doc(hidden)]
    pub mod completions {
        #[allow(non_camel_case_types)]
        pub enum CompleteWithBraces {
            column {},
            scaffold {},
            lazygrid {},
            scaffoldslot {},
            row {},
            composebox {},
            text {},
            textfield {},
            button {},
            spacer {},
            lazycolumn {},
            scrollcolumn {},
            scrollrow {},
            checkbox {},
            radiobutton {},
            switch {},
            slider {},
            progressindicator {},
            divider {},
            card {},
            surface {},
            dialog {},
            menu {},
            tabs {},
            topappbar {},
            lazyrow {},
            tooltip {},
            canvas {},
            image {},
            icon {},
            datepicker {},
            timepicker {},
            dropdown {},
            navigation {},
            navigationitem {},
            sheet {},
            chip {},
            floatingaction {},
            badge {},
            selectioncontainer {},
            splitpane {},
            absolutebox {},
            codeeditor {},
            flowrow {},
            popover {},
            nativeview {},
            window {},
        }
    }
}

pub mod events {
    use dioxus_core::{Attribute, Event, ListenerCallback, SpawnIfAsync, SuperInto};

    macro_rules! event {
        ($name:ident, $data:ty) => {
            pub fn $name<Marker>(
                handler: impl SuperInto<ListenerCallback<$data>, Marker>,
            ) -> Attribute {
                Attribute::new(stringify!($name), handler.super_into(), None, false)
            }

            pub mod $name {
                use super::*;

                pub fn call_with_explicit_closure<Marker, Return>(
                    handler: impl FnMut(Event<$data>) -> Return + 'static,
                ) -> Attribute
                where
                    Return: SpawnIfAsync<Marker> + 'static,
                {
                    Attribute::new(
                        stringify!($name),
                        ListenerCallback::new(handler),
                        None,
                        false,
                    )
                }
            }
        };
    }

    /// What an optional listener accepts: a closure, like any event, or an `Option` of a
    /// listener callback, so a widget can pass along a handler it may not have.
    pub trait IntoOptionalListener<T, Marker> {
        fn into_listener(self) -> dioxus_core::AttributeValue;
    }

    impl<T: 'static, Marker, F: SuperInto<ListenerCallback<T>, Marker>>
        IntoOptionalListener<T, ClosureMarker<Marker>> for F
    {
        fn into_listener(self) -> dioxus_core::AttributeValue {
            dioxus_core::AttributeValue::Listener(self.super_into().erase())
        }
    }

    impl<T: 'static> IntoOptionalListener<T, OptionalMarker> for Option<ListenerCallback<T>> {
        fn into_listener(self) -> dioxus_core::AttributeValue {
            match self {
                Some(callback) => dioxus_core::AttributeValue::Listener(callback.erase()),
                None => dioxus_core::AttributeValue::None,
            }
        }
    }

    macro_rules! optional_event {
        ($name:ident, $data:ty) => {
            pub fn $name<Marker>(handler: impl IntoOptionalListener<$data, Marker>) -> Attribute {
                Attribute::new(stringify!($name), handler.into_listener(), None, false)
            }

            pub mod $name {
                use super::*;

                pub fn call_with_explicit_closure<Marker, Return>(
                    handler: impl FnMut(Event<$data>) -> Return + 'static,
                ) -> Attribute
                where
                    Return: SpawnIfAsync<Marker> + 'static,
                {
                    Attribute::new(
                        stringify!($name),
                        dioxus_core::AttributeValue::Listener(
                            ListenerCallback::new(handler).erase(),
                        ),
                        None,
                        false,
                    )
                }
            }
        };
    }

    event!(onclick, ());

    /// What `onclickable` accepts: a closure, like any event, or an `Option` of a listener
    /// callback, so a widget can pass along a handler it may not have. A `None` writes no
    /// modifier at all.
    pub trait IntoClickable<Marker> {
        fn into_clickable(self) -> dioxus_core::AttributeValue;
    }

    pub struct ClosureMarker<Marker>(std::marker::PhantomData<Marker>);
    pub struct OptionalMarker;

    impl<Marker, F: SuperInto<ListenerCallback<()>, Marker>> IntoClickable<ClosureMarker<Marker>>
        for F
    {
        fn into_clickable(self) -> dioxus_core::AttributeValue {
            dioxus_core::AttributeValue::Listener(self.super_into())
        }
    }

    impl IntoClickable<OptionalMarker> for Option<ListenerCallback<()>> {
        fn into_clickable(self) -> dioxus_core::AttributeValue {
            match self {
                Some(callback) => dioxus_core::AttributeValue::Listener(callback),
                None => dioxus_core::AttributeValue::None,
            }
        }
    }

    /// Makes a node respond to a press with a click on its own handler, whatever widget it
    /// is. The Renderer decides what a press looks like, so the handler gets the empty
    /// click payload and nothing else.
    pub fn onclickable<Marker>(handler: impl IntoClickable<Marker>) -> Attribute {
        Attribute::new("onclickable", handler.into_clickable(), None, false)
    }

    pub mod onclickable {
        use super::*;

        pub fn call_with_explicit_closure<Marker, Return>(
            handler: impl FnMut(Event<()>) -> Return + 'static,
        ) -> Attribute
        where
            Return: SpawnIfAsync<Marker> + 'static,
        {
            Attribute::new(
                "onclickable",
                dioxus_core::AttributeValue::Listener(ListenerCallback::new(handler)),
                None,
                false,
            )
        }
    }

    // A press on one run of a `Text`, carrying the value the application gave that run.
    // It travels as a click on a handler of the run's own, so no new event exists for it.
    event!(onlink, u64);
    event!(onvaluechange, String);
    event!(onsubmit, String);
    event!(onfocuslost, ());
    event!(onkeydown, crate::KeyEvent);
    // Each of these is announced to the Renderer only when there is a handler, so a node
    // whose screen did not ask is never sent the event: a closure, or an `Option` of a
    // listener callback that writes nothing when it is `None`.
    optional_event!(onfocusgained, ());
    optional_event!(onkeyup, crate::KeyEvent);
    // Where a scroll container is.
    optional_event!(onscrollchanged, crate::ScrollChange);
    // A code editor's row height and scroll offset, each in physical pixels.
    optional_event!(oncodemetrics, compose_rust::code::CodeMetrics);
    // A rich text field's formatting at the selection, and its document after the reader
    // pauses.
    optional_event!(ontextformat, compose_rust::rich_text::TextFormat);
    optional_event!(onrichtextchanged, compose_rust::rich_text::RichDocument);
    optional_event!(oncodescrolled, compose_rust::code::CodeScroll);
    // Where a code editor draws its caret, in the window's dp.
    optional_event!(oncaretrect, compose_rust::code::CaretRect);
    // Each key press a code editor offers before it handles the key itself. Consuming it
    // keeps it from the editor.
    optional_event!(onkeypreview, crate::KeyEvent);
    // A code editor's pointer events of the kinds in `pointer_kinds`, with the place in the
    // text under the pointer.
    optional_event!(oncodepointer, compose_rust::code::CodePointer);
    // What became of a grouped edit asked of a code editor's handle.
    optional_event!(oneditgroupresult, compose_rust::code::EditGroupResult);
    // Every selection of a code editor while it holds more than one. It rides on the
    // editor's selection listener and announces nothing of its own.
    optional_event!(onselectionschange, compose_rust::code::SelectionsChange);
    // A node's size motion came to rest, with the size it settled at in dp. Any node can
    // take it; only one whose size moves, through a `motion` role, ever reports it.
    optional_event!(onmotionfinished, crate::MotionFinished);
    // What a web view reports, one listener an event. Each is handed the report once.
    #[cfg(feature = "webview")]
    optional_event!(onwebnavigationstarting, crate::WebReport);
    #[cfg(feature = "webview")]
    optional_event!(onwebnewwindowrequested, crate::WebReport);
    #[cfg(feature = "webview")]
    optional_event!(onwebloadfinished, crate::WebReport);
    #[cfg(feature = "webview")]
    optional_event!(onwebtitlechanged, crate::WebReport);
    #[cfg(feature = "webview")]
    optional_event!(onwebmessage, crate::WebReport);
    #[cfg(feature = "webview")]
    optional_event!(onwebresourcerequested, crate::WebReport);
    #[cfg(feature = "webview")]
    optional_event!(onwebresourcecancelled, crate::WebReport);
    #[cfg(feature = "webview")]
    optional_event!(onwebscriptresult, crate::WebReport);
    #[cfg(feature = "webview")]
    optional_event!(onwebfocusleaving, crate::WebReport);
    #[cfg(feature = "webview")]
    optional_event!(onwebprocessgone, crate::WebReport);
    #[cfg(feature = "webview")]
    optional_event!(onwebviewunavailable, crate::WebReport);
    // A native view took the keyboard focus (true) or lost it.
    optional_event!(onnativeviewfocus, bool);
    // A request to go back that no open overlay and no focused control took, heard by a
    // container or a window. Consuming it keeps it from the containers further out.
    optional_event!(onbackrequested, crate::BackRequest);
    // A paste a text field is about to make. Consuming it drops the paste.
    optional_event!(onpaste, compose_rust::PasteRequest);
    // One step of a scroll inside a node that subscribed to its phase with
    // `nested_scroll_kinds`. What the handler consumes is taken from the step.
    optional_event!(onnestedscroll, compose_rust::NestedScroll);
    // What an input method gave a focused container that draws its own text.
    optional_event!(ontextinput, compose_rust::TextInput);
    // A media player's state, and its position while it plays; and why one failed.
    optional_event!(onmediastatechanged, compose_rust::ui::MediaEvent);
    optional_event!(onmediaerror, compose_rust::ui::MediaFailure);
    // Why a picture could not be drawn.
    optional_event!(onimageerror, compose_rust::ui::ImageFailure);
    event!(onrangerequest, crate::RangeRequest);
    // A dismissal carries no value, so it reuses the empty event payload a click uses.
    event!(ondismiss, ());
    // Files over a node, and files let go on it. The first carries nothing: the platforms
    // disagree about what is knowable before a drop, and a node that only lights up does
    // not need to know.
    event!(onfilesentered, ());
    // Files that came over a node left it without being dropped there.
    event!(onfilesleft, ());
    event!(onfilesdropped, crate::FileDrop);
    // A pointer did something in a node that subscribed to it with `pointer_kinds`.
    event!(onpointer, crate::PointerEvent);
    // A control reports the value the user landed on, as one f64. A picker reads it as
    // the epoch count it speaks, a slider as a position, a toggle as off or on. It shares
    // the wire property with the text field's value change, because both are "this
    // control's value is now this".
    event!(onchange, f64);
    // A code editor's committed edits. They travel under the same property a text field's
    // value change does, because both are "what this control holds is now different", and
    // under their own name here because what they carry is an edit and not a value.
    event!(oncodechange, compose_rust::code::CodeChange);
    event!(oneditrejected, compose_rust::code::EditRejected);
    event!(onhover, compose_rust::code::CodeHover);
    event!(onsave, compose_rust::code::SaveRequest);
    // The id the application gave the decoration that was pressed or accepted.
    event!(ondecorationclick, u64);
    // The rest of a code editor's reports: the selection moving, the visible lines
    // changing, the editor gaining or losing focus (true is gained), a stretch folded or
    // unfolded, and an input method starting or ending a composition (true is started).
    event!(onselectionchange, compose_rust::code::SelectionChange);
    event!(onvisiblerangechange, compose_rust::code::VisibleRange);
    event!(oneditorfocuschange, bool);
    event!(onfoldchange, compose_rust::code::FoldChange);
    event!(oncompositionchange, bool);
    // Window events and root window requests.
    event!(onclosing, ());
    event!(onclose_request, ());
    event!(on_close_request, ());
    event!(onwindowclose, ());
    event!(onfocuschange, bool);
    event!(on_focus_change, bool);
    event!(onwindowfocus, bool);
    event!(onmoved, compose_rust::windows::WindowFrame);
    event!(on_moved, compose_rust::windows::WindowFrame);
    event!(onwindowmoved, compose_rust::windows::WindowFrame);
    event!(onwindowdrag, compose_rust::windows::WindowDragEvent);
    event!(on_window_drag, compose_rust::windows::WindowDragEvent);
    event!(onunavailable, ());
    event!(on_unavailable, ());
    event!(onwindowunavailable, ());
    event!(onclosed, ());
    event!(on_closed, ());
    event!(onwindowclosed, ());

    pub trait IntoWindowDragOver<Marker> {
        fn into_window_drag_over(self) -> dioxus_core::AttributeValue;
    }

    impl<Marker, F: SuperInto<ListenerCallback<compose_rust::windows::WindowDragOver>, Marker>>
        IntoWindowDragOver<ClosureMarker<Marker>> for F
    {
        fn into_window_drag_over(self) -> dioxus_core::AttributeValue {
            dioxus_core::AttributeValue::Listener(self.super_into().erase())
        }
    }

    impl IntoWindowDragOver<OptionalMarker>
        for Option<ListenerCallback<compose_rust::windows::WindowDragOver>>
    {
        fn into_window_drag_over(self) -> dioxus_core::AttributeValue {
            match self {
                Some(callback) => dioxus_core::AttributeValue::Listener(callback.erase()),
                None => dioxus_core::AttributeValue::None,
            }
        }
    }

    pub fn onwindowdragover<Marker>(handler: impl IntoWindowDragOver<Marker>) -> Attribute {
        Attribute::new(
            "onwindowdragover",
            handler.into_window_drag_over(),
            None,
            false,
        )
    }

    pub mod onwindowdragover {
        use super::*;

        pub fn call_with_explicit_closure<Marker, Return>(
            handler: impl FnMut(Event<compose_rust::windows::WindowDragOver>) -> Return + 'static,
        ) -> Attribute
        where
            Return: SpawnIfAsync<Marker> + 'static,
        {
            Attribute::new(
                "onwindowdragover",
                dioxus_core::AttributeValue::Listener(ListenerCallback::new(handler).erase()),
                None,
                false,
            )
        }
    }

    pub fn on_window_drag_over<Marker>(handler: impl IntoWindowDragOver<Marker>) -> Attribute {
        Attribute::new(
            "on_window_drag_over",
            handler.into_window_drag_over(),
            None,
            false,
        )
    }

    pub mod on_window_drag_over {
        use super::*;

        pub fn call_with_explicit_closure<Marker, Return>(
            handler: impl FnMut(Event<compose_rust::windows::WindowDragOver>) -> Return + 'static,
        ) -> Attribute
        where
            Return: SpawnIfAsync<Marker> + 'static,
        {
            Attribute::new(
                "on_window_drag_over",
                dioxus_core::AttributeValue::Listener(ListenerCallback::new(handler).erase()),
                None,
                false,
            )
        }
    }

    event!(onrequested, compose_rust::windows::WindowRequest);
    event!(on_requested, compose_rust::windows::WindowRequest);
}
