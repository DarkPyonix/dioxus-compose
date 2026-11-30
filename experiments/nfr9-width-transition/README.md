# NFR-9 for a width transition: dioxus-compose beside pure Compose

NFR-9 asks that a screen built with dioxus-compose take no more than 10% longer per frame,
at p99, than the same screen built in pure Compose (release builds, same machine). FR-34.2
criterion 4 asks for that judgement while an animation the Host advances is running. This
experiment produces the two numbers to judge it with.

The screen is the page of `fr34_html_frame/ticked_width_transition_300_rows` in
`dioxus-compose/benches/html_frame.rs`: a 20px row holding a red bar and a 20px green box
beside it, then a 400px column of 300 rows, each 20px tall with 8px of padding on each side,
background `rgb(30, 30, 30)`, reading "Row N". The bar's `width` moves from 100px to 300px
over one second, linear, and back over the next, without pause. The window is 400 by 800,
the size the bench lays the page out at.

## The two apps

- `dioxus/`: a Rust binary on dioxus-compose's HTML path, launched like the samples
  (`LaunchBuilder::with_html`), linking the compose-rust macOS renderer that
  dioxus-compose's pinned compose-rust resolves (Kotlin/Native, Compose fork
  1.11.1-ext.6, AppKit and Metal window). Its own package with an empty `[workspace]`, so
  the repository's workspace does not depend on it; it uses the workspace's `Cargo.lock`
  and the patched blitz-dom.
- `compose/`: the same page written in Compose (`Animatable` with
  `tween(1000, LinearEasing)` on `Modifier.width`, `Column` with `verticalScroll`,
  `BasicText` at 16sp). It uses the same Compose fork, the same Kotlin/Native window
  (`org.thisisthepy.compose.window:native-macos`) and the same Kotlin toolchain wrapper
  (`renderer/kotlin` of compose-rust at the pinned rev) as the renderer. It is compiled to a
  klib by that toolchain and linked with `konanc -produce program -opt`, the way
  compose-rust's `build-macos.sh --release` links the renderer, so both sides are optimised
  by the same compiler.

The dioxus app has two modes (`NFR9_MODE`):

- `driven` (default): the bar's width is computed from each frame's clock and written as an
  inline style. Every frame goes through the VirtualDom, restyles and lays out the whole
  page in blitz, plans it and sends the change to the renderer. That is the work a Host
  tick of a layout transition does, without depending on whether the window's Host ticks.
- `css`: the bench's stylesheet unchanged (`transition: width 1s linear`) with the `wide`
  class toggled every second, as the bench restarts it.

  At dioxus-compose `7d5680f71`, the window runtime (`HtmlRuntime` in
  `dioxus-compose/src/html/runtime.rs`) never calls `HtmlDom::set_time` or `HtmlDom::tick`
  and ignores the frame time it is handed. In a window the document clock therefore stays
  at 0, the transition never advances, and the bar stays where the transition starts. If
  the screen shows a still bar in this mode, that is the reason, and the `css` numbers
  measure the frame loop with a ticking document that does not move, not the animation.
  The bench, which calls `tick` itself, is not affected.

## How a frame is timed, on both sides

**Pacing.** The compose-rust macOS renderer (single window, `renderer/macos/src/MacosRenderer.kt`
at the pinned rev) draws a frame on two clocks:

1. a turn of the main run loop: an `NSTimer` every 1/60 s calls the window's `pumpHost(0)`,
   which draws when a frame is due (`startSingleWindowTurns`);
2. AppKit's display pass: every frame the Host asks for (`compose_rust_renderer_request_frame`
   -> `FrameRequests.request()`) is collected on `Dispatchers.Default` and turned into
   `window.requestFrame()` on the main queue, which sets `needsDisplay`, and AppKit then draws
   the view (`updateLayer` -> `paintFrame` -> `scene.render`) at its next display refresh,
   75 Hz on the measured machine.

The Host's frame (`serveFrameRequests` -> `withFrameNanos` -> `render_frame`) is served at
whichever of the two comes first. dioxus-compose asks for the next frame as soon as one
finishes while anything animates (`arm_scheduler_wake` -> `poll_work` ->
`request_frame_from_worker`), so an animating window gets frames from both clocks: 94 to
114 a second in run 2, with intervals alternating near 8 ms and 17 ms. This is how every
animating dioxus-compose window app on macOS is paced today, not something the experiment
adds, and the app cannot avoid it: any frame request becomes an AppKit redraw. Whether it
is wanted (more frames than the 60 Hz turn, at uneven intervals, each costing a full Host
frame) is a question for compose-rust's renderer.

So the Compose baseline is paced the same way by default (`NFR9_PACING=renderer`): after
each frame it posts `window.requestFrame()` to the main queue, as the renderer does for each
Host request, on top of the same 60 Hz `pumpHost` turn with the same guard. The run also
records `compose-turn`, the same page on the turn alone (`NFR9_PACING=turn`, 60 frames a
second), for reference. Overheads are taken against `compose` (renderer pacing). Missed
turns are counted against `NFR9_TURN_HZ` (default 60) and mean little under renderer pacing.

Because the frame rates may still differ, the table also gives CPU per second of wall time,
which compares the two apps whatever their frame counts.

**Frame interval.** The interval between consecutive stamps holds everything a frame
costs, and is capped below by the 60 Hz turn. When both apps keep up, both p99s sit near
16.7 ms and the interval cannot show how much of the turn each used.

**CPU per frame.** So both apps also read two clocks with `clock_gettime` at the first
measured frame and at the last, inside the frame callback: `CLOCK_PROCESS_CPUTIME_ID`
(user and system time of every thread of the process) and `CLOCK_THREAD_CPUTIME_ID` on
the UI thread, which is the main thread and runs the Host as well as Compose. Each is
divided by the measured frames. These show the overhead while both apps keep up.

**The Host's own share.** The window app cannot time the Host by itself: its per-frame
work (render, restyle, layout, plan, bridge) runs inside dioxus-compose's `HtmlRuntime`
with no hook an application can reach, and compose-rust's frame timer compiles to nothing
in release. `run.sh` therefore runs `cargo bench --bench html_frame` for this page on the
same machine (unless `NFR9_BENCH=0`) and prints its p99 total beside the table. The bench
sizes text with a fixed advance rather than the renderer's measurer.

Each app throws away `NFR9_WARMUP` frames, then records `NFR9_FRAMES` intervals and writes:

| field | meaning |
| --- | --- |
| `p50_ms`, `p95_ms`, `p99_ms`, `max_ms`, `mean_ms` | frame interval, nearest-rank percentiles |
| `missed_turns` | turns with no frame: the sum over intervals of round(interval / turn period) - 1 |
| `long_frames` | intervals longer than 1.5 turn periods |
| `process_cpu_ms_per_frame` | process CPU time over the measured frames, per frame |
| `ui_thread_cpu_ms_per_frame` | UI thread CPU time over the measured frames, per frame |
| `frames_per_second` | measured frames per second of wall time |
| `process_cpu_ms_per_second`, `ui_thread_cpu_ms_per_second` | the CPU times per second of wall time |
| `pacing` | `renderer` or `turn` (Compose); the dioxus app is always paced by the renderer |
| `turn_hz`, `display_hz` | the turn rate the counts were made against, and the display's rate |

## Running it

From the worktree root, on an Apple Silicon Mac:

```sh
experiments/nfr9-width-transition/run.sh
```

The script applies the blitz-dom patch, builds the dioxus app with
`CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 cargo build --release` into
`target/nfr9-width-transition/`, compiles and links the Compose app under `compose/build/`,
runs Compose, then each dioxus mode, one at a time with a watchdog, runs the Host bench,
prints the table and saves it to `results/comparison.txt`, and deletes the build outputs
unless `KEEP_OUTPUTS=1`. The Kotlin toolchain runs no Gradle and keeps no daemon; its JVM is
given `-Xmx4g` through `KOTLIN_CLI_JAVA_OPTIONS`.

The table has, per app: p50, p95, p99 and max interval, missed turns, the p99 overhead
against Compose, process CPU per frame and its overhead, UI thread CPU per frame and its
overhead, and below it the Host-only p99 from the bench.

It is a heavy job. Run it from a builder with nothing else building, on mains power, with
the window left alone and nothing else animating on screen.

Other settings: `NFR9_FRAMES` (default 1800), `NFR9_WARMUP` (default 120), `NFR9_MODES`
(default `driven css`), `NFR9_TURN_HZ` (default 60), `NFR9_PACING` (Compose only, when started by hand), `NFR9_DISPLAY_HZ` (default read from
`system_profiler`), `NFR9_BENCH=0`, `COMPOSE_RUST_DIR` (a compose-rust checkout at the
pinned rev, for its `renderer/kotlin`; defaults to cargo's git checkout of it).

Each app can also be started by hand: `NFR9_OUT=<file>` writes the JSON there instead of
stdout, and the process exits after the last frame.

## What to record with a result

`results/environment.txt` is written by every run: date, dioxus-compose commit, macOS
version, machine model and CPU, memory, load average, power source, the displays and their
refresh rates, rustc, and the frame settings. Record beside it the compose-rust rev and the
renderer it resolved (downloaded release or `DXC_MACOS_NATIVE_LIB`), and whether the
display was external or built in.
