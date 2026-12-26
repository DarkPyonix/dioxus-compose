//! A box that cuts its content (`overflow: hidden`, or a panel of its own) inside a container
//! that is scrolled. What it cuts at moves with the scroll, so what is inside it is still found
//! where it is drawn, and nowhere else.

use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{HtmlConfig, HtmlDom, ScrollPosition};

const SHEET: &str = "
html, body { margin: 0; padding: 0; }
#panel, #outer, #inner { width: 200px; height: 100px; overflow: auto; }
.row { height: 20px; overflow: hidden; }
.button { width: 40px; height: 20px; background-color: rgb(0, 0, 255); }
#head { height: 40px; }
#tail { height: 100px; }
.line { height: 20px; background-color: rgb(0, 0, 255); }
";

/// Ten rows of 20 pixels, each cutting its content, in a panel that shows five.
fn rows() -> Element {
    rsx! {
        div { id: "panel",
            for index in 0..10 {
                div { class: "row",
                    div { id: "button{index}", class: "button" }
                }
            }
        }
    }
}

/// A panel of ten lines, 40 pixels down a panel that scrolls too.
fn nested() -> Element {
    rsx! {
        div { id: "outer",
            div { id: "head" }
            div { id: "inner",
                for index in 0..10 {
                    div { id: "line{index}", class: "line" }
                }
            }
            div { id: "tail" }
        }
    }
}

fn load(page: fn() -> Element) -> HtmlDom {
    let mut dom = HtmlDom::with_config(
        page,
        HtmlConfig {
            stylesheets: vec![SHEET.to_string()],
            ..HtmlConfig::default()
        },
    );
    dom.layout(400.0, 300.0, 1.0);
    dom
}

/// Scrolls `id`, which shows 100 pixels of `height`, down by `y`.
fn scroll(dom: &mut HtmlDom, id: &str, y: f64, height: f64) {
    let node = dom.element_by_id(id).expect("the container");
    dom.scroll_changed(
        node,
        ScrollPosition {
            x: 0.0,
            y,
            scroll_width: 200.0,
            scroll_height: height,
            client_width: 200.0,
            client_height: 100.0,
        },
    );
    dom.layout(400.0, 300.0, 1.0);
}

/// The row cuts at its own box, which has moved up with the panel's content.
#[test]
fn fr34_5_a_button_in_a_row_that_cuts_its_content_is_found_after_a_scroll() {
    let mut dom = load(rows);
    let button = |dom: &HtmlDom, index: usize| dom.element_by_id(&format!("button{index}"));
    assert_eq!(
        dom.hit_test(10.0, 50.0),
        button(&dom, 2),
        "nothing scrolled"
    );

    scroll(&mut dom, "panel", 40.0, 200.0);
    assert_eq!(
        dom.hit_test(10.0, 50.0),
        button(&dom, 4),
        "a row that was in view before"
    );
    assert_eq!(
        dom.hit_test(10.0, 90.0),
        button(&dom, 6),
        "a row that was below the edge"
    );
}

/// The inner panel's lower part is below the outer panel's edge until the outer one is scrolled.
#[test]
fn fr34_5_the_part_of_an_inner_panel_scrolled_into_view_is_found() {
    let mut dom = load(nested);
    let line = |dom: &HtmlDom, index: usize| dom.element_by_id(&format!("line{index}"));
    assert_eq!(dom.hit_test(50.0, 90.0), line(&dom, 2), "nothing scrolled");

    scroll(&mut dom, "outer", 30.0, 240.0);
    assert_eq!(
        dom.hit_test(50.0, 60.0),
        line(&dom, 2),
        "the part in view before"
    );
    assert_eq!(
        dom.hit_test(50.0, 90.0),
        line(&dom, 4),
        "the part that came into view"
    );
}

/// What a scroll has moved past the panel's edge is not found outside it.
#[test]
fn fr34_5_a_line_scrolled_past_the_edge_is_not_found_there() {
    let mut dom = load(rows);
    scroll(&mut dom, "panel", 40.0, 200.0);
    let below = dom.hit_test(10.0, 110.0);
    for index in 0..10 {
        let button = dom.element_by_id(&format!("button{index}"));
        assert_ne!(below, button, "button {index} is under the panel's edge");
    }
}
