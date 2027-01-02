# Vendored blitz

`blitz-dom` and `blitz-html` 0.3.0-beta.7 from crates.io, with the patches under
`scripts/patches/` applied. They come from [DioxusLabs/blitz](https://github.com/DioxusLabs/blitz)
and are licensed under MIT or Apache-2.0, as `LICENSE-MIT` and `LICENSE-APACHE` here say.

Do not edit these directories. The patches are the source: change one, then run
`./scripts/vendor-blitz.sh`. CI runs it with `--check` and fails when the two disagree.

An application that takes dioxus-compose from git gets these copies. One that takes it from
crates.io gets the releases as published, because cargo leaves paths out of a published crate.

## What is changed

Each changed `.rs` file says so in its first line.

| Patch | Change |
|---|---|
| `blitz-dom` 0001 | `:focus-visible` follows focus that came from the keyboard |
| `blitz-dom` 0002 | `:disabled` and `:enabled` match every form control, as HTML defines them |
| `blitz-dom` 0003 | A table's columns fill the width the table is given |
| `blitz-dom` 0004 | `resolve` can leave out its own layout pass |
| `blitz-dom` 0005 | A box inside a line keeps its baseline |
| `blitz-dom` 0006 | The document lends out its style engine for reading |
| `blitz-dom` 0007 | A table with collapsed borders takes its outer edges from its outermost cells |
| `blitz-html` 0001 | It depends on the `blitz-dom` beside it, so there is one copy of the types |

A patch goes when a blitz release has its change. When none is left, this directory goes too.
