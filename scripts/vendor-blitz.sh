#!/usr/bin/env bash
# Usage: ./scripts/vendor-blitz.sh [--check]
#
# Builds dioxus-compose/vendor/blitz-dom and dioxus-compose/vendor/blitz-html: the crates.io
# releases with every patch under scripts/patches/<crate>-<version>/ applied. The patches are
# the source and vendor/ is what they make, so change a patch and run this; never edit
# vendor/ by hand.
#
# With --check it changes nothing, and fails when vendor/ is not what the releases and the
# patches make.
#
# blitz-html is here because it depends on blitz-dom itself. Taken from crates.io it would
# bring the unpatched blitz-dom along, and the two copies' types do not mix.
#
# Each .rs file a patch changes gets a first line that says so, as blitz's licence asks.
#
# Needs bash, curl, tar, patch, diff and sha256sum or shasum.

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

check=0
case "${1:-}" in
    "") ;;
    --check) check=1 ;;
    *) echo "usage: $0 [--check]" >&2; exit 2 ;;
esac

version=0.3.0-beta.7
# The sha256 crates.io publishes for each archive.
crates=(
    "blitz-dom 6ea79505496cf8419bf0e6709dbc7fc6a937d8740f432bb0f6f861e09cda4182"
    "blitz-html 87cd3cd98dcd00d8361dbd4880d216ac5a762e0f6fd1dbce1d037448984226ef"
)
vendor=dioxus-compose/vendor
work=.scratch/vendor-blitz

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum < "$1" | awk '{print $1}'
    else
        shasum -a 256 < "$1" | awk '{print $1}'
    fi
}

mkdir -p "$work"
built="$(mktemp -d "$work/built.XXXXXX")"
trap 'rm -rf "$built"' EXIT

for entry in "${crates[@]}"; do
    crate="${entry% *}"
    checksum="${entry#* }"
    archive="$work/$crate-$version.crate"
    if [[ ! -f "$archive" || "$(sha256_of "$archive")" != "$checksum" ]]; then
        curl -fsSL "https://static.crates.io/crates/$crate/$crate-$version.crate" -o "$archive"
    fi
    actual="$(sha256_of "$archive")"
    if [[ "$actual" != "$checksum" ]]; then
        rm -f "$archive"
        echo "vendor-blitz: $crate-$version has sha256 $actual, expected $checksum" >&2
        exit 1
    fi
    tar -xzf "$archive" -C "$built"
    mv "$built/$crate-$version" "$built/$crate"

    patches=("scripts/patches/$crate-$version"/*.patch)
    if [[ ! -f "${patches[0]}" ]]; then
        echo "vendor-blitz: no patches in scripts/patches/$crate-$version" >&2
        exit 1
    fi
    for file in "${patches[@]}"; do
        if ! (cd "$built/$crate" && patch -s -p1) < "$file"; then
            echo "vendor-blitz: $file does not apply to $crate-$version" >&2
            exit 1
        fi
    done
    # What patch leaves behind when a hunk has moved. The release has no such file in src/.
    find "$built/$crate/src" -name '*.orig' -exec rm -f {} +

    sed -nE 's#^\+\+\+ b/([^[:space:]]+).*#\1#p' "${patches[@]}" | sort -u |
        while IFS= read -r changed; do
            [[ "$changed" == *.rs ]] || continue
            {
                echo "// Changed from the $crate $version release: see vendor/README.md in dioxus-compose."
                cat "$built/$crate/$changed"
            } > "$built/changed"
            mv "$built/changed" "$built/$crate/$changed"
        done
done

if [[ $check -eq 1 ]]; then
    status=0
    for entry in "${crates[@]}"; do
        crate="${entry% *}"
        diff -r "$built/$crate" "$vendor/$crate" || status=1
    done
    if [[ $status -ne 0 ]]; then
        echo "vendor-blitz: $vendor is not what the releases and the patches make" >&2
        echo "vendor-blitz: change the patch, then run ./scripts/vendor-blitz.sh" >&2
        exit 1
    fi
    echo "vendor-blitz: $vendor matches the $version releases and the patches"
    exit 0
fi

mkdir -p "$vendor"
for entry in "${crates[@]}"; do
    crate="${entry% *}"
    rm -rf "${vendor:?}/$crate"
    mv "$built/$crate" "$vendor/$crate"
done
echo "vendor-blitz: wrote $vendor from the $version releases and the patches"
