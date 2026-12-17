//! A frame of a running CSS transition of layout is the frame a full restyle and layout
//! makes.
//!
//! The page is a bar whose `width` a transition moves, above a list of static rows. One
//! document is driven the way the runtime drives it, with `set_time` and `layout`; another
//! sees the same changes at the same times and is restyled and laid out from scratch every
//! frame. The display list, the plan and the bytes the bridge writes are the same, through
//! a restart halfway, the frame the transition ends and the frames after it.

use std::cell::Cell;

use dioxus_compose::Batch;
use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{
    LiteralColours, PlanBridge, TextLineHeight, TextMeasureRequest, TextMeasurer, TextMetrics,
};
use dioxus_core::ScopeId;

const APP_WIDTH: f32 = 400.0;
const APP_HEIGHT: f32 = 800.0;
const FRAME: f64 = 1.0 / 60.0;

thread_local! {
    static ROWS: Cell<usize> = const { Cell::new(30) };
    static WIDE: Cell<bool> = const { Cell::new(false) };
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

const CSS: &str = "html, body { margin: 0; padding: 0; }
#bar-row { display: flex; height: 20px; }
#bar { flex: none; width: 100px; height: 20px; background-color: rgb(200, 0, 0); transition: width 1s linear; }
#bar.wide { width: 300px; }
#beside { flex: none; width: 20px; height: 20px; background-color: rgb(0, 128, 0); }
.row { height: 20px; padding: 0px 8px; background-color: rgb(30, 30, 30); }";

fn page() -> Element {
    let class = if WIDE.with(Cell::get) { "wide" } else { "" };
    let rows = ROWS.with(Cell::get);
    rsx! {
        div { id: "bar-row",
            div { id: "bar", class: class }
            div { id: "beside" }
        }
        div { id: "list",
            for index in 0..rows {
                div { key: "{index}", class: "row", "Row {index}" }
            }
        }
    }
}

fn open() -> HtmlDom {
    HtmlDom::with_config(
        page,
        HtmlConfig {
            stylesheets: vec![CSS.to_string()],
            measurer: Some(Box::new(FixedAdvance)),
            ..HtmlConfig::default()
        },
    )
}

/// Flips the bar's class, which starts its transition, and renders the change.
fn flip(dom: &mut HtmlDom) {
    WIDE.with(|wide| wide.set(!wide.get()));
    dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
    dom.render();
}

/// The time of frame `frame`, computed from the frame number so two runs see the same.
fn time(frame: u32) -> f64 {
    f64::from(frame) * FRAME
}

/// What one frame produced: the display list, the plan and the bridge's bytes.
struct Frame {
    list: dioxus_compose::html::DisplayList,
    plan: dioxus_compose::html::Plan,
    bytes: Vec<u8>,
    needs_frames: bool,
}

fn produce(dom: &mut HtmlDom, bridge: &mut PlanBridge) -> Frame {
    let list = dom.display_list().expect("laid out").clone();
    let plan = dom.plan(&mut LiteralColours).expect("laid out");
    let mut batch = Batch::new();
    batch.begin();
    bridge.apply(plan.clone(), (APP_WIDTH, APP_HEIGHT), &*dom, &mut batch);
    let bytes = batch.finish().expect("the batch closes").to_vec();
    Frame {
        list,
        plan,
        bytes,
        needs_frames: dom.needs_frames(),
    }
}

#[test]
fn nfr9_css_transition_frames_equal_a_full_restyle_and_layout() {
    ROWS.with(|count| count.set(40));
    WIDE.with(|wide| wide.set(false));
    // `quick` is driven as the runtime drives it. `full` sees the same changes at the same
    // times, and is restyled and laid out from scratch every frame.
    let mut quick = open();
    let mut full = open();
    let mut quick_bridge = PlanBridge::new();
    let mut full_bridge = PlanBridge::new();

    // The bar widens at frame 1, is sent back halfway (frame 31), runs to the end and
    // rests, and widens once more at frame 120 and runs to the end.
    let flips = [1, 31, 120];
    let mut saw_running = 0;
    let mut saw_end = 0;
    let mut was_running = false;
    for frame in 0..200 {
        if flips.contains(&frame) {
            let wide = WIDE.with(Cell::get);
            flip(&mut quick);
            WIDE.with(|w| w.set(wide));
            flip(&mut full);
        }
        quick.set_time(time(frame));
        quick.layout(APP_WIDTH, APP_HEIGHT, 1.0);
        full.set_time(time(frame));
        full.invalidate_text_measurements();
        full.layout(APP_WIDTH, APP_HEIGHT, 1.0);

        let a = produce(&mut quick, &mut quick_bridge);
        let b = produce(&mut full, &mut full_bridge);
        assert!(a.list == b.list, "frame {frame}: the display lists differ");
        assert!(a.plan == b.plan, "frame {frame}: the plans differ");
        assert!(
            a.bytes == b.bytes,
            "frame {frame}: the bridge wrote different bytes"
        );
        assert_eq!(
            a.needs_frames, b.needs_frames,
            "frame {frame}: one still asks for frames and the other does not"
        );
        if a.needs_frames {
            saw_running += 1;
        } else if was_running {
            saw_end += 1;
        }
        was_running = a.needs_frames;
    }
    assert!(
        saw_running > 100,
        "the transitions ran: {saw_running} frames"
    );
    assert_eq!(saw_end, 2, "both runs ended");
    let bar = dioxus_compose::html::element_by_id(quick.document(), "bar").expect("the bar");
    let width = quick
        .display_list()
        .and_then(|list| list.get(bar))
        .map(|entry| entry.rect.width);
    assert_eq!(
        width,
        Some(300.0),
        "the transition ends exactly at its end value"
    );
}
