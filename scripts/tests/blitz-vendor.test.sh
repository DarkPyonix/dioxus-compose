#!/usr/bin/env bash
# Usage: ./scripts/tests/blitz-vendor.test.sh
#
# dioxus-compose/vendor/ is the pinned blitz releases with the patches applied, and nothing
# else. Without this, a fix typed into vendor/ is lost the next time the script runs, and a
# version bump can leave the patches of the old release behind.

set -uo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

failures=0
pass() { printf 'ok    %s\n' "$1"; }
fail() {
    failures=$((failures + 1))
    printf 'FAIL  %s\n' "$1" >&2
    shift
    local line
    for line in "$@"; do printf '        %s\n' "$line" >&2; done
}

version="$(sed -nE 's/^version=(.+)$/\1/p' scripts/vendor-blitz.sh)"
for crate in blitz-dom blitz-html; do
    if grep -qxF "$crate = { version = \"=$version\", path = \"vendor/$crate\" }" dioxus-compose/Cargo.toml; then
        pass "$crate is pinned to =$version and taken from vendor/"
    else
        fail "dioxus-compose/Cargo.toml does not take $crate =$version from vendor/$crate"
    fi
    dirs=("scripts/patches/$crate"-*)
    if [[ ${#dirs[@]} -eq 1 && "${dirs[0]}" == "scripts/patches/$crate-$version" ]]; then
        pass "the $crate patches are for $version"
    else
        fail "the $crate patches are not for $version alone" "found: ${dirs[*]}"
    fi
done

# A member's lints and tests are this repository's, and vendor/ is not its code.
if ! members="$(cargo metadata --no-deps --format-version 1 2>&1)"; then
    fail "cargo cannot read the workspace" "$members"
elif grep -q '"workspace_members":\[[^]]*vendor/blitz-' <<<"$members"; then
    fail "a vendored crate is a member of the workspace; see exclude in Cargo.toml"
else
    pass "no vendored crate is a member of the workspace"
fi

for file in README.md LICENSE-MIT LICENSE-APACHE; do
    [[ -s "dioxus-compose/vendor/$file" ]] || fail "dioxus-compose/vendor/$file is missing"
done

if output="$(./scripts/vendor-blitz.sh --check 2>&1)"; then
    pass "vendor/ is what the releases and the patches make"
else
    fail "vendor/ is not what the releases and the patches make" "$output"
fi

if [[ $failures -ne 0 ]]; then
    echo "$failures check(s) failed" >&2
    exit 1
fi
