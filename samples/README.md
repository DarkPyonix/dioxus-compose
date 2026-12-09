# Samples

Seventeen Dioxus apps written the way one is written for the web: HTML elements, CSS, hooks and
signals, with `use dioxus_compose::html::prelude::*` and nothing else from this crate. Each is
a crate of its own, and each exposes the same two things:

```rust
pub fn app() -> Element;     // the root component
pub const STYLE: &str;       // its stylesheet
```

so a window can show it and a test can lay it out without one.

| Sample | What it shows |
|---|---|
| `hello` | A heading, a paragraph with bold and italic words, and a link that counts how often it was clicked |
| `article` | A reading page: headings, wrapping paragraphs, ordered and unordered lists, a quotation and a code block |
| `dashboard` | A top bar, a sidebar of sections and a wrapping row of metric cards, all flexbox |
| `gallery` | A photo grid in CSS grid under a header painted with a gradient. Images are named by URL and never fetched: what draws them is the application's image resolver |
| `settings` | A form: a text field, a text area, a select, a checkbox, a radio group and a save button. The fields are uncontrolled, and `oninput` keeps what was typed until it is saved |
| `table` | Invoices in an HTML table, wider than the page on a narrow screen so it scrolls sideways inside its wrapper. The amount header sorts |
| `chat` | A conversation that scrolls above a composer pinned to the bottom, and an assistant reply that grows as its text arrives, appended through a context any worker can reach |
| `todo` | Add, tick off, delete and reorder items. Rows are keyed by id, so moving an item moves its row rather than rewriting every row's text |
| `layout` | Flexbox (wrap, grow and shrink, alignment, `order`), CSS grid (named areas, `auto-fill`, spans, explicit lines) and positioning (a sticky header, `z-index`, absolute boxes in a relative parent), with a button that flips a flex direction |
| `overlay` | A dropdown menu positioned against its button, a confirmation dialog over a dimmed `position: fixed` backdrop, and a preview that clips its banner to rounded corners |
| `theme` | Every colour a CSS custom property: a light set, a dark set under `prefers-color-scheme: dark`, and a button that overrides the system's choice |
| `typography` | A type specimen page, one section per text feature: sizes, weights, line height, letter spacing, alignment, white space, long words, an ellipsis box, generated content, list markers and decorations. A button cycles the specimen's font size |
| `workbench` | A small code editor: an activity bar, a file tree whose folders open and close, tabs that grow to fit their names, and a status bar |
| `landing` | A responsive product page: a hero painted with a gradient, a card grid of features, three pricing plans (the middle one highlighted) and a footer of link columns, centred with `margin: 0 auto`. `@media` queries on the width change it at phone, tablet and desktop widths, and a toggle switches the prices between monthly and yearly |
| `motion` | Boxes rotated, scaled and skewed with `transform-origin` (a click lands on the drawn shape), a transition a button starts, `@keyframes` loops, and a width transition the Host ticks |
| `kanban` | A board of three flex columns. Cards move one column left or right and land after the cards already there, each column counts its cards and shows a placeholder when empty, and a form adds a card to the first column |
| `helpcenter` | A search field and four topics whose headings open and close them. A long name is cut with an ellipsis, a chevron turns a quarter turn by a transition, and an answer mixes bold, italic, `code`, coloured and link-styled words in one paragraph. One answer is a numbered list. Typing filters the topics by name |
| `composition` | Not one of the seventeen, and not a page. A shell written as compose-rust composables opens an editor window whose content is a Dioxus tree, with an HTML page inside it, all in one process. Closing the editor drops the tree; opening it again builds a new one |

## Where they are drawn

The Host lays them out. `HtmlDom` runs the app, stylo resolves
the CSS, Taffy lays out blocks, flex and grid, and the result is a display list and a plan of
drawing elements: absolute rectangles, colours, borders, text runs, form fields, scroll
containers and images. Each sample's tests check that layout against numbers worked out by
hand, and click, type and submit through the same events a renderer would send.

The HTML bridge writes that plan into the renderer's batch, the whole tree on the first frame
and then only what changed, and the renderer's clicks, typing and choices come back to the
same handlers. Every sample has a binary that opens it in a window through the bridge:

```
cargo run -p sample-html-hello
cargo run -p sample-html-dashboard
```

Each library has `config()`, which hands `STYLE` to an `HtmlConfig`, and `launch()`, which
calls `LaunchBuilder::new().with_html(config).launch(app)` with a window sized for that page.
The same builder goes to `android_main!`, `web_main!` and, through `launch()`, `ios_main!`, so
each sample is also a cdylib for an Android Activity and a browser page and a staticlib for
iOS, like the native-widget samples, with the same `Dioxus.toml` and `ios/main.c`. Each
sample's `tests/window.rs` checks that the window's page carries the stylesheet and that its
first frame reaches the renderer through the bridge.

The windows have been run on macOS and compared with the same HTML and CSS in Chromium
([#179](https://github.com/DarkPyonix/dioxus-compose/issues/179)). The differences found
there are tracked as issues of their own and linked from #179.

## Running the tests

```
cargo test -p sample-html-hello
cargo test -p sample-html-hello -p sample-html-chat -p sample-html-todo
```

or all of them with the rest of the workspace, `cargo test --workspace`.

The tests measure text with a measurer whose answers can be worked out on paper: every
character is half the font size wide and every line 1.25 times the font size tall. It lives
in `support/` (the `sample-html-support` crate), a dev-dependency of the samples that use it,
so the numbers in every sample's tests come from the one measurer. `chat`, `todo`, `overlay`,
`theme` and `workbench` define their own measurers in their test files and do not depend on
it.

## The native-widget samples

The twelve crates that used to live here (`calculator`, `notepad`, `todo`, `chat`,
`minimal`, `store`, `statistics`, `selfcare`, `podcast`, `academic`, `social` and the
`frames` helper their tests shared), written with the Compose widgets (`Column`, `Text`, `Button`), are in
[compose-rust](https://github.com/DarkPyonix/compose-rust) with the tooling that built them
for Android, iOS and the browser and photographed them.
