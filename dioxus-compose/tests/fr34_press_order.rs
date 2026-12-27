//! A box that takes presses keeps its place in the drawing order although it paints nothing:
//! the renderer gives a press to the box on top, painted or not.

use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{HtmlConfig, HtmlDom, LiteralColours, Plan, PlanKey, PlanNode};
use dioxus_compose::prelude::WritableExt;
use dioxus_hooks::use_signal;

const SHEET: &str = "
html, body { margin: 0; padding: 0; }
.head { height: 40px; }
.list { position: relative; z-index: 40; width: 200px; height: 300px; background: #fff; }
.scrim { position: fixed; left: 0; top: 0; width: 600px; height: 400px; }
.over { z-index: 39; }
";

fn dom(app: fn() -> Element) -> HtmlDom {
    let mut dom = HtmlDom::with_config(
        app,
        HtmlConfig {
            stylesheets: vec![SHEET.to_string()],
            ..HtmlConfig::default()
        },
    );
    dom.layout(600.0, 400.0, 1.0);
    dom
}

fn plan(dom: &mut HtmlDom) -> Plan {
    dom.plan(&mut LiteralColours).expect("laid out")
}

fn key(dom: &HtmlDom, id: &str) -> PlanKey {
    PlanKey::Node(dom.element_by_id(id).unwrap_or_else(|| panic!("no #{id}")))
}

/// Where `key` is drawn: its place in the plan read depth first.
fn drawn_at(plan: &Plan, key: PlanKey) -> usize {
    fn walk(node: &PlanNode, keys: &mut Vec<PlanKey>) {
        keys.push(node.key);
        for child in &node.children {
            walk(child, keys);
        }
    }
    let mut keys = Vec::new();
    walk(&plan.root, &mut keys);
    keys.iter()
        .position(|k| *k == key)
        .unwrap_or_else(|| panic!("{key:?} is not in the plan:\n{plan:#?}"))
}

#[test]
fn fr34_plan_places_a_raised_list_over_a_transparent_scrim() {
    fn app() -> Element {
        rsx! {
            div { class: "head", div { id: "list", class: "list" } }
            div { id: "scrim", class: "scrim over", onclick: move |_| {} }
        }
    }
    let mut dom = dom(app);
    let plan = plan(&mut dom);
    let (list, scrim) = (key(&dom, "list"), key(&dom, "scrim"));
    assert!(
        drawn_at(&plan, list) > drawn_at(&plan, scrim),
        "the scrim is over the list and takes its presses:\n{plan:#?}"
    );
}

/// The scrim comes with the list open, and the plan made from the one before is the plan of a
/// page that had it from the start.
#[test]
fn fr34_plan_places_a_raised_list_over_a_scrim_that_appears() {
    fn app() -> Element {
        let mut open = use_signal(|| false);
        rsx! {
            div { class: "head", div { id: "list", class: "list", onclick: move |_| open.set(true) } }
            if open() {
                div { id: "scrim", class: "scrim over", onclick: move |_| {} }
            }
        }
    }
    let mut dom = dom(app);
    plan(&mut dom);
    let list = dom.element_by_id("list").expect("the list");
    dom.click_node(list);
    dom.render();
    dom.layout(600.0, 400.0, 1.0);
    let plan = plan(&mut dom);
    let scrim = key(&dom, "scrim");
    assert!(
        drawn_at(&plan, PlanKey::Node(list)) > drawn_at(&plan, scrim),
        "the scrim is over the list and takes its presses:\n{plan:#?}"
    );
}

/// A box that lets presses through is no reason to move anything out of its parent.
#[test]
fn fr34_plan_ignores_a_transparent_box_that_takes_no_press() {
    fn app() -> Element {
        rsx! {
            div { id: "head", class: "head", div { id: "list", class: "list" } }
            div { class: "scrim over", style: "pointer-events: none", onclick: move |_| {} }
            div { class: "scrim over" }
        }
    }
    let mut dom = dom(app);
    let plan = plan(&mut dom);
    let (list, head) = (key(&dom, "list"), key(&dom, "head"));
    assert_eq!(
        plan.parent_of(list).map(|node| node.key),
        Some(head),
        "the list stays in its parent:\n{plan:#?}"
    );
}
