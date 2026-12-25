//! A press moves the focus, driven through the reports a renderer sends: a press on or in an
//! element that can take the focus asks the renderer to focus its box, whether or not the
//! element listens for the pointer, and a press on nothing focusable ends the focus.

use std::cell::RefCell;

use dioxus_compose::Host;
use dioxus_compose::html::HtmlConfig;
use dioxus_compose::html::WidgetView;
use dioxus_compose::html::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{
    EventPayload, Key as WireKey, PointerKind, PointerType, PropertyKind, WheelDeltaMode,
    WidgetKind,
};

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn log(entry: impl Into<String>) {
    LOG.with(|log| log.borrow_mut().push(entry.into()));
}

fn take_log() -> Vec<String> {
    LOG.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

mod widget {
    use dioxus_compose::prelude::*;

    pub fn label() -> Element {
        rsx! { Text { text: "widget" } }
    }
}

const SHEET: &str = "
html, body { margin: 0; padding: 0; }
.box { position: absolute; left: 0; width: 100px; height: 40px; user-select: none; }
";

fn page() -> Element {
    rsx! {
        div { style: "position: relative; width: 400px; height: 500px",
            div { class: "box", style: "top: 0", tabindex: "0",
                onkeydown: move |e| log(format!("key {}", e.key())),
                onfocus: move |_| log("terminal focus"),
                onblur: move |_| log("terminal blur"),
                div { style: "width: 50px; height: 20px", "child" }
            }
            div { class: "box", style: "top: 50px", tabindex: "-1",
                onkeydown: move |_| log("minus key"),
                onfocus: move |_| log("minus focus"),
            }
            div { class: "box", style: "top: 100px", tabindex: "0",
                onmousedown: move |e| { log("held down"); e.prevent_default(); },
                onfocus: move |_| log("held focus"),
            }
            div { class: "box", style: "top: 150px", onmouseup: move |_| log("up") }
            input { class: "box", style: "top: 200px", value: "",
                onfocus: move |_| log("field focus"),
                onchange: move |_| log("field change"),
                onblur: move |_| log("field blur"),
            }
            p { style: "position: absolute; margin: 0; left: 0; top: 250px; width: 100px; height: 40px",
                "Some text to select"
            }
            div { style: "position: absolute; left: 0; top: 300px; width: 100px; height: 40px",
                WidgetView { app: widget::label, style: "display: block; width: 100px; height: 40px" }
            }
        }
    }
}

const TERMINAL: (f32, f32) = (80.0, 30.0);
const TERMINAL_CHILD: (f32, f32) = (10.0, 10.0);
const MINUS: (f32, f32) = (10.0, 70.0);
const HELD: (f32, f32) = (10.0, 120.0);
const UP: (f32, f32) = (10.0, 170.0);
const FIELD: (f32, f32) = (10.0, 220.0);
const TEXT: (f32, f32) = (5.0, 255.0);
const WIDGET: (f32, f32) = (10.0, 320.0);
const NOTHING: (f32, f32) = (300.0, 400.0);

struct App {
    host: Host,
    /// The whole-number properties the first batch set: the node, which one, and its value.
    set: Vec<(u32, PropertyKind, i64)>,
    /// The page's one text field.
    field: u32,
}

impl App {
    fn open() -> Self {
        let mut host = Host::html(page, || HtmlConfig {
            stylesheets: vec![SHEET.to_string()],
            ..HtmlConfig::default()
        });
        // The records borrow the batch, which is the host's, so what the tests ask for is kept.
        let mut set = Vec::new();
        let mut fields = Vec::new();
        for record in decode_batch(host.rebuild().expect("rebuild encodes")).expect("batch decodes")
        {
            match record {
                Mutation::SetProp {
                    node_id,
                    property,
                    value: PropertyValue::Integer(value),
                } => set.push((node_id, property, value)),
                Mutation::Create {
                    node_id,
                    widget: WidgetKind::TextField,
                } => fields.push(node_id),
                _ => {}
            }
        }
        assert_eq!(fields.len(), 1, "the page has one field");
        take_log();
        Self {
            host,
            set,
            field: fields[0],
        }
    }

    fn handlers(&self, property: PropertyKind) -> Vec<(u32, u64)> {
        self.set
            .iter()
            .filter(|(_, given, _)| *given == property)
            .map(|(node, _, value)| (*node, *value as u64))
            .collect()
    }

    /// The node that takes exactly the reports `kinds`, and its handler.
    #[track_caller]
    fn subscriber(&self, kinds: &[PointerKind]) -> (u32, u64) {
        let mask = kinds
            .iter()
            .fold(0, |mask, kind| mask | 1 << (*kind as u32 - 1));
        let nodes: Vec<u32> = self
            .handlers(PropertyKind::PointerKinds)
            .into_iter()
            .filter(|(_, given)| *given == mask)
            .map(|(node, _)| node)
            .collect();
        assert_eq!(nodes.len(), 1, "one node takes {kinds:?}");
        self.handlers(PropertyKind::OnPointer)
            .into_iter()
            .find(|(node, _)| *node == nodes[0])
            .expect("a subscribed node has a handler")
    }

    /// The page's root, which takes the presses that move the focus.
    #[track_caller]
    fn root(&self) -> (u32, u64) {
        self.subscriber(&[PointerKind::Down, PointerKind::Up, PointerKind::Cancel])
    }

    /// Sends `payload` and returns the nodes the batch asks the renderer to focus, and
    /// whether the event was consumed.
    fn send(&mut self, (node, handler): (u32, u64), payload: EventPayload<'_>) -> (Vec<u32>, i64) {
        let (batch, consumed) = self
            .host
            .dispatch(HostEvent::new(node, handler, payload))
            .expect("the event dispatches");
        let asked = decode_batch(batch)
            .expect("batch decodes")
            .into_iter()
            .filter_map(|record| match record {
                Mutation::RequestFocus { node_id } => Some(node_id),
                _ => None,
            })
            .collect();
        (asked, consumed)
    }

    fn press(&mut self, at: (f32, f32)) -> Vec<u32> {
        let root = self.root();
        self.send(root, pointer(PointerKind::Down, PointerType::Mouse, at))
            .0
    }

    fn field_handler(&self, property: PropertyKind) -> (u32, u64) {
        let field = self.field;
        self.handlers(property)
            .into_iter()
            .find(|(node, _)| *node == field)
            .expect("the field has the handler")
    }

    /// The boxes that take keys, in the order of the page: the terminal, then `tabindex=-1`.
    fn key_boxes(&self) -> Vec<(u32, u64)> {
        let field = self.field;
        self.handlers(PropertyKind::OnKeyDown)
            .into_iter()
            .filter(|(node, _)| *node != field)
            .collect()
    }
}

fn pointer(kind: PointerKind, pointer_type: PointerType, at: (f32, f32)) -> EventPayload<'static> {
    EventPayload::Pointer {
        kind,
        pointer_id: 1,
        pointer_type,
        x: at.0,
        y: at.1,
        buttons: u32::from(kind == PointerKind::Down),
        button: u32::from(matches!(kind, PointerKind::Down | PointerKind::Up)),
        modifiers: 0,
        click_count: 1,
        delta_x: 0.0,
        delta_y: 0.0,
        delta_mode: WheelDeltaMode::Pixel,
        timestamp_nanos: 0,
    }
}

#[test]
fn fr34_5_press_focuses_a_tabindex_box_and_its_keys_arrive() {
    for at in [TERMINAL, TERMINAL_CHILD] {
        let mut app = App::open();
        let terminal = app.key_boxes()[0];
        assert_eq!(
            app.press(at),
            vec![terminal.0],
            "a press at {at:?} asks for the box"
        );
        assert_eq!(take_log(), vec!["terminal focus"]);
        app.send(
            terminal,
            EventPayload::KeyDown {
                key: WireKey::Other,
                shift_key: false,
                ctrl_key: false,
                alt_key: false,
                meta_key: false,
                repeat: false,
                code: 0x04,
                text: "a",
            },
        );
        assert_eq!(take_log(), vec!["key a"]);
    }
}

#[test]
fn fr34_5_press_focuses_a_negative_tabindex() {
    let mut app = App::open();
    let minus = app.key_boxes()[1].0;
    assert_eq!(app.press(MINUS), vec![minus]);
    assert_eq!(take_log(), vec!["minus focus"]);
}

#[test]
fn fr34_5_press_asks_again_for_the_focused_box() {
    let mut app = App::open();
    let terminal = app.key_boxes()[0].0;
    app.press(TERMINAL);
    take_log();
    // The renderer's focus may have left the box since, which no box reports.
    assert_eq!(app.press(TERMINAL), vec![terminal]);
    assert!(take_log().is_empty(), "the page's focus did not move");
}

#[test]
fn fr34_5_press_prevented_in_mousedown_leaves_the_focus() {
    let mut app = App::open();
    app.press(TERMINAL);
    take_log();
    let held = app.subscriber(&[PointerKind::Down]);
    // The renderer reports to the innermost node first and stops at a consumed press.
    let (asked, consumed) = app.send(
        held,
        pointer(
            PointerKind::Down,
            PointerType::Mouse,
            (HELD.0, HELD.1 - 100.0),
        ),
    );
    assert_eq!(consumed, 1);
    assert!(asked.is_empty());
    assert_eq!(take_log(), vec!["held down"]);
}

#[test]
fn fr34_5_press_on_nothing_focusable_ends_the_focus() {
    let mut app = App::open();
    app.press(TERMINAL);
    take_log();
    assert_eq!(app.press(NOTHING), vec![0]);
    assert_eq!(take_log(), vec!["terminal blur"]);
    assert!(
        app.press(NOTHING).is_empty(),
        "there is no focus left to end"
    );
}

#[test]
fn fr34_5_press_on_a_field_is_left_to_the_renderer() {
    let mut app = App::open();
    app.press(TERMINAL);
    take_log();
    assert!(app.press(FIELD).is_empty());
    assert!(take_log().is_empty());
    let gained = app.field_handler(PropertyKind::OnFocusGained);
    app.send(gained, EventPayload::FocusGained);
    assert_eq!(take_log(), vec!["terminal blur", "field focus"]);
}

#[test]
fn fr34_5_press_out_of_a_field_waits_for_the_field_to_report() {
    let mut app = App::open();
    let terminal = app.key_boxes()[0].0;
    let gained = app.field_handler(PropertyKind::OnFocusGained);
    let typed = app.field_handler(PropertyKind::OnValueChange);
    let lost = app.field_handler(PropertyKind::OnFocusLost);
    app.send(gained, EventPayload::FocusGained);
    app.send(typed, EventPayload::TextChanged("a"));
    take_log();
    assert_eq!(app.press(TERMINAL), vec![terminal]);
    assert!(take_log().is_empty(), "the field still has the focus");
    let (asked, _) = app.send(lost, EventPayload::FocusLost);
    assert!(asked.is_empty(), "the renderer has moved the focus already");
    assert_eq!(
        take_log(),
        vec!["field change", "field blur", "terminal focus"]
    );
}

#[test]
fn fr34_5_press_on_text_or_a_widget_leaves_the_focus_to_the_renderer() {
    for at in [TEXT, WIDGET] {
        let mut app = App::open();
        let terminal = app.key_boxes()[0].0;
        app.press(TERMINAL);
        take_log();
        assert!(
            app.press(at).is_empty(),
            "a request would end what the press at {at:?} began"
        );
        assert_eq!(take_log(), vec!["terminal blur"]);
        assert_eq!(app.press(TERMINAL), vec![terminal]);
    }
}

#[test]
fn fr34_5_press_held_by_the_root_does_not_keep_mouseup_from_a_node() {
    let mut app = App::open();
    app.press(UP);
    let up = app.subscriber(&[PointerKind::Up]);
    app.send(
        up,
        pointer(PointerKind::Up, PointerType::Mouse, (UP.0, UP.1 - 150.0)),
    );
    assert_eq!(take_log(), vec!["up"]);
}

#[test]
fn fr34_5_touch_focuses_when_it_is_lifted_and_not_when_it_moved() {
    let mut app = App::open();
    let terminal = app.key_boxes()[0].0;
    let root = app.root();
    let touch = |kind, at| pointer(kind, PointerType::Touch, at);
    assert!(
        app.send(root, touch(PointerKind::Down, TERMINAL))
            .0
            .is_empty()
    );
    let away = (TERMINAL.0, TERMINAL.1 - 20.0);
    assert!(app.send(root, touch(PointerKind::Up, away)).0.is_empty());
    assert!(
        app.send(root, touch(PointerKind::Down, TERMINAL))
            .0
            .is_empty()
    );
    assert!(
        app.send(root, touch(PointerKind::Cancel, TERMINAL))
            .0
            .is_empty()
    );
    assert!(take_log().is_empty());
    assert!(
        app.send(root, touch(PointerKind::Down, TERMINAL))
            .0
            .is_empty()
    );
    assert_eq!(
        app.send(root, touch(PointerKind::Up, TERMINAL)).0,
        vec![terminal]
    );
    assert_eq!(take_log(), vec!["terminal focus"]);
}
