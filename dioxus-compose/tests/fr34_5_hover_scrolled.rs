//! `:hover` and pointer listeners in a container that is scrolled. The renderer reports a
//! pointer in the space of the node it is for: for the page itself that is the window, where
//! a scrolled row is drawn higher than it was laid out, and for the row it is the row's own
//! box. Both have to find the row that is under the pointer on the screen.

use std::cell::RefCell;

use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{
    HtmlConfig, HtmlDom, NodeId, PointerInput, PointerKind, PointerType, ScrollPosition,
};

thread_local! {
    static ENTERED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Ten rows of 20 pixels in a panel that shows five of them.
const SHEET: &str = "
html, body { margin: 0; padding: 0; }
#panel { width: 200px; height: 100px; overflow: auto; }
.row { height: 20px; background-color: rgb(0, 0, 255); }
.row:hover { background-color: rgb(255, 0, 0); }
";

fn page() -> Element {
    rsx! {
        div { id: "panel",
            for index in 0..10 {
                div {
                    id: "row{index}",
                    class: "row",
                    onmouseenter: move |_| ENTERED.with(|seen| seen.borrow_mut().push(index)),
                }
            }
        }
    }
}

/// The page with its panel scrolled by `y`.
fn scrolled(y: f64) -> HtmlDom {
    let mut dom = HtmlDom::with_config(
        page,
        HtmlConfig {
            stylesheets: vec![SHEET.to_string()],
            ..HtmlConfig::default()
        },
    );
    dom.layout(400.0, 300.0, 1.0);
    let panel = dom.element_by_id("panel").expect("the panel");
    dom.scroll_changed(
        panel,
        ScrollPosition {
            x: 0.0,
            y,
            scroll_width: 200.0,
            scroll_height: 200.0,
            client_width: 200.0,
            client_height: 100.0,
        },
    );
    dom.layout(400.0, 300.0, 1.0);
    ENTERED.with(|seen| seen.borrow_mut().clear());
    dom
}

/// The rows that match `:hover`.
fn hovered(dom: &HtmlDom) -> Vec<usize> {
    (0..10)
        .filter(|index| {
            let row = dom.element_by_id(&format!("row{index}")).expect("a row");
            dom.is_hovered(row)
        })
        .collect()
}

/// The one node that hears moves: the rows here listen for the pointer coming in only.
fn root_node(dom: &HtmlDom) -> NodeId {
    dom.pointer_subscriptions()
        .iter()
        .find(|subscription| subscription.kinds & PointerKind::Move.bit() != 0)
        .expect("a page with `:hover` hears moves")
        .node
}

/// What the page's root hears.
fn root(dom: &mut HtmlDom, kind: PointerKind, x: f32, y: f32) {
    let root = root_node(dom);
    let input = match kind {
        PointerKind::Down => PointerInput::press(x, y, 1, 1),
        PointerKind::Up => PointerInput::release(x, y, 1, 1),
        _ => PointerInput::new(kind, x, y),
    };
    dom.pointer_event(root, &input);
}

/// At 50 pixels down the window is row 2 while nothing is scrolled, and row 4 once the panel
/// has moved up by two rows.
#[test]
fn fr34_5_the_row_under_the_pointer_is_hovered_in_a_scrolled_panel() {
    let mut dom = scrolled(0.0);
    root(&mut dom, PointerKind::Move, 50.0, 50.0);
    assert_eq!(hovered(&dom), [2], "nothing scrolled");

    let mut dom = scrolled(40.0);
    root(&mut dom, PointerKind::Move, 50.0, 50.0);
    assert_eq!(hovered(&dom), [4], "scrolled by two rows");
    root(&mut dom, PointerKind::Move, 50.0, 70.0);
    assert_eq!(hovered(&dom), [5], "the next row");
}

/// A press on a row sets `:hover` as well, and leaves it on the row that was pressed.
#[test]
fn fr34_5_a_press_in_a_scrolled_panel_hovers_the_pressed_row() {
    let mut dom = scrolled(40.0);
    root(&mut dom, PointerKind::Down, 50.0, 50.0);
    assert_eq!(hovered(&dom), [4], "while it is held");
    root(&mut dom, PointerKind::Up, 50.0, 50.0);
    assert_eq!(hovered(&dom), [4], "after it");
}

/// Row 7 is below the panel's edge until the panel is scrolled. Its own report says where in
/// the row the pointer is, whatever the panel's scroll.
#[test]
fn fr34_5_a_row_scrolled_into_view_hears_the_pointer() {
    let mut dom = scrolled(60.0);
    let row = dom.element_by_id("row7").expect("row 7");
    dom.pointer_event(row, &PointerInput::new(PointerKind::Enter, 50.0, 10.0));
    assert_eq!(ENTERED.with(|seen| seen.borrow().clone()), [7]);
    assert_eq!(hovered(&dom), [7]);
}

/// A panel of ten rows inside a panel that scrolls too, 40 pixels below its top, and a strip
/// of ten columns of 40 pixels that shows two and a half of them.
const NESTED_SHEET: &str = "
html, body { margin: 0; padding: 0; }
#outer, #inner { width: 200px; height: 100px; overflow: auto; }
#head { height: 40px; }
#tail { height: 100px; }
.row { height: 20px; background-color: rgb(0, 0, 255); }
.row:hover { background-color: rgb(255, 0, 0); }
#strip { display: flex; width: 100px; height: 50px; overflow: auto; }
.column { flex: none; width: 40px; height: 50px; background-color: rgb(0, 0, 255); }
.column:hover { background-color: rgb(255, 0, 0); }
";

fn nested_page() -> Element {
    rsx! {
        div { id: "outer",
            div { id: "head" }
            div { id: "inner",
                for index in 0..10 {
                    div { id: "row{index}", class: "row" }
                }
            }
            div { id: "tail" }
        }
    }
}

fn strip_page() -> Element {
    rsx! {
        div { id: "strip",
            for index in 0..10 {
                div { id: "column{index}", class: "column" }
            }
        }
    }
}

fn load(page: fn() -> Element) -> HtmlDom {
    let mut dom = HtmlDom::with_config(
        page,
        HtmlConfig {
            stylesheets: vec![NESTED_SHEET.to_string()],
            ..HtmlConfig::default()
        },
    );
    dom.layout(400.0, 300.0, 1.0);
    dom
}

fn scroll(dom: &mut HtmlDom, id: &str, offset: (f64, f64), content: (f64, f64), view: (f64, f64)) {
    let node = dom.element_by_id(id).expect("the container");
    dom.scroll_changed(
        node,
        ScrollPosition {
            x: offset.0,
            y: offset.1,
            scroll_width: content.0,
            scroll_height: content.1,
            client_width: view.0,
            client_height: view.1,
        },
    );
    dom.layout(400.0, 300.0, 1.0);
}

/// 55 pixels down the window is 125 down the two contents once the outer panel has moved by 30
/// and the inner one by 40, which is row 4: the inner panel starts at 40. With either scroll
/// left out it would be row 2, and with both left out, row 0.
#[test]
fn fr34_5_both_scrolls_count_in_a_scrolled_panel_inside_another() {
    let nested = || {
        let mut dom = load(nested_page);
        scroll(
            &mut dom,
            "outer",
            (0.0, 30.0),
            (200.0, 240.0),
            (200.0, 100.0),
        );
        scroll(
            &mut dom,
            "inner",
            (0.0, 40.0),
            (200.0, 200.0),
            (200.0, 100.0),
        );
        dom
    };
    let mut dom = nested();
    root(&mut dom, PointerKind::Move, 50.0, 55.0);
    assert_eq!(hovered(&dom), [4], "heard by the page");

    let mut dom = nested();
    root(&mut dom, PointerKind::Down, 50.0, 55.0);
    root(&mut dom, PointerKind::Up, 50.0, 55.0);
    assert_eq!(hovered(&dom), [4], "after a press");
}

/// 50 pixels in is column 1 of the strip, and column 3 once it has moved left by two columns.
#[test]
fn fr34_5_a_sideways_scroll_counts_as_well() {
    let columns = |dom: &HtmlDom| -> Vec<usize> {
        (0..10)
            .filter(|index| {
                let column = dom.element_by_id(&format!("column{index}"));
                dom.is_hovered(column.expect("a column"))
            })
            .collect()
    };
    let mut dom = load(strip_page);
    root(&mut dom, PointerKind::Move, 50.0, 25.0);
    assert_eq!(columns(&dom), [1], "nothing scrolled");
    scroll(&mut dom, "strip", (80.0, 0.0), (400.0, 50.0), (100.0, 50.0));
    root(&mut dom, PointerKind::Move, 50.0, 25.0);
    assert_eq!(columns(&dom), [3], "scrolled by two columns");
}

/// Where the panel's content of ten rows is.
fn panel_at(dom: &mut HtmlDom, y: f64) {
    scroll(dom, "panel", (0.0, y), (200.0, 200.0), (200.0, 100.0));
}

/// The wheel turns over a pointer that rests: no report of the pointer follows, and the row
/// that is under it now is the one that is hovered.
#[test]
fn fr34_5_a_scroll_under_a_resting_pointer_moves_the_hover() {
    let mut dom = scrolled(0.0);
    root(&mut dom, PointerKind::Move, 50.0, 50.0);
    assert_eq!(hovered(&dom), [2], "nothing scrolled");
    dom.layout(400.0, 300.0, 1.0);
    dom.take_pointer_restyle();

    let panel = dom.element_by_id("panel").expect("the panel");
    let two_rows_down = ScrollPosition {
        x: 0.0,
        y: 40.0,
        scroll_width: 200.0,
        scroll_height: 200.0,
        client_width: 200.0,
        client_height: 100.0,
    };
    dom.scroll_changed(panel, two_rows_down);
    assert_eq!(hovered(&dom), [4], "scrolled by two rows");
    assert!(
        dom.take_pointer_restyle(),
        "a frame is asked for to show it"
    );
    dom.layout(400.0, 300.0, 1.0);

    dom.scroll_changed(panel, two_rows_down);
    assert!(
        !dom.take_pointer_restyle(),
        "the same place again asks for nothing"
    );

    panel_at(&mut dom, 0.0);
    assert_eq!(hovered(&dom), [2], "and back");
}

/// A pointer that has left the page is over nothing, whatever scrolls.
#[test]
fn fr34_5_a_scroll_after_the_pointer_left_hovers_nothing() {
    let mut dom = scrolled(0.0);
    root(&mut dom, PointerKind::Move, 50.0, 50.0);
    root(&mut dom, PointerKind::Leave, 50.0, -10.0);
    assert_eq!(hovered(&dom), [0; 0], "it left");
    panel_at(&mut dom, 40.0);
    assert_eq!(hovered(&dom), [0; 0], "after the scroll");
}

/// While a button is held the pointer belongs to the row that took the press. The release
/// gives `:hover` to the row that is there by then.
#[test]
fn fr34_5_a_scroll_during_a_press_waits_for_the_release() {
    let mut dom = scrolled(0.0);
    root(&mut dom, PointerKind::Down, 50.0, 50.0);
    panel_at(&mut dom, 40.0);
    assert_eq!(hovered(&dom), [2], "while it is held");
    root(&mut dom, PointerKind::Up, 50.0, 50.0);
    assert_eq!(hovered(&dom), [4], "after it");
    panel_at(&mut dom, 60.0);
    assert_eq!(hovered(&dom), [5], "and the next scroll moves it again");
}

/// A finger that was lifted is over nothing, so a list that glides on does not light up the
/// rows that pass where it was.
#[test]
fn fr34_5_a_scroll_does_not_follow_a_lifted_finger() {
    let mut dom = scrolled(0.0);
    let node = root_node(&dom);
    let finger = |input: PointerInput| PointerInput {
        pointer_type: PointerType::Touch,
        ..input
    };
    dom.pointer_event(node, &finger(PointerInput::press(50.0, 50.0, 1, 1)));
    dom.pointer_event(node, &finger(PointerInput::release(50.0, 50.0, 1, 1)));
    let before = hovered(&dom);
    panel_at(&mut dom, 40.0);
    assert_eq!(hovered(&dom), before);
}

/// A header that sticks to the top of its panel stays hovered while the rows pass under it.
#[test]
fn fr34_5_a_sticky_header_stays_hovered_while_rows_pass_under_it() {
    fn page() -> Element {
        rsx! {
            div { id: "panel",
                div { id: "row0", class: "row", style: "position: sticky; top: 0px" }
                for index in 1..10 {
                    div { id: "row{index}", class: "row" }
                }
            }
        }
    }
    let mut dom = HtmlDom::with_config(
        page,
        HtmlConfig {
            stylesheets: vec![SHEET.to_string()],
            ..HtmlConfig::default()
        },
    );
    dom.layout(400.0, 300.0, 1.0);
    root(&mut dom, PointerKind::Move, 50.0, 10.0);
    assert_eq!(hovered(&dom), [0], "on the header");
    panel_at(&mut dom, 40.0);
    assert_eq!(hovered(&dom), [0], "still on it");
}
