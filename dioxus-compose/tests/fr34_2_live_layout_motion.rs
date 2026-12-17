//! A CSS transition of a layout property (`width`) moves in a running app: the runtime a
//! window drives advances it on the renderer's frame times, asks for a frame while it runs
//! and stops asking once it ends. A motion the renderer plays by itself (`opacity`) still
//! costs the Host nothing per frame.
//!
//! Each test drives a Host the way a window does, with a renderer that counts the frames
//! the Host asks for, and reads the records the renderer would receive. The renderer has
//! not reported a window size, so the page is laid out at 800 by 600.

use std::ffi::c_int;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use dioxus_compose::Host;
use dioxus_compose::boundary::{RendererApi, install_renderer_api};
use dioxus_compose::html::HtmlConfig;
use dioxus_compose::html::prelude::*;
use dioxus_compose::measure::{MeasureResult, RESULT_UNKNOWN_NODE};
use dioxus_compose::protocol::{HostEvent, Mutation, decode_batch};
use dioxus_compose::schema::{AnimatedProperty, EventPayload, Modifier};
use dioxus_hooks::use_signal;
use dioxus_signals::WritableExt;

/// The frames the Host asked the renderer for. The count is the process's, so the tests
/// that read it take `SERIAL` first.
static FRAMES_ASKED: AtomicU32 = AtomicU32::new(0);
static SERIAL: Mutex<()> = Mutex::new(());

extern "C" fn never_run() -> c_int {
    0
}

extern "C" fn count_frame_request() {
    FRAMES_ASKED.fetch_add(1, Ordering::SeqCst);
}

/// The pages here hold no text, so nothing is measured; anything asked is unknown.
unsafe extern "C" fn measure_nothing(
    _requests: *const u8,
    _length: u32,
    count: u32,
    results: *mut MeasureResult,
) -> i32 {
    for index in 0..count as usize {
        // SAFETY: the caller gives room for `count` results.
        unsafe {
            results.add(index).write(MeasureResult {
                status: RESULT_UNKNOWN_NODE,
                ..MeasureResult::default()
            })
        };
    }
    0
}

fn install() {
    let _ = install_renderer_api(RendererApi {
        run: never_run,
        request_frame: count_frame_request,
        measure: measure_nothing,
    });
}

const CSS: &str = "
html, body { margin: 0; padding: 0; }
.bar { width: 100px; height: 10px; transition: width 1s linear; }
.bar.wide { width: 300px; }
.fade { width: 50px; height: 20px; opacity: 1; transition: opacity 1s linear; }
.fade.dim { opacity: 0.25; }
";

fn config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![CSS.to_string()],
        ..HtmlConfig::default()
    }
}

fn bar() -> Element {
    let mut wide = use_signal(|| false);
    let class = if wide() { "bar wide" } else { "bar" };
    rsx! {
        div { class: "{class}", onclick: move |_| wide.set(true) }
    }
}

fn fade() -> Element {
    let mut dim = use_signal(|| false);
    let class = if dim() { "fade dim" } else { "fade" };
    rsx! {
        div { class: "{class}", onclick: move |_| dim.set(true) }
    }
}

fn owned(batch: &[u8]) -> Vec<Mutation<'static>> {
    let bytes: &'static [u8] = Box::leak(batch.to_vec().into_boxed_slice());
    decode_batch(bytes).expect("the batch decodes")
}

#[track_caller]
fn clickable(batch: &[Mutation<'static>]) -> (u32, u64) {
    let found: Vec<(u32, u64)> = batch
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::SetModifier {
                node_id,
                modifier: Modifier::Clickable { handler_id },
                ..
            } => Some((*node_id, *handler_id)),
            _ => None,
        })
        .collect();
    assert_eq!(found.len(), 1, "one clickable node: {batch:#?}");
    found[0]
}

fn click(host: &mut Host, (node_id, handler_id): (u32, u64)) -> Vec<Mutation<'static>> {
    let (batch, _) = host
        .dispatch(HostEvent::new(node_id, handler_id, EventPayload::Clicked))
        .expect("the click is dispatched");
    owned(batch)
}

/// The width the bar (the only box 10px high) is given in a batch, if the batch sets it.
fn bar_width(batch: &[Mutation<'static>]) -> Option<f32> {
    batch.iter().rev().find_map(|mutation| match mutation {
        Mutation::SetModifier {
            modifier: Modifier::RequiredSize { width, height },
            ..
        } if (*height - 10.0).abs() < 0.01 => Some(*width),
        _ => None,
    })
}

/// One frame at `nanos`: what it sent, and whether the Host asked for another.
fn frame(host: &mut Host, nanos: u64) -> (Vec<Mutation<'static>>, bool) {
    FRAMES_ASKED.store(0, Ordering::SeqCst);
    let batch = owned(host.render_frame(nanos).expect("the frame renders"));
    (batch, FRAMES_ASKED.load(Ordering::SeqCst) > 0)
}

const START: u64 = 5_000_000_000;
const STEP: u64 = 100_000_000;

/// `.bar` goes from 100px to 300px under `transition: width 1s linear`. Frame after frame
/// the width the renderer is given grows, the Host asks for the next frame while it does,
/// the width is 300px, the CSS end value, once a second has passed, and then the Host
/// stops asking.
#[test]
fn fr34_2_live_runtime_advances_a_width_transition_on_frame_times() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    install();
    let mut host = Host::html(bar, config);
    let first = owned(host.rebuild().unwrap());
    assert_eq!(bar_width(&first), Some(100.0), "{first:#?}");
    let target = clickable(&first);
    // The page has been on screen a while before the click: the motion must not count
    // that time as its own.
    let (_, asked) = frame(&mut host, START);
    assert!(!asked, "a page at rest asks for no frame");

    FRAMES_ASKED.store(0, Ordering::SeqCst);
    click(&mut host, target);
    assert!(
        FRAMES_ASKED.load(Ordering::SeqCst) > 0,
        "the change that starts the transition asks for a frame"
    );

    let mut last = 100.0_f32;
    let mut grew = 0;
    let mut ended_at = None;
    for step in 1..=14_u64 {
        let (batch, asked) = frame(&mut host, START + step * STEP);
        if let Some(width) = bar_width(&batch) {
            assert!(
                width >= last,
                "frame {step}: the width went back from {last} to {width}"
            );
            assert!(width <= 300.0, "frame {step}: {width} is past the end");
            if width > last {
                grew += 1;
            }
            last = width;
        }
        if ended_at.is_none() {
            if !asked {
                ended_at = Some(step);
            }
        } else {
            assert!(!asked, "frame {step}: the Host asks again after the end");
            assert!(
                bar_width(&batch).is_none(),
                "frame {step}: a frame after the end sends a width: {batch:#?}"
            );
        }
    }
    assert!(
        grew >= 8,
        "the width moves on most frames of a 1s transition at 100ms a frame, it moved on {grew}"
    );
    assert_eq!(last, 300.0, "the transition ends at the CSS end value");
    let ended_at = ended_at.expect("the Host stops asking for frames");
    assert!(
        (10..=12).contains(&ended_at),
        "the Host stopped asking at frame {ended_at}, a second is ten or eleven frames"
    );
}

/// `.fade` goes from opacity 1 to 0.25 under a transition the renderer plays. The click
/// sends one `StartAnimation`; the frames after it ask for no frame and send nothing.
#[test]
fn fr34_2_live_runtime_leaves_an_opacity_transition_to_the_renderer() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    install();
    let mut host = Host::html(fade, config);
    let first = owned(host.rebuild().unwrap());
    let target = clickable(&first);
    frame(&mut host, START);

    let changed = click(&mut host, target);
    let started: Vec<_> = changed
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::StartAnimation(animation) => Some(animation.property),
            _ => None,
        })
        .collect();
    assert_eq!(started, vec![AnimatedProperty::Alpha], "{changed:#?}");

    for step in 1..=12_u64 {
        let (batch, asked) = frame(&mut host, START + step * STEP);
        assert!(!asked, "frame {step}: the Host asks for a frame");
        assert!(batch.is_empty(), "frame {step} carried {batch:#?}");
    }
}
