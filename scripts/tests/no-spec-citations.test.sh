#!/usr/bin/env bash
# Code must not cite the planning documents (AGENTS.md, Writing rule 3).
#
# A citation like "(SPEC PR-4)" in an error message explains nothing to the person who
# hits it, points at a file that is stripped from the published branch, and goes stale
# when a requirement is renumbered. The reason has to be written out instead.
#
# Comments are checked too, not only messages: the same staleness applies, and a comment
# that says "NFR-8 needs this" leaves the next reader no better off than silence.
#
# Commit messages and test function names are exempt and not searched here.

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

# SPEC and INTENT only as whole words, so a word that contains them ("SPECIMEN") is not a
# citation. Spelled without \b, which BSD and GNU grep do not agree on.
pattern='(^|[^A-Za-z])(SPEC|INTENT)([^A-Za-z]|$)|FR-[0-9]|NFR-[0-9]|PR-[0-9]'

# Paths where the documents are the subject rather than a citation. The publishing script
# decides which files to strip and its test asserts on those names; one test reads the
# requirements document to check that every test it names is real, and one to find the issue an
# ignored test waits for; and the agent launchers
# tell a run those three files are not its to edit, which cannot be said without saying
# which files. A citation is a claim about where a reason came from, and none of these is
# that.
exempt='^(\.github/scripts/release/sync-release\.sh|\.github/scripts/release/test-sync-release\.sh|scripts/launch-agent\.sh|scripts/launch-agy\.sh|scripts/launch-codex\.sh|scripts/tests/no-spec-citations\.test\.sh|scripts/tests/planning-docs\.test\.sh|scripts/tests/no-ignored-tests\.test\.sh|scripts/tests/spec-cites-real-tests\.test\.sh|scripts/spec-cited-tests\.sh|scripts/tests/spec-cited-tests\.test\.sh|scripts/tests/agent-launchers\.test\.sh)$'

files=()
while IFS= read -r file; do
    [[ "$file" =~ \.(kt|rs|c|m|h|sh|ps1|swift)$ ]] || continue
    [[ "$file" =~ $exempt ]] && continue
    files+=("$file")
done < <(git ls-files)

# One pass over every file, then drop test function names, which keep their requirement
# ids on purpose (AGENTS.md, TDD rule 2).
hits="$(grep -nE "$pattern" "${files[@]}" 2>/dev/null |
    grep -viE '(fn|fun) +(fr|nfr|pr)[0-9]' || true)"

if [[ -n "$hits" ]]; then
    count="$(wc -l <<<"$hits" | tr -d ' ')"
    echo "fail  code cites the planning documents in $count place(s); write the reason out instead" >&2
    echo "$hits" >&2
    exit 1
fi

echo "ok    no SPEC or INTENT citations in code"
