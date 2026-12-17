//! A stylesheet that changes in the same frame as a non-inherited style on a parent still
//! reaches that parent's children.
//!
//! The incremental restyle once kept the children of a node whose non-inherited style had
//! changed out of the cascade, because only the node itself needed new values. When a
//! stylesheet changed in that frame as well, the children missed the new sheet and kept the
//! values they had. Both ways a sheet changes are covered: an author sheet written again
//! (the application's sheet, which the reduced-motion setting rewrites) and a `<style>` element the page inserts.

use std::cell::Cell;

use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{HtmlConfig, HtmlDom, Rect};
use dioxus_core::ScopeId;

thread_local! {
    /// Whether the parent has its wider left padding.
    static PADDED: Cell<bool> = const { Cell::new(false) };
    /// Whether the page carries the second `<style>` element.
    static EXTRA_SHEET: Cell<bool> = const { Cell::new(false) };
}

const CSS: &str = "
    html, body { margin: 0; }
    #parent { display: flex; }
    .child { width: 20px; height: 20px; }
    @media (prefers-reduced-motion: reduce) { .child { width: 50px; } }
";

const EXTRA: &str = ".child { height: 40px; }";

fn page() -> Element {
    let padding = if PADDED.with(Cell::get) { 30 } else { 10 };
    let extra = EXTRA_SHEET.with(Cell::get);
    rsx! {
        if extra {
            style { "{EXTRA}" }
        }
        div { id: "parent", style: "padding-left: {padding}px;",
            div { id: "first", class: "child" }
            div { id: "second", class: "child" }
        }
    }
}

fn rect_of(dom: &mut HtmlDom, id: &str) -> Rect {
    let node = dom.element_by_id(id).unwrap_or_else(|| panic!("no #{id}"));
    dom.display_list()
        .and_then(|list| list.get(node))
        .unwrap_or_else(|| panic!("#{id} has no box"))
        .rect
}

fn open() -> HtmlDom {
    PADDED.with(|padded| padded.set(false));
    EXTRA_SHEET.with(|extra| extra.set(false));
    // The page's sheet is the application's own, which the reduced-motion setting rewrites.
    let mut dom = HtmlDom::with_config(
        page,
        HtmlConfig {
            stylesheets: vec![CSS.to_string()],
            ..HtmlConfig::default()
        },
    );
    dom.layout(400.0, 300.0, 1.0);
    let first = rect_of(&mut dom, "first");
    assert_eq!(
        (first.x, first.width, first.height),
        (10.0, 20.0, 20.0),
        "the page before the change"
    );
    dom
}

/// Widens the parent's left padding, a property its children do not inherit.
fn pad_parent(dom: &mut HtmlDom) {
    PADDED.with(|padded| padded.set(true));
    dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
    dom.render();
}

/// The author sheet is written again (reduced motion turns on) in the frame that changes
/// the parent's padding: the children take the rule the sheet now applies.
#[test]
fn fr34_6_children_follow_a_rewritten_sheet_in_a_frame_that_restyles_their_parent() {
    let mut dom = open();
    pad_parent(&mut dom);
    assert!(dom.set_reduced_motion(true));
    dom.layout(400.0, 300.0, 1.0);

    let first = rect_of(&mut dom, "first");
    let second = rect_of(&mut dom, "second");
    assert_eq!(first.x, 30.0, "the parent's new padding");
    assert_eq!(
        (first.width, second.width),
        (50.0, 50.0),
        "the children must take the reduced-motion rule of the rewritten sheet"
    );
    assert_eq!(second.x, 80.0);
}

/// The page inserts a `<style>` element in the frame that changes the parent's padding:
/// the children take the new sheet's rule.
#[test]
fn fr34_6_children_follow_an_inserted_sheet_in_a_frame_that_restyles_their_parent() {
    let mut dom = open();
    PADDED.with(|padded| padded.set(true));
    EXTRA_SHEET.with(|extra| extra.set(true));
    dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
    dom.render();
    dom.layout(400.0, 300.0, 1.0);

    let first = rect_of(&mut dom, "first");
    let second = rect_of(&mut dom, "second");
    assert_eq!(first.x, 30.0, "the parent's new padding");
    assert_eq!(
        (first.height, second.height),
        (40.0, 40.0),
        "the children must take the inserted sheet's rule"
    );
}

/// The rewritten sheet alone, in a frame that changes nothing else, reaches the children.
#[test]
fn fr34_6_children_follow_a_rewritten_sheet_alone() {
    let mut dom = open();
    assert!(dom.set_reduced_motion(true));
    dom.layout(400.0, 300.0, 1.0);

    let first = rect_of(&mut dom, "first");
    assert_eq!(first.x, 10.0);
    assert_eq!(
        first.width, 50.0,
        "the children must take the reduced-motion rule of the rewritten sheet"
    );
}
