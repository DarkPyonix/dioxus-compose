//! What a streamed delta costs the Host, with and without a long settled document above
//! the block it lands in, and what closing a very long code block costs the frame.
//!
//! The numbers go to standard error in the same `name=value` form as the dioxus-compose
//! benches, and the assertions at the end are the budgets: a delta must cost the same
//! with a hundred kilobytes above it as with nothing above it, give or take a fifth, and
//! must not allocate more often as what is above it grows. The same holds inside a list or a
//! table: a delta on item 300 of a list or row 500 of a table costs what it costs on a list
//! or table of one. "Costs the same" is counted in allocations and allocated bytes, which
//! load on the machine cannot move. Only the frame budget is timed.

use criterion::{Criterion, criterion_group, criterion_main};
use dioxus_compose::Host;
use dioxus_compose::prelude::*;
use dioxus_compose_markdown::{Markdown, MarkdownOptions, MarkdownStream};
use std::cell::RefCell;
use std::time::Instant;

#[path = "../tests/support/work.rs"]
mod work;
use work::{Counting, Work, usual_work};

/// The streaming frame budget: one delta, parsed, diffed and encoded.
const STREAMING_FRAME_BUDGET_NS: u128 = 1_000_000;
/// How many more bytes a delta may allocate with a long settled prefix than with none.
const PREFIX_RATIO_CEILING: f64 = 1.2;

thread_local! {
    static STREAM: RefCell<Option<SyncSignal<MarkdownStream>>> = const { RefCell::new(None) };
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn options() -> MarkdownOptions {
    MarkdownOptions {
        // The highlighter's thread would land work in the middle of a measurement.
        highlight: false,
        ..MarkdownOptions::default()
    }
}

fn streamed() -> Element {
    let stream = use_signal_sync(|| MarkdownStream::new(options()));
    STREAM.with(|slot| *slot.borrow_mut() = Some(stream));
    rsx! {
        Column {
            Markdown { stream, options: options(), on_link: move |_: String| {} }
        }
    }
}

fn stream() -> SyncSignal<MarkdownStream> {
    STREAM.with(|slot| slot.borrow().expect("the screen has not been built"))
}

/// Settled paragraphs, each followed by a blank line, adding up to at least `bytes`.
fn settled(bytes: usize) -> String {
    let mut text = String::new();
    let mut index = 0;
    while text.len() < bytes {
        text.push_str(&format!(
            "Paragraph {index} of the settled part, with **some** emphasis and a \
             [link](https://example.com/{index}) so it is not trivially plain.\n\n"
        ));
        index += 1;
    }
    text
}

/// A Host and the stream its screen draws.
struct Screen {
    host: Host,
    stream: SyncSignal<MarkdownStream>,
}

/// A screen holding `prefix` bytes of settled blocks and a one-kilobyte open paragraph.
fn screen(prefix: usize) -> Screen {
    let mut host = Host::new(streamed);
    let _ = host.rebuild().unwrap();
    let mut stream = stream();
    stream.write().push_delta(&settled(prefix));
    let _ = host.render_frame(0).unwrap();
    let open = "word ".repeat(200);
    stream.write().push_delta(&open);
    let _ = host.render_frame(0).unwrap();
    Screen { host, stream }
}

/// A screen holding `prefix` (a list or a table whose items or rows have settled) and then
/// `open`, the item or row still arriving, with ten deltas already appended to it.
fn container_screen(prefix: &str, open: &str) -> Screen {
    let mut host = Host::new(streamed);
    let _ = host.rebuild().unwrap();
    let mut stream = stream();
    stream.write().push_delta(prefix);
    let _ = host.render_frame(0).unwrap();
    stream.write().push_delta(open);
    let _ = host.render_frame(0).unwrap();
    let mut screen = Screen { host, stream };
    for _ in 0..10 {
        delta(&mut screen);
    }
    screen
}

/// A list of `items` settled items, then a one-kilobyte item still arriving.
fn list_screen(items: usize) -> Screen {
    let prefix: String = (0..items).map(|i| format!("- item {i}\n")).collect();
    container_screen(&prefix, &format!("- {}", "word ".repeat(200)))
}

/// A table of `rows` settled rows under its header, then a row whose last cell is still
/// arriving.
fn table_screen(rows: usize) -> Screen {
    let mut prefix = String::from("| Key | Value |\n|---|---|\n");
    for i in 0..rows {
        prefix.push_str(&format!("| row {i} | val {i} |\n"));
    }
    container_screen(&prefix, &format!("| row x | {}", "word ".repeat(200)))
}

/// One delta as the Host sees it: the parse, then the frame that draws it.
fn delta(screen: &mut Screen) {
    screen.stream.write().push_delta("a ");
    let batch = screen.host.render_frame(0).unwrap();
    std::hint::black_box(batch.len());
}

/// How many times the frame budget may be measured before the bench fails.
///
/// Load on the machine only ever adds time, so one attempt inside the budget shows the code
/// can meet it. The budget is more than ten times what a delta costs on the machine
/// `baseline.json` was measured on.
const ATTEMPTS: usize = 3;

fn p99(mut samples: Vec<u128>) -> u128 {
    samples.sort_unstable();
    samples[(samples.len() * 99).div_ceil(100) - 1]
}

/// The p99 of a delta on `screen`.
fn delta_p99(mut screen: Screen, iterations: usize) -> u128 {
    p99((0..iterations)
        .map(|_| {
            let started = Instant::now();
            delta(&mut screen);
            started.elapsed().as_nanos()
        })
        .collect())
}

/// A five-thousand-line code block arrives open, then its closing fence: the frame that
/// closes it is the one that must stay inside the budget, because that is where the
/// highlighting would land if it ran on this thread.
fn closing_frame_ns() -> u128 {
    let mut host = Host::new(streamed);
    let _ = host.rebuild().unwrap();
    let mut code_stream = stream();
    let code: String = (0..5000)
        .map(|line| format!("let value_{line} = {line}; // line {line}\n"))
        .collect();
    code_stream.write().push_delta(&format!("```rust\n{code}"));
    let _ = host.render_frame(0).unwrap();
    code_stream.write().push_delta("```\n");
    let started = Instant::now();
    let _ = host.render_frame(0).unwrap();
    started.elapsed().as_nanos()
}

fn work_per_delta(mut screen: Screen) -> Work {
    // Warm first, so buffers that grow once are not counted against the steady state.
    for _ in 0..20 {
        delta(&mut screen);
    }
    usual_work(200, || delta(&mut screen))
}

fn benchmarks(criterion: &mut Criterion) {
    let samples = if std::env::var_os("DXC_BENCH_QUICK").is_some() {
        300
    } else {
        2_000
    };

    let mut bare = screen(0);
    criterion.bench_function("markdown_delta_without_prefix", |bencher| {
        bencher.iter(|| delta(&mut bare))
    });
    let mut long = screen(100 * 1024);
    criterion.bench_function("markdown_delta_after_100kb", |bencher| {
        bencher.iter(|| delta(&mut long))
    });

    // What is settled is not looked at again: a delta with 100KB above it, at item 300 of a
    // list or at row 500 of a table does the work of one with nothing above it or at item or
    // row 2.
    // How often a delta allocates is compared between two lengths of the settled part: having
    // one at all costs a few small allocations that no length adds to.
    for (what, short, half, long) in [
        (
            "prefix",
            screen(0),
            Some(screen(50 * 1024)),
            screen(100 * 1024),
        ),
        ("list", list_screen(1), None, list_screen(299)),
        ("table", table_screen(1), None, table_screen(499)),
    ] {
        let (short, long) = (work_per_delta(short), work_per_delta(long));
        let half = half.map_or(short, work_per_delta);
        let ratio = long.bytes as f64 / short.bytes.max(1) as f64;
        eprintln!(
            "markdown_delta_allocations_{what}_short={}",
            short.allocations
        );
        eprintln!(
            "markdown_delta_allocations_{what}_half={}",
            half.allocations
        );
        eprintln!(
            "markdown_delta_allocations_{what}_long={}",
            long.allocations
        );
        eprintln!("markdown_delta_bytes_{what}_short={}", short.bytes);
        eprintln!("markdown_delta_bytes_{what}_long={}", long.bytes);
        eprintln!("markdown_delta_bytes_{what}_ratio={ratio:.3}");
        assert!(
            long.allocations <= half.allocations && ratio <= PREFIX_RATIO_CEILING,
            "{what}: a delta costs {long:?} with a long settled part, {half:?} with a shorter one \
             and {short:?} with the shortest; the settled part is being looked at again"
        );
    }

    // The frame budget: pass if any attempt meets all of it (see `ATTEMPTS`).
    let mut failures = Vec::new();
    for attempt in 1..=ATTEMPTS {
        let mut problems = Vec::new();
        for (name, took) in [
            (
                "p99 markdown_delta_without_prefix_ns",
                delta_p99(screen(0), samples),
            ),
            (
                "p99 markdown_delta_after_100kb_ns",
                delta_p99(screen(100 * 1024), samples),
            ),
            (
                "p99 markdown_delta_list_item_300_ns",
                delta_p99(list_screen(299), samples),
            ),
            (
                "p99 markdown_delta_table_row_500_ns",
                delta_p99(table_screen(499), samples),
            ),
            (
                "markdown_close_5000_line_code_block_frame_ns",
                closing_frame_ns(),
            ),
        ] {
            eprintln!("{name}={took}");
            if took > STREAMING_FRAME_BUDGET_NS {
                problems.push(format!("{name}={took}"));
            }
        }
        if problems.is_empty() {
            return;
        }
        failures.push(format!("attempt {attempt}: {}", problems.join("; ")));
    }
    panic!(
        "over the {STREAMING_FRAME_BUDGET_NS}ns frame budget on all {ATTEMPTS} attempts:\n{}",
        failures.join("\n")
    );
}

criterion_group!(benches, benchmarks);
criterion_main!(benches);
