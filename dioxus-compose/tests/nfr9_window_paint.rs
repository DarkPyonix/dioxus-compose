//! A frame of the window in which one bar's width changes builds the display list entries
//! and the plan nodes of what changed, not of the page, and sends what a build from nothing
//! sends.
//!
//! The window page is a bar whose width a signal moves every frame, beside a box it pushes
//! along, above a list of static rows. A Host drives it the way a window does: a rebuild,
//! then `render_frame` after `render_frame`. The runtime plans with literal colours and
//! lends the bridge the plan where the document keeps it. The counts are read from the
//! `frame-phases` counters.
//!
//! Text is sized by a measurer that gives every character half an em. Every test here
//! needs the `frame-phases` feature, whose switch builds the reference from nothing.

#![cfg(feature = "frame-phases")]

use std::cell::Cell;

use compose_rust::Runtime;
use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{
    HtmlRuntime, LiteralColours, TextLineHeight, TextMeasureRequest, TextMeasurer, TextMetrics,
    plan_from,
};
use dioxus_compose::protocol::decode_batch;
use dioxus_core::{ScopeId, spawn};
use dioxus_hooks::use_signal;
use dioxus_signals::WritableExt;

const START: u64 = 5_000_000_000;
const STEP: u64 = 16_666_667;
const WIDTH: f32 = 400.0;
const HEIGHT: f32 = 800.0;

thread_local! {
    static ROWS: Cell<usize> = const { Cell::new(30) };
    static SCENE: Cell<u32> = const { Cell::new(0) };
}

/// Half an em per character, one line.
struct FixedAdvance;

impl TextMeasurer for FixedAdvance {
    fn measure(&mut self, request: &TextMeasureRequest<'_>) -> TextMetrics {
        let size = request.style.font_size;
        let line = match request.style.line_height {
            TextLineHeight::Px(px) => px,
            TextLineHeight::Normal => size * 1.2,
        };
        TextMetrics {
            width: request.text.chars().count() as f32 * size * 0.5,
            height: line,
            first_baseline: line * 0.8,
            line_count: 1,
        }
    }
}

const WINDOW_CSS: &str = "html, body { margin: 0; padding: 0; }
#bar-row { display: flex; height: 20px; }
#bar { flex: none; height: 20px; background-color: rgb(200, 0, 0); }
#beside { flex: none; width: 20px; height: 20px; background-color: rgb(0, 128, 0); }
.row { height: 20px; padding: 0px 8px; background-color: rgb(30, 30, 30); }";

fn window_config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![WINDOW_CSS.to_string()],
        measurer: Some(Box::new(FixedAdvance)),
        ..HtmlConfig::default()
    }
}

/// The bar moves every frame: the task the render spawns runs when the Host polls for work
/// after the frame, and its write renders the page again in the next one. Nothing else
/// changes.
fn window_page() -> Element {
    let tick = use_signal(|| 0u64);
    let current = tick();
    spawn(async move {
        let mut tick = tick;
        tick.set(current + 1);
    });
    let width = 100 + (current % 50) * 4;
    let rows = ROWS.with(Cell::get);
    rsx! {
        div { id: "bar-row",
            div { id: "bar", style: "width: {width}px" }
            div { id: "beside" }
        }
        div { id: "list",
            for index in 0..rows {
                div { key: "{index}", class: "row", "Row {index}" }
            }
        }
    }
}

/// A Host running the window page over `rows` rows, building every display list and plan
/// from the ones before when `incremental`, and from nothing otherwise.
fn window(rows: usize, incremental: bool) -> compose_rust::Host {
    ROWS.with(|count| count.set(rows));
    if incremental {
        compose_rust::Host::new(|| {
            Box::new(HtmlRuntime::with_config(window_page, window_config())) as Box<dyn Runtime>
        })
    } else {
        compose_rust::Host::new(|| {
            let mut runtime = HtmlRuntime::with_config(window_page, window_config());
            runtime.set_incremental_paint(false);
            Box::new(runtime) as Box<dyn Runtime>
        })
    }
}

/// The most display list entries built and plan nodes made in any frame once the bar is
/// moving, on a page of `rows` rows.
fn steady_frame_work(rows: usize) -> (u64, u64) {
    use dioxus_compose::frame_phases::{self, Counter};

    let mut host = window(rows, true);
    host.rebuild().expect("the page builds");
    for frame in 0..10 {
        host.render_frame(START + frame * STEP)
            .expect("the frame renders");
    }
    frame_phases::reset();
    for frame in 10..40 {
        host.render_frame(START + frame * STEP)
            .expect("the frame renders");
    }
    let stats = frame_phases::take();
    assert!(stats.frames >= 30, "{} frames recorded", stats.frames);
    (
        stats.counter(Counter::EntriesBuilt).max,
        stats.counter(Counter::PlanNodesPlaced).max,
    )
}

#[test]
fn nfr9_window_frame_builds_entries_and_plan_nodes_for_the_change() {
    let (small_entries, small_nodes) = steady_frame_work(30);
    let (large_entries, large_nodes) = steady_frame_work(3000);
    assert!(
        small_entries > 0 && small_nodes > 0,
        "each frame builds the bar's entry and places its plan node: {small_entries} entries, \
         {small_nodes} plan nodes"
    );
    assert_eq!(
        (small_entries, small_nodes),
        (large_entries, large_nodes),
        "a frame that moves the bar builds as many entries and plan nodes under 3000 rows as \
         under 30"
    );
    assert!(
        large_entries < 20 && large_nodes < 20,
        "a frame that moves the bar builds {large_entries} entries and {large_nodes} plan \
         nodes of a page of 3000 rows"
    );
}

#[test]
fn nfr9_window_frames_send_what_a_build_from_nothing_sends() {
    let mut incremental = window(300, true);
    let mut scratch = window(300, false);
    // The rebuilds differ in the token each island box is measured under, which is
    // numbered across the process; nothing after them names it.
    incremental.rebuild().expect("the page builds");
    scratch.rebuild().expect("the page builds");
    let mut sent = 0;
    for frame in 0..40 {
        let time = START + frame * STEP;
        let built = incremental
            .render_frame(time)
            .expect("the frame renders")
            .to_vec();
        let fresh = scratch
            .render_frame(time)
            .expect("the frame renders")
            .to_vec();
        assert_eq!(
            built, fresh,
            "frame {frame}: the batch from lists and plans built on the ones before differs \
             from the batch from lists and plans built from nothing"
        );
        if !decode_batch(&built).expect("the batch decodes").is_empty() {
            sent += 1;
        }
    }
    assert!(sent >= 30, "the bar moved in {sent} of 40 frames");
}

const SCENE_CSS: &str = "html, body { margin: 0; padding: 0; }
#bar-row { display: flex; height: 20px; }
#beside { flex: none; width: 20px; height: 20px; background-color: rgb(0, 128, 0); }
.under { text-decoration: underline; }
.hot { color: rgb(200, 0, 0); }
.faded { opacity: 0.5; }
.gone { display: none; }
#scroller { height: 60px; overflow-y: auto; }
.row { height: 20px; padding: 0px 8px; background-color: rgb(30, 30, 30); }
.lit { background-color: rgb(90, 90, 90); }";

fn row_class(index: usize, lit: usize) -> &'static str {
    if index == lit { "row lit" } else { "row" }
}

/// A page where each scene changes the styles of a few elements in the ways an entry can
/// depend on a node other than its own: a width that pushes a sibling along, a text
/// decoration the block inside a box draws with, the colour of a span in a paragraph's
/// line, an opacity that starts a stacking context, content that grows a scroll
/// container, and an element taken out of the layout.
fn scenes() -> Element {
    let scene = SCENE.with(Cell::get);
    let width = 100 + scene * 7;
    let under = if scene % 3 == 1 { "under" } else { "" };
    let hot = if scene % 4 == 2 { "hot" } else { "" };
    let faded = if scene % 5 == 3 { "faded" } else { "" };
    let gone = if scene == 9 { "gone" } else { "" };
    let tall = 20 + (scene % 3) * 30;
    let lit = (scene as usize * 7) % 12;
    rsx! {
        div { id: "bar-row",
            div { style: "flex: none; height: 20px; width: {width}px; background-color: rgb(200, 0, 0)" }
            div { id: "beside" }
        }
        div { class: "{under}",
            div { "Block text under a box that may underline it" }
        }
        p { "Plain text and " span { class: "{hot}", "a span" } " after it" }
        div { class: "{faded}",
            div { class: "row", "Faded row" }
        }
        div { id: "scroller",
            div { style: "height: {tall}px", "Growing content" }
        }
        div { class: "{gone}", "Sometimes hidden" }
        div { id: "list",
            for index in 0..12usize {
                div { key: "{index}", class: row_class(index, lit), "Row {index}" }
            }
        }
    }
}

fn scene_dom(incremental: bool) -> HtmlDom {
    let mut dom = HtmlDom::with_config(
        scenes,
        HtmlConfig {
            stylesheets: vec![SCENE_CSS.to_string()],
            measurer: Some(Box::new(FixedAdvance)),
            ..HtmlConfig::default()
        },
    );
    dom.set_incremental_paint(incremental);
    dom
}

fn show(dom: &mut HtmlDom, scene: u32) {
    SCENE.with(|cell| cell.set(scene));
    dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
    dom.render();
}

#[test]
fn nfr9_display_list_and_plan_built_on_the_ones_before_are_the_ones_built_from_nothing() {
    SCENE.with(|cell| cell.set(0));
    let mut incremental = scene_dom(true);
    let mut scratch = scene_dom(false);
    let mut taken = 0;
    // Per scene: entries, entries built, nodes restyled. Printed when too few scenes took
    // entries from the list before, to show which scenes built everything.
    let mut work = Vec::new();
    for scene in 0..16 {
        if scene > 0 {
            show(&mut incremental, scene);
            show(&mut scratch, scene);
        }
        let built_diff = incremental.layout_diff(WIDTH, HEIGHT, 1.0);
        let fresh_diff = scratch.layout_diff(WIDTH, HEIGHT, 1.0);
        assert_eq!(
            incremental.display_list(),
            scratch.display_list(),
            "scene {scene}: the display list built on the one before is not the one built \
             from nothing"
        );
        assert_eq!(
            built_diff, fresh_diff,
            "scene {scene}: what changed in the display list built on the one before is not \
             what changed in the one built from nothing"
        );
        let built_plan = incremental
            .plan(&mut LiteralColours)
            .expect("the page was laid out");
        let fresh_plan = scratch
            .plan(&mut LiteralColours)
            .expect("the page was laid out");
        let from_list = plan_from(incremental.display_list().expect("the page was laid out"));
        assert!(
            built_plan == fresh_plan && built_plan == from_list,
            "scene {scene}: the plan made on the one before is not the plan made from nothing"
        );
        let stats = incremental.display_list_stats();
        work.push((
            scene,
            stats.entries,
            stats.entries_built,
            incremental.last_layout_work().styled,
        ));
        if stats.entries_built < stats.entries {
            taken += 1;
        }
    }
    // Three scenes build everything, as they have to: scene 0 has no list before it, and
    // scenes 9 and 10 take a box out of the layout and put it back, which builds the
    // layout boxes again. Every other scene changes styles only.
    assert!(
        taken >= 10,
        "entries were taken from the list before in only {taken} of 16 scenes; (scene, \
         entries, built, restyled): {work:?}"
    );
}
