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

here="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
root="$(cd "$here/../.." && pwd)"
target_dir="$root/target/nfr9-width-transition"
results="$here/results/profile"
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
echo "DIOXUS_BIN=$dioxus_bin"; echo "COMPOSE_BIN=$compose_bin"
