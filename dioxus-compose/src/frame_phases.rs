//! Where the Host's frame time goes, phase by phase. Only with the `frame-phases` feature.
//!
//! A frame here is one Host call that renders: a `render_frame`, or an event dispatch that
//! runs a handler and then renders. It starts when the outermost runtime call of that Host
//! call starts (`handle_event` for an event, `render` for a frame) and ends when the
//! runtime's `poll_work`, the last thing the Host asks of the runtime before it closes the
//! batch, returns. That span is [`Phase::HostFrame`]. Everything compose-rust does before
//! the first runtime call (`Batch::begin`) is outside it, which is a handful of stores.
//!
//! Inside a frame, each other [`Phase`] is timed with [`std::time::Instant`] at its
//! boundaries. The phases are exclusive: a phase that runs inside another (a measure call
//! inside the layout pass) is taken out of the outer one, so the layout figure is the
//! layout's own work and the measure figure is the time the renderer spent answering. The
//! exclusive phases therefore add up to no more than [`Phase::HostFrame`], and what is left
//! is work that belongs to no named phase (the scroll and focus records, widget islands,
//! the Host's own message flush).
//!
//! The batch is closed once more, at the start of `poll_work`, to read how many records
//! and bytes the frame sends and how long encoding the arena takes ([`Phase::BatchFinish`]).
//! Closing is idempotent, so the batch the Host then closes for real is the same bytes. That
//! second close is the one cost this module adds to the frame it measures, and it is
//! counted, not hidden.
//!
//! Nothing allocates per frame: the counters live in one thread-local block allocated the
//! first time a frame is recorded. Only the UI thread renders, so the figures are that
//! thread's.
//!
//! Without the feature, this module does not exist and the timers compile to nothing.
//! `dioxus_compose::frame_phases` is then not a path, so code that reads the figures has to
//! enable the feature itself.
//!
//! Reading the figures: [`take`] returns them and starts over, [`snapshot`] returns them as
//! they are, [`reset`] starts over (at the end of a warm-up, say), and [`dump`] writes them
//! as JSON to the file named by `DXC_FRAME_PHASES_OUT`, or to standard error. Setting
//! `DXC_FRAME_PHASES_EVERY=<n>` makes the Host write that JSON by itself every `n` frames,
//! for an application that cannot be changed.

use std::cell::RefCell;
use std::time::Instant;

/// How many nodes a layout restyled and laid out, read with `HtmlDom::last_layout_work`.
pub use crate::layout::LayoutWork;

/// How many display list entries a layout built, read with `HtmlDom::display_list_stats`.
pub use crate::dom::DisplayListStats;

/// A part of the Host's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Phase {
    /// The whole frame, from the first runtime call of the Host call to the end of
    /// `poll_work`. Not exclusive: every other phase is inside it.
    HostFrame,
    /// An event handler the renderer named, in a dispatch that renders afterwards.
    EventHandler,
    /// The VirtualDom: components rendered, diffed, and the edits applied to the document
    /// (HTML) or written as records (widgets).
    VirtualDom,
    /// Stylo's style resolution, with the extra passes a running motion needs (the catch-up
    /// and the settle pass past the end of every transition).
    StyleResolve,
    /// The layout pass (Taffy and text), not counting the measure calls it makes.
    Layout,
    /// Building the display list from the laid out document, and the bookkeeping after it.
    DisplayList,
    /// Building the plan (the renderer's tree) from the display list.
    Plan,
    /// Diffing the plan against the last one and encoding the records that changed.
    BridgeApply,
    /// Closing the batch: the arena the renderer reads, with the strings fixed up.
    BatchFinish,
    /// The runtime's `poll_work` after the frame: spawned tasks run here, and whether to ask
    /// for another frame is decided.
    PollWork,
    /// Waiting in the renderer's synchronous measure call. Renderer time spent inside the
    /// Host's frame.
    MeasureWait,
}

impl Phase {
    /// Every phase, in the order the JSON lists them.
    pub const ALL: [Phase; PHASES] = [
        Phase::HostFrame,
        Phase::EventHandler,
        Phase::VirtualDom,
        Phase::StyleResolve,
        Phase::Layout,
        Phase::DisplayList,
        Phase::Plan,
        Phase::BridgeApply,
        Phase::BatchFinish,
        Phase::PollWork,
        Phase::MeasureWait,
    ];

    /// The phases that do not overlap one another, which together cover no more than
    /// [`Phase::HostFrame`].
    pub const EXCLUSIVE: [Phase; PHASES - 1] = [
        Phase::EventHandler,
        Phase::VirtualDom,
        Phase::StyleResolve,
        Phase::Layout,
        Phase::DisplayList,
        Phase::Plan,
        Phase::BridgeApply,
        Phase::BatchFinish,
        Phase::PollWork,
        Phase::MeasureWait,
    ];

    /// The name in the JSON.
    pub fn name(self) -> &'static str {
        match self {
            Phase::HostFrame => "host_frame",
            Phase::EventHandler => "event_handler",
            Phase::VirtualDom => "virtual_dom",
            Phase::StyleResolve => "style_resolve",
            Phase::Layout => "layout",
            Phase::DisplayList => "display_list",
            Phase::Plan => "plan",
            Phase::BridgeApply => "bridge_apply",
            Phase::BatchFinish => "batch_finish",
            Phase::PollWork => "poll_work",
            Phase::MeasureWait => "measure_wait",
        }
    }
}

/// A per-frame count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Counter {
    /// Measure calls made to the renderer.
    MeasureCalls,
    /// Texts and nodes asked about in those calls.
    MeasuredItems,
    /// Records in the batch, as its header counts them.
    BatchRecords,
    /// Bytes in the batch handed to the renderer.
    BatchBytes,
    /// Display list entries built, rather than taken unchanged from the list before.
    EntriesBuilt,
    /// Plan nodes made, rather than kept from the plan before.
    PlanNodesPlaced,
}

impl Counter {
    /// Every counter, in the order the JSON lists them.
    pub const ALL: [Counter; COUNTERS] = [
        Counter::MeasureCalls,
        Counter::MeasuredItems,
        Counter::BatchRecords,
        Counter::BatchBytes,
        Counter::EntriesBuilt,
        Counter::PlanNodesPlaced,
    ];

    /// The name in the JSON.
    pub fn name(self) -> &'static str {
        match self {
            Counter::MeasureCalls => "measure_calls",
            Counter::MeasuredItems => "measured_items",
            Counter::BatchRecords => "batch_records",
            Counter::BatchBytes => "batch_bytes",
            Counter::EntriesBuilt => "entries_built",
            Counter::PlanNodesPlaced => "plan_nodes_placed",
        }
    }
}

const PHASES: usize = 11;
const COUNTERS: usize = 6;
/// Values below this have a bucket each; above it, eight buckets per power of two, so a
/// percentile is within 12.5% of the true value.
const LINEAR: usize = 16;
const BUCKETS: usize = LINEAR + (64 - 4) * 8;
const MAX_DEPTH: usize = 32;

fn bucket_of(value: u64) -> usize {
    if value < LINEAR as u64 {
        return value as usize;
    }
    let exponent = 63 - value.leading_zeros() as usize;
    let mantissa = ((value >> (exponent - 3)) & 7) as usize;
    LINEAR + (exponent - 4) * 8 + mantissa
}

/// The largest value that falls in `bucket`.
fn bucket_ceiling(bucket: usize) -> u64 {
    if bucket < LINEAR {
        return bucket as u64;
    }
    let exponent = (bucket - LINEAR) / 8 + 4;
    let mantissa = ((bucket - LINEAR) % 8) as u64;
    ((8 + mantissa + 1) << (exponent - 3)).wrapping_sub(1)
}

/// One value per frame, summarised.
struct Accumulator {
    frames: u64,
    total: u64,
    min: u64,
    max: u64,
    histogram: [u32; BUCKETS],
}

impl Accumulator {
    const EMPTY: Accumulator = Accumulator {
        frames: 0,
        total: 0,
        min: u64::MAX,
        max: 0,
        histogram: [0; BUCKETS],
    };

    fn add(&mut self, value: u64) {
        self.frames += 1;
        self.total = self.total.saturating_add(value);
        self.min = self.min.min(value);
        self.max = self.max.max(value);
        let bucket = bucket_of(value);
        self.histogram[bucket] = self.histogram[bucket].saturating_add(1);
    }

    fn percentile(&self, percent: u64) -> u64 {
        if self.frames == 0 {
            return 0;
        }
        // Nearest rank.
        let rank = (self.frames * percent).div_ceil(100).max(1);
        let mut seen = 0u64;
        for (bucket, &count) in self.histogram.iter().enumerate() {
            seen += u64::from(count);
            if seen >= rank {
                return bucket_ceiling(bucket).min(self.max).max(self.min);
            }
        }
        self.max
    }

    fn series(&self) -> Series {
        Series {
            frames: self.frames,
            total: self.total,
            min: if self.frames == 0 { 0 } else { self.min },
            max: self.max,
            p50: self.percentile(50),
            p90: self.percentile(90),
            p99: self.percentile(99),
        }
    }
}

/// A timer running inside a frame.
#[derive(Clone, Copy)]
struct Open {
    phase: Phase,
    started: Instant,
    /// Time spent in phases nested inside this one, taken out of its own.
    nested: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Opener {
    Render,
    Event,
}

struct State {
    /// The frame being recorded, and what opened it.
    frame: Option<(Instant, Opener)>,
    /// When the last outermost runtime call of the open frame ended.
    last_mark: Option<Instant>,
    /// How deep the runtime calls are nested: islands call their own runtimes' methods
    /// from inside the window's.
    call_depth: u32,
    stack: [Option<Open>; MAX_DEPTH],
    depth: usize,
    /// This frame's figures, folded into the accumulators when it ends.
    phase_ns: [u64; PHASES],
    counts: [u64; COUNTERS],
    phases: [Accumulator; PHASES],
    counters: [Accumulator; COUNTERS],
    frames: u64,
    dump_every: Option<u64>,
}

impl State {
    fn new() -> Self {
        Self {
            frame: None,
            last_mark: None,
            call_depth: 0,
            stack: [None; MAX_DEPTH],
            depth: 0,
            phase_ns: [0; PHASES],
            counts: [0; COUNTERS],
            phases: [const { Accumulator::EMPTY }; PHASES],
            counters: [const { Accumulator::EMPTY }; COUNTERS],
            frames: 0,
            dump_every: std::env::var("DXC_FRAME_PHASES_EVERY")
                .ok()
                .and_then(|value| value.parse().ok())
                .filter(|&every| every > 0),
        }
    }

    fn open(&mut self, now: Instant, opener: Opener) {
        self.frame = Some((now, opener));
        self.last_mark = None;
        self.depth = 0;
        self.phase_ns = [0; PHASES];
        self.counts = [0; COUNTERS];
    }

    fn discard(&mut self) {
        self.frame = None;
        self.last_mark = None;
        self.depth = 0;
    }

    /// Ends the open frame at `end`. Returns whether it is time to write the JSON.
    fn close(&mut self, end: Instant) -> bool {
        let Some((started, _)) = self.frame.take() else {
            return false;
        };
        self.phase_ns[Phase::HostFrame as usize] =
            end.saturating_duration_since(started).as_nanos() as u64;
        for (accumulator, &value) in self.phases.iter_mut().zip(&self.phase_ns) {
            accumulator.add(value);
        }
        for (accumulator, &value) in self.counters.iter_mut().zip(&self.counts) {
            accumulator.add(value);
        }
        self.frames += 1;
        self.depth = 0;
        self.last_mark = None;
        self.dump_every
            .is_some_and(|every| self.frames.is_multiple_of(every))
    }

    fn stats(&self) -> FramePhaseStats {
        FramePhaseStats {
            frames: self.frames,
            phases: std::array::from_fn(|index| self.phases[index].series()),
            counters: std::array::from_fn(|index| self.counters[index].series()),
        }
    }

    fn reset(&mut self) {
        self.phases = [const { Accumulator::EMPTY }; PHASES];
        self.counters = [const { Accumulator::EMPTY }; COUNTERS];
        self.frames = 0;
    }
}

thread_local! {
    static STATE: RefCell<Option<Box<State>>> = const { RefCell::new(None) };
}

fn with_state<R>(action: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE
        .try_with(|cell| {
            let mut slot = cell.try_borrow_mut().ok()?;
            let state = slot.get_or_insert_with(|| Box::new(State::new()));
            Some(action(state))
        })
        .ok()
        .flatten()
}

/// One phase, or one value per frame, summarised over the frames recorded.
///
/// Times are nanoseconds; counters are counts. Every frame counts once, including frames in
/// which the phase did not run (as zero), so `p50` is the median frame's figure. The
/// percentiles come from a histogram with eight buckets per power of two and are the top of
/// the bucket they fall in, so they are at most 12.5% high.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Series {
    pub frames: u64,
    pub total: u64,
    pub min: u64,
    pub max: u64,
    pub p50: u64,
    pub p90: u64,
    pub p99: u64,
}

impl Series {
    /// The mean per frame.
    pub fn mean(&self) -> f64 {
        if self.frames == 0 {
            0.0
        } else {
            self.total as f64 / self.frames as f64
        }
    }
}

/// The figures of every frame recorded since the last [`take`] or [`reset`].
#[derive(Clone, Debug, PartialEq)]
pub struct FramePhaseStats {
    pub frames: u64,
    phases: [Series; PHASES],
    counters: [Series; COUNTERS],
}

impl FramePhaseStats {
    /// The figures of one phase, in nanoseconds.
    pub fn phase(&self, phase: Phase) -> &Series {
        &self.phases[phase as usize]
    }

    /// The figures of one counter.
    pub fn counter(&self, counter: Counter) -> &Series {
        &self.counters[counter as usize]
    }

    /// The total of the exclusive phases, which is at most `phase(HostFrame).total`.
    pub fn exclusive_total(&self) -> u64 {
        Phase::EXCLUSIVE
            .iter()
            .map(|&phase| self.phase(phase).total)
            .sum()
    }

    /// The figures as JSON: per phase (nanoseconds) and per counter, the frame count, total,
    /// mean, min, max, p50, p90 and p99, and the host frame time no phase accounts for.
    pub fn to_json(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        let host = self.phase(Phase::HostFrame).total;
        let _ = write!(
            out,
            "{{\n  \"frames\": {},\n  \"unit\": \"ns\",\n  \"unattributed_total\": {},\n  \"phases\": {{",
            self.frames,
            host.saturating_sub(self.exclusive_total()),
        );
        for (index, phase) in Phase::ALL.iter().enumerate() {
            let separator = if index == 0 { "" } else { "," };
            let _ = write!(out, "{separator}\n    \"{}\": ", phase.name());
            write_series(&mut out, self.phase(*phase));
        }
        out.push_str("\n  },\n  \"counters\": {");
        for (index, counter) in Counter::ALL.iter().enumerate() {
            let separator = if index == 0 { "" } else { "," };
            let _ = write!(out, "{separator}\n    \"{}\": ", counter.name());
            write_series(&mut out, self.counter(*counter));
        }
        out.push_str("\n  }\n}\n");
        out
    }
}

fn write_series(out: &mut String, series: &Series) {
    use std::fmt::Write;
    let _ = write!(
        out,
        "{{ \"frames\": {}, \"total\": {}, \"mean\": {:.1}, \"min\": {}, \"max\": {}, \"p50\": {}, \"p90\": {}, \"p99\": {} }}",
        series.frames,
        series.total,
        series.mean(),
        series.min,
        series.max,
        series.p50,
        series.p90,
        series.p99,
    );
}

/// The figures since the last [`take`] or [`reset`], and starts over. A frame still open
/// (when this is called from inside one) is not in them and keeps being recorded.
pub fn take() -> FramePhaseStats {
    with_state(|state| {
        let stats = state.stats();
        state.reset();
        stats
    })
    .unwrap_or_else(empty)
}

/// The figures since the last [`take`] or [`reset`], leaving them in place.
pub fn snapshot() -> FramePhaseStats {
    with_state(|state| state.stats()).unwrap_or_else(empty)
}

/// Starts over, as at the end of a warm-up.
pub fn reset() {
    let _ = with_state(State::reset);
}

/// Writes [`snapshot`] as JSON to the file `DXC_FRAME_PHASES_OUT` names, or to standard
/// error when it is not set.
pub fn dump() -> std::io::Result<()> {
    write_json(&snapshot().to_json())
}

fn write_json(json: &str) -> std::io::Result<()> {
    match std::env::var_os("DXC_FRAME_PHASES_OUT") {
        Some(path) => std::fs::write(path, json),
        None => {
            eprint!("{json}");
            Ok(())
        }
    }
}

fn empty() -> FramePhaseStats {
    FramePhaseStats {
        frames: 0,
        phases: [Series::default(); PHASES],
        counters: [Series::default(); COUNTERS],
    }
}

// ------------------------------------------------------------------------------------------
// What the runtimes call. Reached through the crate's `frame_phase!` macros, which compile
// to nothing without the feature.

/// Times one phase while it lives. Does nothing outside a frame.
pub(crate) struct Span {
    active: bool,
}

impl Span {
    #[inline]
    pub(crate) fn enter(phase: Phase) -> Self {
        let now = Instant::now();
        let active = with_state(|state| {
            if state.frame.is_none() || state.depth >= MAX_DEPTH {
                return false;
            }
            state.stack[state.depth] = Some(Open {
                phase,
                started: now,
                nested: 0,
            });
            state.depth += 1;
            true
        })
        .unwrap_or(false);
        Self { active }
    }
}

impl Drop for Span {
    #[inline]
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let now = Instant::now();
        let _ = with_state(|state| {
            if state.frame.is_none() || state.depth == 0 {
                return;
            }
            state.depth -= 1;
            let Some(open) = state.stack[state.depth].take() else {
                return;
            };
            let elapsed = now.saturating_duration_since(open.started).as_nanos() as u64;
            state.phase_ns[open.phase as usize] += elapsed.saturating_sub(open.nested);
            if state.depth > 0
                && let Some(parent) = state.stack[state.depth - 1].as_mut()
            {
                parent.nested += elapsed;
            }
        });
    }
}

/// Which runtime method a [`Call`] marks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallKind {
    Render,
    Event,
    Poll,
}

/// Marks a runtime method the Host called. The outermost one opens the frame (`Render`,
/// `Event`) or closes it (`Poll`, when it returns).
pub(crate) struct Call {
    kind: CallKind,
    outer: bool,
}

impl Call {
    #[inline]
    pub(crate) fn enter(kind: CallKind) -> Self {
        let now = Instant::now();
        let mut dump = false;
        let outer = with_state(|state| {
            state.call_depth += 1;
            if state.call_depth != 1 {
                return false;
            }
            match (kind, state.frame) {
                // A frame a render left open, with no `poll_work` after it, ended when that
                // render did.
                (CallKind::Render, Some((_, Opener::Render))) | (CallKind::Event, Some(_)) => {
                    let end = state.last_mark.unwrap_or(now);
                    dump = state.close(end);
                    state.open(
                        now,
                        if kind == CallKind::Event {
                            Opener::Event
                        } else {
                            Opener::Render
                        },
                    );
                }
                // The render of an event dispatch is in the frame the event opened.
                (CallKind::Render, Some((_, Opener::Event))) => {}
                (CallKind::Render, None) => state.open(now, Opener::Render),
                (CallKind::Event, None) => state.open(now, Opener::Event),
                (CallKind::Poll, _) => {}
            }
            true
        })
        .unwrap_or(false);
        if dump {
            write_auto_dump();
        }
        Self { kind, outer }
    }
}

impl Drop for Call {
    #[inline]
    fn drop(&mut self) {
        let now = Instant::now();
        let mut dump = false;
        let _ = with_state(|state| {
            state.call_depth = state.call_depth.saturating_sub(1);
            if !self.outer {
                return;
            }
            match self.kind {
                CallKind::Poll => dump = state.close(now),
                CallKind::Render | CallKind::Event => {
                    if state.frame.is_some() {
                        state.last_mark = Some(now);
                    }
                }
            }
        });
        if dump {
            write_auto_dump();
        }
    }
}

fn write_auto_dump() {
    if let Err(error) = dump() {
        eprintln!("dioxus-compose: could not write the frame phases: {error}");
    }
}

/// Forgets the frame an event opened when its handler failed: the Host renders nothing
/// after a refused event, so there is no frame to record.
pub(crate) fn event_failed() {
    let _ = with_state(|state| {
        if state.call_depth == 1 && matches!(state.frame, Some((_, Opener::Event))) {
            state.discard();
        }
    });
}

/// Counts one measure call to the renderer asking about `items` texts or nodes. Call it
/// beside the [`Phase::MeasureWait`] span.
pub(crate) fn measure_call(items: usize) {
    let _ = with_state(|state| {
        if state.frame.is_some() {
            state.counts[Counter::MeasureCalls as usize] += 1;
            state.counts[Counter::MeasuredItems as usize] += items as u64;
        }
    });
}

/// Adds `value` to `counter` in the frame that is open, if one is.
pub(crate) fn count(counter: Counter, value: usize) {
    let _ = with_state(|state| {
        if state.frame.is_some() {
            state.counts[counter as usize] += value as u64;
        }
    });
}

/// Closes `batch` to time the encoding and count its records and bytes. The batch keeps
/// whatever error it carried, so the Host's own close still refuses it.
pub(crate) fn probe_batch(batch: &mut compose_rust::Batch) {
    // Only the window's own runtime: an island's runtime has a batch of its own that the
    // Host never sends.
    let in_frame =
        with_state(|state| state.frame.is_some() && state.call_depth == 1).unwrap_or(false);
    if !in_frame {
        return;
    }
    let _span = Span::enter(Phase::BatchFinish);
    let outcome = match batch.finish() {
        Ok(bytes) => {
            let records = bytes
                .get(8..12)
                .map(|count| u32::from_le_bytes([count[0], count[1], count[2], count[3]]))
                .unwrap_or(0);
            Ok((records, bytes.len()))
        }
        Err(error) => Err(error),
    };
    match outcome {
        Ok((records, bytes)) => {
            let _ = with_state(|state| {
                state.counts[Counter::BatchRecords as usize] += u64::from(records);
                state.counts[Counter::BatchBytes as usize] += bytes as u64;
            });
        }
        Err(error) => batch.fail(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_hold_their_values() {
        for value in [
            0u64,
            1,
            15,
            16,
            17,
            100,
            1_000,
            123_456,
            9_999_999,
            u64::MAX / 2,
        ] {
            let bucket = bucket_of(value);
            assert!(bucket < BUCKETS, "{value}");
            assert!(bucket_ceiling(bucket) >= value, "{value}");
            if bucket > 0 {
                assert!(bucket_ceiling(bucket - 1) < value, "{value}");
            }
        }
    }
}
