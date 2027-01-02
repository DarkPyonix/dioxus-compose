//! The modifiers on every widget that takes them: each word is accepted, and each puts its
//! record on the wire.
//!
//! The list of words and the list of widgets are written out here on purpose. A word that
//! stops being accepted does not compile, and a widget that stops passing one on fails.

use std::collections::BTreeMap;

use dioxus_compose::Host;
use dioxus_compose::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
// Under another name, because `rsx!` writes the standard library's `Box` itself.
use dioxus_compose::Box as Container;
use dioxus_compose::{DrawList, EventPayload, MediaSource, PropertyKind};

const PAINT: Paint = Paint::Role(ColorRole::Primary);

/// Calls `check` with a page of each widget, which sets every modifier word and what the
/// widget cannot do without.
macro_rules! each_widget {
    ($check:ident: $($(#[$cfg:meta])* $widget:ident { $($required:tt)* })*) => {{
        let mut count = 0;
        $(
            $(#[$cfg])*
            {
                fn page() -> Element {
                    rsx! {
                        $widget {
                            weight: 2.0,
                            weight_fill: true,
                            width: 24.0,
                            height: 20.0,
                            padding: 3.0,
                            padding_role: None::<SpaceRole>,
                            background: PAINT,
                            shape_role: None::<ShapeRole>,
                            corner_radius: 6.0,
                            corner_curve: 0.5,
                            size_in: SizeIn::new().min_width(10.0),
                            backdrop: Backdrop::new(8.0, 1.5, PAINT),
                            mask: Mask::new(3),
                            size_motion: SizeMotion::new(MotionRole::Quick),
                            aspect_ratio: 1.5,
                            match_height_constraints_first: true,
                            min_touch_target: 48.0,
                            overlay: PAINT,
                            sticky: true,
                            unbounded_width: true,
                            semantics: Semantics::new(SemanticsRole::Button),
                            accessible_name: "named",
                            descendant_key: "own",
                            active_descendant: "other",
                            border_width: 1.0,
                            border_color: PAINT,
                            elevation: 2.0,
                            fill_max_width: true,
                            fill_max_height: true,
                            $($required)*
                        }
                    }
                }
                $check(stringify!($widget), page);
                count += 1;
            }
        )*
        count
    }};
}

/// What every widget's node has to carry: the start of each record as `Debug` writes it.
const RECORDS: [&str; 20] = [
    "Weight(2.0)",
    "Width(24.0)",
    "Height(20.0)",
    "Padding(3.0)",
    "Background(",
    "Shape {",
    "CornerCurve",
    "SizeIn",
    "Backdrop",
    "Mask",
    "SizeMotion",
    "AspectRatio",
    "MinTouchTarget",
    "Overlay",
    "Sticky",
    "UnboundedWidth",
    "Semantics",
    "Border {",
    "FillMaxWidth",
    "FillMaxHeight",
];

fn carries_every_modifier(widget: &str, page: fn() -> Element) {
    let mut host = Host::new(page);
    let batch = host.rebuild().expect("the page builds").to_vec();
    let mutations = decode_batch(&batch).expect("the batch decodes");
    let named = mutations
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id,
                property: PropertyKind::AccessibleName,
                value: PropertyValue::String(text),
            } if &**text == "named" => Some(*node_id),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{widget} sent no name"));
    let mut chain = BTreeMap::new();
    for mutation in &mutations {
        if let Mutation::SetModifier {
            node_id,
            index,
            modifier,
        } = mutation
            && *node_id == named
        {
            chain.insert(*index, format!("{modifier:?}"));
        }
    }
    for record in RECORDS {
        assert!(
            chain.values().any(|written| written.starts_with(record)),
            "{widget} sent no {record}: {chain:?}"
        );
    }
    assert!(
        chain.values().any(|written| written == "Elevation(2.0)"),
        "{widget} sent no elevation: {chain:?}"
    );
}

fn item(index: usize) -> Element {
    rsx! { Text { text: "{index}" } }
}

/// Each of the widgets that take the modifiers takes all of them and passes them on.
#[test]
fn fr13_every_widget_takes_every_modifier() {
    let count = each_widget! { carries_every_modifier:
        Column {}
        Row {}
        FlowRow {}
        Container {}
        ScrollColumn {}
        ScrollRow {}
        Text { text: "text" }
        TextField {}
        Button { text: "press" }
        Spacer {}
        LazyColumn { item_count: 1, item: item }
        LazyRow { item_count: 1, item: item }
        LazyGrid { columns: 2, item_count: 1, item: item }
        Card {}
        Surface {}
        Dialog {}
        Menu { anchor: rsx! { Text { text: "open" } } }
        Popover { anchor: rsx! { Text { text: "open" } } }
        Tabs {}
        TopAppBar {}
        Tooltip { text: "hint" }
        Canvas { commands: DrawList::builder().build() }
        Image { asset_id: 1 }
        Icon { asset_id: 1 }
        VideoPlayer { source: MediaSource::url("https://example.com/a.mp4") }
        AudioPlayer { source: MediaSource::url("https://example.com/a.mp3") }
        #[cfg(feature = "webview")]
        WebView { source: dioxus_compose::WebSource::url("https://example.com/") }
        NativeView {}
        DatePicker { value: 0 }
        TimePicker { value: 0_u32 }
        Dropdown {}
        Checkbox {}
        RadioButton {}
        Switch {}
        Slider {}
        ProgressIndicator {}
        Divider {}
        Navigation {}
        NavigationItem {}
        Sheet {}
        FileDropTarget {}
        Badge {}
        SelectionContainer {}
        SplitPane {}
        CodeEditor {}
    };
    let web_view = usize::from(cfg!(feature = "webview"));
    assert_eq!(count, 44 + web_view, "widgets that take the modifiers");
}

/// A modifier nobody gave is not on the wire, and one that is taken away is cleared.
#[test]
fn fr13_a_modifier_is_sent_when_given_and_cleared_when_taken_away() {
    fn page() -> Element {
        let mut wide = use_signal(|| true);
        rsx! {
            Button {
                text: "press",
                width: wide().then_some(24.0_f32),
                on_click: move |_| wide.toggle(),
            }
        }
    }
    fn written(batch: &[u8]) -> Vec<String> {
        decode_batch(batch)
            .expect("the batch decodes")
            .iter()
            .filter_map(|mutation| match mutation {
                Mutation::SetModifier { modifier, .. } => Some(format!("{modifier:?}")),
                _ => None,
            })
            .collect()
    }
    let mut host = Host::new(page);
    let first = host.rebuild().expect("the page builds").to_vec();
    assert_eq!(written(&first), ["Width(24.0)"]);
    let (node, handler) = decode_batch(&first)
        .unwrap()
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id,
                property: PropertyKind::OnClick,
                value: PropertyValue::Integer(handler),
            } => Some((*node_id, *handler as u64)),
            _ => None,
        })
        .expect("the button has a click handler");
    let click = || HostEvent::new(node, handler, EventPayload::Clicked);
    let (narrow, _) = host.dispatch(click()).expect("the press is taken");
    assert_eq!(written(narrow), ["Empty"]);
    let (wide, _) = host.dispatch(click()).expect("the press is taken");
    assert_eq!(written(wide), ["Width(24.0)"]);
}
