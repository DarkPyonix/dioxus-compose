//! `LazyRows`: HTML rows handed to the renderer's own lazy list. The renderer is the mock one,
//! so these keep the tree its records describe, ask for ranges as it would and read what
//! the page makes of them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use compose_rust::RangeRequest;
use dioxus_compose::Host;
use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{HtmlConfig, LiteralColours, PlanKey, PlanKind, PlanNode};
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{
    EventPayload, Modifier, PointerKind, PointerType, PropertyKind, WheelDeltaMode, WidgetKind,
    WindowHeightClass, WindowSizeClass,
};
use dioxus_core_macro::{Props, component};
use dioxus_elements::{ScrollBehavior, ScrollLogicalPosition, ScrollToOptions};
use dioxus_hooks::use_signal;
use dioxus_signals::{ReadableExt, WritableExt};

const SHEET: &str = "
html, body { margin: 0; padding: 0; }
.list { height: 100px; }
.row { height: 20px; }
.hit { height: 20px; background-color: rgb(255, 0, 0); }
.badge { position: absolute; top: 0; left: 0; width: 5px; height: 200px; }
.wrap { display: flex; flex-wrap: wrap; }
.cell { width: 100px; height: 20px; }
.wide { overflow-x: auto; overflow-y: hidden; width: 200px; }
";

fn config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![SHEET.to_string()],
        ..HtmlConfig::default()
    }
}

thread_local! {
    static COUNT: Cell<usize> = const { Cell::new(0) };
    static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn heard() -> Vec<String> {
    HEARD.with(|heard| std::mem::take(&mut *heard.borrow_mut()))
}

fn hear(what: String) {
    HEARD.with(|heard| heard.borrow_mut().push(what));
}

#[derive(Debug, Default)]
struct Drawn {
    widget: Option<WidgetKind>,
    text: String,
    key: String,
    numbers: Vec<(PropertyKind, i64)>,
    modifiers: Vec<Modifier>,
    children: Vec<u32>,
    parent: u32,
}

/// The renderer's side: the nodes its records made, and how many records the last call had.
struct Screen {
    host: Host,
    nodes: HashMap<u32, Drawn>,
    created: usize,
    touched: Vec<u32>,
    shown: Vec<(u32, u32, u16, u16, u16)>,
}

impl Screen {
    fn new(app: fn() -> Element) -> Self {
        heard();
        let mut host = Host::html(app, config);
        let bytes = host.rebuild().expect("the first batch encodes").to_vec();
        let mut screen = Screen {
            host,
            nodes: HashMap::new(),
            created: 0,
            touched: Vec::new(),
            shown: Vec::new(),
        };
        screen.apply(&bytes);
        screen
    }

    fn detach(&mut self, node: u32) {
        let parent = self.nodes[&node].parent;
        if let Some(parent) = self.nodes.get_mut(&parent) {
            parent.children.retain(|child| *child != node);
        }
    }

    fn drop_tree(&mut self, node: u32) {
        if let Some(gone) = self.nodes.remove(&node) {
            for child in gone.children {
                self.drop_tree(child);
            }
        }
    }

    fn apply(&mut self, bytes: &[u8]) {
        self.created = 0;
        self.touched.clear();
        self.shown.clear();
        for record in decode_batch(bytes).expect("the batch decodes") {
            match record {
                Mutation::Create { node_id, widget } => {
                    self.created += 1;
                    self.nodes.insert(
                        node_id,
                        Drawn {
                            widget: Some(widget),
                            ..Drawn::default()
                        },
                    );
                }
                Mutation::SetProp {
                    node_id,
                    property,
                    value,
                } => {
                    self.touched.push(node_id);
                    let node = self.nodes.entry(node_id).or_default();
                    match value {
                        PropertyValue::String(text) if property == PropertyKind::Text => {
                            node.text = text.to_string();
                        }
                        PropertyValue::String(text) if property == PropertyKind::ItemKey => {
                            node.key = text.to_string();
                        }
                        PropertyValue::Integer(number) => {
                            node.numbers.retain(|(known, _)| *known != property);
                            node.numbers.push((property, number));
                        }
                        _ => {}
                    }
                }
                Mutation::SetModifier {
                    node_id,
                    index,
                    modifier,
                } => {
                    self.touched.push(node_id);
                    let list = &mut self.nodes.entry(node_id).or_default().modifiers;
                    let index = usize::from(index);
                    if list.len() <= index {
                        list.resize(index + 1, Modifier::Empty);
                    }
                    list[index] = modifier;
                }
                Mutation::Insert {
                    parent_id,
                    node_id,
                    index,
                } => {
                    self.nodes.entry(node_id).or_default().parent = parent_id;
                    let list = &mut self.nodes.entry(parent_id).or_default().children;
                    let index = (index as usize).min(list.len());
                    list.insert(index, node_id);
                }
                Mutation::Move {
                    parent_id,
                    node_id,
                    index,
                } => {
                    self.detach(node_id);
                    self.nodes.entry(node_id).or_default().parent = parent_id;
                    let list = &mut self.nodes.entry(parent_id).or_default().children;
                    let index = (index as usize).min(list.len());
                    list.insert(index, node_id);
                }
                Mutation::Remove { node_id } => {
                    self.detach(node_id);
                    self.drop_tree(node_id);
                }
                Mutation::ScrollIntoView {
                    node_id,
                    target,
                    target_kind,
                    align_y,
                    flags,
                    ..
                } => self
                    .shown
                    .push((node_id, target, target_kind, align_y, flags)),
                _ => {}
            }
        }
    }

    fn send(&mut self, node: u32, handler: u64, payload: EventPayload<'_>) {
        let (bytes, _) = self
            .host
            .dispatch(HostEvent::new(node, handler, payload))
            .expect("the event is dispatched");
        let bytes = bytes.to_vec();
        self.apply(&bytes);
    }

    fn frame(&mut self) {
        let bytes = self
            .host
            .render_frame(0)
            .expect("the frame encodes")
            .to_vec();
        self.apply(&bytes);
    }

    /// The renderer's lazy list. The page has one.
    #[track_caller]
    fn list(&self) -> u32 {
        let lists: Vec<u32> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.widget == Some(WidgetKind::LazyColumn))
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(lists.len(), 1, "one lazy list");
        lists[0]
    }

    #[track_caller]
    fn handler(&self, node: u32, property: PropertyKind) -> u64 {
        self.number(node, property)
            .unwrap_or_else(|| panic!("node {node} has {property:?}")) as u64
    }

    fn number(&self, node: u32, property: PropertyKind) -> Option<i64> {
        self.nodes[&node]
            .numbers
            .iter()
            .find(|(known, _)| *known == property)
            .map(|(_, number)| *number)
    }

    /// The renderer asks for rows, as its list does when it is measured or scrolled.
    fn ask(&mut self, start: u32, count: u32) {
        self.ask_with_focus(start, count, None);
    }

    /// The same while the keyboard focus is in the row `focused`.
    fn ask_with_focus(&mut self, start: u32, count: u32, focused: Option<u32>) {
        let list = self.list();
        let handler = self.handler(list, PropertyKind::OnRangeRequested);
        self.send(
            list,
            handler,
            EventPayload::RangeRequested {
                start,
                count,
                first_visible: start,
                focused,
            },
        );
    }

    /// The renderer reports that `item` is the first row in view, `into` px of it gone.
    fn scrolled_to(&mut self, item: u32, into: f64) {
        let list = self.list();
        let handler = self.handler(list, PropertyKind::OnScrollChanged);
        self.send(
            list,
            handler,
            EventPayload::ScrollChanged {
                item,
                settled: true,
                can_scroll_backward: true,
                can_scroll_forward: true,
                x_px: 0.0,
                y_px: into,
                max_x_px: 0.0,
                max_y_px: -1.0,
                viewport_width_px: 800.0,
                viewport_height_px: 100.0,
            },
        );
    }

    fn rows(&self) -> Vec<u32> {
        self.nodes[&self.list()].children.clone()
    }

    fn keys(&self) -> Vec<String> {
        self.rows()
            .iter()
            .map(|row| self.nodes[row].key.clone())
            .collect()
    }

    /// Where each row is placed in its item and how large it is.
    fn places(&self) -> Vec<((f32, f32), (f32, f32))> {
        self.rows()
            .iter()
            .map(|row| {
                let mut place = ((f32::NAN, f32::NAN), (f32::NAN, f32::NAN));
                for modifier in &self.nodes[row].modifiers {
                    match modifier {
                        Modifier::Offset { x, y } => place.0 = (*x, *y),
                        Modifier::RequiredSize { width, height } => place.1 = (*width, *height),
                        _ => {}
                    }
                }
                place
            })
            .collect()
    }

    /// Every node at or under `node`.
    fn under(&self, node: u32) -> Vec<u32> {
        let mut all = vec![node];
        let mut at = 0;
        while at < all.len() {
            all.extend(self.nodes[&all[at]].children.iter().copied());
            at += 1;
        }
        all
    }

    fn text_under(&self, node: u32) -> String {
        self.under(node)
            .iter()
            .map(|id| self.nodes[id].text.as_str())
            .collect()
    }

    /// Clicks the box that holds just `label`.
    #[track_caller]
    fn click(&mut self, label: &str) {
        let labelled: Vec<u32> = self
            .nodes
            .keys()
            .copied()
            .filter(|id| self.text_under(*id) == label)
            .collect();
        let (node, handler) = labelled
            .iter()
            .find_map(|id| self.clicks_of(*id))
            .expect("the label takes clicks");
        self.send(node, handler, EventPayload::Clicked);
    }

    /// `node` and its click handler, if it takes clicks.
    fn clicks_of(&self, node: u32) -> Option<(u32, u64)> {
        self.nodes[&node]
            .modifiers
            .iter()
            .find_map(|modifier| match modifier {
                Modifier::Clickable { handler_id } => Some((node, *handler_id)),
                _ => None,
            })
    }

    /// The clickable node under `node` and its handler.
    #[track_caller]
    fn clickable_under(&self, node: u32) -> (u32, u64) {
        self.under(node)
            .iter()
            .find_map(|id| self.clicks_of(*id))
            .expect("the row takes clicks")
    }
}

fn plain() -> Element {
    rsx! {
        LazyRows {
            id: "list",
            class: "list",
            count: COUNT.get(),
            row: |index: usize| rsx! { div { class: "row", "row {index}" } },
        }
    }
}

/// How much of everything there is for a list of `count` rows of which 12 were asked for.
fn work(count: usize) -> (usize, usize, usize, usize) {
    COUNT.set(count);
    let mut screen = Screen::new(plain);
    screen.ask(40, 12);
    let records = screen.created;
    let drawn = screen.nodes.len();

    let mut dom = HtmlDom::with_config(plain, config());
    let list = dom.element_by_id("list").expect("the list");
    dom.range_requested(list, RangeRequest::new(40, 12, 40, None));
    dom.render();
    dom.layout(800.0, 600.0, 1.0);
    let boxes = dom.display_list().expect("laid out").entries.len();
    let nodes = dom.document().tree().iter().count();
    (records, drawn, boxes, nodes)
}

#[test]
fn fr34_6_rows_outside_the_range_cost_nothing() {
    assert_eq!(
        work(100),
        work(10_000),
        "the nodes a range creates and the renderer holds, the boxes laid out, the DOM nodes"
    );
    COUNT.set(10_000);
    let mut screen = Screen::new(plain);
    assert!(
        screen.rows().is_empty(),
        "no row exists before the renderer asks"
    );
    let list = screen.list();
    assert_eq!(
        screen.number(list, PropertyKind::ItemCount),
        Some(10_000),
        "the renderer knows how long the list is"
    );
    screen.ask(500, 24);
    assert_eq!(screen.rows().len(), 24, "exactly the rows asked for");
    assert_eq!(screen.keys()[0], "500");
    assert_eq!(screen.text_under(screen.rows()[0]), "row 500");
    let held = screen.nodes.len();
    screen.ask(9_000, 24);
    assert_eq!(screen.nodes.len(), held, "the rows left behind are gone");
}

#[test]
fn fr34_6_the_range_is_kept_inside_the_list() {
    COUNT.set(5);
    let mut screen = Screen::new(plain);
    screen.ask(3, 24);
    assert_eq!(screen.keys(), ["3", "4"]);
    screen.ask(50, 24);
    assert!(screen.rows().is_empty());
}

#[test]
fn fr34_6_rows_in_both_ranges_are_kept_as_they_are() {
    COUNT.set(1_000);
    let mut screen = Screen::new(plain);
    screen.ask(10, 6);
    let before = screen.rows();
    screen.ask(13, 6);
    assert_eq!(screen.keys(), ["13", "14", "15", "16", "17", "18"]);
    let after = screen.rows();
    assert_eq!(
        after[..3],
        before[3..],
        "the rows in both are the same nodes"
    );
    for kept in &after[..3] {
        for node in screen.under(*kept) {
            assert!(
                !screen.touched.contains(&node),
                "a row that stays is sent nothing, though CSS laid it out elsewhere"
            );
        }
    }
    assert!(!screen.nodes.contains_key(&before[0]));
}

fn uneven() -> Element {
    rsx! {
        LazyRows {
            class: "list",
            count: 100,
            row: |index: usize| {
                let height = 10 * (index % 3 + 1);
                rsx! { div { style: "height: {height}px; margin: 4px 0" } }
            },
        }
    }
}

#[test]
fn fr34_6_each_row_is_as_tall_as_css_makes_it() {
    let mut screen = Screen::new(uneven);
    screen.ask(0, 4);
    assert_eq!(
        screen.places(),
        [18.0, 28.0, 38.0, 18.0].map(|height| ((0.0, 0.0), (800.0, height))),
        "the list stacks the rows, so each is at the top of its own item, and the margins \
         of its content are part of its height"
    );
}

#[component]
fn Counter(index: usize) -> Element {
    let mut presses = use_signal(|| 0);
    dioxus_core::use_drop(move || hear(format!("gone {index}")));
    rsx! {
        div {
            class: "hit",
            onclick: move |_| {
                presses += 1;
                hear(format!("press {index}"));
            },
            "{index}:{presses}"
        }
    }
}

fn counters() -> Element {
    rsx! {
        LazyRows {
            class: "list",
            count: 1_000,
            row: |index: usize| rsx! { Counter { index } },
        }
    }
}

#[test]
fn fr34_6_a_row_keeps_its_state_and_handlers_while_it_is_in_range() {
    let mut screen = Screen::new(counters);
    screen.ask(0, 5);
    let (node, handler) = screen.clickable_under(screen.rows()[4]);
    screen.send(node, handler, EventPayload::Clicked);
    assert_eq!(heard(), ["press 4"]);
    assert_eq!(screen.text_under(screen.rows()[4]), "4:1");

    screen.ask(3, 5);
    let mut gone = heard();
    gone.sort();
    assert_eq!(gone, ["gone 0", "gone 1", "gone 2"]);
    assert_eq!(
        screen.text_under(screen.rows()[1]),
        "4:1",
        "its state stays"
    );
    assert_eq!(screen.clickable_under(screen.rows()[1]), (node, handler));
    screen.send(node, handler, EventPayload::Clicked);
    assert_eq!(heard(), ["press 4"]);

    screen.ask(100, 5);
    assert_eq!(heard().len(), 5, "every row of the old range is gone");
    // The renderer may still send a click it took before it heard of the new range.
    let _ = screen
        .host
        .dispatch(HostEvent::new(node, handler, EventPayload::Clicked));
    assert!(heard().is_empty(), "the handler went with its row");

    screen.ask(3, 5);
    assert_eq!(
        screen.text_under(screen.rows()[1]),
        "4:0",
        "a row that comes back starts again"
    );
}

fn named() -> Element {
    let mut rows = use_signal(|| (0..100).collect::<Vec<u32>>());
    rsx! {
        div {
            class: "hit",
            onclick: move |_| {
                // One row added above, one taken from the middle.
                let mut rows = rows.write();
                rows.insert(0, 1_000);
                rows.retain(|name| *name != 2);
            },
            "edit"
        }
        div { class: "hit", onclick: move |_| rows.write().truncate(97), "cut" }
        div { class: "hit", onclick: move |_| rows.write().insert(0, 2_000), "add" }
        LazyRows {
            class: "list",
            count: rows.read().len(),
            key_of: move |index: usize| format!("line-{}", rows.read()[index]),
            row: move |index: usize| {
                let name = rows.read()[index];
                rsx! { div { class: "row", "line {name}" } }
            },
        }
    }
}

#[test]
fn fr34_6_rows_keep_their_key_when_the_list_changes() {
    let mut screen = Screen::new(named);
    screen.ask(0, 4);
    assert_eq!(screen.keys(), ["line-0", "line-1", "line-2", "line-3"]);
    let before = screen.rows();
    screen.click("edit");
    assert_eq!(screen.keys(), ["line-1000", "line-0", "line-1", "line-3"]);
    let after = screen.rows();
    assert_eq!(
        after[1..],
        [before[0], before[1], before[3]],
        "a row is the same node at its new place"
    );
    assert!(!screen.nodes.contains_key(&before[2]), "the removed row");
}

#[test]
fn fr34_6_a_shorter_list_drops_the_rows_past_its_end() {
    let mut screen = Screen::new(named);
    screen.ask(95, 5);
    assert_eq!(screen.rows().len(), 5);
    screen.click("cut");
    assert_eq!(screen.keys(), ["line-95", "line-96"]);
    let list = screen.list();
    assert_eq!(screen.number(list, PropertyKind::ItemCount), Some(97));
}

/// Where the renderer puts each row: its place in the whole list.
fn indices(screen: &Screen) -> Vec<Option<i64>> {
    screen
        .rows()
        .iter()
        .map(|row| screen.number(*row, PropertyKind::ItemIndex))
        .collect()
}

#[test]
fn fr34_6_a_row_added_above_the_view_moves_the_range() {
    let mut screen = Screen::new(named);
    screen.ask(50, 4);
    assert_eq!(indices(&screen), [50, 51, 52, 53].map(Some));
    let before = screen.rows();
    screen.click("add");
    assert_eq!(indices(&screen), [51, 52, 53, 54].map(Some));
    assert_eq!(screen.rows(), before, "the same rows are in view");
}

#[test]
fn fr34_6_the_row_with_the_focus_stays_out_of_range() {
    COUNT.set(1_000);
    let mut screen = Screen::new(plain);
    screen.ask(0, 10);
    let focused = screen.rows()[3];
    screen.ask_with_focus(500, 10, Some(3));
    assert_eq!(screen.rows().len(), 11, "one row more than asked for");
    assert_eq!(screen.rows()[0], focused, "the same node");
    assert_eq!(indices(&screen)[..2], [Some(3), Some(500)]);
    screen.ask(500, 10);
    assert!(!screen.nodes.contains_key(&focused), "the focus left it");
}

fn wrapping() -> Element {
    rsx! {
        LazyRows {
            class: "list",
            count: 1_000,
            row: |_: usize| rsx! {
                div { class: "wrap",
                    for cell in 0..6 {
                        div { key: "{cell}", class: "cell" }
                    }
                }
            },
        }
    }
}

#[test]
fn fr34_6_a_narrower_window_lays_the_rows_out_again() {
    let mut screen = Screen::new(wrapping);
    screen.ask(20, 3);
    let rows = screen.rows();
    assert_eq!(screen.places()[0].1, (800.0, 20.0), "six cells on a line");
    screen.send(
        0,
        0,
        EventPayload::WindowSizeChanged {
            width_dp: 300.0,
            height_dp: 600.0,
            class: WindowSizeClass::from_width_dp(300.0),
            height_class: WindowHeightClass::from_height_dp(600.0),
            safe_area_leading: 0.0,
            safe_area_top: 0.0,
            safe_area_trailing: 0.0,
            safe_area_bottom: 0.0,
        },
    );
    assert_eq!(screen.rows(), rows, "the same rows");
    for (_, size) in screen.places() {
        assert_eq!(size, (300.0, 40.0), "three cells on a line");
    }
}

fn overlapping() -> Element {
    rsx! {
        LazyRows {
            class: "list",
            count: 100,
            row: |_: usize| rsx! {
                div { class: "row", style: "position: relative",
                    div { class: "badge", style: "z-index: 3; background-color: rgb(0, 0, 255)" }
                    div { class: "hit" }
                }
            },
        }
    }
}

/// A box that overlaps the rows painted after its own would elsewhere move out to an ancestor.
/// The renderer takes every child of the list for a row, and a row takes what is in it along.
#[test]
fn fr34_6_what_is_in_a_row_stays_in_it() {
    let mut screen = Screen::new(overlapping);
    screen.ask(0, 4);
    assert_eq!(screen.keys(), ["0", "1", "2", "3"]);
    let sizes: Vec<usize> = screen
        .rows()
        .iter()
        .map(|row| screen.under(*row).len())
        .collect();
    assert!(
        sizes.iter().all(|size| *size == sizes[0] && *size >= 3),
        "every row holds its own boxes: {sizes:?}"
    );
}

fn stateful() -> Element {
    let state = use_lazy_rows_state();
    dioxus_core::use_hook(|| {
        state.scroll_to_row(
            700,
            ScrollToOptions {
                behavior: ScrollBehavior::Instant,
                vertical: ScrollLogicalPosition::Center,
                horizontal: ScrollLogicalPosition::Nearest,
            },
        );
    });
    rsx! {
        div {
            class: "hit",
            onclick: move |_| state.scroll_to_row(40, ScrollToOptions::default()),
            "go"
        }
        LazyRows {
            class: "list",
            count: 1_000,
            state,
            row: |index: usize| rsx! { div { class: "row", "{index}" } },
        }
    }
}

const ITEM: u16 = 2;
const CENTER: u16 = 2;
const NEAREST: u16 = 4;

#[test]
fn fr34_6_scroll_to_row_names_a_row_that_does_not_exist() {
    let mut screen = Screen::new(stateful);
    let list = screen.list();
    assert_eq!(
        screen.shown,
        [(list, 700, ITEM, CENTER, 0)],
        "asked before the list was drawn, sent with it"
    );
    screen.click("go");
    let mut shown = screen.shown.clone();
    screen.frame();
    shown.append(&mut screen.shown);
    assert_eq!(shown, [(list, 40, ITEM, NEAREST, 1)]);
    screen.frame();
    assert!(screen.shown.is_empty(), "asked once, written once");
}

fn closed_and_opened() -> Element {
    let rows = use_lazy_rows_state();
    let mut open = use_signal(|| true);
    rsx! {
        div { class: "hit", onclick: move |_| open.toggle(), "toggle" }
        div {
            class: "hit",
            onclick: move |_| rows.scroll_to_row(40, ScrollToOptions::default()),
            "go"
        }
        if open() {
            LazyRows {
                class: "list",
                count: 1_000,
                state: rows,
                row: |index: usize| rsx! { div { class: "row", "{index}" } },
            }
        }
    }
}

#[test]
fn fr34_6_scroll_to_row_waits_for_the_next_list_when_the_list_is_gone() {
    let mut screen = Screen::new(closed_and_opened);
    screen.click("toggle");
    screen.frame();
    screen.click("go");
    screen.frame();
    assert!(screen.shown.is_empty(), "there is no list to move");
    screen.click("toggle");
    let mut shown = screen.shown.clone();
    screen.frame();
    shown.append(&mut screen.shown);
    let list = screen.list();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!((shown[0].0, shown[0].1), (list, 40));
}

fn sideways() -> Element {
    rsx! {
        div { class: "wide",
            LazyRows {
                class: "list",
                style: "width: 900px",
                count: 1_000,
                row: |index: usize| rsx! { div { class: "row", "{index}" } },
            }
        }
    }
}

#[test]
fn fr34_6_rows_scroll_sideways_together_in_an_outer_element() {
    let mut screen = Screen::new(sideways);
    screen.ask(0, 3);
    let mut above = screen.list();
    let mut kinds = Vec::new();
    while let Some(node) = screen.nodes.get(&screen.nodes[&above].parent) {
        kinds.extend(node.widget);
        above = screen.nodes[&above].parent;
    }
    assert!(
        kinds.contains(&WidgetKind::ScrollRow),
        "the whole list is in one sideways scroll: {kinds:?}"
    );
    for (_, size) in screen.places() {
        assert_eq!(size, (900.0, 20.0), "a row is as wide as the list");
    }
}

fn pressed_rows() -> Element {
    rsx! {
        LazyRows {
            class: "list",
            count: 1_000,
            row: |index: usize| rsx! {
                div { class: "hit", onmousedown: move |_| hear(format!("down {index}")) }
            },
        }
    }
}

/// Presses and lets go of the mouse in the row `at` of those that exist, 5px into it. The page
/// drops a report from a box that is not on top where the pointer is, and the list cuts its
/// rows, so the press arrives only if the page knows where the rows are drawn.
fn press(screen: &mut Screen, at: usize) {
    let (node, handler) = screen
        .under(screen.rows()[at])
        .iter()
        .find_map(|id| {
            let handler = screen.number(*id, PropertyKind::OnPointer)?;
            Some((*id, handler as u64))
        })
        .expect("the row listens for the pointer");
    for kind in [PointerKind::Down, PointerKind::Up] {
        screen.send(
            node,
            handler,
            EventPayload::Pointer {
                kind,
                pointer_id: 1,
                pointer_type: PointerType::Mouse,
                x: 5.0,
                y: 5.0,
                buttons: u32::from(kind == PointerKind::Down),
                button: 1,
                modifiers: 0,
                click_count: 1,
                delta_x: 0.0,
                delta_y: 0.0,
                delta_mode: WheelDeltaMode::Pixel,
                timestamp_nanos: 0,
            },
        );
    }
}

#[test]
fn fr34_6_a_press_finds_the_row_where_the_list_has_scrolled() {
    let mut screen = Screen::new(pressed_rows);
    screen.ask(496, 13);
    screen.scrolled_to(500, 5.0);
    press(&mut screen, 5);
    assert_eq!(heard(), ["down 501"]);

    // More rows above the one in view: nothing moved on screen, so nothing is reported.
    screen.ask(480, 40);
    press(&mut screen, 23);
    assert_eq!(heard(), ["down 503"]);
}

/// The plan, read without a Host: the list and its rows are kinds of their own.
#[test]
fn fr34_6_the_plan_has_a_lazy_column() {
    COUNT.set(42);
    let mut dom = HtmlDom::with_config(plain, config());
    dom.layout(800.0, 600.0, 1.0);
    let plan = dom.plan(&mut LiteralColours).expect("a plan");
    fn find(node: &PlanNode) -> Option<&PlanNode> {
        if matches!(node.kind, PlanKind::LazyColumn { .. }) {
            return Some(node);
        }
        node.children.iter().find_map(find)
    }
    let list = find(&plan.root).expect("a lazy column");
    assert_eq!(list.kind, PlanKind::LazyColumn { count: 42 });
    assert!(matches!(list.key, PlanKey::ScrollColumn(_)));
    assert!(list.children.is_empty());
}
