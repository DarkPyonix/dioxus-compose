#!/usr/bin/env bash
# A stage of check.sh for another target is skipped only on a developer's machine.
#
# CI once skipped the Android stage without a word, because its runners had not installed the
# target, and the stage failed on every machine that had it.
set -uo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"
work="$(mktemp -d)"
trap 'rm -r "$work"' EXIT
failures=0

note() {
    echo "FAIL: $1" >&2
    failures=$((failures + 1))
}

# rustup still has a line to write after the one looked for. A check that stops reading there
# ends rustup with a broken pipe, and then called an installed target missing.
printf '#!/bin/sh\necho aarch64-linux-android\nsleep 0.1\necho x86_64-apple-darwin\n' > "$work/rustup"
chmod +x "$work/rustup"

# has_target <CI value> <target>
has_target() {
    PATH="$work:$PATH" CI="$1" bash scripts/has-target.sh "$2" > "$work/out" 2>&1
}

for ci in "" true; do
    has_target "$ci" aarch64-linux-android || note "CI='$ci': an installed target is not used"
done

has_target "" wasm32-unknown-unknown
[[ $? -eq 1 ]] || note "a developer's machine without the target does not skip the stage"
grep -q "rustup target add wasm32-unknown-unknown" "$work/out" || note "the skip does not say how to add the target"

has_target true wasm32-unknown-unknown
[[ $? -eq 2 ]] || note "CI skips a stage whose target is missing"

for target in aarch64-linux-android wasm32-unknown-unknown; do
    grep -q "^if need_target $target; then" scripts/check.sh || note "check.sh does not ask for $target"
    grep -q "rustup target add.*$target" .github/workflows/test.yml || note "test.yml does not install $target"
done

if (( failures > 0 )); then exit 1; fi
echo "ok    CI runs every target's stage, and a developer's machine may skip one"
