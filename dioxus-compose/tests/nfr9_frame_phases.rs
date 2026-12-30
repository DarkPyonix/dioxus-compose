//! The `frame-phases` feature times the Host's frame phase by phase, for breaking a frame
//! time measurement down. These tests drive frames through the real HTML runtime against a
//! renderer that answers measure calls (slowly, so the wait shows), and check that every
//! phase is recorded, that the exclusive phases fit inside the whole frame, and that the
//! measure calls and batch sizes recorded are the ones that happened.
//!
//! Without the feature `dioxus_compose::frame_phases` does not exist, so this file compiles
//! to nothing. That the module is absent then is a property of the build, not something a
//! test can observe at run time.

#![cfg(feature = "frame-phases")]

use std::ffi::c_int;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dioxus_compose::Host;
use dioxus_compose::boundary::{RendererApi, install_renderer_api};
use dioxus_compose::frame_phases::{self, Counter, Phase};
use dioxus_compose::html::HtmlConfig;
use dioxus_compose::html::prelude::*;
use dioxus_compose::measure::{MeasureResult, RESULT_OK};
use dioxus_compose::protocol::{HostEvent, Mutation, decode_batch};
use dioxus_compose::schema::{EventPayload, Modifier};
use dioxus_core::spawn;
use dioxus_hooks::use_signal;
use dioxus_signals::WritableExt;

/// Measure calls the renderer received, and the items asked about in them.
static MEASURE_CALLS: AtomicU64 = AtomicU64::new(0);
static MEASURED_ITEMS: AtomicU64 = AtomicU64::new(0);

/// How long the renderer takes to answer, so the wait is well above the clock's resolution.
const MEASURE_DELAY: Duration = Duration::from_micros(200);

extern "C" fn never_run() -> c_int {
    0
}

extern "C" fn no_frames() {}

/// Every text is 40 by 16, after a pause.
unsafe extern "C" fn slow_measure(
    _requests: *const u8,
    _length: u32,
    count: u32,
    results: *mut MeasureResult,
) -> i32 {
    MEASURE_CALLS.fetch_add(1, Ordering::SeqCst);
    MEASURED_ITEMS.fetch_add(u64::from(count), Ordering::SeqCst);
    std::thread::sleep(MEASURE_DELAY);
    for index in 0..count as usize {
        // SAFETY: the caller gives room for `count` results.
        unsafe {
            results.add(index).write(MeasureResult {
                width: 40.0,
                height: 16.0,
                first_baseline: 12.0,
                line_count: 1,
                status: RESULT_OK,
                ..MeasureResult::default()
            })
        };
    }
    0
}

fn install() {
    let _ = install_renderer_api(RendererApi {
        run: never_run,
        request_frame: no_frames,
        measure: slow_measure,
    });
}

fn config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec!["html, body { margin: 0; padding: 0; }".to_string()],
        ..HtmlConfig::default()
    }
}

/// A bar whose width and a label whose text change every frame, the way a Host-driven
/// animation does: the task the render spawns runs when the Host polls for work after the
/// frame, and its write renders the page again in the next one. The label's new text is
/// a text the renderer has not measured, so every frame makes a measure call.
fn page() -> Element {
    let tick = use_signal(|| 0u64);
    let mut clicked = use_signal(|| false);
    let current = tick();
    spawn(async move {
        let mut tick = tick;
        tick.set(current + 1);
    });
    let width = 100 + current % 200;
    let label = if clicked() { "clicked" } else { "idle" };
    rsx! {
        div {
            style: "width: {width}px; height: 20px",
            onclick: move |_| clicked.set(true),
        }
        p { "Tick {current} {label}" }
        for index in 0..20 {
            p { key: "{index}", "Row {index}" }
        }
    }
}

fn clickable(batch: &[u8]) -> (u32, u64) {
    let bytes: &'static [u8] = Box::leak(batch.to_vec().into_boxed_slice());
    let records: Vec<Mutation<'static>> = decode_batch(bytes).expect("the batch decodes");
    records
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::SetModifier {
                node_id,
                modifier: Modifier::Clickable { handler_id },
                ..
            } => Some((*node_id, *handler_id)),
            _ => None,
        })
        .expect("the bar is clickable")
}

const START: u64 = 5_000_000_000;
const STEP: u64 = 16_000_000;

#[test]
fn nfr9_frame_phases_cover_the_host_frame() {
    install();
    let mut host = Host::html(page, config);
    let target = clickable(host.rebuild().expect("the page builds"));

    // The first layout happens in the rebuild, which is not a frame. Start counting here.
    frame_phases::reset();
    let calls_before = MEASURE_CALLS.load(Ordering::SeqCst);
    let items_before = MEASURED_ITEMS.load(Ordering::SeqCst);

    let mut frames = 0u64;
    let mut bytes_sent = 0u64;
    for step in 1..=10u64 {
        let batch = host
            .render_frame(START + step * STEP)
            .expect("the frame renders");
        bytes_sent += batch.len() as u64;
        frames += 1;
    }
    let (batch, _) = host
        .dispatch(HostEvent::new(target.0, target.1, EventPayload::Clicked))
        .expect("the click is dispatched");
    bytes_sent += batch.len() as u64;
    frames += 1;
    for step in 11..=12u64 {
        let batch = host
            .render_frame(START + step * STEP)
            .expect("the frame renders");
        bytes_sent += batch.len() as u64;
        frames += 1;
    }

    let calls = MEASURE_CALLS.load(Ordering::SeqCst) - calls_before;
    let items = MEASURED_ITEMS.load(Ordering::SeqCst) - items_before;
    let stats = frame_phases::take();
    let json = stats.to_json();

    assert_eq!(
        stats.frames, frames,
        "one record per Host call that rendered\n{json}"
    );
    for phase in Phase::ALL {
        let series = stats.phase(phase);
        assert_eq!(
            series.frames,
            frames,
            "{} counts every frame\n{json}",
            phase.name()
        );
        assert!(series.total > 0, "{} was never timed\n{json}", phase.name());
        assert!(series.min <= series.p50 && series.p50 <= series.p99 && series.p99 <= series.max);
    }

    let host_frame = stats.phase(Phase::HostFrame).total;
    assert!(
        stats.exclusive_total() <= host_frame,
        "the exclusive phases add up to {} ns, more than the {host_frame} ns of the frames\n{json}",
        stats.exclusive_total(),
    );

    assert!(calls > 0, "the changing label is measured in the frames");
    assert_eq!(stats.counter(Counter::MeasureCalls).total, calls, "{json}");
    assert_eq!(stats.counter(Counter::MeasuredItems).total, items, "{json}");
    // Every call waited at least as long as the renderer took to answer.
    assert!(
        stats.phase(Phase::MeasureWait).total >= calls * MEASURE_DELAY.as_nanos() as u64,
        "{json}"
    );

    assert!(stats.counter(Counter::BatchRecords).total > 0, "{json}");
    assert_eq!(
        stats.counter(Counter::BatchBytes).total,
        bytes_sent,
        "the bytes counted are the bytes the Host sent\n{json}"
    );

    // `take` starts over.
    assert_eq!(frame_phases::snapshot().frames, 0);
}
