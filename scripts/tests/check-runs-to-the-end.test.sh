#!/usr/bin/env bash
# check.sh runs every stage whatever failed before it, and still fails at the end.
#
# It used to stop at the first failure. One failing test hid the test files after it, the
# opt-in feature stages, the Android and browser lints and the benchmarks, and nothing said so.
set -uo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -r "$work"' EXIT
failures=0

note() {
    echo "FAIL: $1" >&2
    failures=$((failures + 1))
}

# A copy of the gate with stand-ins for what it calls: cargo writes down each call and fails
# the ones that match FAIL_ON.
mkdir -p "$work/repo/scripts" "$work/bin"
cp "$repo_root/scripts/check.sh" "$repo_root/scripts/has-target.sh" "$work/repo/scripts/"
printf '#!/bin/sh\nexit 0\n' > "$work/repo/scripts/apply-patches.sh"
cat > "$work/bin/cargo" <<'STUB'
#!/usr/bin/env bash
echo "$*" >> "$CALLS"
[[ -z "${FAIL_ON:-}" || ! "$*" =~ $FAIL_ON ]]
STUB
printf '#!/bin/sh\n[ -z "$NO_TARGETS" ] || exit 0\necho aarch64-linux-android\necho wasm32-unknown-unknown\n' > "$work/bin/rustup"
chmod +x "$work/repo/scripts/apply-patches.sh" "$work/bin/cargo" "$work/bin/rustup"

# gate <calls file> <pattern of the calls that fail> [NO_TARGETS]
gate() {
    : > "$work/$1"
    CALLS="$work/$1" FAIL_ON="$2" NO_TARGETS="${3:-}" CI=true PATH="$work/bin:$PATH" \
        bash "$work/repo/scripts/check.sh" > "$work/$1.out" 2>&1
}

gate all "" || note "the gate fails when every stage passes"
[[ "$(wc -l < "$work/all")" -gt 10 ]] || note "the stand-in cargo saw too few calls to mean anything"

for stage in '^fmt' '^clippy --workspace' '^test --workspace' 'test nfr9_frame_phases' \
    '^test .*no-default-features' '^clippy .*android' '^check' '^bench'; do
    gate one "$stage" && note "the gate passes although '$stage' failed"
    diff "$work/all" "$work/one" > /dev/null || note "a failure of '$stage' hides the stages after it"
    grep -q "check.sh: failed: cargo" "$work/one.out" || note "the gate does not name the stage '$stage' that failed"
done

gate missing "" 1 && note "CI passes without the targets it must lint"
grep -q '^bench' "$work/missing" || note "a missing target hides the stages after it"

while IFS= read -r call; do
    case "$call" in
        test*--no-fail-fast*) ;;
        test*) note "this call stops at the first failing test file: cargo $call" ;;
    esac
done < "$work/all"

if (( failures > 0 )); then exit 1; fi
echo "ok    every stage of check.sh runs whatever failed before it"
