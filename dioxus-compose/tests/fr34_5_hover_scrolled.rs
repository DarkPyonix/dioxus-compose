//! `:hover` and pointer listeners in a container that is scrolled. The renderer reports a
//! pointer in the space of the node it is for: for the page itself that is the window, where
//! a scrolled row is drawn higher than it was laid out, and for the row it is the row's own
//! box. Both have to find the row that is under the pointer on the screen.

use std::cell::RefCell;

use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{HtmlConfig, HtmlDom, PointerInput, PointerKind, ScrollPosition};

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

/// What the page's root hears.
fn root(dom: &mut HtmlDom, kind: PointerKind, x: f32, y: f32) {
    // The one node that hears moves: the rows here listen for the pointer coming in only.
    let root = dom
        .pointer_subscriptions()
        .iter()
        .find(|subscription| subscription.kinds & PointerKind::Move.bit() != 0)
        .expect("a page with `:hover` hears moves")
        .node;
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
