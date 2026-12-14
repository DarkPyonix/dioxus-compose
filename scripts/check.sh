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

cargo fmt --all -- --check
cargo clippy --workspace --all-targets "${mock[@]}" -- -D warnings
cargo test --workspace "${mock[@]}"
# The frame phase timers are behind an opt-in feature that nothing above turns on, so they
# are linted and tested with it on here.
phases=(--features mock-renderer,patched-blitz,frame-phases)
cargo clippy -p dioxus-compose --all-targets "${phases[@]}" -- -D warnings
cargo test -p dioxus-compose "${phases[@]}" --lib --test nfr9_frame_phases frame_phases
cargo test -p dioxus-compose "${phases[@]}" --test nfr9_css_transition_scope --test nfr9_window_paint
# `WebView` is behind an opt-in feature too, and the rsx surface test covers the web view's
# widget and properties only with it on.
web=(--features mock-renderer,patched-blitz,webview)
cargo clippy -p dioxus-compose --all-targets "${web[@]}" -- -D warnings
cargo test -p dioxus-compose "${web[@]}" --test fr92_web_view --test fr92_web_view_in_html --test fr92_no_web_view --test rsx_surface --test property_support_parity
# A build without debug assertions never opens a page's developer tools, which only a
# release build can show.
cargo test -p dioxus-compose "${web[@]}" --release --test fr92_web_view fr92_devtools_off_in_release_builds
# A headless or documentation build, with neither renderer feature. It has to compile, and
# the tests that assert it does not quietly pretend to have a renderer only exist in it.
cargo test -p dioxus-compose --no-default-features
# The Android entry point is behind cfg(target_os = "android"), so nothing above compiles
# it. Skipped where the target is missing, because adding it is a download and this gate is
# meant to run anywhere.
if rustup target list --installed | grep -qx aarch64-linux-android; then
    cargo clippy -p dioxus-compose --target aarch64-linux-android "${mock[@]}" -- -D warnings
else
    echo "skipping the Android target (rustup target add aarch64-linux-android)"
fi
# The same for the browser's entry point, which is behind cfg(target_family = "wasm"). The
# renderer feature is off because a browser links no renderer: the page installs the
# renderer API from the entry point it calls.
if rustup target list --installed | grep -qx wasm32-unknown-unknown; then
    cargo clippy -p dioxus-compose --no-default-features \
        --target wasm32-unknown-unknown -- -D warnings
else
    echo "skipping the wasm target (rustup target add wasm32-unknown-unknown)"
fi
# What docs.rs does: the renderer feature is on and there is no network to fetch a renderer
# with. The documentation still has to build.
DOCS_RS=1 cargo check -p dioxus-compose
# --benches restricts the run to Criterion bench targets. Without it cargo also runs the
# lib's default test harness in bench mode, and that harness rejects Criterion's flags.
cargo bench --workspace --benches "${mock[@]}" -- "${bench_args[@]}"
