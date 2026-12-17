//! A plan made from the previous one is the plan made from scratch.
//!
//! `IncrementalPlan::update` places again only the display list entries whose plan nodes can
//! have changed, and lists the changes from what it placed rather than by comparing the two
//! plans. Every frame here checks that the plan it makes equals `plan_from` of the same
//! list, node for node, and that the changes it lists equal `diff` of the previous plan and
//! that one, in the same order: the frames of the VS Code fixtures the frame benchmark
//! runs, the benchmark's 300-row frames, and changes picked to reach each way one entry's
//! change can move another's node.
//!
//! The last test counts what an update does on a page of 30 rows and on one of 3000 when
//! one row changes: the same, because the work follows the change and not the page.

mod support;

use std::cell::Cell;

use blitz_dom::{BaseDocument, LocalName, Namespace, QualName};
use blitz_traits::shell::{ColorScheme, Viewport};
use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{
    DisplayList, IncrementalPlan, LiteralColours, NodeId, Plan, PlanKind, PlanNode, PlanStats,
    TextLineHeight, TextMeasureRequest, TextMeasurer, TextMetrics, diff, layout_document,
    plan_from,
};
use dioxus_core::ScopeId;

use support::{CapturedMeasurer, WINDOW_HEIGHT, WINDOW_WIDTH};

/// Feeds an `IncrementalPlan` one list after another and holds each result against a plan
/// made from scratch.
#[derive(Default)]
struct Checked {
    planner: IncrementalPlan,
    previous: Option<(DisplayList, Plan)>,
    /// How many frames were updated in place rather than rebuilt.
    in_place: usize,
    frames: usize,
}

impl Checked {
    /// Plans `list` and checks the plan and its changes. Returns what the update did.
    #[track_caller]
    fn frame(&mut self, list: &DisplayList, what: &str) -> PlanStats {
        let fresh = plan_from(list);
        match self.previous.take() {
            None => self.planner.rebuild(list, &mut LiteralColours, None),
            Some((before, before_plan)) => {
                let list_diff = list.diff_from(&before);
                self.planner
                    .update(list, &list_diff, &mut LiteralColours, None);
                let stats = self.planner.stats();
                assert!(
                    self.planner.plan() == Some(&fresh),
                    "{what}, frame {}: the plan updated in place ({stats:?}) is not the plan \
                     made from scratch",
                    self.frames
                );
                let expected = diff(&before_plan, &fresh);
                let changes = self
                    .planner
                    .changes()
                    .expect("there was a plan before this one");
                assert_eq!(
                    changes, expected,
                    "{what}, frame {}: the changes listed ({stats:?}) are not the diff of the \
                     two plans",
                    self.frames
                );
                if stats.rebuilt.is_none() {
                    self.in_place += 1;
                }
            }
        }
        self.frames += 1;
        self.previous = Some((list.clone(), fresh));
        self.planner.stats()
    }
}

// ------------------------------------------------------------------------------------------
// The VS Code fixtures, as the frame benchmark changes them.

fn fixture_frames(region: &str, frames: usize, mut change: impl FnMut(&mut BaseDocument, usize)) {
    let captured = support::captured();
    let mut doc = support::parse_region(region);
    let mut measurer = CapturedMeasurer::without_recording(&captured);
    let mut checked = Checked::default();
    for frame in 0..frames {
        if frame > 0 {
            change(&mut doc, frame);
        }
        let list = layout_document(&mut doc, &mut measurer);
        checked.frame(&list, region);
    }
}

#[test]
fn nfr9_incremental_plan_matches_a_plan_from_scratch_for_the_fixtures() {
    for region in support::REGIONS {
        fixture_frames(region, 3, |_, _| {});
    }
    fixture_frames("sidebar", 5, |doc, frame| {
        let width = if frame % 2 == 1 {
            WINDOW_WIDTH + 1
        } else {
            WINDOW_WIDTH
        };
        doc.set_viewport(Viewport::new(width, WINDOW_HEIGHT, 1.0, ColorScheme::Dark));
    });

    // The sash drag: the sidebar's split view and its content 1px wider or narrower, in the
    // inline styles VS Code's split view writes.
    let probe = support::parse_region("sidebar");
    let style = LocalName::from("style");
    let style_of = |id: NodeId| {
        probe
            .get_node(id)
            .and_then(|node| node.attr(style.clone()))
            .map(str::to_string)
            .unwrap_or_default()
    };
    let part = support::node_by_probe_id(&probe, 0);
    let view = probe
        .get_node(part)
        .and_then(|node| node.parent)
        .expect("the sidebar part sits in a split view");
    let content = support::node_by_probe_id(&probe, 16);
    let narrow = [style_of(view), style_of(content)];
    let wide = [
        narrow[0].replace("width: 300px", "width: 301px"),
        narrow[1].replace("width: 299px", "width: 300px"),
    ];
    fixture_frames("sidebar", 5, |doc, frame| {
        let styles = if frame % 2 == 1 { &wide } else { &narrow };
        let name = QualName::new(None, Namespace::from(""), LocalName::from("style"));
        let mut mutator = doc.mutate();
        mutator.set_attribute(view, name.clone(), &styles[0]);
        mutator.set_attribute(content, name, &styles[1]);
    });
}

// ------------------------------------------------------------------------------------------
// The frame benchmark's rows.

const APP_WIDTH: f32 = 400.0;
const APP_HEIGHT: f32 = 800.0;
const ROW_BACKGROUND: &str = "rgb(30, 30, 30)";

thread_local! {
    static ROWS: Cell<usize> = const { Cell::new(300) };
    static TARGET_IS_RED: Cell<bool> = const { Cell::new(false) };
    static METER_IS_WIDE: Cell<bool> = const { Cell::new(false) };
    static METER_WIDTH: Cell<usize> = const { Cell::new(100) };
}

/// Half an em per character, one line.
struct FixedAdvance;

impl TextMeasurer for FixedAdvance {
    fn measure(&mut self, request: &TextMeasureRequest<'_>) -> TextMetrics {
        let size = request.style.font_size;
        let line = match request.style.line_height {
            TextLineHeight::Px(px) => px,
            TextLineHeight::Normal => size * 1.2,
        };
        TextMetrics {
            width: request.text.chars().count() as f32 * size * 0.5,
            height: line,
            first_baseline: line * 0.8,
            line_count: 1,
        }
    }
}

/// Each row's index and background: every row the same but the middle one.
fn rows(target: &'static str) -> Vec<(usize, &'static str)> {
    let count = ROWS.with(Cell::get);
    (0..count)
        .map(|index| {
            let background = if index == count / 2 {
                target
            } else {
                ROW_BACKGROUND
            };
            (index, background)
        })
        .collect()
}

fn target_colour() -> &'static str {
    if TARGET_IS_RED.with(Cell::get) {
        "rgb(255, 0, 0)"
    } else {
        "rgb(0, 0, 255)"
    }
}

fn list_of_rows() -> Element {
    rsx! {
        div { id: "list", style: "display: flex; flex-direction: column; width: 400px",
            for (index, background) in rows(target_colour()) {
                div {
                    key: "{index}",
                    style: "height: 20px; padding: 0px 8px; background-color: {background}",
                    "Row {index}"
                }
            }
        }
    }
}

const METER_CSS: &str = "html, body { margin: 0; padding: 0; }
#meter-row { display: flex; height: 20px; }
#meter { flex: none; width: 100px; height: 20px; background-color: rgb(200, 0, 0); transition: width 1s linear; }
#meter.wide { width: 300px; }
#beside { flex: none; width: 20px; height: 20px; background-color: rgb(0, 128, 0); }";

fn rows_under_a_meter() -> Element {
    let meter_class = if METER_IS_WIDE.with(Cell::get) {
        "wide"
    } else {
        ""
    };
    rsx! {
        div { id: "meter-row",
            div { id: "meter", class: meter_class }
            div { id: "beside" }
        }
        div { id: "list", style: "display: flex; flex-direction: column; width: 400px",
            for (index, background) in rows(ROW_BACKGROUND) {
                div {
                    key: "{index}",
                    style: "height: 20px; padding: 0px 8px; background-color: {background}",
                    "Row {index}"
                }
            }
        }
    }
}

fn dom_with(app: fn() -> Element, stylesheet: &str) -> HtmlDom {
    HtmlDom::with_config(
        app,
        HtmlConfig {
            stylesheets: vec![stylesheet.to_string()],
            measurer: Some(Box::new(FixedAdvance)),
            ..HtmlConfig::default()
        },
    )
}

#[test]
fn nfr9_incremental_plan_matches_a_plan_from_scratch_for_the_300_row_frames() {
    ROWS.with(|rows| rows.set(300));

    // One row's background flips every frame.
    TARGET_IS_RED.with(|red| red.set(false));
    let mut dom = dom_with(list_of_rows, "html, body { margin: 0; padding: 0; }");
    let mut checked = Checked::default();
    for frame in 0..6 {
        if frame > 0 {
            TARGET_IS_RED.with(|red| red.set(!red.get()));
            dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
            dom.render();
        }
        let list = dom.layout(APP_WIDTH, APP_HEIGHT, 1.0).clone();
        checked.frame(&list, "background_change_300_rows");
    }
    assert_eq!(
        checked.in_place, 5,
        "a row's background colour is updated in place"
    );

    // A bar whose width a transition moves, ticked by the Host, started again when it ends.
    METER_IS_WIDE.with(|wide| wide.set(false));
    let mut dom = dom_with(rows_under_a_meter, METER_CSS);
    let mut seconds = 0.0;
    dom.set_time(seconds);
    let mut checked = Checked::default();
    let list = dom.layout(APP_WIDTH, APP_HEIGHT, 1.0).clone();
    checked.frame(&list, "ticked_width_transition_300_rows");
    for _ in 0..140 {
        seconds += 1.0 / 60.0;
        if dom.needs_frames() {
            dom.tick(seconds, APP_WIDTH, APP_HEIGHT, 1.0);
        } else {
            METER_IS_WIDE.with(|wide| wide.set(!wide.get()));
            dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
            dom.render();
            dom.set_time(seconds);
            dom.layout(APP_WIDTH, APP_HEIGHT, 1.0);
        }
        let list = dom.display_list().expect("the page was laid out").clone();
        checked.frame(&list, "ticked_width_transition_300_rows");
    }
    assert!(
        checked.in_place > 100,
        "the frames of a width transition are updated in place, but only {} of {} were",
        checked.in_place,
        checked.frames - 1
    );
}

// ------------------------------------------------------------------------------------------
// Changes picked to reach each way one entry's change can move another's node.

/// Lays out each page in turn and checks every frame. Returns how many frames after the
/// first were updated in place.
#[track_caller]
fn html_frames(what: &str, pages: &[String]) -> usize {
    let captured = support::captured();
    let mut checked = Checked::default();
    for page in pages {
        let mut measurer = CapturedMeasurer::without_recording(&captured);
        let (_, list) = support::lay_out_html(page, &mut measurer);
        checked.frame(&list, what);
    }
    checked.in_place
}

fn page(body: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><style>body {{ margin: 0; }}</style></head><body>{body}</body></html>"
    )
}

#[test]
fn nfr9_incremental_plan_matches_a_plan_from_scratch_for_targeted_changes() {
    // A box drawn above its parent's later sibling grows until it overlaps that sibling,
    // which moves it out of its parent, and shrinks back; then the sibling moves under it.
    let overlap = |width: u32, left: u32| {
        page(&format!(
            "<div style=\"position: relative; width: 400px; height: 20px\">\
             <div style=\"position: absolute; z-index: 2; left: 0; top: 10px; width: {width}px; \
             height: 20px; background-color: rgb(255, 0, 0)\"></div></div>\
             <div style=\"position: relative; z-index: 1; margin-left: {left}px; width: 100px; \
             height: 20px; background-color: rgb(0, 0, 255)\"></div>"
        ))
    };
    let in_place = html_frames(
        "a box growing into overlap with a later sibling",
        &[
            overlap(100, 200),
            overlap(150, 200),
            overlap(250, 200),
            overlap(260, 200),
            overlap(100, 200),
            overlap(150, 120),
            overlap(150, 200),
        ],
    );
    assert!(
        in_place >= 1,
        "a box that grows without overlapping anything is updated in place"
    );

    // A transform on a parent turns its children with it, and its drawn bounds grow over a
    // later box.
    let turned = |degrees: u32| {
        page(&format!(
            "<div style=\"margin: 20px; width: 200px; height: 100px; transform: \
             rotate({degrees}deg); background-color: rgb(0, 128, 0)\">\
             <div style=\"width: 50px; height: 50px; background-color: rgb(255, 0, 0)\"></div>\
             <div style=\"position: absolute; left: 300px; width: 20px; height: 20px; \
             background-color: rgb(0, 0, 255)\"></div></div>\
             <div style=\"position: relative; z-index: 1; width: 100px; height: 40px; \
             background-color: rgb(0, 0, 255)\"></div>"
        ))
    };
    html_frames(
        "a transform changing on a parent",
        &[turned(1), turned(5), turned(30), turned(60), turned(5)],
    );

    // Boxes inserted and removed.
    let boxes = |count: usize| {
        page(
            &(0..count)
                .map(|index| {
                    format!(
                        "<div style=\"width: {}px; height: 10px; background-color: \
                         rgb(0, 0, 255)\"></div>",
                        50 + index * 10
                    )
                })
                .collect::<String>(),
        )
    };
    html_frames(
        "boxes inserted and removed",
        &[boxes(3), boxes(4), boxes(2), boxes(3)],
    );

    // Two positioned boxes swap their paint order.
    let stacked = |first: u32, second: u32| {
        page(&format!(
            "<div style=\"position: absolute; z-index: {first}; left: 0; top: 0; width: 50px; \
             height: 50px; background-color: rgb(255, 0, 0)\"></div>\
             <div style=\"position: absolute; z-index: {second}; left: 25px; top: 25px; \
             width: 50px; height: 50px; background-color: rgb(0, 0, 255)\"></div>"
        ))
    };
    html_frames(
        "boxes reordered",
        &[stacked(1, 2), stacked(2, 1), stacked(1, 2)],
    );

    // A parent moves and a child placed outside it, whose own entry does not change, moves
    // its offset with it.
    let moved = |left: u32| {
        page(&format!(
            "<div style=\"margin-left: {left}px; width: 100px; height: 50px; \
             background-color: rgb(0, 128, 0)\">\
             <div style=\"position: absolute; left: 300px; top: 0; width: 20px; height: 20px; \
             background-color: rgb(255, 0, 0)\"></div></div>"
        ))
    };
    let in_place = html_frames(
        "a parent moving under a child it does not move",
        &[moved(10), moved(20), moved(30)],
    );
    assert_eq!(in_place, 2, "a parent that moves is updated in place");

    // Only a colour changes.
    let coloured = |red: u8| {
        page(&format!(
            "<div style=\"width: 100px; height: 50px; background-color: rgb({red}, 0, 0)\">\
             </div><div style=\"width: 100px; height: 50px; background-color: rgb(0, 0, 255)\">\
             </div>"
        ))
    };
    let in_place = html_frames(
        "a background colour changing",
        &[coloured(10), coloured(200), coloured(10)],
    );
    assert_eq!(in_place, 2, "a colour change is updated in place");
}

// ------------------------------------------------------------------------------------------
// The work follows the change.

fn rows_under_a_written_meter() -> Element {
    let meter = METER_WIDTH.with(Cell::get);
    rsx! {
        div { style: "display: flex; height: 20px",
            div { style: "flex: none; width: {meter}px; height: 20px; background-color: rgb(200, 0, 0)" }
            div { style: "flex: none; width: 20px; height: 20px; background-color: rgb(0, 128, 0)" }
        }
        div { style: "display: flex; flex-direction: column; width: 400px",
            for (index, background) in rows(target_colour()) {
                div {
                    key: "{index}",
                    style: "height: 20px; padding: 0px 8px; background-color: {background}",
                    "Row {index}"
                }
            }
        }
    }
}

/// What updating the plan took on a page of `rows` rows when one row's background changed,
/// and when the bar above the rows grew wider.
fn one_change(rows: usize) -> (PlanStats, PlanStats) {
    ROWS.with(|cell| cell.set(rows));
    TARGET_IS_RED.with(|red| red.set(false));
    METER_WIDTH.with(|width| width.set(100));
    let mut dom = dom_with(
        rows_under_a_written_meter,
        "html, body { margin: 0; padding: 0; }",
    );
    // Tall enough for every row, so neither page scrolls.
    let height = 100_000.0;
    let mut checked = Checked::default();
    let list = dom.layout(APP_WIDTH, height, 1.0).clone();
    checked.frame(&list, "rows");

    TARGET_IS_RED.with(|red| red.set(true));
    dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
    dom.render();
    let list = dom.layout(APP_WIDTH, height, 1.0).clone();
    let background = checked.frame(&list, "one row's background");

    METER_WIDTH.with(|width| width.set(110));
    dom.virtual_dom_mut().mark_dirty(ScopeId::APP);
    dom.render();
    let list = dom.layout(APP_WIDTH, height, 1.0).clone();
    let meter = checked.frame(&list, "the bar's width");
    (background, meter)
}

#[test]
fn nfr9_incremental_plan_scales_with_the_changes_not_the_page() {
    let (small_background, small_meter) = one_change(30);
    let (large_background, large_meter) = one_change(3000);
    for (what, small, large) in [
        ("one row's background", small_background, large_background),
        ("the bar's width", small_meter, large_meter),
    ] {
        assert_eq!(
            large.rebuilt, None,
            "{what}: the plan of 3000 rows was built from scratch"
        );
        assert_eq!(
            small, large,
            "{what}: updating the plan of 3000 rows took more than updating the plan of 30"
        );
        assert!(
            large.entries_placed <= 4 && large.slots_placed <= 8,
            "{what}: one change placed {} entries and {} plan nodes again",
            large.entries_placed,
            large.slots_placed
        );
    }
}

// ------------------------------------------------------------------------------------------
// Tinted SVG registrations.

static ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M4 2l8 6-8 6z" fill="none" stroke="currentColor" stroke-width="2"/></svg>"#;

/// Hands over the icon's source, so it is drawn in its element's `color`.
struct Icons;

impl ResourceResolver for Icons {
    fn resolve(&mut self, _url: &str) -> Option<AssetId> {
        None
    }

    fn svg(&mut self, url: &str) -> Option<&'static [u8]> {
        url.ends_with("run.svg").then_some(ICON)
    }
}

/// The asset the plan draws the icon with.
fn icon_asset(node: &PlanNode) -> Option<AssetId> {
    if let PlanKind::Image(image) = &node.kind {
        return Some(image.asset);
    }
    node.children.iter().find_map(icon_asset)
}

/// Plans the icon in `steps` colours one after another, updated in place or rebuilt each
/// time, on a thread of its own so that its tinted registrations are its own. Returns, per
/// step, the first step that drew the same asset: a colour drawn again after it was let go
/// comes back under a new asset, so this says which registrations were kept and which
/// were released.
fn icon_steps(in_place: bool, steps: &'static [u8]) -> Vec<usize> {
    std::thread::spawn(move || {
        let captured = support::captured();
        let mut planner = IncrementalPlan::new();
        let mut previous: Option<DisplayList> = None;
        let mut seen: Vec<AssetId> = Vec::new();
        let mut firsts = Vec::new();
        for (step, red) in steps.iter().enumerate() {
            let mut measurer = CapturedMeasurer::without_recording(&captured);
            let (_, list) = support::lay_out_html(
                &page(&format!(
                    "<img src=\"https://example.com/run.svg\" width=\"16\" height=\"16\" \
                     style=\"color: rgb({red}, 0, 0)\">"
                )),
                &mut measurer,
            );
            match previous.take() {
                Some(before) if in_place => {
                    let list_diff = list.diff_from(&before);
                    planner.update(&list, &list_diff, &mut LiteralColours, Some(&mut Icons));
                    assert_eq!(
                        planner.stats().rebuilt,
                        None,
                        "step {step}: a colour change of the icon is updated in place"
                    );
                }
                _ => planner.rebuild(&list, &mut LiteralColours, Some(&mut Icons)),
            }
            let asset = icon_asset(&planner.plan().expect("planned").root)
                .unwrap_or_else(|| panic!("step {step}: the icon is drawn"));
            let first = seen
                .iter()
                .position(|&id| id == asset)
                .unwrap_or(seen.len());
            seen.push(asset);
            firsts.push(first);
            previous = Some(list);
        }
        firsts
    })
    .join()
    .expect("the planning thread finished")
}

#[test]
fn nfr9_incremental_plan_releases_tinted_images_as_a_plan_from_scratch_does() {
    // Twenty colours, then the first ones again: past sixteen the colour drawn longest ago
    // is let go, so the first colours come back under new registrations.
    static STEPS: [u8; 26] = [
        0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160, 170, 180, 190, 0,
        10, 190, 180, 0, 10,
    ];
    let rebuilt = icon_steps(false, &STEPS);
    let updated = icon_steps(true, &STEPS);
    assert_eq!(
        updated, rebuilt,
        "plans updated in place keep and release tinted registrations differently from plans \
         built from scratch"
    );
    assert_ne!(
        rebuilt[20], 0,
        "the first colour was still registered after twenty others, so nothing was released"
    );
}
