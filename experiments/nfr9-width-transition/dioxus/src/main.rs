//! The 300-row page of `fr34_html_frame/ticked_width_transition_300_rows`
//! (dioxus-compose/benches/html_frame.rs) in a real dioxus-compose window, with the bar
//! above the rows changing its `width` without pause, timed frame by frame.
//!
//! One stamp per frame, at the same event the Compose baseline stamps: the renderer's
//! `withFrameNanos` callback. The macOS renderer calls the Host's `render_frame` inside it,
//! and the Host renders this root component there. The root renders in no other place,
//! because the only thing that makes it dirty is the one-shot task it spawns from its own
//! render: the task runs when the Host polls for work after the frame, writes the signal,
//! and the Host asks the renderer for the next frame. So the root renders once per frame
//! the renderer serves for the Host.
//!
//! The renderer serves a Host request at whichever comes first: its 60 Hz run loop turn
//! (`pumpHost`), or the AppKit display pass it triggers by turning every request into
//! `window.requestFrame()` (`needsDisplay`). A Host that asks for every frame therefore gets
//! frames from both clocks, more than 60 a second. That is the renderer's pacing for any
//! dioxus-compose window app that animates, not something this app adds, and the Compose
//! baseline reproduces it (`NFR9_PACING=renderer`); see the README.
//!
//! After `NFR9_WARMUP` frames the next `NFR9_FRAMES` intervals are summarised, with the
//! process CPU time and the UI thread's CPU time over the same frames, written as JSON to
//! `NFR9_OUT` (stdout when unset), and the process exits.
//!
//! Two modes, chosen with `NFR9_MODE`:
//!
//! - `driven` (the default): the bar's width is computed from the frame's clock, 100px to
//!   300px over one second and back over the next, linear, and written as an inline style.
//!   Every frame then goes through the VirtualDom, restyles and lays out the whole page,
//!   plans it and sends what changed, which is the work a Host tick does.
//! - `css`: the bench's stylesheet as it is, `transition: width 1s linear`, with the
//!   `wide` class toggled every second. Whether the bar moves depends on whether the
//!   window's Host hands the document its frame clock; see the README.

use std::cell::RefCell;
use std::time::Instant;

use dioxus_compose::html::prelude::*;
use dioxus_core::spawn;
use dioxus_hooks::use_signal;
use dioxus_signals::{ReadableExt, WritableExt};

const ROWS: usize = 300;
const WINDOW_WIDTH: u16 = 400;
const WINDOW_HEIGHT: u16 = 800;

/// The bench's stylesheet, word for word.
const METER_CSS: &str = "html, body { margin: 0; padding: 0; }
#meter-row { display: flex; height: 20px; }
#meter { flex: none; width: 100px; height: 20px; background-color: rgb(200, 0, 0); transition: width 1s linear; }
#meter.wide { width: 300px; }
#beside { flex: none; width: 20px; height: 20px; background-color: rgb(0, 128, 0); }";

/// The same rules with the transition left out: in `driven` mode the width is the frame's.
const DRIVEN_CSS: &str = "html, body { margin: 0; padding: 0; }
#meter-row { display: flex; height: 20px; }
#meter { flex: none; width: 100px; height: 20px; background-color: rgb(200, 0, 0); }
#beside { flex: none; width: 20px; height: 20px; background-color: rgb(0, 128, 0); }";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Driven,
    Css,
}

impl Mode {
    fn from_env() -> Self {
        match std::env::var("NFR9_MODE").as_deref() {
            Ok("css") => Mode::Css,
            Ok("driven") | Err(_) => Mode::Driven,
            Ok(other) => {
                eprintln!("nfr9: NFR9_MODE is `{other}`; expected `driven` or `css`");
                std::process::exit(2);
            }
        }
    }

    fn name(self) -> &'static str {
        match self {
            Mode::Driven => "driven",
            Mode::Css => "css",
        }
    }
}

fn env_usize(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Ok(value) => value.parse().unwrap_or_else(|_| {
            eprintln!("nfr9: {name} is `{value}`; expected a whole number");
            std::process::exit(2);
        }),
        Err(_) => default,
    }
}

fn env_f64(name: &str, default: f64) -> f64 {
    match std::env::var(name) {
        Ok(value) => value.parse().unwrap_or_else(|_| {
            eprintln!("nfr9: {name} is `{value}`; expected a number");
            std::process::exit(2);
        }),
        Err(_) => default,
    }
}

/// Nanoseconds of CPU time on `clock`: the process's or the calling thread's.
fn cpu_ns(clock: libc::clockid_t) -> u64 {
    let mut spec = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `spec` is a valid, writable timespec for the length of the call.
    let status = unsafe { libc::clock_gettime(clock, &mut spec) };
    assert_eq!(status, 0, "clock_gettime failed for clock {clock}");
    spec.tv_sec as u64 * 1_000_000_000 + spec.tv_nsec as u64
}

// ------------------------------------------------------------------------------------------
// The frame record.

#[derive(Clone, Copy)]
struct Cpu {
    process: u64,
    thread: u64,
}

impl Cpu {
    fn now() -> Self {
        Cpu {
            process: cpu_ns(libc::CLOCK_PROCESS_CPUTIME_ID),
            // Read on the thread that renders, which is the renderer's UI thread: the Host
            // runs there, inside the renderer's frame.
            thread: cpu_ns(libc::CLOCK_THREAD_CPUTIME_ID),
        }
    }
}

struct Recorder {
    start: Option<Instant>,
    /// Nanoseconds since `start` at each rendered frame.
    stamps: Vec<u64>,
    /// CPU clocks at the first measured frame, the one after the warm-up.
    cpu_at_warmup: Option<Cpu>,
    warmup: usize,
    frames: usize,
    turn_hz: f64,
    display_hz: f64,
    mode: Mode,
}

thread_local! {
    static RECORDER: RefCell<Recorder> = RefCell::new(Recorder {
        start: None,
        stamps: Vec::new(),
        cpu_at_warmup: None,
        warmup: env_usize("NFR9_WARMUP", 120),
        frames: env_usize("NFR9_FRAMES", 1800),
        turn_hz: env_f64("NFR9_TURN_HZ", 60.0),
        display_hz: env_f64("NFR9_DISPLAY_HZ", 0.0),
        mode: Mode::from_env(),
    });
}

/// Stamps this frame and returns the seconds since the first one. Writes the results and
/// ends the process once enough frames are in.
fn stamp_frame() -> f64 {
    let now = Instant::now();
    RECORDER.with(|cell| {
        let mut recorder = cell.borrow_mut();
        let start = *recorder.start.get_or_insert(now);
        let elapsed = now - start;
        // warmup + frames + 1 stamps make `frames` intervals after the warm-up.
        let wanted = recorder.warmup + recorder.frames + 1;
        if recorder.stamps.capacity() < wanted {
            let more = wanted - recorder.stamps.len();
            recorder.stamps.reserve_exact(more);
        }
        recorder.stamps.push(elapsed.as_nanos() as u64);
        if recorder.stamps.len() == recorder.warmup + 1 {
            recorder.cpu_at_warmup = Some(Cpu::now());
            dioxus_compose::frame_phases::reset();
        }
        if recorder.stamps.len() >= wanted {
            let cpu_at_end = Cpu::now();
            finish(&recorder, cpu_at_end);
        }
        elapsed.as_secs_f64()
    })
}

fn percentile(sorted: &[u64], percent: usize) -> u64 {
    // Nearest rank, as the bench's p99 is taken.
    let rank = (sorted.len() * percent).div_ceil(100).max(1);
    sorted[rank - 1]
}

fn ms(nanos: u64) -> f64 {
    nanos as f64 / 1_000_000.0
}

fn finish(recorder: &Recorder, cpu_at_end: Cpu) -> ! {
    let measured = &recorder.stamps[recorder.warmup..];
    let mut intervals: Vec<u64> = measured.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let period = 1_000_000_000.0 / recorder.turn_hz;
    // An interval of k turns means k - 1 turns went by with no frame.
    let missed: u64 = intervals
        .iter()
        .map(|&interval| ((interval as f64 / period).round() as u64).saturating_sub(1))
        .sum();
    let long_frames = intervals
        .iter()
        .filter(|&&interval| interval as f64 > period * 1.5)
        .count();
    let total: u64 = intervals.iter().sum();
    let count = intervals.len() as f64;
    let mean = total as f64 / count;
    let cpu_at_warmup = recorder.cpu_at_warmup.expect("the warm-up ended before the last frame");
    let process_cpu = cpu_at_end.process - cpu_at_warmup.process;
    let thread_cpu = cpu_at_end.thread - cpu_at_warmup.thread;
    intervals.sort_unstable();
    let json = format!(
        "{{\n\
         \"app\": \"dioxus-compose\",\n\
         \"mode\": \"{mode}\",\n\
         \"window_width\": {width},\n\
         \"window_height\": {height},\n\
         \"rows\": {rows},\n\
         \"warmup_frames\": {warmup},\n\
         \"frames\": {frames},\n\
         \"turn_hz\": {turn_hz},\n\
         \"display_hz\": {display_hz},\n\
         \"mean_ms\": {mean:.4},\n\
         \"p50_ms\": {p50:.4},\n\
         \"p95_ms\": {p95:.4},\n\
         \"p99_ms\": {p99:.4},\n\
         \"max_ms\": {max:.4},\n\
         \"missed_turns\": {missed},\n\
         \"long_frames\": {long_frames},\n\
         \"process_cpu_ms_per_frame\": {process_per:.4},\n\
         \"ui_thread_cpu_ms_per_frame\": {thread_per:.4},\n\
         \"process_cpu_ms\": {process_total:.3},\n\
         \"ui_thread_cpu_ms\": {thread_total:.3},\n\
         \"pacing\": \"renderer\",\n\
         \"frames_per_second\": {fps:.2},\n\
         \"process_cpu_ms_per_second\": {process_per_s:.3},\n\
         \"ui_thread_cpu_ms_per_second\": {thread_per_s:.3},\n\
         \"measured_seconds\": {seconds:.3}\n\
         }}\n",
        mode = recorder.mode.name(),
        width = WINDOW_WIDTH,
        height = WINDOW_HEIGHT,
        rows = ROWS,
        warmup = recorder.warmup,
        frames = intervals.len(),
        turn_hz = recorder.turn_hz,
        display_hz = recorder.display_hz,
        mean = mean / 1_000_000.0,
        p50 = ms(percentile(&intervals, 50)),
        p95 = ms(percentile(&intervals, 95)),
        p99 = ms(percentile(&intervals, 99)),
        max = ms(*intervals.last().expect("at least one interval")),
        process_per = ms(process_cpu) / count,
        thread_per = ms(thread_cpu) / count,
        process_total = ms(process_cpu),
        thread_total = ms(thread_cpu),
        seconds = total as f64 / 1e9,
        fps = count / (total as f64 / 1e9),
        process_per_s = ms(process_cpu) / (total as f64 / 1e9),
        thread_per_s = ms(thread_cpu) / (total as f64 / 1e9),
    );
    match std::env::var_os("NFR9_OUT") {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, &json) {
                eprintln!("nfr9: could not write {}: {error}", path.to_string_lossy());
                std::process::exit(1);
            }
            eprintln!("nfr9: wrote {}", path.to_string_lossy());
        }
        None => print!("{json}"),
    }
    // The Host's own frame, phase by phase, over the same measured frames.
    let phases = dioxus_compose::frame_phases::snapshot().to_json();
    match std::env::var_os("NFR9_PHASES_OUT") {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, &phases) {
                eprintln!("nfr9: could not write {}: {error}", path.to_string_lossy());
                std::process::exit(1);
            }
        }
        None => eprint!("{phases}"),
    }
    std::process::exit(0);
}

// ------------------------------------------------------------------------------------------
// The page.

/// The bar's width at `seconds`: 100px to 300px over one second, back over the next.
fn driven_width(seconds: f64) -> f64 {
    let phase = seconds % 2.0;
    if phase < 1.0 {
        100.0 + 200.0 * phase
    } else {
        300.0 - 200.0 * (phase - 1.0)
    }
}

fn app() -> Element {
    let tick = use_signal(|| 0u64);
    // Read so that the write below renders this component, and only this one: `Rows` takes
    // no props and is not rendered again.
    let current = *tick.read();
    let seconds = stamp_frame();
    // Asks for the next frame, and only the next one. The task is polled when the Host looks
    // for work after this frame, not inside it (`render_immediate` polls no tasks), so its
    // write dirties the root for the frame after, which the Host then requests.
    spawn(async move {
        let mut tick = tick;
        tick.set(current.wrapping_add(1));
    });
    let mode = RECORDER.with(|cell| cell.borrow().mode);
    let meter = match mode {
        Mode::Driven => {
            let width = driven_width(seconds);
            rsx! { div { id: "meter", style: "width: {width:.3}px" } }
        }
        Mode::Css => {
            // The bench restarts the transition the other way each time it ends; with a
            // 1s transition that is a toggle every second.
            let class = if (seconds as u64) % 2 == 1 { "wide" } else { "" };
            rsx! { div { id: "meter", class: class } }
        }
    };
    rsx! {
        div { id: "meter-row",
            {meter}
            div { id: "beside" }
        }
        Rows {}
    }
}

#[allow(non_snake_case)]
fn Rows() -> Element {
    rsx! {
        div { id: "list", style: "display: flex; flex-direction: column; width: 400px",
            for index in 0..ROWS {
                div {
                    key: "{index}",
                    style: "height: 20px; padding: 0px 8px; background-color: rgb(30, 30, 30)",
                    "Row {index}"
                }
            }
        }
    }
}

fn config() -> HtmlConfig {
    let css = match Mode::from_env() {
        Mode::Driven => DRIVEN_CSS,
        Mode::Css => METER_CSS,
    };
    HtmlConfig {
        stylesheets: vec![css.to_string()],
        ..HtmlConfig::default()
    }
}

fn main() {
    dioxus_compose::LaunchBuilder::new()
        .with_window(
            dioxus_compose::schema::Window::new()
                .with_title("Width transition: dioxus-compose")
                .with_size(WINDOW_WIDTH, WINDOW_HEIGHT),
        )
        .with_html(config)
        .launch(app);
}
