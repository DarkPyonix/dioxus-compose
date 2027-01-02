# Changelog

## Unreleased

### HTML: applications get the patched blitz

The fixes this repository keeps for blitz-dom reached its own tests and no application. They
are in `dioxus-compose/vendor/` now, so an application that takes dioxus-compose from git gets
them with the `patched-blitz` feature on. The crate on crates.io still uses blitz as published.
A checkout needs no `apply-patches.sh` any more. (#387)

### A lazy list keeps its place and its focused field

With `key_of`, items added or removed before the first one in view leave that item and its offset
where they are, in a `LazyColumn`, a `LazyRow` and a `LazyGrid`. The item that has the keyboard
focus is kept while it is scrolled out of sight, with its unfinished input-method text.
`RangeRequest` also carries the first item in view and the focused one, so `RangeRequest::new`
takes four arguments. (DarkPyonix/compose-rust#1395, DarkPyonix/compose-rust#1396)

### HTML: a list of thousands of rows makes only the rows in view

`LazyRows`, in `html::prelude`, takes a count and a function from an index to a row of HTML, and
draws the rows with the renderer's own lazy list. Only the rows in view and a few beside them
are in the DOM, in the layout and in the renderer. CSS lays each row out, so rows may differ in
height and change it. `use_lazy_rows_state` gives code a `scroll_to_row`. The list needs a height
from CSS. A row that scrolls far enough away loses its components' state, unless the keyboard focus
is in it.

### Widgets take their modifiers through a trait

A screen is written as before. The modifiers of 44 widgets, and of `WebView` (`width`, `padding`,
`background` and the rest), are now methods of `ModifierExtension`, which the prelude exports: a file
that imports a widget by name and not the prelude has to import `dioxus_compose::ModifierExtension`
as well. They are no longer fields of a widget's `Props` struct. A widget that sets no modifier sends
no modifier record, where it sent two empty ones, and a `shape_role` comes back when the
`corner_radius` over it is taken away. (#408)

### An `Image` says when its picture could not be drawn

`Image` takes `on_error`, which gives an `ImageFailure`: a reason (`Unreadable`, `TooLarge` or
`Unsupported`) and a text for a log. (DarkPyonix/compose-rust#1399)

### Breaking: nine pointer props are gone

`on_pointer_enter`, `on_pointer_leave`, `on_pointer_move`, `on_long_press`, `on_context_menu`,
`on_drag_start`, `on_drag_move`, `on_drag_end` and `on_scroll` only passed on a pointer event under
another name: `on_long_press` and `on_drag_start` ran at every press. Write `pointer_kinds` and
`on_pointer` instead, and read `event.kind()`. (#408)

### A window takes the height of the application's own bar

`window` takes `title_bar_height` in dp. macOS centres the window buttons of a full size window in
a bar of that height; the other platforms ignore it. (DarkPyonix/compose-rust#1302)

### HTML: a row's padding no longer widens it

A flex row sized by its content, with an item that adds less than its own base size (an icon with
`flex: none` and a negative margin), counted every other item that can wrap as at least as wide as
the row's own padding and border. The row now takes what its items ask for. (#408)

### An HTML element with `onclick` looks as its CSS says

The renderer laid its own hover layer and press look over every HTML element with an `onclick`. A
transparent cover over the whole window turned the window lighter while the mouse was over it. Only
`:hover` and `:active` change such an element now, as in a browser. (#404)

### HTML: one page's colours no longer take an icon from another page

An SVG icon drawn in the CSS `color` is registered once per colour, and the crate kept the last sixteen of one icon. The count was shared by every page on the screen, so a colour animation on one page could remove an icon another page still showed. Each picture now holds its own registration, and the renderer lets go of it when the last page stops drawing it. A font from `@font-face` goes with the last document that uses it as well. (#398)

### HTML: `user-select` and `appearance` follow the page's own cascade

Both were read from the page's CSS a second time, outside the style engine: `:where` and `@layer`
were ordered wrongly, and a class that changed while nothing else did was not noticed. They are the
style engine's computed values now. (#408)

### Known problem: a held Alt can be reported as let go

When the layout changes under a resting pointer while Alt is held, a code editor's hover event says
that Alt was let go, so a card shown for the held key can close by itself. Moving the pointer brings
it back. The fix is in the next version. (DarkPyonix/compose-rust#1419)

### An editor's undo history can belong to its document

`CodeEditor` takes `document_key`, a name for the document it shows. The undo history and the
selection then move with the document to an editor in another window, and are there again when
an editor comes back to it. The name has to be one document's alone: a path also names the same
path on another computer. (DarkPyonix/compose-rust#1296)

### HTML: the pointer finds the row it is over in a scrolled container

Inside a container that was scrolled, `:hover`, `:active` and the pointer listeners went to
the box that would have been there with nothing scrolled. They go to the one that is drawn
there. (#374)

The same goes for what a box with `overflow: hidden`, or a panel of its own, holds inside a
scrolled container: a button in a list row was missed and the row found instead, and the part
of an inner panel that a scroll brought into view was never found.

### HTML: `:hover` follows a scroll under a pointer that rests

When a list scrolled under a pointer that did not move, `:hover` stayed on the row that had been
there. It goes to the row that is under the pointer now, as in a browser. (#390)

### HTML: `@keyframes` follow the media query around them

An `@keyframes` rule inside an `@media` block took effect whether or not the query matched, and a
declaration CSS does not know in a keyframe made the Host play the animation frame by frame. The
rules are read as the style engine parsed them now. (#408)

### HTML: `:hover` shows at once in a page inside an `HtmlView`

A page in an `HtmlView` or a `DioxusView` showed a new `:hover` or `:active` only when something
else redrew the page, and kept the old one as long. It follows the pointer now, as a page that
is the whole window already did. (#374)

### An application quits cleanly with a page open

A process that ended with an `HtmlView`, a `WidgetView` or a `DioxusView` still mounted could
end in a panic on its way out, and the system then reported a crash. It ends normally.

### HTML: a transparent box that takes presses keeps its place in the order

A box with a `z-index` below a list's could take the list's presses when it painted nothing
and came later in the page, as a scrim behind an open menu does. The list gets them, as in a
browser.

### `CodeEditorHandle::focus`

Gives the editor the keyboard, for an application that opened a file from a list or a search
field. It works for an editor on its own, inside a page, and one made in the same call.

### HTML: `corner-shape` is drawn

`@supports (corner-shape: squircle)` was true and the corner was still drawn as a plain arc,
so a page that gives its squircles a larger radius looked much too round. `square`,
`squircle` and any `superellipse()` above 1 are now drawn, on the background, the border, the
shadow and the edge `overflow: hidden` cuts at. The other values (`bevel`, `scoop`, `notch`
and `superellipse()` below 1), and a box whose four corners have different shapes, are still
drawn as `round`, and `@supports` is true for them too, because the style engine can only turn
the property on or off as a whole. (#372)

### HTML: a fixed box in a page whose root has a margin

A `position: fixed` box without insets was drawn away from its place by the margin of `<html>`.
(#408)

### HTML: an input method on a focusable box

An element with a `tabindex` that listens for `compositionstart`, `compositionupdate` or
`compositionend` takes text from the platform's input method while it has the focus, though it
is not a field. The composition arrives as those events, and text committed without one as
`input`. A key its `onkeydown` prevents does not reach the input method, so such an element
should prevent only the keys it handles itself and take characters from `input`.

### HTML: a press moves the focus

Pressing an element that can take the focus focuses it, as in a browser, whether or not it
has a `click` or pointer handler: one with a `tabindex` of any value, a control, or a link
with `href`, or the nearest such element around the press. A press on anything else ends the
page's focus. `prevent_default` in `onmousedown` or `onpointerdown` keeps the focus where it
is. A finger moves it when it is lifted, so scrolling does not raise the keyboard. Before,
only a clickable box took the focus from a press, so a `div` with a `tabindex` and an
`onkeydown` never heard a key after a click in it.

### HTML: blitz-dom 0.3.0-beta.7

The HTML and CSS path runs on blitz-dom 0.3.0-beta.7 (with blitz-html and blitz-traits of
the same release), stylo 0.25, parley 0.14 and taffy 0.16, where it ran on blitz-dom 0.2.4,
stylo 0.8, parley 0.6 and taffy 0.9. The minimum Rust version is 1.96, which
blitz-dom 0.3.0-beta.7 declares. `html::NodeId` is blitz-dom's versioned `NodeId` rather than a `usize`. The
workspace patches are rebased onto the new release: `:focus-visible` follows where the
focus came from, the fieldset, optgroup and option rules of `:disabled` and `:enabled`
apply, fixed-width table columns share a wider table's width, and the document lends out
its stylist, so an `@font-face` inside a `@media` block that names a `@custom-media`
condition counts when the condition matches. blitz-dom 0.3 matches
`:focus-within` and keeps comments out of layout by itself, so the patches no longer do
either.
The pin stays on the beta until 0.3.0 is released.

### HTML: a frame that restyles a few boxes builds a few entries

When only styles changed since the last layout, the display list takes every entry whose
node and the nodes around it kept their styles, and whose box sits where it was, from the
list before, and builds only the others. Images, form controls, scroll containers, the root
element and `<body>` are always built. The list and its diff are the ones a build from
nothing gives. The page's runtime lends the bridge the plan where the document keeps it
instead of copying the whole plan twice a frame. With the `frame-phases` feature,
`HtmlDom::display_list_stats` (`frame_phases::DisplayListStats`) and `HtmlDom::plan_stats`
say what the last build and plan did, the counters `entries_built` and `plan_nodes_placed`
count them per frame, and `set_incremental_paint` on `HtmlDom` and `HtmlRuntime` builds
every list and plan from nothing, for comparing the two.

### HTML: a small change makes a small plan

`IncrementalPlan` makes each plan from the previous one and the display list diff, placing
again only the entries whose plan nodes can have changed, and lists the changes from what it
placed instead of comparing the two plans. The plan and the changes are the ones
`plan_from` and `diff` give. When it cannot show that the rest of the plan stands (entries
added, removed, reordered or moved to another parent, a box moving to another container, a
transform appearing or going, the canvas background, a colour resolver other than
`LiteralColours`, or a change reaching more than about a quarter of the page), it plans from
scratch and `PlanStats::rebuilt` says why. `HtmlDom::plan` uses it with literal colours, and
the page hands its changes to `PlanBridge::apply_with_changes` (`HtmlDom::take_plan_changes`,
`PlanBridge::applied_revision`). `ColourResolver::is_literal` says whether a resolver keeps
every colour as it is.

### Breaking: two unused parts of `html` are gone

`DisplayList::skipped_transforms`, with its type `SkippedTransform`, was always empty.
`html::add_form_control_styles` had no caller here; an `HtmlDom` adds those rules itself. (#408)

### `frame-phases`: where the Host's frame time goes

A new feature, off by default, times each Host frame phase by phase: the event handler, the
VirtualDom, style resolution, layout, the display list, the plan, encoding the records,
closing the batch, `poll_work`, and the time spent waiting in the renderer's measure calls,
with the measure calls, records and bytes each frame sends. The phases do not overlap, so
they add up to no more than the whole frame. `dioxus_compose::frame_phases::take()` returns
per-phase totals, min, max, p50, p90 and p99; `dump()` writes them as JSON to
`DXC_FRAME_PHASES_OUT` (or standard error), and `DXC_FRAME_PHASES_EVERY=<n>` writes them
every `n` frames without changing the application. Without the feature the module does not
exist and nothing is timed.

### HTML: `@font-face` fonts are registered and drawn

A font declared with `@font-face` in any of the document's stylesheets is registered with the
renderer once as a font asset, and text whose `font-family` names it is measured and drawn in
it, the `::before` letters of an icon font included. A `data:` source is decoded in place;
any other URL is asked of the application through `ResourceResolver::font`, once per
document. Of several faces of one family, the one CSS font matching picks for the text's
`font-style` and `font-weight` is used. Rules inside a matching `@media` block or a true
`@supports` block count. Each document uses its own faces. Not yet: rules from an `@import`ed
sheet (the document does not load imported CSS), `font-stretch` and `unicode-range`.

`ImageResolver` is now `ResourceResolver`, since it hands over fonts as well as images;
`HtmlConfig::images` is `HtmlConfig::resources` and `HtmlDom::set_image_resolver` is
`HtmlDom::set_resource_resolver`.

### HTML: motion through a 3D transform is played

A `transform` transition or `@keyframes` animation with a 3D keyframe goes to the renderer
as an `AnimatedProperty::Transform3D` animation of matrix keyframes, each keyframe's
transform multiplied out without its origin. The box carries its transform as a
`Transform3D` modifier while the motion is declared, flat or untransformed ends included,
and the origin and `backface-visibility` are that modifier's. A segment whose function
lists line up and that turns half a turn or more is cut into pieces that each turn less,
with keyframes interpolated function by function as CSS does, and its timing is cut with
it: a `cubic-bezier()` at the same points, `linear` as it is, and `steps()` as one
`steps(1)` keyframe per step. No warning is written for these motions any more. In the display
list such a keyframe is
`AnimatedValue::Transform3D`, and `Transform3D` keeps its function list
(`TransformFunction3D`) beside its matrix.

### HTML: inline `<svg>` is drawn

An `<svg>` written in the page is drawn in its box. Its markup is registered with the
renderer as an SVG asset, with the SVG namespace added and every `currentColor` written as
the colour of the element that uses it, so an inline icon follows the colour of its button.
No `ResourceResolver` is involved. At most 256 inline pictures stay registered; past that the
one drawn longest ago is released.

### rsx: the Switch and Checkbox properties of compose-rust 519ffede

dioxus-compose now pins compose-rust develop at `519ffede`, and the properties it adds can
be written in `rsx!`.

- `Switch`: `thumb_elevation` in dp, a soft shadow under the thumb, and `track_border`, a
  `(width, Paint)` line around the track in both states.
- `Checkbox`: `indeterminate`, the mixed state, which wins over `checked`, and
  `outline_color`, the box's border in every state.

### HTML: italic labels measured as drawn, and SVG images in currentColor

### rsx: compose-rust 0.0.11's widgets, properties and modifiers

Everything compose-rust 0.0.11 added to the schema can be written in `rsx!`.

- `NativeView { handle, visible, on_focus_change }`: a place for a platform view the
  application made, as a `NativeHandle`. The view is handed over as an `AttachNativeView`
  command when it changes and not on a frame that keeps it, `visible: false` hides it
  without taking it out of the window, and `on_focus_change` hears it take and lose the
  keyboard focus. Make the view against `native_view::native_parent`.
- Six modifiers on every widget: `size_in` (a `SizeIn` with any of `min_width`,
  `max_width`, `min_height`, `max_height` in dp), `aspect_ratio` with
  `match_height_constraints_first`, `min_touch_target`, `overlay` (a `Paint`), `sticky`
  and `unbounded_width`.
- `TextField`: `placeholder_color` and `caret_color`.
- `Icon`: `icon_asset`, an SVG drawn in the icon slot and tinted with `color`, in place of
  `asset_id`. `asset_id` is now optional.
- `Sheet`: `presentation` (`SheetPresentation::Centered` for a modal in the middle of the
  window) and `max_width` in dp for a centred sheet.
- `TopAppBar`: `separator`, whether the design system's hairline is drawn under the bar.
- `Text`: runs built with `TextSpans::new_with_features` send their OpenType features as
  `SpanFontFeatures` beside the runs.
- `CodeEditor`: `content_padding_dp: (top, bottom)` and `content_padding_top_dp`, room
  above the first line and below the last that scrolls with the text, and
  `fixed_gutter_columns`, which keeps the fold and change bar columns whether or not the
  file has any. `CodeEditorColors::current_line_gutter` colours the current line's part of
  the gutter.

### HTML: italic labels measured as drawn

An italic run of text is measured with the same description of its slant as it is drawn
with: an upright text style and one italic span over the whole text. The measure request
used to carry the slant in the text style, which the renderer tracks differently from a
slanted span, so an italic label could measure narrower than it drew and lose its last
glyph.

An SVG drawn by an `<img>` takes the element's CSS `color` wherever it says
`currentColor`, so an icon follows the colour of its button the way it does in a browser.
`ResourceResolver::svg` hands over the SVG's source (it defaults to `None`). The page registers
it once per colour it is drawn in, with every `currentColor` written as that colour, and a
change of `color` draws the registration for the new one. One SVG keeps at most 16 colours
registered: a new colour past that releases the one drawn longest ago (never one the
current frame draws), so a colour animation does not grow the renderer's cache without
bound, and a released colour drawn again is registered afresh. An SVG without `currentColor`,
and an image the resolver gives no source for, is still the asset `resolve` names.

Breaking: `ReplacedImage` has a new public field, `color`, the element's computed `color`,
so code that builds a `ReplacedImage` with a struct literal must set it. `ResourceResolver`
has a new method, `svg`, with a default that returns `None`, so an existing resolver
compiles unchanged and keeps drawing what `resolve` names.

### HTML: CSS 3D transforms

A `transform` with a 3D function is drawn. `rotateX`, `rotateY`, `rotate3d`, `translateZ`,
`translate3d`, `scaleZ`, `scale3d`, `perspective()` and `matrix3d()`, the `rotate`,
`translate` and `scale` properties in their 3D forms, and any 2D functions in the same
list multiply into one 4x4 matrix, the perspective inside it. The box carries it as
`NodeEntry::transform_3d` and `PlanModifier::Transform3D`, and the renderer receives one
`Transform3D` modifier with the `transform-origin` as a fraction of the box. A matrix that
does not come apart into rotations and scales is sent as it is. A function that is 3D by
name only (`translateZ(0)`, `scale3d(2, 3, 1)`, `rotateZ()`) stays the 2D transform it
reduces to. A pointer is tested against the shape the 3D transform draws, and a point the
transform puts behind the viewer hits nothing. `backface-visibility: hidden` goes with the
matrix: a box whose back is turned to the viewer takes no pointer, and the renderer leaves
it out. `transform-style: preserve-3d` is drawn flat, each child in its parent's plane;
the elements that ask for it are listed in `DisplayList::flattened_spaces` and named once
each on stderr. The warning that a 3D transform was skipped is gone.

A parent's `perspective` property, with its `perspective-origin`, applies to its children's
3D transforms. It is multiplied in front of the child's own functions, about the
perspective origin of the parent's border box, and travels inside the child's one matrix:
no record carries it separately. `perspective: none` changes nothing, a child with a 2D
transform keeps its 2D transform, and the perspective goes no further down than the
parent's own children. A scroll inside the parent does not move the perspective origin
against its children.

A transition or `@keyframes` animation that passes through a 3D transform is played by the
renderer as 4x4 matrices: see "HTML: motion through a 3D transform is played" above.

`Matrix3D`, `PlaneMap`, `Transform3D` and `FlattenedSpace` are new in
`dioxus_compose::html`. `NodeEntry::drawn_map` gives a box's transform, 2D or 3D, as a map
of the page. `DisplayList::project` answers `None` for a point behind the viewer.

### Everything compose-rust 0.0.10 added, written in rsx

`Image` takes `content_scale`: `ContentScale::Fit` shows the whole picture, `Crop` covers
the box and `FillBounds` stretches it. `Slider` takes `thumb_size`, the thumb's diameter in
dp. `Column`, `Row`, `Box`, `Card` and `Surface` take `background_brush`, a list of up to
four `BackgroundLayer`s in CSS order, the first on top: a paint laid into a rectangle of the
node and repeated as `BackgroundRepeat` says, drawn over the `background` colour and under
the border, as CSS draws `background-image`. Every raw element takes it too, as one
`Modifier::BackgroundBrush` or a list. `CodeEditor` takes `minimap` (a `MinimapSide`),
`view_zones` (rows after a line that are not text), `word_wrap` (a `WordWrap`),
`on_edit_group_result` and `on_selections_change`, and `CodeEditorHandle` gains
`edit_group`, which replaces several ranges as one undo step and is answered once with an
`EditGroupResult`, `set_selections` for several carets at once, and `insert_snippet`, which
opens a snippet's tab stops. `on_selections_change` hears every selection while there is
more than one, and `on_selection_change` goes on hearing the primary one. `TextAlign` has
the physical `Left` and `Right`, `Brush::elliptical` draws a radial brush as an ellipse,
and a `Text` with a letter spacing of 0 now sends it, where it used to take the type role's
spacing. `use_system_color_scheme()` reads the system's light or dark appearance, `None`
until the renderer first reports it, and re-renders on each change. Each of these is sent
only when set, and a handler left out is never announced to the renderer.

### HTML: physical alignment, zero letter spacing, elliptical gradients and the system's scheme

`text-align: left` and `right` reach the renderer as `TextAlign::Left` and `Right`, so a
right-to-left page aligned left stays on the left. `letter-spacing: 0` and `normal` are
sent as an explicit 0 rather than the smallest positive number that stood in for it. An
elliptical `radial-gradient()` is drawn as an ellipse instead of the circle of its
horizontal radius. The function keys F1 to F12 and the context menu key reach the page as
their DOM `key` and `code`. A page whose theme follows the system answers
`prefers-color-scheme` with the light or dark appearance the renderer reports, and is
restyled when it changes.

### Everything compose-rust 0.0.9 added, written in rsx

`CodeEditor` takes `on_caret_rect`, which brings a `CaretRect` (the caret's place and its
rectangle in the window's dp) when the caret moves or the view scrolls, and
`CodeEditorHandle::query_position_rect(position, on_answer)` asks where any other position
would be drawn, answering once with a `CodeRect` or `None` where the position is not on
screen. `on_key_preview` hears each key press before the editor does, as the `KeyEvent` a
key handler gets, and a key it consumes is not the editor's. `pointer_kinds` and
`on_code_pointer` bring a `CodePointer`: the pointer event and the character under it, and a
press it consumes leaves the caret where it was. `Decoration::line_background` and
`Decoration::range_background` tint whole lines and the characters inside them, for a diff
view. The editor takes `type_role`, `font_size`, `line_height` and `font`;
`on_code_metrics` and `on_code_scrolled` now bring compose-rust's `CodeMetrics` and
`CodeScroll` rather than a bare number, still in physical pixels; and
`CodeEditorHandle::set_scroll_offset(offset_px)` scrolls the editor in the same unit.
`RadioButton` takes `ring_color`, `dot_color` and `size`, and `Column` and `Row` take
`radio_group`, which makes the layout one Tab stop whose arrow keys move along its radio
buttons. A `Message` can name its place with `with_placement` and its distance from the
edge with `with_offset`. Each of these is sent only when set, and a handler left out is
never announced to the renderer.

### Everything compose-rust 0.0.8 added, written in rsx

`ScrollColumn` and `ScrollRow` take `snap` (`Snap::ItemStart` stops a fling with a child at
the start of the visible area), `Sheet` takes `max_height_fraction`, the most of the
window's height a bottom sheet may take, and `SplitPane` takes `collapse_below`, the width
in dp below which it shows one pane at a time. `Text` and `TextField` take
`font_feature_settings`, the OpenType features the text asks its font for, as a
`FontFeatures` list built from `FontFeature`s or `(tag, value)` pairs such as
`[(b"tnum", 1)]`. `Column`, `Row`, `Box`, `Card`, `Surface` and `TextField` take
`on_motion_finished`, and every element takes `onmotionfinished`: it runs once when the
node's size motion comes to rest, with a `MotionFinished` holding the size it settled at in
dp. Overlay tokens carry `toast_elevation` and `toast_corner_radius`. Each of these is sent
only when set, and a handler left out is never announced to the renderer.

### Everything compose-rust 0.0.7 added, written in rsx

Two widgets: `FlowRow`, a row that wraps (`horizontal_spacing`, `vertical_spacing`,
`horizontal_alignment`, `vertical_alignment`, `max_items_in_each_row`), and `Popover`, a box
attached to its `anchor` (`open`, `placement`, `align`, `offset` in dp, `scrim` or
`scrim_color`, `on_dismiss`). Every widget takes `semantics` (a `Semantics` role and
`SemanticsState`), `accessible_name` and `corner_curve`, and `AbsoluteBox` takes
`transform_3d`, CSS `matrix3d` with a backface flag. `Switch`, `Checkbox` and `Slider` take
their track, thumb, container and check colours and a `size`; `TextField` and `Dropdown`
take `bare`; `Dialog`, `Menu` and `Sheet` take `scrim`; `Navigation` takes `compact`; a
`window` element takes `report_size`. `CodeEditor` takes `line_numbers`,
`gutter_min_width`, `gutter_padding`, `text_inset`, `colors` (`CodeEditorColors`) and
`on_code_metrics` and `on_code_scrolled`, each reporting physical pixels. `TextField` takes
`on_focus_gained` and `on_key_up`, which brings the same `KeyEvent` as `on_key_down`, now
with its `repeat`, `code` and `text` on both. The scroll containers and the lazy lists take
`on_scroll_changed`, which brings a `ScrollChange` with every field of the report. A
handler left out is never announced to the renderer, and one taken away is withdrawn.

### HTML tables fill their width

A table whose width is greater than its columns, such as `width: 100%` in a wider
container, gives the extra width to its columns. When every column has a fixed width, each
one grows in proportion to it, as in Chromium's auto table layout. Before, the columns kept
their widths and the space past them stayed empty. Tables with `auto` or percentage columns
are unchanged. The change is a blitz-dom patch, `scripts/patches/blitz-dom-0.2.4/0003-table-width-fills-columns.patch`.

### List bullets are drawn as shapes

`list-style-type: disc`, `circle` and `square` are drawn as a filled circle, a 1px ring and
a filled square, as Chromium draws them, instead of the font's bullet character, which was
smaller. A display list entry carries the shape in `marker` (`MarkerShape`, with its
`MarkerSymbol`, rectangle and the item's colour), and the plan draws it as a box keyed
`PlanKey::Marker`. Its size and place come from the font's ascent: 5px across for a 16px
font, its left edge 16px before the item, level with the middle of the lowercase letters.
An inside bullet keeps its character's place in the text, drawn transparent, under the
shape. Numbered and lettered markers are still text.

### Content from the top of the window, and its safe area

`Window::new().chrome(Chrome::FullSize)` (the `Chrome` in the prelude is compose-rust's)
draws the content from the very top of the window, with the window buttons over it.
`use_window_safe_area()` returns `WindowSafeArea { top, leading, trailing }` in dp for the
calling component's window, as the renderer reports it, and redraws only the components
that called it when only the safe area changes. All three are zero on platforms whose
window is not ours. macOS comes first; checking it by eye on a real Mac is manual.

### Several shadows on Column, Row, Box and Card

These four take `shadow: Vec<ShadowLayer>`, a list in CSS order where the first layer is on
top. Each layer is a `Shadow` modifier in its own chain position, up to eight, drawn behind
the node. The shadow follows the node's corner radius once the renderer carries
compose-rust's change for it. The chain positions after the shadows moved up by seven;
nothing outside this crate depends on them.

### HTML screens zoom as a whole

An HTML screen is zoomed the way an editor zooms. The renderer reports `k`, the system's
text size times `1.2^level`, and the page is laid out in a viewport of the window's size
over `k`, drawn at `k`, and measured at `k`. A `width` media query sees that viewport and a
`resolution` query sees `k`. `html::launch` and every `HtmlView` do this, and
`use_zoom()` reads the factor and level and sets the level (`zoom_in`, `zoom_out`, `reset`,
`set_level`). `AbsoluteBox` takes `island_zoom`. The zoom starts at 1 until the renderer
reports one, which is where the web target stays. Checking a real VS Code at the same
zoom, and the system text size on each desktop, is manual. The renderer is pinned at the
compose-rust commit that has the zoom report and the island factor.

### Transforms and renderer-played animations from rsx

`AbsoluteBox` takes a CSS `transform` matrix with its `transform_origin`, or a Compose style
`graphics_layer` (rotation, scale, translation and opacity). `animate_float_as_state`,
`animate_color_as_state` and `animate_offset_as_state` give an `AbsoluteBox` an opacity, a
background or a translation that the renderer animates to whenever the target changes: a
change is one `StartAnimation` record, and the component is not rendered again while it
plays. `use_reduced_motion` reads the platform's reduced motion setting and re-renders when
it changes, and `use_animation_event` hears the animation events a screen asked for. These
need compose-rust's transform and animation records, so compose-rust is pinned at the
commit that has them (compose-rust #83).

### HTML and CSS screens reach the renderer

An HTML app is launched the way a widget app is: `dioxus_compose::html::launch(app)`, or
`LaunchBuilder::new().with_html(config).launch(app)` to pass a configuration.
`cargo run -p sample-html-hello` opens the hello sample in a window.

The bridge writes the drawing plan into compose-rust's batch. The first frame sends the
whole tree; after that only what the plan diff reports is sent, and a frame where nothing
changed sends nothing. Every kind of drawing element has a compose-rust widget to become.
Clicks, typed text, focus leaving a field, Enter in a field, checkbox and radio toggles and
select choices come back to the Dioxus handlers.

The records the renderer receives are tested on the Host. Drawing them on screen has not
been confirmed by running the renderer yet ([#43](https://github.com/DarkPyonix/dioxus-compose/issues/43)).
Text is still measured by Parley, and `font-family` does not reach the screen yet.
`font-style: italic` and `oblique`, and `text-decoration-line: underline` and `line-through`
alone or together, are sent as one span over the whole run of text, because compose-rust's
text style has no slant or lines of its own and its spans do. A box's lines are drawn across
the text inside it, as a browser draws them, so a link is underlined by the default
stylesheet. Plain text sends no span.

Keys and focus reach HTML elements as DOM events. Enter pressed in a field, or in a box
whose element listens for keys, delivers `keydown` and then `keypress`, bubbling from the
focused element; a handler that prevents the default keeps the field from submitting or
starting a line. A field delivers `focus` and `focusin` before the first thing the user does
in it, and `change`, `blur` and `focusout` when it loses the focus. Enter is the one key
compose-rust carries, it has no key release, and it reports a field losing the focus but not
gaining it, so `keyup` is never sent and `focus` arrives with the first keystroke.

`prefers-color-scheme` follows the theme: an application that switches its theme to light or
dark while running has its HTML screen restyled in the same frame, and only the boxes whose
style changed are sent. A theme that follows the system keeps the configured scheme, because
the renderer applies a system change without telling the Host.

The hello sample builds for Android, iOS and the web as well as the desktop, with the entry
points the native-widget samples have. `AbsoluteBox` and the `offset`, `required_size`,
`border_each`, `corner_each`, `shadow`, `clip` and `alpha` attributes can be written in a
widget `rsx!` app, as compose-rust's adapter writes them.

### The renderer is built for the platform where Compose publishes one

macOS no longer carries a Java runtime. Where Compose publishes a target of its own, the
renderer is compiled for the platform directly; where it does not, it stays a native image.
Nothing an application writes changes: the same C ABI, the same protocol bytes, the same
interpreter sources.

| | Before | Now |
| --- | --- | --- |
| A calculator on macOS | 93.1 MB across four files | **28.95 MB in one** |
| What it holds while open | 56 MB | **39 MB** |
| Threads | 22 | 10 |

For comparison, Apple's own Calculator holds 45 MB, and its heap is more than twice ours.

Linux and Windows keep the native image, and are lighter for a second reason: the toolkit
has been taken out of what the image is asked to keep. Nine ways of removing it were
measured; the six that worked are in the build, and the four that were worth nothing are
written down, because their failing is what found the cause.

`docs/platforms.md` has the measurements, what each platform can and cannot do, and why.

### Checked by hand on the macOS native path

The calculator draws, a screen reader is given every button by name, a press reaches the
scene, and the window is the one the application asked for.

## v0.0.0

The first published version. It is numbered 0.0.0 because the approach is proven and the
product is not: you can write a real application in Rust and watch it run, and you will
also run out of widgets partway through.

### What works, and was verified by running it

- **Declarative UI in Rust, drawn by Compose.** `rsx!`, hooks and signals on the Rust
  side; an AOT-compiled Compose Multiplatform renderer draws the pixels. No webview and
  no bundled JVM.
- **Korean IME.** Composition display, jamo-level backspace, arrow keys committing before
  moving, insertion mid-sentence and font fallback, all checked by hand on the macOS
  native image. This was the question the project existed to answer.
- **Accessibility.** VoiceOver reads the tree on the native image.
- **One boundary across two runtimes.** The desktop C smoke host links against the iOS
  static archive unmodified and produces the same handshake, byte for byte.
- **Four sample applications** that run: a calculator, a notepad, a task list over five
  thousand items, and a chat interface whose reply streams in from a worker thread.
- **Memory.** 60MB physical footprint for a running sample on macOS. The number most tools
  show is around 128MB, which counts shared read-only library pages that every other
  application on the machine is also counting.

### What is in the box

Twenty-three of the twenty-nine core widgets, custom drawing, pointer gestures, asset
delivery, six design systems behind one role-based contract, and a modern window that
draws its own title bar and follows the system colour scheme.

### What is not

- Six widgets are missing their renderer half: Checkbox, RadioButton, Switch, Slider,
  ProgressIndicator and Divider.
- Windows and Linux have never been run. The build scripts exist and CI now exercises
  them, which is how their first real bugs were found; neither has drawn a window yet.
- Android and web are designed and unimplemented.
- The design system contract does not yet cover pickers or selection controls, so those
  widgets cannot express what each system does differently.
- The samples work and do not yet look like applications, because until this version an
  application could not write a padding or a background from `rsx!`.

### Installing

The crate builds without a renderer, which is what a plain `cargo add` gets you: enough to
compile against, not enough to draw. Drawing needs the `native-renderer` feature and a
renderer built for your platform, which for now means building it yourself from this
repository. Release artifacts come later.
