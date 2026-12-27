#!/usr/bin/env bash
# Usage: ./scripts/has-target.sh <target triple>
#
# Whether check.sh runs its stage for this target: 0 when the target is installed, 1 when the
# stage is skipped, 2 when it may not be skipped. Adding a target is a download, so a
# developer's machine may go without. In CI a skipped stage is one nobody sees fail.
set -euo pipefail

# Read whole before it is searched: grep stops at the first match, and a rustup still writing
# then would fail the pipe, so that an installed target counted as missing.
installed="$(rustup target list --installed)" || installed=""
if grep -qx -- "$1" <<< "$installed"; then
    exit 0
fi
if [[ -n "${CI:-}" ]]; then
    echo "check.sh: CI must run the $1 stage: rustup target add $1" >&2
    exit 2
fi
echo "skipping the $1 stage (rustup target add $1)"
exit 1
