#!/usr/bin/env bash
# Every workflow that installs Rust installs one named version, the same in all of them.
#
# rustfmt and clippy change what they accept between Rust releases, and the gate runs clippy
# with warnings denied. A job that installs "stable" goes red on the day a release comes out,
# in a change that touched nothing. The version is RUST_TOOLCHAIN at the top of each workflow.
set -uo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
failures=0
ok()   { echo "ok   - $1"; }
fail() { echo "FAIL - $1"; failures=$((failures + 1)); }

# Prints one line per fault in the workflows of a directory.
faults() { # directory
    local file version versions="" installs=0
    for file in "$1"/*.yml; do
        [[ -f "$file" ]] && grep -q 'rustup ' "$file" || continue
        installs=$((installs + 1))
        version="$(sed -n 's/^  RUST_TOOLCHAIN: *"\([^"]*\)".*/\1/p' "$file")"
        [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
            echo "$(basename "$file"): RUST_TOOLCHAIN is not an exact version: '$version'"
        versions+="$version"$'\n'
        # One call per line, so a line that installs the named version and then makes
        # another one the default is still seen.
        grep -noE 'rustup (toolchain install|default) [^ ]+' "$file" |
            grep -v '"\$RUST_TOOLCHAIN"$' |
            sed "s/^/$(basename "$file"): a step names its own toolchain: /"
    done
    [[ $installs -gt 0 ]] || echo "no workflow installs Rust"
    [[ "$(printf '%s' "$versions" | sort -u | wc -l)" -le 1 ]] || echo "the workflows name different versions"
}

got="$(faults "$repo_root/.github/workflows")"
if [[ -z "$got" ]]; then ok "the workflows install one named Rust version"; else fail "$got"; fi

# The check can fail: each fault it looks for, in workflows written to have it.
scratch="$(mktemp -d "${TMPDIR:-/tmp}/rust-toolchain-pin.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT
workflow() { # name version toolchain-installed toolchain-made-default
    printf 'env:\n  RUST_TOOLCHAIN: "%s"\n      run: rustup toolchain install %s --profile minimal && rustup default %s\n' \
        "$2" "$3" "$4" > "$scratch/$1.yml"
}
expect_fault() { # description wanted-text
    if faults "$scratch" | grep -q "$2"; then ok "$1 is reported"; else fail "$1 was not reported"; fi
    rm -f "$scratch"/*.yml
}
pinned='"$RUST_TOOLCHAIN"'
workflow a stable "$pinned" "$pinned"
expect_fault "a moving channel in RUST_TOOLCHAIN" "not an exact version"
workflow a 1.101.0 stable "$pinned"
expect_fault "a step that installs stable" "names its own toolchain"
workflow a 1.101.0 "$pinned" stable
expect_fault "a step that makes stable the default" "names its own toolchain"
workflow a 1.101.0 "$pinned" "$pinned"; workflow b 1.100.0 "$pinned" "$pinned"
expect_fault "two workflows with two versions" "different versions"
expect_fault "a directory where nothing installs Rust" "no workflow installs Rust"

[[ $failures -eq 0 ]] || { echo "$failures failed"; exit 1; }
echo "all passed"
