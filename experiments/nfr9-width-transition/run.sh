#!/usr/bin/env bash
# Usage: experiments/nfr9-width-transition/run.sh
#
# Builds the dioxus-compose app and the pure Compose app of this experiment in release,
# runs each for the same number of frames, one after the other, and prints their frame
# times side by side. See README.md for what is measured and why.
#
# This is a heavy job: a release cargo build of the HTML path and a Kotlin/Native compile
# and optimised link of Compose. Starting it at a time the machine can carry it is the
# caller's job, not this script's:
#   - run it from a builder, never from a coding or research agent (AGENTS.md, "Background
#     agents"), and with no other build or benchmark running on the machine;
#   - nothing else drawing on the screen, the Mac on mains power, the display awake and not
#     mirrored, so the two runs see the same display;
#   - check the free space first: the release build of the dioxus app is a few GB of
#     target/ while it exists.
#
# Environment:
#   NFR9_FRAMES        intervals measured per app after the warm-up (default 1800, 30s at 60Hz)
#   NFR9_WARMUP        frames thrown away first (default 120)
#   NFR9_TURN_HZ       the rate of the run loop turn both apps are paced by, for counting
#                      missed turns (default 60, the renderer's 1/60 s NSTimer)
#   NFR9_DISPLAY_HZ    the display's refresh rate, recorded only (default: read from
#                      system_profiler)
#   NFR9_BENCH=0       skip the Host-only bench (cargo bench html_frame) that supplies the
#                      Host's own share of a frame
#   NFR9_MODES         dioxus modes to run, space separated (default "driven css")
#   COMPOSE_RUST_DIR   a compose-rust checkout at the rev dioxus-compose pins, for its
#                      Kotlin toolchain wrapper (default: cargo's git checkout of that rev)
#   KEEP_OUTPUTS=1     keep the build outputs instead of deleting them at the end
#
# Everything it writes stays in this directory or in <worktree>/target/nfr9-width-transition.

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
target_dir="$root/target/nfr9-width-transition"
results="$here/results"
compose_dir="$here/compose"
dioxus_dir="$here/dioxus"

frames="${NFR9_FRAMES:-1800}"
warmup="${NFR9_WARMUP:-120}"
turn_hz="${NFR9_TURN_HZ:-60}"
display_hz="${NFR9_DISPLAY_HZ:-$(system_profiler SPDisplaysDataType 2>/dev/null |
    sed -n 's/.*@ *\([0-9.]*\) *Hz.*/\1/p' | head -1)}"
display_hz="${display_hz:-0}"
modes="${NFR9_MODES:-driven css}"

die() {
    echo "run.sh: $*" >&2
    exit 1
}

[[ "$(uname -s)" == "Darwin" && "$(uname -m)" == "arm64" ]] ||
    die "the Compose baseline is linked for macosArm64, which is the renderer this compares against; this is $(uname -s) $(uname -m)"

cleanup() {
    if [[ "${KEEP_OUTPUTS:-0}" == "1" ]]; then
        echo "==> KEEP_OUTPUTS=1: leaving $target_dir and $compose_dir/build"
        return
    fi
    echo "==> deleting build outputs"
    rm -rf "$target_dir" "$compose_dir/build" "$compose_dir/.kotlin" "$compose_dir/.amper" \
        "$compose_dir/kotlin" "$dioxus_dir/Cargo.lock"
}
trap cleanup EXIT

mkdir -p "$results" "$target_dir"

# ------------------------------------------------------------------------------------------
# The environment, written beside the results so a number is never separated from the
# machine that produced it.

{
    echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "dioxus-compose: $(git -C "$root" rev-parse HEAD)"
    echo "macOS: $(sw_vers -productVersion) ($(sw_vers -buildVersion))"
    echo "machine: $(sysctl -n hw.model) $(sysctl -n machdep.cpu.brand_string)"
    echo "memory_bytes: $(sysctl -n hw.memsize)"
    echo "load: $(sysctl -n vm.loadavg)"
    echo "power: $(pmset -g batt | head -1)"
    echo "displays:"
    system_profiler SPDisplaysDataType 2>/dev/null |
        grep -E "Resolution|Refresh|UI Looks like|Main Display" | sed 's/^ */  /'
    echo "rustc: $(rustc --version)"
    echo "frames: $frames warmup: $warmup turn_hz: $turn_hz display_hz: $display_hz"
} > "$results/environment.txt"
cat "$results/environment.txt"

# ------------------------------------------------------------------------------------------
# The dioxus-compose app.

echo "==> patched blitz-dom"
"$root/scripts/apply-patches.sh"

# The workspace's lock, so the versions are the ones the bench was measured with.
cp "$root/Cargo.lock" "$dioxus_dir/Cargo.lock"

echo "==> cargo build --release (dioxus-compose app)"
CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 cargo build --release \
    --manifest-path "$dioxus_dir/Cargo.toml" \
    --target-dir "$target_dir"
dioxus_bin="$target_dir/release/nfr9-dioxus"
[[ -x "$dioxus_bin" ]] || die "cargo did not produce $dioxus_bin"

# ------------------------------------------------------------------------------------------
# The Compose app: compiled by compose-rust's Kotlin toolchain, linked with konanc -opt the
# way compose-rust's renderer/desktop/scripts/build-macos.sh --release links the renderer.

rev="$(sed -n 's/^compose-rust = .*rev = "\([0-9a-f]*\)".*/\1/p' "$root/dioxus-compose/Cargo.toml" | head -1)"
[[ -n "$rev" ]] || die "could not read compose-rust's rev from dioxus-compose/Cargo.toml"
if [[ -z "${COMPOSE_RUST_DIR:-}" ]]; then
    for candidate in "$HOME"/.cargo/git/checkouts/compose-rust-*/"${rev:0:7}"; do
        [[ -d "$candidate/renderer" ]] && COMPOSE_RUST_DIR="$candidate"
    done
fi
[[ -n "${COMPOSE_RUST_DIR:-}" && -x "$COMPOSE_RUST_DIR/renderer/kotlin" ]] ||
    die "no compose-rust checkout at rev ${rev:0:7} with renderer/kotlin; set COMPOSE_RUST_DIR"
echo "==> compose-rust toolchain wrapper from $COMPOSE_RUST_DIR (rev ${rev:0:7})"
cp "$COMPOSE_RUST_DIR/renderer/kotlin" "$compose_dir/kotlin"
chmod +x "$compose_dir/kotlin"

amper_platform=macosArm64
konan_target=macos_arm64
task_dir_name="_app_compile${amper_platform}Debug"
log_dir="$compose_dir/build/nfr9-logs"
build_log="$log_dir/build.log"
rm -rf "$compose_dir/build/tasks"
mkdir -p "$log_dir"

echo "==> kotlin build -m app ($amper_platform)"
# The toolchain's own JVM gets the same heap ceiling a Gradle build here would. It runs no
# Gradle and keeps no daemon, so --no-daemon and --max-workers have nothing to apply to.
(cd "$compose_dir" && KOTLIN_CLI_JAVA_OPTIONS="-Xmx4g" ./kotlin --log-level=debug build -m app) \
    >"$build_log" 2>&1 || { tail -50 "$build_log" >&2; die "the Compose app did not compile; full log: $build_log"; }

klib="$(find "$compose_dir/build/tasks" -mindepth 2 -maxdepth 2 -ipath "*/$task_dir_name/app.klib" | head -1)"
[[ -n "$klib" && -f "$klib" ]] ||
    die "no app.klib under build/tasks/$task_dir_name; found: $(ls "$compose_dir/build/tasks" 2>/dev/null | tr '\n' ' ')"

# The dependency klibs the compile resolved, read out of the debug log exactly as
# build-macos.sh reads them, so the link is handed what the compile used.
libraries_file="$log_dir/libraries.txt"
awk -v target="-target=$konan_target" '
    /^[A-Z]+ / {
        if (wanted) { for (i = 1; i <= count; i++) print libraries[i] }
        wanted = 0; count = 0
        collecting = /Native metadata compilation args/
        next
    }
    collecting && $0 == target { wanted = 1 }
    collecting && /^-library=/ { libraries[++count] = substr($0, 10) }
    END { if (wanted) { for (i = 1; i <= count; i++) print libraries[i] } }
' "$build_log" | grep -v "/build/tasks/" | sort -u > "$libraries_file"
[[ -s "$libraries_file" ]] || die "could not read the resolved klib list out of $build_log"

konan_home=""
for candidate in "$HOME"/Library/Caches/JetBrains/Kotlin/extract.cache/*kotlin-native-prebuilt-*-macos-aarch64*.d; do
    [[ -x "$candidate/bin/konanc" ]] && konan_home="$candidate"
done
[[ -n "$konan_home" ]] || die "no Kotlin/Native compiler in the toolchain cache"

library_args=()
while IFS= read -r line; do library_args+=("-library=$line"); done < "$libraries_file"
compose_out="$compose_dir/build/nfr9"
mkdir -p "$compose_out"
echo "==> konanc -produce program -opt ($konan_target)"
link() {
    "$konan_home/bin/konanc" -produce program -target "$konan_target" -opt \
        -opt-in kotlinx.cinterop.ExperimentalForeignApi \
        "$@" "${library_args[@]}" -o "$compose_out/compose-baseline" \
        >"$log_dir/link.log" 2>&1
}
# The app's klib is included as the program's own module; a konanc that wants it named as a
# library as well gets a second try with it.
link "-Xinclude=$klib" || link "-Xinclude=$klib" "-library=$klib" ||
    { tail -50 "$log_dir/link.log" >&2; die "konanc could not link the Compose app; full log: $log_dir/link.log"; }
compose_bin="$compose_out/compose-baseline.kexe"
[[ -x "$compose_bin" ]] || die "konanc produced no $compose_bin"

# ------------------------------------------------------------------------------------------
# The runs, one at a time.

# Seconds a run may take before it is stopped: the frames at a quarter of the turn rate,
# plus start-up.
limit=$(( (warmup + frames) * 4 / ${turn_hz%.*} + 60 ))

run_one() {
    local name="$1" out="$2"
    shift 2
    rm -f "$out"
    echo "==> running $name (stopped after ${limit}s if it has not finished)"
    "$@" &
    local pid=$!
    ( sleep "$limit"; kill "$pid" 2>/dev/null ) &
    local watchdog=$!
    local status=0
    wait "$pid" || status=$?
    kill "$watchdog" 2>/dev/null || true
    wait "$watchdog" 2>/dev/null || true
    [[ -s "$out" ]] || { echo "run.sh: $name wrote no results (exit $status)" >&2; return 1; }
    # The machines settle between runs.
    sleep 5
}

export NFR9_FRAMES="$frames" NFR9_WARMUP="$warmup" NFR9_TURN_HZ="$turn_hz" NFR9_DISPLAY_HZ="$display_hz"
failed=0
# The baseline asks for frames the way the renderer asks for the Host's (the turn and an
# AppKit redraw per request); compose-turn is the same page on the turn alone, for reference.
NFR9_PACING=renderer NFR9_OUT="$results/compose.json" \
    run_one "compose (renderer pacing)" "$results/compose.json" "$compose_bin" || failed=1
NFR9_PACING=turn NFR9_OUT="$results/compose-turn.json" \
    run_one "compose (turn pacing)" "$results/compose-turn.json" "$compose_bin" || failed=1
for mode in $modes; do
    NFR9_MODE="$mode" NFR9_OUT="$results/dioxus-$mode.json" NFR9_PHASES_OUT="$results/dioxus-$mode-phases.json" \
        run_one "dioxus-compose ($mode)" "$results/dioxus-$mode.json" "$dioxus_bin" || failed=1
done

# ------------------------------------------------------------------------------------------
# The Host's own share of a frame. The window app cannot time it: the Host's per-frame work
# (render, restyle, layout, plan, bridge) runs inside dioxus-compose's HtmlRuntime with no
# hook an application can reach, and compose-rust's own frame timer compiles to nothing in
# release. So the bench that times exactly that work for this page is run here, on the same
# machine, with the measurer that answers text sizes without the renderer.

host_p99_ms=""
if [[ "${NFR9_BENCH:-1}" != "0" ]]; then
    echo "==> cargo bench html_frame (the Host's share of a frame, no window)"
    bench_log="$results/bench.txt"
    (cd "$root" && CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 cargo bench -p dioxus-compose \
        --features patched-blitz --bench html_frame --target-dir "$target_dir" \
        -- ticked_width_transition) >"$results/bench-full.log" 2>&1 || {
        tail -30 "$results/bench-full.log" >&2
        echo "run.sh: the bench failed; full log: $results/bench-full.log" >&2
        failed=1
    }
    grep -E "ticked_width_transition_300_rows" "$results/bench-full.log" > "$bench_log" || true
    total_ns="$(sed -n 's/^html_frame_p99 ticked_width_transition_300_rows_total_ns=\([0-9]*\).*/\1/p' "$bench_log" | head -1)"
    [[ -n "$total_ns" ]] && host_p99_ms="$(awk -v n="$total_ns" 'BEGIN { printf "%.4f", n / 1e6 }')"
fi

# ------------------------------------------------------------------------------------------
# The comparison.

field() {
    sed -n "s/^\"$2\": \\(.*\\),\$/\\1/p; s/^\"$2\": \\(.*\\)\$/\\1/p" "$1" | head -1
}

over() {
    [[ -n "$2" && -n "$1" ]] || { echo "-"; return; }
    awk -v a="$1" -v b="$2" 'BEGIN { if (b == 0) print "-"; else printf "%+.1f%%", (a - b) / b * 100 }'
}

echo
base="$results/compose.json"
base_p99="" base_cpu="" base_ui="" base_cpu_s="" base_ui_s=""
if [[ -s "$base" ]]; then
    base_p99="$(field "$base" p99_ms)"
    base_cpu="$(field "$base" process_cpu_ms_per_frame)"
    base_ui="$(field "$base" ui_thread_cpu_ms_per_frame)"
    base_cpu_s="$(field "$base" process_cpu_ms_per_second)"
    base_ui_s="$(field "$base" ui_thread_cpu_ms_per_second)"
fi
{
echo "turn: ${turn_hz} Hz (period the missed turns are counted against), display: ${display_hz} Hz"
echo "baseline for the overheads: compose (renderer pacing)"
row='%-14s %6s %8s %8s %8s %8s %6s %8s %8s %8s %8s %8s %8s %8s %8s %8s\n'
printf "$row" "app" "fps" "p50 ms" "p95 ms" "p99 ms" "max ms" "missed" "p99 +" \
    "cpu/frm" "cpu/f +" "ui/frm" "ui/f +" "cpu/s" "cpu/s +" "ui/s" "ui/s +"
for file in "$base" "$results/compose-turn.json" "$results"/dioxus-*.json; do
    [[ -s "$file" ]] || continue
    [[ "$file" == *-phases.json ]] && continue
    name="$(basename "$file" .json)"
    p99="$(field "$file" p99_ms)"
    cpu="$(field "$file" process_cpu_ms_per_frame)"
    ui="$(field "$file" ui_thread_cpu_ms_per_frame)"
    cpu_s="$(field "$file" process_cpu_ms_per_second)"
    ui_s="$(field "$file" ui_thread_cpu_ms_per_second)"
    if [[ "$file" == "$base" ]]; then
        a="-" b="-" c="-" d="-" e="-"
    else
        a="$(over "$p99" "$base_p99")" b="$(over "$cpu" "$base_cpu")" c="$(over "$ui" "$base_ui")"
        d="$(over "$cpu_s" "$base_cpu_s")" e="$(over "$ui_s" "$base_ui_s")"
    fi
    printf "$row" "$name" "$(field "$file" frames_per_second)" \
        "$(field "$file" p50_ms)" "$(field "$file" p95_ms)" "$p99" "$(field "$file" max_ms)" \
        "$(field "$file" missed_turns)" "$a" "$cpu" "$b" "$ui" "$c" "$cpu_s" "$d" "$ui_s" "$e"
done
echo
echo "fps:     frames stamped per second (renderer frame callbacks the page took part in)."
echo "cpu/frm: process CPU time (user + system, all threads) per measured frame, ms."
echo "ui/frm:  CPU time of the UI thread, which runs the Host and Compose, per measured frame, ms."
echo "cpu/s, ui/s: the same CPU times per second of wall time, ms/s; valid when the fps differ."
if [[ -n "$host_p99_ms" ]]; then
    echo "Host only (bench, no window, p99 per frame): ${host_p99_ms} ms; see bench.txt for the stages."
else
    echo "Host only: not measured (NFR9_BENCH=0 or the bench failed)."
fi
} | tee "$results/comparison.txt"
echo
echo "The budget: dioxus-compose's p99 frame time stays within +10% of the Compose baseline's."
echo "The CPU columns show the overhead while both keep up with the turn, when the p99s cannot."
echo "Results: $results"

exit "$failed"
