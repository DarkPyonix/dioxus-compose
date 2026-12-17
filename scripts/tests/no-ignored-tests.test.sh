#!/usr/bin/env bash
# Fails if a test is switched off without a recorded reason to wait.
#
# An ignored test is reported as "ignored" in a line nobody reads, and it stays that way:
# 21 doctests were fenced `ignore` and never compiled, so an example could rot with nobody
# told. A test that cannot run yet has to say what it waits for, where the plan says so.
#
# Searched: tracked *.rs and *.md files under dioxus-compose/, dioxus-compose-markdown/
# and samples/. A hit is any of
#   - an `#[ignore` attribute, or an `ignore` inside `#[cfg_attr(...)]`;
#   - a doc or markdown code fence whose info string names `ignore` (```ignore,
#     ```rust,ignore).
# Use `no_run` for an example that compiles but cannot run (it opens a window, say): it is
# compiled, and it is not counted as ignored.
#
# The one allowance: the hit's own line, or the line just above it, carries
# `wait: #<issue number>`, e.g.
#     #[ignore = "the renderer cannot report this yet, wait: #123"]
# and the requirements document (docs/SPEC.md, where it exists) has a row that says
# `wait:` and names that same `#<issue number>`. Where the document is absent (the
# published branch strips it) only the marker is checked.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

requirements="docs/SPEC.md"
# Spelled without \b, which BSD and GNU regular expressions do not agree on.
pattern='#\[ignore|#\[cfg_attr\(.*[^A-Za-z_]ignore([^A-Za-z_]|$)|```[A-Za-z0-9_,-]*ignore'

hits="$(git grep -n -E -- "$pattern" -- \
    'dioxus-compose/*.rs' 'dioxus-compose/*.md' \
    'dioxus-compose-markdown/*.rs' 'dioxus-compose-markdown/*.md' \
    'samples/*.rs' 'samples/*.md' || true)"

bad=()
while IFS= read -r hit; do
    [[ -z "$hit" ]] && continue
    file="${hit%%:*}"
    rest="${hit#*:}"
    line="${rest%%:*}"
    context="$(sed -n "$(( line > 1 ? line - 1 : 1 )),${line}p" "$file")"
    issue="$(printf '%s\n' "$context" | grep -oE 'wait: #[0-9]+' | head -n 1 | sed 's/.*#//' || true)"
    if [[ -z "$issue" ]]; then
        bad+=("$hit")
        continue
    fi
    if [[ -f "$requirements" ]] && ! grep -E 'wait:' "$requirements" | grep -qE "#${issue}([^0-9]|$)"; then
        bad+=("$hit  (no 'wait:' row for #$issue in $requirements)")
    fi
done <<< "$hits"

if (( ${#bad[@]} > 0 )); then
    echo "error: ignored tests without a recorded wait (run them, use no_run, or add 'wait: #<issue>' with a matching row in $requirements)" >&2
    printf '  %s\n' "${bad[@]}" >&2
    exit 1
fi
echo "ok    no ignored tests"
