#!/usr/bin/env bash
# Usage: ./scripts/test-released-blitz.sh [cargo test arguments]
#
# Runs the HTML and CSS tests on the blitz releases as crates.io has them, without the
# patches: what an application gets when it takes dioxus-compose from crates.io.
#
# Cargo cannot swap a path dependency for a released one from the command line, so this
# copies the tracked files to .scratch/released-blitz/ and takes the two paths out there. The
# copy builds into a target/ of its own, which stays for the next run; delete
# .scratch/released-blitz/ to get the room back.

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

copy="$repo_root/.scratch/released-blitz"
mkdir -p "$copy"
# Everything but the build directory is made afresh, so a file deleted here is gone there.
find "$copy" -mindepth 1 -maxdepth 1 ! -name target -exec rm -rf {} +
git ls-files -z -- . ':!dioxus-compose/vendor' ':!experiments' |
    while IFS= read -r -d '' file; do
        [[ ! -f "$file" ]] || printf '%s\0' "$file"
    done | tar -cf - --null -T - | tar -xf - -C "$copy"

manifest="$copy/dioxus-compose/Cargo.toml"
sed -E 's#^(blitz-(dom|html)) = \{ version = ("[^"]+"), path = "vendor/[^"]+" \}#\1 = \3#' \
    "$manifest" > "$manifest.new"
mv "$manifest.new" "$manifest"
if grep -q 'path = "vendor/' "$manifest"; then
    echo "test-released-blitz: dioxus-compose/Cargo.toml still names vendor/" >&2
    exit 1
fi

cd "$copy"
features=dioxus-compose/mock-renderer
# The lock file names no source for a path dependency, so cargo fills the two in here.
source="$(cargo tree -p dioxus-compose --features "$features" --prefix none -i blitz-dom | head -1)"
if [[ "$source" == *"("* ]]; then
    echo "test-released-blitz: expected blitz-dom from crates.io, got: $source" >&2
    exit 1
fi
echo "test-released-blitz: $source from crates.io"
cargo test -p dioxus-compose --features "$features" --test 'fr34*' "$@"
