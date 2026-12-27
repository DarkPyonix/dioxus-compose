//! Incremental style/layout/plan, `font-family` forwarding, programmatic focus, and
//! keyboard/IME composition events on the HTML path.

use std::cell::RefCell;
use std::ffi::c_int;
use std::rc::Rc;

use dioxus_compose::Host;
use dioxus_compose::boundary::{RendererApi, install_renderer_api};
use dioxus_compose::fonts::{FontRef, FontRefs};
use dioxus_compose::html::prelude::dioxus_elements::input_data::keyboard_types::{
    Code, Key, Location, Modifiers,
};
use dioxus_compose::html::prelude::dioxus_elements::point_interaction::ModifiersInteraction;
use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{
    HtmlConfig, HtmlDom, KeyInput, LiteralColours, NodeId, OverflowWrap, PlanBridge,
    RendererMeasurer, TextInputPhase, TextLineHeight, TextMeasureRequest, TextMeasurer,
    TextMetrics, TextStyle, TextWhiteSpace, WidthConstraint, WordBreak,
};
use dioxus_compose::measure::{
    MEASURE_RECORD_LEN, MEASURE_TEXT, MeasureResult, RESULT_OK, RESULT_UNKNOWN_NODE,
    TEXT_FONT_COUNT_AT, TEXT_FONT_OFFSET_AT, TEXT_TEXT_LENGTH_AT, TEXT_TEXT_OFFSET_AT,
};
use dioxus_compose::protocol::{Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{GenericFamily, Modifier, PropertyKind};
use dioxus_compose::window::reset_window_size;
use dioxus_hooks::use_signal;

struct CountingMeasurer {
    calls: Rc<RefCell<Vec<String>>>,
}

impl CountingMeasurer {
    fn new(calls: Rc<RefCell<Vec<String>>>) -> Self {
        Self { calls }
    }
}

impl TextMeasurer for CountingMeasurer {
    fn measure(&mut self, request: &TextMeasureRequest<'_>) -> TextMetrics {
        self.calls.borrow_mut().push(request.text.to_string());
        let width = match request.width {
            WidthConstraint::AtMost(width) => {
                (request.text.chars().count() as f32 * 8.0).min(width.max(0.0))
            }
            _ => request.text.chars().count() as f32 * 8.0,
        };
        TextMetrics {
            width,
            height: 18.0,
            first_baseline: 14.0,
            line_count: 1,
        }
    }
}

#[test]
fn fr34_6_unchanged_frame_skips_layout_and_emits_no_records() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let calls_for_config = calls.clone();
    thread_local! {
        static CALLS: RefCell<Option<Rc<RefCell<Vec<String>>>>> = const { RefCell::new(None) };
    }
    CALLS.with(|slot| *slot.borrow_mut() = Some(calls_for_config));

    fn app() -> Element {
        rsx! {
            div { style: "display: flex; flex-direction: column; width: 400px",
                span { "first line" }
                span { "second line" }
            }
        }
    }

    fn cfg() -> HtmlConfig {
        let sink = CALLS.with(|slot| slot.borrow().clone().unwrap());
        HtmlConfig {
            stylesheets: vec!["html, body { margin: 0; padding: 0; }".to_string()],
            measurer: Some(Box::new(CountingMeasurer::new(sink))),
            ..HtmlConfig::default()
        }
    }

    reset_window_size();
    let mut host = Host::html(app, cfg);
    let initial = decode_batch(host.rebuild().unwrap()).unwrap();
    assert!(!initial.is_empty());
    let initial_measures = calls.borrow().len();
    assert!(initial_measures >= 2);

    calls.borrow_mut().clear();
    let second = decode_batch(host.render_frame(16_000_000).unwrap()).unwrap();
    assert!(
        second.is_empty(),
        "unchanged frame should emit no mutation records, got: {second:?}"
    );
    assert!(
        calls.borrow().is_empty(),
        "unchanged frame should skip layout and text measurement, got: {:?}",
        *calls.borrow()
    );
}

#[test]
fn fr34_6_sibling_subtree_change_does_not_remeasure_clean_text() {
    let calls = Rc::new(RefCell::new(Vec::new()));

    fn app() -> Element {
        let mut count = use_signal(|| 0);
        rsx! {
            div { style: "display: flex; flex-direction: column; width: 500px",
                button {
                    id: "bump",
                    style: "width: 120px; height: 24px",
                    onclick: move |_| count += 1,
                    "count: {count}"
                }
                div { style: "height: 20px", "alpha stable line" }
                div { style: "height: 20px", "bravo stable line" }
                div { style: "height: 20px", "charlie stable line" }
            }
        }
    }

    let mut dom = HtmlDom::with_config(
        app,
        HtmlConfig {
            stylesheets: vec!["html, body { margin: 0; padding: 0; }".to_string()],
            measurer: Some(Box::new(CountingMeasurer::new(calls.clone()))),
            ..HtmlConfig::default()
        },
    );

    dom.layout(600.0, 400.0, 1.0);
    assert!(calls.borrow().iter().any(|t| t == "alpha stable line"));
    assert!(calls.borrow().iter().any(|t| t == "bravo stable line"));
    assert!(calls.borrow().iter().any(|t| t == "charlie stable line"));

    calls.borrow_mut().clear();
    let button = dom.element_by_id("bump").unwrap();
    dom.click_node(button);
    dom.render();
    let list = dom.layout(600.0, 400.0, 1.0);

    let remeasured = calls.borrow().clone();
    assert!(
        remeasured.iter().any(|t| t == "count: 1"),
        "changed subtree text should be measured: {remeasured:?}"
    );
    for clean in [
        "alpha stable line",
        "bravo stable line",
        "charlie stable line",
    ] {
        assert!(
            !remeasured.iter().any(|t| t == clean),
            "clean sibling text {clean:?} should not be remeasured when only sibling changed: {remeasured:?}"
        );
        assert!(
            list.entries
                .iter()
                .any(|e| e.texts.iter().any(|r| r.text == clean)),
            "clean sibling text {clean:?} must remain in the display list"
        );
    }
}

#[test]
fn fr34_6_container_offset_or_transform_change_does_not_remeasure_children() {
    let calls = Rc::new(RefCell::new(Vec::new()));

    fn app() -> Element {
        let mut step = use_signal(|| 0);
        let top = if step() == 0 { "0px" } else { "-24px" };
        let transform = if step() < 2 {
            "scale(1)"
        } else {
            "scale(1.25)"
        };
        rsx! {
            div {
                id: "viewport",
                style: "position: relative; width: 600px; height: 400px; overflow: hidden",
                onclick: move |_| step += 1,
                div {
                    id: "lines",
                    style: "position: absolute; left: 0px; top: {top}; width: 600px; height: 800px; transform: {transform}",
                    div { style: "position: absolute; top: 0px; left: 0px; height: 20px", "line zero" }
                    div { style: "position: absolute; top: 20px; left: 0px; height: 20px", "line one" }
                    div { style: "position: absolute; top: 40px; left: 0px; height: 20px", "line two" }
                }
            }
        }
    }

    let mut dom = HtmlDom::with_config(
        app,
        HtmlConfig {
            stylesheets: vec!["html, body { margin: 0; padding: 0; }".to_string()],
            measurer: Some(Box::new(CountingMeasurer::new(calls.clone()))),
            ..HtmlConfig::default()
        },
    );

    dom.layout(600.0, 400.0, 1.0);
    let mut bridge = PlanBridge::new();
    let mut batch = dioxus_compose::Batch::new();
    batch.begin();
    let plan0 = dom.plan(&mut LiteralColours).unwrap();
    bridge.apply(plan0, (600.0, 400.0), &dom, &mut batch);
    let _ = batch.finish().unwrap();

    // Step 1: change container's `top` from 0px to -24px.
    calls.borrow_mut().clear();
    let viewport = dom.element_by_id("viewport").unwrap();
    dom.click_node(viewport);
    dom.render();
    dom.layout(600.0, 400.0, 1.0);
    assert!(
        calls.borrow().is_empty(),
        "changing container `top` must not remeasure child text: {:?}",
        *calls.borrow()
    );
    let mut batch1 = dioxus_compose::Batch::new();
    batch1.begin();
    let plan1 = dom.plan(&mut LiteralColours).unwrap();
    bridge.apply(plan1, (600.0, 400.0), &dom, &mut batch1);
    let mutations1 = decode_batch(batch1.finish().unwrap()).unwrap();
    assert!(
        mutations1.iter().all(|m| matches!(
            m,
            Mutation::SetModifier {
                modifier: Modifier::Offset { .. },
                ..
            }
        )),
        "only the container's Offset modifier should be emitted when `top` changes, got: {mutations1:?}"
    );

    // Step 2: change container's `transform` from translateY(0px) to translateY(-48px).
    calls.borrow_mut().clear();
    dom.click_node(viewport);
    dom.render();
    dom.layout(600.0, 400.0, 1.0);
    assert!(
        calls.borrow().is_empty(),
        "changing container `transform` must not remeasure child text: {:?}",
        *calls.borrow()
    );
    let mut batch2 = dioxus_compose::Batch::new();
    batch2.begin();
    let plan2 = dom.plan(&mut LiteralColours).unwrap();
    bridge.apply(plan2, (600.0, 400.0), &dom, &mut batch2);
    let mutations2 = decode_batch(batch2.finish().unwrap()).unwrap();
    assert!(
        mutations2.iter().all(|m| matches!(
            m,
            Mutation::SetModifier {
                modifier: Modifier::Transform { .. },
                ..
            }
        )),
        "only the container's Transform modifier should be emitted when `transform` changes, got: {mutations2:?}"
    );
}

#[test]
fn fr34_6_transform_only_frame_skips_subtree_restyle_and_preserves_single_window_output() {
    let calls = Rc::new(RefCell::new(Vec::new()));

    fn app() -> Element {
        let mut scrolled = use_signal(|| 0);
        let transform = if scrolled() > 0 {
            "translateY(-12px)"
        } else {
            "translateY(0px)"
        };
        rsx! {
            div {
                id: "viewport",
                style: "position: relative; width: 600px; height: 400px; overflow: hidden",
                onclick: move |_| scrolled += 1,
                div {
                    id: "lines",
                    style: "position: absolute; left: 0px; top: 0px; width: 600px; height: 800px; transform: {transform}",
                    div {
                        id: "line0",
                        style: "position: absolute; top: 0px; left: 0px; height: 20px",
                        span { style: "color: #569cd6", "pub fn " }
                        span { style: "color: #dcdcaa", "alpha" }
                        span { style: "color: #d4d4d4", "()" }
                    }
                    div {
                        id: "line1",
                        style: "position: absolute; top: 20px; left: 0px; height: 20px",
                        span { style: "color: #c586c0", "return " }
                        span { style: "color: #b5cea8", "42" }
                    }
                }
            }
        }
    }

    fn scrolled_from_scratch() -> Element {
        rsx! {
            div {
                id: "viewport",
                style: "position: relative; width: 600px; height: 400px; overflow: hidden",
                // As in `app`: the display list says which boxes take presses.
                onclick: move |_| {},
                div {
                    id: "lines",
                    style: "position: absolute; left: 0px; top: 0px; width: 600px; height: 800px; transform: translateY(-12px)",
                    div {
                        id: "line0",
                        style: "position: absolute; top: 0px; left: 0px; height: 20px",
                        span { style: "color: #569cd6", "pub fn " }
                        span { style: "color: #dcdcaa", "alpha" }
                        span { style: "color: #d4d4d4", "()" }
                    }
                    div {
                        id: "line1",
                        style: "position: absolute; top: 20px; left: 0px; height: 20px",
                        span { style: "color: #c586c0", "return " }
                        span { style: "color: #b5cea8", "42" }
                    }
                }
            }
        }
    }

    let mut dom = HtmlDom::with_config(
        app,
        HtmlConfig {
            stylesheets: vec!["html, body { margin: 0; padding: 0; }".to_string()],
            measurer: Some(Box::new(CountingMeasurer::new(calls.clone()))),
            ..HtmlConfig::default()
        },
    );
    dom.layout(600.0, 400.0, 1.0);

    let line0 = dom.element_by_id("line0").unwrap();
    let line1 = dom.element_by_id("line1").unwrap();
    let ptr0_before = dom
        .document()
        .get_node(line0)
        .and_then(|n| n.primary_styles())
        .map(|s| (&*s as *const _) as usize)
        .unwrap();
    let ptr1_before = dom
        .document()
        .get_node(line1)
        .and_then(|n| n.primary_styles())
        .map(|s| (&*s as *const _) as usize)
        .unwrap();

    calls.borrow_mut().clear();
    let viewport = dom.element_by_id("viewport").unwrap();
    dom.click_node(viewport);
    dom.render();
    let incremental_list = dom.layout(600.0, 400.0, 1.0).clone();
    let incremental_plan = dom.plan(&mut LiteralColours).unwrap().clone();

    assert!(
        calls.borrow().is_empty(),
        "transform-only frame must skip layout and text measurement: {:?}",
        *calls.borrow()
    );

    let ptr0_after = dom
        .document()
        .get_node(line0)
        .and_then(|n| n.primary_styles())
        .map(|s| (&*s as *const _) as usize)
        .unwrap();
    let ptr1_after = dom
        .document()
        .get_node(line1)
        .and_then(|n| n.primary_styles())
        .map(|s| (&*s as *const _) as usize)
        .unwrap();
    assert_eq!(
        ptr0_before, ptr0_after,
        "child line0 computed style must not be restyled when only container inline style changed"
    );
    assert_eq!(
        ptr1_before, ptr1_after,
        "child line1 computed style must not be restyled when only container inline style changed"
    );

    let mut fresh_dom = HtmlDom::with_config(
        scrolled_from_scratch,
        HtmlConfig {
            stylesheets: vec!["html, body { margin: 0; padding: 0; }".to_string()],
            measurer: Some(Box::new(CountingMeasurer::new(Rc::new(RefCell::new(
                Vec::new(),
            ))))),
            ..HtmlConfig::default()
        },
    );
    let fresh_list = fresh_dom.layout(600.0, 400.0, 1.0).clone();
    let fresh_plan = fresh_dom.plan(&mut LiteralColours).unwrap().clone();

    assert_eq!(
        incremental_list.entries, fresh_list.entries,
        "transform-only incremental DisplayList must match fresh single-window output"
    );
    assert_eq!(
        incremental_plan, fresh_plan,
        "transform-only incremental Plan must match fresh single-window output"
    );
}

#[test]
fn fr34_6_child_insert_remove_preserves_clean_sibling_line_caches_and_output() {
    let calls = Rc::new(RefCell::new(Vec::new()));

    fn app() -> Element {
        let mut offset = use_signal(|| 0usize);
        let start = offset();
        let top_px = -(start as i32 * 20);
        rsx! {
            div {
                id: "viewport",
                style: "position: relative; width: 600px; height: 400px; overflow: hidden",
                onclick: move |_| offset += 1,
                div {
                    id: "lines",
                    style: "position: absolute; left: 0px; top: {top_px}px; width: 600px; height: 800px",
                    for idx in start..(start + 4) {
                        div {
                            key: "{idx}",
                            id: "line-{idx}",
                            style: "position: absolute; top: {idx * 20}px; left: 0px; height: 20px",
                            span {
                                span { style: "color: #569cd6", "fn " }
                                span { style: "color: #dcdcaa", "item_{idx}" }
                                span { style: "color: #d4d4d4", "()" }
                            }
                        }
                    }
                }
            }
        }
    }

    fn scrolled_from_scratch() -> Element {
        let start = 1usize;
        let top_px = -(start as i32 * 20);
        rsx! {
            div {
                id: "viewport",
                style: "position: relative; width: 600px; height: 400px; overflow: hidden",
                div {
                    id: "lines",
                    style: "position: absolute; left: 0px; top: {top_px}px; width: 600px; height: 800px",
                    for idx in start..(start + 4) {
                        div {
                            key: "{idx}",
                            id: "line-{idx}",
                            style: "position: absolute; top: {idx * 20}px; left: 0px; height: 20px",
                            span {
                                span { style: "color: #569cd6", "fn " }
                                span { style: "color: #dcdcaa", "item_{idx}" }
                                span { style: "color: #d4d4d4", "()" }
                            }
                        }
                    }
                }
            }
        }
    }

    let mut dom = HtmlDom::with_config(
        app,
        HtmlConfig {
            stylesheets: vec!["html, body { margin: 0; padding: 0; }".to_string()],
            measurer: Some(Box::new(CountingMeasurer::new(calls.clone()))),
            ..HtmlConfig::default()
        },
    );
    dom.layout(600.0, 400.0, 1.0);

    let line1 = dom.element_by_id("line-1").unwrap();
    let line2 = dom.element_by_id("line-2").unwrap();
    let line3 = dom.element_by_id("line-3").unwrap();
    let inline_ptr_of = |dom: &HtmlDom, id: NodeId| -> usize {
        dom.document()
            .get_node(id)
            .and_then(|n| n.element_data())
            .and_then(|el| el.inline_layout_data.as_deref())
            .map(|layout| (layout as *const _) as usize)
            .unwrap()
    };
    let style_ptr_of = |dom: &HtmlDom, id: NodeId| -> usize {
        dom.document()
            .get_node(id)
            .and_then(|n| n.primary_styles())
            .map(|s| (&*s as *const _) as usize)
            .unwrap()
    };

    let inline1_before = inline_ptr_of(&dom, line1);
    let inline2_before = inline_ptr_of(&dom, line2);
    let inline3_before = inline_ptr_of(&dom, line3);
    let style1_before = style_ptr_of(&dom, line1);
    let style2_before = style_ptr_of(&dom, line2);
    let style3_before = style_ptr_of(&dom, line3);

    calls.borrow_mut().clear();
    let viewport = dom.element_by_id("viewport").unwrap();
    dom.click_node(viewport);
    dom.render();
    let incremental_list = dom.layout(600.0, 400.0, 1.0).clone();
    let incremental_plan = dom.plan(&mut LiteralColours).unwrap().clone();

    let remeasured = calls.borrow().clone();
    for clean_item in ["item_1", "item_2", "item_3"] {
        assert!(
            !remeasured.iter().any(|t| t.contains(clean_item)),
            "clean sibling line {clean_item} must not be remeasured when a sibling line is inserted/removed: {remeasured:?}"
        );
    }
    assert!(
        remeasured.iter().any(|t| t.contains("item_4")),
        "newly inserted line-4 must be measured: {remeasured:?}"
    );

    assert_eq!(
        inline1_before,
        inline_ptr_of(&dom, line1),
        "clean sibling line-1 inline_layout_data cache must be preserved across child insert/remove"
    );
    assert_eq!(
        inline2_before,
        inline_ptr_of(&dom, line2),
        "clean sibling line-2 inline_layout_data cache must be preserved across child insert/remove"
    );
    assert_eq!(
        inline3_before,
        inline_ptr_of(&dom, line3),
        "clean sibling line-3 inline_layout_data cache must be preserved across child insert/remove"
    );
    assert_eq!(
        style1_before,
        style_ptr_of(&dom, line1),
        "clean sibling line-1 computed style must not be restyled across child insert/remove"
    );
    assert_eq!(
        style2_before,
        style_ptr_of(&dom, line2),
        "clean sibling line-2 computed style must not be restyled across child insert/remove"
    );
    assert_eq!(
        style3_before,
        style_ptr_of(&dom, line3),
        "clean sibling line-3 computed style must not be restyled across child insert/remove"
    );

    let mut fresh_dom = HtmlDom::with_config(
        scrolled_from_scratch,
        HtmlConfig {
            stylesheets: vec!["html, body { margin: 0; padding: 0; }".to_string()],
            measurer: Some(Box::new(CountingMeasurer::new(Rc::new(RefCell::new(
                Vec::new(),
            ))))),
            ..HtmlConfig::default()
        },
    );
    let fresh_list = fresh_dom.layout(600.0, 400.0, 1.0).clone();
    let fresh_plan = fresh_dom.plan(&mut LiteralColours).unwrap().clone();

    let strip_nodes = |entries: &[dioxus_compose::html::NodeEntry]| {
        entries
            .iter()
            .map(|e| {
                (
                    e.tag.clone(),
                    e.rect,
                    e.transform.clone(),
                    e.texts
                        .iter()
                        .map(|t| (t.text.clone(), t.rect, t.color))
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        strip_nodes(&incremental_list.entries),
        strip_nodes(&fresh_list.entries),
        "incremental DisplayList after child insert/remove must match fresh single-window output"
    );
    assert_eq!(
        incremental_plan.root.children.len(),
        fresh_plan.root.children.len(),
        "incremental Plan root children after child insert/remove must match fresh single-window output"
    );
}

#[test]
fn fr34_7_font_family_reaches_renderer_measurer_and_plan_bridge() {
    thread_local! {
        static RECORDED_FONTS: RefCell<Vec<(String, Vec<u8>)>> = const { RefCell::new(Vec::new()) };
    }

    extern "C" fn never_run() -> c_int {
        0
    }
    extern "C" fn no_frames() {}

    fn read_u32(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    }

    unsafe extern "C" fn capture_font_measure(
        requests: *const u8,
        length: u32,
        count: u32,
        results: *mut MeasureResult,
    ) -> i32 {
        let buffer = unsafe { std::slice::from_raw_parts(requests, length as usize) };
        for index in 0..count as usize {
            let record = &buffer[index * MEASURE_RECORD_LEN..(index + 1) * MEASURE_RECORD_LEN];
            let result = if u16::from_le_bytes([record[0], record[1]]) == MEASURE_TEXT {
                let text_at = read_u32(record, TEXT_TEXT_OFFSET_AT) as usize;
                let text_len = read_u32(record, TEXT_TEXT_LENGTH_AT) as usize;
                let text = std::str::from_utf8(&buffer[text_at..text_at + text_len])
                    .unwrap()
                    .to_string();
                let font_at = read_u32(record, TEXT_FONT_OFFSET_AT) as usize;
                let font_count = read_u32(record, TEXT_FONT_COUNT_AT) as usize;
                let mut refs = Vec::with_capacity(font_count);
                for i in 0..font_count {
                    let rec = font_at + i * 12;
                    let kind = read_u32(buffer, rec);
                    let value = read_u32(buffer, rec + 4);
                    let len = read_u32(buffer, rec + 8);
                    match kind {
                        2 => {
                            let name = std::str::from_utf8(
                                &buffer[value as usize..(value + len) as usize],
                            )
                            .unwrap()
                            .to_string();
                            refs.push(FontRef::System(name));
                        }
                        3 => {
                            let fam = match value {
                                v if v == GenericFamily::Serif as u32 => GenericFamily::Serif,
                                v if v == GenericFamily::SansSerif as u32 => {
                                    GenericFamily::SansSerif
                                }
                                v if v == GenericFamily::Monospace as u32 => {
                                    GenericFamily::Monospace
                                }
                                v if v == GenericFamily::SystemUi as u32 => GenericFamily::SystemUi,
                                _ => GenericFamily::SansSerif,
                            };
                            refs.push(FontRef::Generic(fam));
                        }
                        _ => {}
                    }
                }
                let font = FontRefs::new(refs).as_bytes().to_vec();
                RECORDED_FONTS.with(|slot| slot.borrow_mut().push((text, font)));
                MeasureResult {
                    width: 60.0,
                    height: 18.0,
                    first_baseline: 14.0,
                    line_count: 1,
                    status: RESULT_OK,
                    ..MeasureResult::default()
                }
            } else {
                MeasureResult {
                    status: RESULT_UNKNOWN_NODE,
                    ..MeasureResult::default()
                }
            };
            unsafe { results.add(index).write(result) };
        }
        0
    }

    let _ = install_renderer_api(RendererApi {
        run: never_run,
        request_frame: no_frames,
        measure: capture_font_measure,
    });
    RECORDED_FONTS.with(|slot| slot.borrow_mut().clear());

    let expected_mono = FontRefs::new([
        FontRef::System("JetBrains Mono".to_string()),
        FontRef::Generic(GenericFamily::Monospace),
    ]);
    let expected_sans = FontRefs::new([FontRef::Generic(GenericFamily::SansSerif)]);

    // 1. Verify RendererMeasurer cache key separates distinct font-family lists with identical text.
    let mut measurer = RendererMeasurer::new();
    let style_mono = TextStyle {
        font_family: vec!["JetBrains Mono".to_string(), "monospace".to_string()],
        font_size: 13.0,
        font_weight: 400.0,
        italic: false,
        letter_spacing: 0.0,
        line_height: TextLineHeight::Normal,
        word_break: WordBreak::Normal,
        overflow_wrap: OverflowWrap::Normal,
    };
    let style_sans = TextStyle {
        font_family: vec!["sans-serif".to_string()],
        ..style_mono.clone()
    };
    let _ = measurer.measure(&TextMeasureRequest {
        text: "same-glyphs",
        style: &style_mono,
        width: WidthConstraint::MaxContent,
        white_space: TextWhiteSpace::NOWRAP,
    });
    let _ = measurer.measure(&TextMeasureRequest {
        text: "same-glyphs",
        style: &style_sans,
        width: WidthConstraint::MaxContent,
        white_space: TextWhiteSpace::NOWRAP,
    });

    // 2. Run through Host::html to verify both measure wire records and PlanBridge PropertyKind::Font.
    fn app() -> Element {
        rsx! {
            div { style: "display: flex; flex-direction: column; width: 400px",
                span { style: "font-family: 'JetBrains Mono', monospace", "code-run" }
                span { style: "font-family: sans-serif", "ui-run" }
            }
        }
    }
    fn cfg() -> HtmlConfig {
        HtmlConfig {
            stylesheets: vec!["html, body { margin: 0; padding: 0; }".to_string()],
            ..HtmlConfig::default()
        }
    }

    reset_window_size();
    let mut host = Host::html(app, cfg);
    let mutations = decode_batch(host.rebuild().unwrap()).unwrap();

    let recorded = RECORDED_FONTS.with(|slot| slot.borrow().clone());
    assert!(
        recorded
            .iter()
            .any(|(text, font)| text == "code-run" && font.as_slice() == expected_mono.as_bytes()),
        "RendererMeasurer should send JetBrains Mono, monospace FontRefs for 'code-run': {recorded:?}"
    );
    assert!(
        recorded
            .iter()
            .any(|(text, font)| text == "ui-run" && font.as_slice() == expected_sans.as_bytes()),
        "RendererMeasurer should send sans-serif FontRefs for 'ui-run': {recorded:?}"
    );

    let font_props: Vec<Vec<u8>> = mutations
        .iter()
        .filter_map(|m| match m {
            Mutation::SetProp {
                property: PropertyKind::Font,
                value: PropertyValue::Bytes(bytes),
                ..
            } => Some(bytes.to_vec()),
            _ => None,
        })
        .collect();
    assert!(
        font_props
            .iter()
            .any(|b| b.as_slice() == expected_mono.as_bytes()),
        "PlanBridge should emit PropertyKind::Font with JetBrains Mono, monospace FontRefs: {font_props:?}"
    );
    assert!(
        font_props
            .iter()
            .any(|b| b.as_slice() == expected_sans.as_bytes()),
        "PlanBridge should emit PropertyKind::Font with sans-serif FontRefs: {font_props:?}"
    );
}

#[test]
fn fr34_5_onmounted_set_focus_and_autofocus_focus_element() {
    thread_local! {
        static EVENTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }
    EVENTS.with(|e| e.borrow_mut().clear());

    fn app_autofocus() -> Element {
        rsx! {
            div {
                input {
                    id: "auto-input",
                    autofocus: true,
                    onfocus: move |_| EVENTS.with(|e| e.borrow_mut().push("focus:auto".to_string())),
                    onblur: move |_| EVENTS.with(|e| e.borrow_mut().push("blur:auto".to_string())),
                }
                input {
                    id: "second-input",
                    onmounted: move |evt| async move {
                        EVENTS.with(|e| e.borrow_mut().push("mounted:second".to_string()));
                        let _ = evt.set_focus(true).await;
                    },
                    onfocus: move |_| EVENTS.with(|e| e.borrow_mut().push("focus:second".to_string())),
                }
            }
        }
    }

    let dom = HtmlDom::with_config(
        app_autofocus,
        HtmlConfig {
            stylesheets: vec![
                "html, body { margin: 0; padding: 0; } input:focus { background-color: rgb(255, 0, 0); }"
                    .to_string(),
            ],
            ..HtmlConfig::default()
        },
    );
    let second = dom.element_by_id("second-input").unwrap();
    assert_eq!(
        dom.focused(),
        Some(second),
        "onmounted set_focus(true) should leave #second-input focused"
    );
    let log = EVENTS.with(|e| e.borrow().clone());
    assert!(
        log.contains(&"mounted:second".to_string()),
        "onmounted handler should have run: {log:?}"
    );
    assert!(
        log.contains(&"focus:second".to_string()),
        "set_focus(true) in onmounted should fire onfocus on #second-input: {log:?}"
    );
}

#[test]
fn fr34_5_key_events_carry_metadata_and_tab_traverses_focus() {
    thread_local! {
        static KEY_LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }
    KEY_LOG.with(|l| l.borrow_mut().clear());

    fn app() -> Element {
        rsx! {
            div {
                onkeydown: move |evt| {
                    KEY_LOG.with(|l| {
                        l.borrow_mut().push(format!(
                            "down:{:?}:{:?}:{:?}:{}:{}:{}",
                            evt.key(),
                            evt.code(),
                            evt.location(),
                            evt.modifiers().contains(Modifiers::SHIFT),
                            evt.is_auto_repeating(),
                            evt.is_composing()
                        ));
                    });
                },
                onkeyup: move |evt| {
                    KEY_LOG.with(|l| {
                        l.borrow_mut().push(format!(
                            "up:{:?}:{:?}:{}",
                            evt.key(),
                            evt.code(),
                            evt.is_composing()
                        ));
                    });
                },
                input { id: "first" }
                button { id: "second", "Action" }
                div { id: "third", tabindex: "0", "Focusable box" }
            }
        }
    }

    let mut dom = HtmlDom::new(app);
    dom.layout(400.0, 300.0, 1.0);
    let first = dom.element_by_id("first").unwrap();
    let second = dom.element_by_id("second").unwrap();
    let third = dom.element_by_id("third").unwrap();

    dom.focus(first);
    assert_eq!(dom.focused(), Some(first));

    // Dispatch a repeated Numpad key with Shift and composing=true on the focused element.
    let repeat_key = KeyInput {
        key: Key::Character("1".to_string()),
        code: Code::Numpad1,
        location: Location::Numpad,
        modifiers: Modifiers::SHIFT,
        repeat: true,
        is_composing: true,
    };
    dom.key_down_input(None, &repeat_key);
    dom.key_up_input(None, &repeat_key);

    let log = KEY_LOG.with(|l| l.borrow().clone());
    assert!(
        log.contains(&"down:Character(\"1\"):Numpad1:Numpad:true:true:true".to_string()),
        "keydown should carry key, code, location, modifiers, repeat, and is_composing: {log:?}"
    );
    assert!(
        log.contains(&"up:Character(\"1\"):Numpad1:true".to_string()),
        "keyup should carry key, code, and is_composing: {log:?}"
    );

    // Tab moves focus from #first -> #second -> #third -> #first, and Shift+Tab moves back.
    let tab = KeyInput::new(Key::Tab, Code::Tab, Modifiers::empty());
    dom.key_down_input(None, &tab);
    assert_eq!(
        dom.focused(),
        Some(second),
        "Tab should move focus from #first to #second"
    );
    dom.key_down_input(None, &tab);
    assert_eq!(
        dom.focused(),
        Some(third),
        "Tab should move focus from #second to #third"
    );

    let shift_tab = KeyInput::new(Key::Tab, Code::Tab, Modifiers::SHIFT);
    dom.key_down_input(None, &shift_tab);
    assert_eq!(
        dom.focused(),
        Some(second),
        "Shift+Tab should move focus back from #third to #second"
    );
}

#[test]
fn fr34_5_composition_events_reach_focused_element() {
    thread_local! {
        static COMP_LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }
    COMP_LOG.with(|l| l.borrow_mut().clear());

    fn app() -> Element {
        rsx! {
            div {
                oncompositionstart: move |evt| {
                    COMP_LOG.with(|l| l.borrow_mut().push(format!("start:{}", evt.data().data())));
                },
                oncompositionupdate: move |evt| {
                    COMP_LOG.with(|l| l.borrow_mut().push(format!("update:{}", evt.data().data())));
                },
                oncompositionend: move |evt| {
                    COMP_LOG.with(|l| l.borrow_mut().push(format!("end:{}", evt.data().data())));
                },
                input { id: "editor" }
            }
        }
    }

    let mut dom = HtmlDom::new(app);
    let editor = dom.element_by_id("editor").unwrap();
    dom.focus(editor);

    assert!(dom.composition_start(editor, "ㅎ").is_some());
    assert!(dom.composition_update(editor, "하").is_some());
    assert!(dom.composition_end(editor, "한").is_some());

    let log = COMP_LOG.with(|l| l.borrow().clone());
    assert_eq!(
        log,
        vec![
            "start:ㅎ".to_string(),
            "update:하".to_string(),
            "end:한".to_string()
        ]
    );
}

thread_local! {
    static BOX_LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static BOX_SHOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    static BOX_LISTENS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

fn box_log(entry: String) {
    BOX_LOG.with(|log| log.borrow_mut().push(entry));
}

fn take_box_log() -> Vec<String> {
    BOX_LOG.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

/// A page that draws its own text in a focusable box, the way a terminal does, among
/// elements that miss one of the two things that make a box take text input.
fn composing_page() -> Element {
    let shown = BOX_SHOWN.with(std::cell::Cell::get);
    rsx! {
        div {
            id: "outer",
            oncompositionend: move |evt| box_log(format!("outer end:{}", evt.data().data())),
            onkeydown: move |evt| box_log(format!("down:{}", evt.is_composing())),
            onkeyup: move |evt| box_log(format!("up:{}", evt.is_composing())),
            if shown {
                div {
                    id: "terminal",
                    tabindex: "0",
                    style: "width: 200px; height: 40px",
                    oncompositionstart: move |evt| box_log(format!("start:{}", evt.data().data())),
                    oncompositionupdate: move |evt| box_log(format!("update:{}", evt.data().data())),
                    oncompositionend: move |evt| box_log(format!("end:{}", evt.data().data())),
                    oninput: move |evt| box_log(format!("input:{}", evt.value())),
                }
            }
            div {
                id: "scripted",
                tabindex: "-1",
                oncompositionupdate: move |evt| box_log(format!("scripted update:{}", evt.data().data())),
            }
            div { id: "plain", tabindex: "0", "Focusable, no composition listener" }
            div {
                id: "untabbed",
                oncompositionupdate: move |evt| box_log(format!("untabbed update:{}", evt.data().data())),
                oninput: move |evt| box_log(format!("untabbed input:{}", evt.value())),
            }
            input {
                id: "field",
                tabindex: "0",
                oncompositionstart: move |evt| box_log(format!("field start:{}", evt.data().data())),
            }
        }
    }
}

/// The same box with and without a composition listener, as `BOX_LISTENS` says.
fn toggled_listener() -> Element {
    if BOX_LISTENS.with(std::cell::Cell::get) {
        rsx! {
            div {
                id: "terminal",
                tabindex: "0",
                oncompositionend: move |evt| box_log(format!("end:{}", evt.data().data())),
            }
        }
    } else {
        rsx! {
            div { id: "terminal", tabindex: "0" }
        }
    }
}

fn composing_dom() -> HtmlDom {
    take_box_log();
    BOX_SHOWN.with(|shown| shown.set(true));
    let mut dom = HtmlDom::new(composing_page);
    dom.layout(400.0, 300.0, 1.0);
    dom
}

fn character(c: &str) -> KeyInput {
    KeyInput::new(
        Key::Character(c.to_string()),
        Code::KeyA,
        Modifiers::empty(),
    )
}

#[test]
fn fr34_5_focusable_box_with_composition_listener_is_a_text_input_target() {
    use dioxus_compose::html::ClickTargets;

    let dom = composing_dom();
    let terminal = dom.element_by_id("terminal").unwrap();
    let scripted = dom.element_by_id("scripted").unwrap();
    assert!(
        dom.takes_text_input(terminal),
        "a box with tabindex and composition listeners takes text input"
    );
    assert!(
        dom.takes_text_input(scripted),
        "tabindex=-1 still makes a box focusable, so it takes text input too"
    );
    assert!(
        ClickTargets::takes_text_input(&dom, terminal),
        "the bridge is told the same thing the document says"
    );

    // The mark follows the listener: it appears with it and goes away with it.
    take_box_log();
    BOX_LISTENS.with(|listens| listens.set(true));
    let mut dom = HtmlDom::new(toggled_listener);
    dom.layout(400.0, 300.0, 1.0);
    let terminal = dom.element_by_id("terminal").unwrap();
    assert!(dom.takes_text_input(terminal));

    BOX_LISTENS.with(|listens| listens.set(false));
    dom.virtual_dom_mut().mark_dirty(dioxus_core::ScopeId::APP);
    dom.render();
    dom.layout(400.0, 300.0, 1.0);
    let terminal = dom.element_by_id("terminal").unwrap();
    assert!(
        !dom.takes_text_input(terminal),
        "without its composition listener the box takes no text input"
    );

    BOX_LISTENS.with(|listens| listens.set(true));
    dom.virtual_dom_mut().mark_dirty(dioxus_core::ScopeId::APP);
    dom.render();
    dom.layout(400.0, 300.0, 1.0);
    let terminal = dom.element_by_id("terminal").unwrap();
    assert!(
        dom.takes_text_input(terminal),
        "the listener came back, and so does the mark"
    );
}

#[test]
fn fr34_5_box_without_composition_listener_or_tabindex_is_not_a_text_input_target() {
    let mut dom = composing_dom();
    let plain = dom.element_by_id("plain").unwrap();
    let untabbed = dom.element_by_id("untabbed").unwrap();
    let field = dom.element_by_id("field").unwrap();
    let outer = dom.element_by_id("outer").unwrap();
    assert!(
        !dom.takes_text_input(plain),
        "focusable, but nothing listens for composition"
    );
    assert!(
        !dom.takes_text_input(untabbed),
        "listens for composition, but cannot be focused"
    );
    assert!(
        !dom.takes_text_input(outer),
        "listens for compositionend, but has no tabindex"
    );
    assert!(
        !dom.takes_text_input(field),
        "a field runs its own input method"
    );

    // Neither gets composition events or committed text from a box report.
    for node in [plain, untabbed, field] {
        dom.focus(node);
        assert_eq!(dom.text_input(node, TextInputPhase::Start, ""), None);
        assert_eq!(dom.text_input(node, TextInputPhase::Update, "하"), None);
        assert_eq!(dom.text_input(node, TextInputPhase::End, "한"), None);
        assert_eq!(dom.text_input(node, TextInputPhase::Commit, "a"), None);
        assert_eq!(dom.text_input_composing(), None);
    }
    assert_eq!(take_box_log(), Vec::<String>::new());
}

#[test]
fn fr34_5_box_composition_events_reach_the_element_with_the_composed_text() {
    let mut dom = composing_dom();
    let terminal = dom.element_by_id("terminal").unwrap();
    dom.focus(terminal);

    assert_eq!(
        dom.text_input(terminal, TextInputPhase::Start, ""),
        Some(terminal)
    );
    assert_eq!(dom.text_input_composing(), Some(terminal));
    dom.text_input(terminal, TextInputPhase::Update, "ㅎ");
    dom.text_input(terminal, TextInputPhase::Update, "하");
    dom.text_input(terminal, TextInputPhase::Update, "한");
    dom.text_input(terminal, TextInputPhase::End, "한");
    assert_eq!(dom.text_input_composing(), None);
    assert_eq!(
        take_box_log(),
        vec![
            "start:".to_string(),
            "update:ㅎ".to_string(),
            "update:하".to_string(),
            "update:한".to_string(),
            "end:한".to_string(),
            "outer end:한".to_string(),
        ],
        "each phase reaches the box with the text being composed, and bubbles"
    );

    // A cancelled composition ends with nothing committed.
    dom.text_input(terminal, TextInputPhase::Start, "");
    dom.text_input(terminal, TextInputPhase::Update, "ㄱ");
    dom.text_input(terminal, TextInputPhase::End, "");
    assert_eq!(
        take_box_log(),
        vec![
            "start:".to_string(),
            "update:ㄱ".to_string(),
            "end:".to_string(),
            "outer end:".to_string(),
        ]
    );

    // An update the start of which was not heard still opens with a start.
    dom.text_input(terminal, TextInputPhase::Update, "ㅂ");
    assert_eq!(dom.text_input_composing(), Some(terminal));
    dom.text_input(terminal, TextInputPhase::End, "ㅂ");
    assert_eq!(
        take_box_log(),
        vec![
            "start:".to_string(),
            "update:ㅂ".to_string(),
            "end:ㅂ".to_string(),
            "outer end:ㅂ".to_string(),
        ]
    );

    // A box focused with tabindex=-1 composes the same way.
    let scripted = dom.element_by_id("scripted").unwrap();
    dom.focus(scripted);
    assert_eq!(
        dom.text_input(scripted, TextInputPhase::Update, "가"),
        Some(scripted)
    );
    dom.text_input(scripted, TextInputPhase::End, "가");
    assert_eq!(
        take_box_log(),
        vec!["scripted update:가".to_string(), "outer end:가".to_string()]
    );
}

#[test]
fn fr34_5_box_commit_without_composition_arrives_as_input() {
    let mut dom = composing_dom();
    let terminal = dom.element_by_id("terminal").unwrap();
    dom.focus(terminal);

    assert_eq!(
        dom.text_input(terminal, TextInputPhase::Commit, "a"),
        Some(terminal)
    );
    // Nothing is kept: the next commit carries only its own text.
    dom.text_input(terminal, TextInputPhase::Commit, "b");
    assert_eq!(
        take_box_log(),
        vec!["input:a".to_string(), "input:b".to_string()],
        "committed text reaches the box as input, with no composition events"
    );
    assert_eq!(dom.text_input_composing(), None);
}

#[test]
fn fr34_5_box_keys_are_composing_during_box_composition() {
    let mut dom = composing_dom();
    let terminal = dom.element_by_id("terminal").unwrap();
    let plain = dom.element_by_id("plain").unwrap();
    dom.focus(terminal);

    dom.key_down_input(None, &character("a"));
    dom.text_input(terminal, TextInputPhase::Start, "");
    dom.key_down_input(None, &character("g"));
    dom.key_up_input(None, &character("g"));
    dom.text_input(terminal, TextInputPhase::Update, "ㅎ");
    dom.text_input(terminal, TextInputPhase::End, "ㅎ");
    dom.key_down_input(None, &character("b"));
    assert_eq!(
        take_box_log(),
        vec![
            "down:false".to_string(),
            "start:".to_string(),
            "down:true".to_string(),
            "up:true".to_string(),
            "update:ㅎ".to_string(),
            "end:ㅎ".to_string(),
            "outer end:ㅎ".to_string(),
            "down:false".to_string(),
        ],
        "keys carry is_composing from the start of the box's composition to its end"
    );

    // Losing the focus ends the composition for the keys that follow.
    dom.text_input(terminal, TextInputPhase::Start, "");
    dom.focus(plain);
    assert_eq!(dom.text_input_composing(), None);
    dom.key_down_input(None, &character("c"));
    dom.focus(terminal);
    dom.text_input(terminal, TextInputPhase::Start, "");
    dom.blur(terminal);
    assert_eq!(dom.text_input_composing(), None);
    dom.key_down_input(Some(terminal), &character("d"));
    assert_eq!(
        take_box_log(),
        vec![
            "start:".to_string(),
            "down:false".to_string(),
            "start:".to_string(),
            "down:false".to_string(),
        ]
    );
}

#[test]
fn fr34_5_box_composition_state_is_dropped_with_the_node() {
    let mut dom = composing_dom();
    let terminal = dom.element_by_id("terminal").unwrap();
    let outer = dom.element_by_id("outer").unwrap();
    dom.focus(terminal);
    dom.text_input(terminal, TextInputPhase::Start, "");
    dom.text_input(terminal, TextInputPhase::Update, "ㅎ");
    assert_eq!(dom.text_input_composing(), Some(terminal));

    BOX_SHOWN.with(|shown| shown.set(false));
    dom.virtual_dom_mut().mark_dirty(dioxus_core::ScopeId::APP);
    dom.render();
    dom.layout(400.0, 300.0, 1.0);
    assert_eq!(dom.element_by_id("terminal"), None);
    assert_eq!(
        dom.text_input_composing(),
        None,
        "the composition went with its box"
    );
    take_box_log();
    dom.key_down_input(Some(outer), &character("a"));
    assert_eq!(take_box_log(), vec!["down:false".to_string()]);

    // A box in its place, whatever id it is given, starts with no composition.
    BOX_SHOWN.with(|shown| shown.set(true));
    dom.virtual_dom_mut().mark_dirty(dioxus_core::ScopeId::APP);
    dom.render();
    dom.layout(400.0, 300.0, 1.0);
    let terminal = dom.element_by_id("terminal").unwrap();
    assert_eq!(dom.text_input_composing(), None);
    dom.focus(terminal);
    dom.text_input(terminal, TextInputPhase::Update, "하");
    assert_eq!(
        take_box_log(),
        vec!["start:".to_string(), "update:하".to_string()]
    );
}

thread_local! {
    static TOP_BAR_LEADING: std::cell::Cell<u32> = const { std::cell::Cell::new(70) };
}

/// A window opened below a `min-width` breakpoint, laid out there for a few frames, and
/// then resized above it lays its top bar out as a document opened at the final size does.
///
/// The bar is Ember's editor top bar: its rules and its element structure, with the theme's
/// custom properties written out as the values they hold and the icons as fixed-size boxes.
/// The bar's leading padding follows the window controls the window reports, and that report
/// arrives with the resize: the frame that crosses the breakpoint also changes the bar's
/// `style` attribute, and only in a property that does not inherit.
///
/// A change to a property that does not inherit lets the restyle leave the element's other
/// children out of the tree while stylo runs, and a new size restyles the whole document.
/// A resize has to restyle those children as well: the find pill takes `flex: none;
/// width: 300px`, its label comes back from `display: none`, and the run configuration's
/// label is no longer held to 110px.
#[test]
fn fr34_6_resize_across_a_min_width_breakpoint_lays_out_as_a_fresh_document() {
    const SHEET: &str = "html, body { margin: 0; padding: 0; font-size: 13px; } \
         button { font: inherit; color: inherit; } \
         .spacer { flex: 1; min-width: 0; } \
         .logo { width: 32px; height: 32px; flex: none; } \
         .ed-top { display: flex; align-items: center; gap: 8px; padding: 0 12px; \
                   min-width: 0; height: 48px; border-bottom: 1px solid #ddd; } \
         .ed-top .logo { width: 28px; height: 28px; } \
         .ed-pj { display: inline-flex; align-items: center; gap: 6px; height: 28px; \
                  padding: 0 12px; border: 0; background: none; white-space: nowrap; \
                  min-width: 0; } \
         .ed-find { display: flex; align-items: center; gap: 8px; height: 28px; \
                    padding: 0 12px; border: 1px solid #ddd; min-width: 0; width: 300px; } \
         .ed-find .ed-sc { margin-left: auto; } \
         .ed-runcfg { display: flex; align-items: center; gap: 2px; margin: 0 8px; } \
         .ed-ib { width: 28px; height: 28px; border: 0; background: none; display: grid; \
                  flex: none; padding: 0; } \
         .ed-debug-picker { display: flex; align-items: center; gap: 2px; position: relative; } \
         .ed-debug-picker > .ed-pj { max-width: 160px; } \
         .ed-sc { padding: 0 5px; border: 1px solid #ddd; } \
         .i { display: inline-block; width: 16px; height: 16px; flex: none; } \
         @media (max-width: 1100px) { .ed-find { width: auto; } } \
         @media (max-width: 900px) { .hide-md { display: none !important; } \
                                     .ed-debug-picker > .ed-pj { max-width: 110px; } } \
         @media (max-width: 560px) { .ed-find { display: none; } } \
         @media (min-width: 1101px) { .ed-top .ed-find { flex: none; width: 300px; } } \
         .ed-findbox { position: relative; z-index: 40; display: flex; min-width: 0; } \
         @media (min-width: 1101px) { .ed-top .ed-findbox { flex: none; } }";

    fn app() -> Element {
        let leading = TOP_BAR_LEADING.with(|leading| leading.get());
        rsx! {
            header { class: "ed-top", style: "padding-left:{leading}px;",
                img { class: "logo", width: "28", height: "28", alt: "Ember" }
                button { class: "ed-pj", "ember" span { class: "i" } }
                button { class: "ed-pj", span { class: "i" } "develop" span { class: "i" } }
                div { class: "spacer" }
                div { class: "ed-findbox",
                    button { id: "find", class: "ed-find",
                        span { class: "i" }
                        span { class: "hide-md", "파일, 동작, 기호 찾기" }
                        kbd { class: "ed-sc", "⌘P" }
                    }
                }
                div { class: "ed-runcfg",
                    div { class: "ed-debug-picker",
                        button { id: "run", class: "ed-pj", "실행 구성" span { class: "i" } }
                    }
                    button { class: "ed-ib", span { class: "i" } }
                    button { class: "ed-ib", span { class: "i" } }
                }
                button { class: "ed-ib", span { class: "i" } }
                button { class: "ed-ib", span { class: "i" } }
            }
        }
    }

    let new_dom = || {
        HtmlDom::with_config(
            app,
            HtmlConfig {
                stylesheets: vec![SHEET.to_string()],
                measurer: Some(Box::new(CountingMeasurer::new(Rc::new(RefCell::new(
                    Vec::new(),
                ))))),
                ..HtmlConfig::default()
            },
        )
    };
    let runs = |list: &dioxus_compose::html::DisplayList| {
        list.entries
            .iter()
            .flat_map(|entry| entry.texts.iter())
            .map(|run| (run.text.clone(), run.rect, run.ellipsis))
            .collect::<Vec<_>>()
    };
    let boxes = |list: &dioxus_compose::html::DisplayList| {
        list.entries
            .iter()
            .map(|entry| (entry.tag.clone(), entry.rect))
            .collect::<Vec<_>>()
    };

    // Opened at 800px and left there for a few frames, so whatever the incremental path
    // keeps between frames has settled at the narrow size.
    TOP_BAR_LEADING.with(|leading| leading.set(70));
    let mut resized = new_dom();
    for _ in 0..2 {
        resized.layout(800.0, 900.0, 1.0);
    }
    let narrow = resized.layout(800.0, 900.0, 1.0).clone();
    let find = resized.element_by_id("find").expect("the find pill");
    let narrow_find = narrow.get(find).expect("the find pill is drawn").rect.width;
    assert!(
        narrow_find < 300.0,
        "below the breakpoint the pill shrinks, it is {narrow_find}px wide"
    );
    assert!(
        !runs(&narrow)
            .iter()
            .any(|(text, _, _)| text == "파일, 동작, 기호 찾기"),
        "below 900px the pill's label is hidden"
    );

    // The window controls report a new inset with the resize: the bar's leading padding
    // changes in the frame that crosses the breakpoint. Same scale, same scheme.
    TOP_BAR_LEADING.with(|leading| leading.set(76));
    resized
        .virtual_dom_mut()
        .mark_dirty(dioxus_core::ScopeId::APP);
    resized.render();
    let wide = resized.layout(1440.0, 900.0, 1.0).clone();
    let mut fresh = new_dom();
    let fresh_list = fresh.layout(1440.0, 900.0, 1.0).clone();

    let pill = wide.get(find).expect("the find pill is drawn");
    assert_eq!(
        pill.rect.width, 300.0,
        "above the breakpoint the pill is flex: none and 300px wide after a resize"
    );
    for text in ["파일, 동작, 기호 찾기", "실행 구성"] {
        let run = runs(&wide)
            .into_iter()
            .find(|(drawn, _, _)| drawn == text)
            .unwrap_or_else(|| panic!("{text:?} is drawn after the resize"));
        assert_eq!(run.2, None, "{text:?} is not cut after the resize: {run:?}");
        // The test measurer gives every character 8px.
        let whole = text.chars().count() as f32 * 8.0;
        assert!(
            run.1.width >= whole,
            "{text:?} is drawn {}px wide after the resize, its whole width is {whole}px",
            run.1.width
        );
    }
    assert_eq!(
        boxes(&wide),
        boxes(&fresh_list),
        "the boxes after a resize across the breakpoint are the boxes of a fresh layout"
    );
    assert_eq!(
        runs(&wide),
        runs(&fresh_list),
        "the text after a resize across the breakpoint is the text of a fresh layout"
    );
}
