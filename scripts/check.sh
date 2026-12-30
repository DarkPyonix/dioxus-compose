#!/usr/bin/env bash
# Usage: ./scripts/check.sh [--full]
#
# Runs the repository's quality gate: the Rust workspace. The default uses Criterion's
# quick mode for local and CI presubmit checks; --full runs the full benchmark sample.
#
# The renderer is compose-rust's, built and tested in that repository. Nothing here builds
# Kotlin.
#
# Everything below runs with compose-rust's `mock-renderer` feature on. The tests drive the
# Host and read the records it writes; none of them draws, so none of them needs the
# renderer the default `native-renderer` feature downloads, and a gate that fetched one
# would fail whenever the published renderer and the pinned compose-rust disagree, for a
# reason no change here can fix. Feature unification turns it on for every crate in the
# workspace that depends on dioxus-compose. The default build is still compiled once, by
# the docs.rs check at the end, which takes the renderer feature's code path without
# linking a renderer.

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

full=0

for arg in "$@"; do
    case "$arg" in
        --full) full=1 ;;
        *) echo "usage: $0 [--full]" >&2; exit 2 ;;
    esac
done

if [[ $full -eq 1 ]]; then
    bench_args=(--noplot)
    unset DXC_BENCH_QUICK
else
    bench_args=(--quick --noplot)
    export DXC_BENCH_QUICK=1
fi

# The workspace patches blitz-dom with a directory this script builds. Cargo stops at
# "failed to load source for dependency `blitz-dom`" when it is missing.
"$repo_root/scripts/apply-patches.sh" || {
    echo "check.sh: scripts/apply-patches.sh failed, so cargo cannot load the workspace" >&2
    echo "check.sh: it downloads blitz-dom 0.3.0-beta.7 from crates.io into .scratch/patched/" >&2
    exit 1
}

mock=(--features dioxus-compose/mock-renderer,dioxus-compose/patched-blitz)

# Every stage runs whatever failed before it, and the gate fails at the end with the list.
# Stopping at the first failure hid the result of every stage after it.
failed=()
stage() {
    "$@" || failed+=("$*")
}

stage cargo fmt --all -- --check
stage cargo clippy --workspace --all-targets "${mock[@]}" -- -D warnings
stage cargo test --workspace --no-fail-fast "${mock[@]}"
# The frame phase timers are behind an opt-in feature that nothing above turns on, so they
# are linted and tested with it on here.
phases=(--features mock-renderer,patched-blitz,frame-phases)
stage cargo clippy -p dioxus-compose --all-targets "${phases[@]}" -- -D warnings
stage cargo test -p dioxus-compose --no-fail-fast "${phases[@]}" --lib --test nfr9_frame_phases frame_phases
stage cargo test -p dioxus-compose --no-fail-fast "${phases[@]}" --test nfr9_css_transition_scope --test nfr9_window_paint
# `WebView` is behind an opt-in feature too, and the rsx surface test covers the web view's
# widget and properties only with it on.
web=(--features mock-renderer,patched-blitz,webview)
stage cargo clippy -p dioxus-compose --all-targets "${web[@]}" -- -D warnings
stage cargo test -p dioxus-compose --no-fail-fast "${web[@]}" --test fr92_web_view --test fr92_web_view_in_html --test fr92_no_web_view --test rsx_surface --test property_support_parity
# A build without debug assertions never opens a page's developer tools, which only a
# release build can show.
stage cargo test -p dioxus-compose --no-fail-fast "${web[@]}" --release --test fr92_web_view fr92_devtools_off_in_release_builds
# A headless or documentation build, with neither renderer feature. It has to compile, and
# the tests that assert it does not quietly pretend to have a renderer only exist in it.
stage cargo test -p dioxus-compose --no-fail-fast --no-default-features
# Whether the stage for a target runs. A stage that may not be skipped fails the gate instead.
need_target() {
    local answer=0
    "$repo_root/scripts/has-target.sh" "$1" || answer=$?
    [[ $answer -ne 2 ]] || failed+=("the $1 stage, whose target is missing")
    return "$answer"
}
# The Android entry point is behind cfg(target_os = "android"), so nothing above compiles it.
if need_target aarch64-linux-android; then
    stage cargo clippy -p dioxus-compose --target aarch64-linux-android "${mock[@]}" -- -D warnings
fi
# The same for the browser's entry point, which is behind cfg(target_family = "wasm"). The
# renderer feature is off because a browser links no renderer: the page installs the
# renderer API from the entry point it calls.
if need_target wasm32-unknown-unknown; then
    stage cargo clippy -p dioxus-compose --no-default-features \
        --target wasm32-unknown-unknown -- -D warnings
fi
# What docs.rs does: the renderer feature is on and there is no network to fetch a renderer
# with. The documentation still has to build.
DOCS_RS=1 stage cargo check -p dioxus-compose
# --benches restricts the run to Criterion bench targets. Without it cargo also runs the
# lib's default test harness in bench mode, and that harness rejects Criterion's flags.
stage cargo bench --workspace --benches "${mock[@]}" -- "${bench_args[@]}"

if (( ${#failed[@]} > 0 )); then
    printf 'check.sh: failed: %s\n' "${failed[@]}" >&2
    exit 1
fi
