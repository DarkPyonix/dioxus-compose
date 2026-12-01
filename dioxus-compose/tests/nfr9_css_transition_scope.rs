//! A frame of a running CSS transition of layout does the work of the element that moves,
//! not of the page.
//!
//! The page is a bar whose `width` a transition moves, above a list of static rows. The
//! runtime drives it the way the window does: it moves the clock with `set_time` and calls
//! `layout`. The test counts the nodes each such frame restyles and lays out on a page of 30
//! rows and on one of 3000, and finds the same counts. The counts are taken only with the
//! `frame-phases` feature.

#![cfg(feature = "frame-phases")]

use std::cell::Cell;

use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{TextLineHeight, TextMeasureRequest, TextMeasurer, TextMetrics};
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

/// Runs the bar's transition on a page of `rows` rows the way the runtime does, and returns
/// the most work any frame that only moved the clock did.
fn clock_frames(rows: usize) -> dioxus_compose::frame_phases::LayoutWork {
    ROWS.with(|count| count.set(rows));
    WIDE.with(|wide| wide.set(false));
    let mut dom = open();
    dom.set_time(0.0);
    dom.layout(APP_WIDTH, APP_HEIGHT, 1.0);
    flip(&mut dom);
    dom.set_time(time(1));
    dom.layout(APP_WIDTH, APP_HEIGHT, 1.0);
    assert!(
        dom.needs_frames(),
        "the transition of width is ticked by the Host"
    );

    let mut most = dioxus_compose::frame_phases::LayoutWork::default();
    let mut frames = 0;
    let mut frame = 1;
    while dom.needs_frames() {
        frame += 1;
        assert!(frame < 200, "the transition runs for a second");
        dom.set_time(time(frame));
        dom.layout(APP_WIDTH, APP_HEIGHT, 1.0);
        let work = dom.last_layout_work();
        most.styled = most.styled.max(work.styled);
        most.laid_out = most.laid_out.max(work.laid_out);
        frames += 1;
    }
    assert!(
        frames >= 55,
        "{frames} frames for a one second transition at 60 Hz"
    );
    most
}

#[test]
fn nfr9_css_transition_frame_scales_with_the_animating_elements() {
    let small = clock_frames(30);
    let large = clock_frames(3000);
    assert!(
        small.styled > 0 && small.laid_out > 0,
        "each frame restyles and lays out the bar: {small:?}"
    );
    assert_eq!(
        small, large,
        "a frame of the transition touches as many nodes under 3000 rows as under 30"
    );
    assert!(
        large.styled <= 8 && large.laid_out <= 40,
        "a frame of the transition touches the bar and the boxes around it, not the page: \
         {large:?}"
    );
}
