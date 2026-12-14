//! HTML clipboard (paste, copy, cut) and IME composition events.
//!
//! Verifies:
//! 1. `dom.paste` delivers `ClipboardEventData` and bubbles up the DOM hierarchy.
//! 2. `dom.paste` into an `<input>` or `<textarea>` updates its value and emits `input`
//!    unless prevented or the field is disabled/readonly.
//! 3. `dom.copy` and `dom.cut` dispatch clipboard events to handlers.
//! 4. Live Host: Mod+V on a focused box issues `Mutation::ReadClipboard`, and the renderer's
//!    `EventPayload::ClipboardText` reply delivers `onpaste` with the text.
//! 5. Live Host: Mod+V in a native field delivers `onpaste` the same way and inserts
//!    nothing, because the field pastes at its own caret and reports its new text.
//! 6. Live Host: `EventPayload::CompositionChanged` and `TextChanged` deliver
//!    `compositionstart`, `compositionupdate`, and `compositionend`, carrying the composed
//!    text and not the rest of the field.
//!
//! The shortcut is Command V on Apple systems and Control V elsewhere, so every test
//! presses the one its own system uses.

use std::cell::RefCell;

use dioxus_compose::Host;
use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{ClipboardEventData, HtmlConfig, HtmlDom};
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{EventPayload, Key as WireKey, PropertyKind, WidgetKind};

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn log(entry: impl Into<String>) {
    LOG.with(|log| log.borrow_mut().push(entry.into()));
}

fn take_log() -> Vec<String> {
    LOG.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

#[test]
fn fr34_5_paste_delivers_clipboard_event_data_and_bubbles() {
    take_log();

    fn page() -> Element {
        rsx! {
            div {
                id: "parent",
                onpaste: move |evt| {
                    let text = evt
                        .data()
                        .downcast::<ClipboardEventData>()
                        .map(|d| d.text().to_string())
                        .unwrap_or_default();
                    log(format!("parent paste: {text}"));
                },
                span {
                    id: "child",
                    onpaste: move |evt| {
                        let text = evt
                            .data()
                            .downcast::<ClipboardEventData>()
                            .map(|d| d.text().to_string())
                            .unwrap_or_default();
                        log(format!("child paste: {text}"));
                    },
                    "Target"
                }
            }
        }
    }

    let mut dom = HtmlDom::new(page);
    let child = dom.element_by_id("child").expect("child exists");

    dom.paste(child, "pasted text");
    dom.render();

    assert_eq!(
        take_log(),
        vec![
            "child paste: pasted text".to_string(),
            "parent paste: pasted text".to_string(),
        ]
    );

    // When child stops propagation, parent does not receive paste.
    fn page_stopped() -> Element {
        rsx! {
            div {
                id: "parent",
                onpaste: move |_| log("parent received"),
                span {
                    id: "child",
                    onpaste: move |evt| {
                        evt.stop_propagation();
                        log("child stopped");
                    },
                    "Target"
                }
            }
        }
    }

    let mut dom = HtmlDom::new(page_stopped);
    let child = dom.element_by_id("child").expect("child exists");
    dom.paste(child, "text");
    dom.render();

    assert_eq!(take_log(), vec!["child stopped".to_string()]);
}

#[test]
fn fr34_5_paste_into_input_updates_value_and_fires_input() {
    take_log();

    fn page() -> Element {
        rsx! {
            div {
                input {
                    id: "text-input",
                    value: "hello ",
                    oninput: move |evt| log(format!("input: {}", evt.value())),
                }
                textarea {
                    id: "text-area",
                    value: "line1 ",
                    oninput: move |evt| log(format!("textarea: {}", evt.value())),
                }
                input {
                    id: "prevented-input",
                    value: "stay ",
                    onpaste: move |evt| {
                        evt.prevent_default();
                        log("prevented paste");
                    },
                    oninput: move |evt| log(format!("prevented input: {}", evt.value())),
                }
                input {
                    id: "disabled-input",
                    value: "fixed ",
                    disabled: true,
                    oninput: move |evt| log(format!("disabled input: {}", evt.value())),
                }
            }
        }
    }

    let mut dom = HtmlDom::new(page);
    let text_input = dom.element_by_id("text-input").expect("text-input exists");
    let text_area = dom.element_by_id("text-area").expect("text-area exists");
    let prevented = dom
        .element_by_id("prevented-input")
        .expect("prevented-input exists");
    let disabled = dom
        .element_by_id("disabled-input")
        .expect("disabled-input exists");

    // 1. Paste into unprevented input appends text and emits input.
    dom.paste(text_input, "world");
    dom.render();
    assert_eq!(take_log(), vec!["input: hello world".to_string()]);

    // 2. Paste into textarea appends text and emits input.
    dom.paste(text_area, "line2");
    dom.render();
    assert_eq!(take_log(), vec!["textarea: line1 line2".to_string()]);

    // 3. Prevent default paste suppresses value update and input event.
    dom.paste(prevented, "fail");
    dom.render();
    assert_eq!(take_log(), vec!["prevented paste".to_string()]);

    // 4. Disabled input ignores default paste.
    dom.paste(disabled, "blocked");
    dom.render();
    assert!(take_log().is_empty());
}

#[test]
fn fr34_5_copy_and_cut_dispatch_clipboard_events() {
    take_log();

    fn page() -> Element {
        rsx! {
            div {
                id: "target",
                oncopy: move |_| log("copy event"),
                oncut: move |_| log("cut event"),
            }
        }
    }

    let mut dom = HtmlDom::new(page);
    let target = dom.element_by_id("target").expect("target exists");

    dom.copy(target);
    dom.render();
    assert_eq!(take_log(), vec!["copy event".to_string()]);

    dom.cut(target);
    dom.render();
    assert_eq!(take_log(), vec!["cut event".to_string()]);
}

/// The paste shortcut on the system the test runs on: Command V on Apple systems,
/// Control V elsewhere.
fn mod_v() -> EventPayload<'static> {
    let apple = cfg!(any(target_os = "macos", target_os = "ios"));
    EventPayload::KeyDown {
        key: WireKey::Other,
        shift_key: false,
        ctrl_key: !apple,
        alt_key: false,
        meta_key: apple,
        repeat: false,
        code: 0,
        text: "v",
    }
}

/// Presses the paste shortcut on `node` through `key_handler`, then answers the clipboard
/// read it asks for with `clip_text`, as the renderer does.
fn paste_through_the_renderer(host: &mut Host, node: u32, key_handler: u64, clip_text: &str) {
    let (key_batch, _) = host
        .dispatch(HostEvent::new(node, key_handler, mod_v()))
        .expect("keydown dispatches");
    let read_request = decode_batch(key_batch)
        .expect("key batch decodes")
        .into_iter()
        .find_map(|m| match m {
            Mutation::ReadClipboard { request } => Some(request),
            _ => None,
        })
        .expect("the paste shortcut must ask the renderer for the clipboard");
    host.dispatch(HostEvent::new(
        0,
        0,
        EventPayload::ClipboardText {
            request: read_request,
            status: 1,
            len: clip_text.len() as u32,
            text: clip_text,
        },
    ))
    .expect("clipboard reply dispatches");
}

fn field_handler(records: &[Mutation], node: u32, prop: PropertyKind) -> Option<u64> {
    records.iter().find_map(|m| match m {
        Mutation::SetProp {
            node_id,
            property,
            value: PropertyValue::Integer(handler),
        } if *node_id == node && *property == prop => Some(*handler as u64),
        _ => None,
    })
}

fn created_text_field(records: &[Mutation]) -> u32 {
    records
        .iter()
        .find_map(|m| match m {
            Mutation::Create { node_id, widget } if *widget == WidgetKind::TextField => {
                Some(*node_id)
            }
            _ => None,
        })
        .expect("a TextField must be created")
}

#[test]
fn fr34_5_mod_v_on_a_focused_box_reads_clipboard_and_dispatches_paste() {
    take_log();

    fn app() -> Element {
        rsx! {
            div {
                id: "terminal",
                tabindex: "0",
                onkeydown: move |_| {},
                onpaste: move |evt| {
                    let text = evt
                        .data()
                        .downcast::<ClipboardEventData>()
                        .map(|d| d.text().to_string())
                        .unwrap_or_default();
                    log(format!("onpaste: {text}"));
                },
                "$ "
            }
        }
    }

    let mut host = Host::html(app, HtmlConfig::default);
    let mutations = decode_batch(host.rebuild().expect("rebuild succeeds")).expect("decodes");
    let (node, key_handler) = mutations
        .iter()
        .find_map(|m| match m {
            Mutation::SetProp {
                node_id,
                property: PropertyKind::OnKeyDown,
                value: PropertyValue::Integer(handler),
            } => Some((*node_id, *handler as u64)),
            _ => None,
        })
        .expect("the focusable box takes keys");

    paste_through_the_renderer(&mut host, node, key_handler, "ls -la");

    assert_eq!(take_log(), vec!["onpaste: ls -la".to_string()]);
}

#[test]
fn fr34_5_mod_v_in_a_field_leaves_the_insertion_to_the_field() {
    take_log();

    fn app() -> Element {
        rsx! {
            input {
                id: "editor",
                value: "prefix: ",
                onpaste: move |evt| {
                    let text = evt
                        .data()
                        .downcast::<ClipboardEventData>()
                        .map(|d| d.text().to_string())
                        .unwrap_or_default();
                    log(format!("onpaste: {text}"));
                },
                oninput: move |evt| log(format!("oninput: {}", evt.value())),
            }
        }
    }

    let mut host = Host::html(app, HtmlConfig::default);
    let mutations = decode_batch(host.rebuild().expect("rebuild succeeds")).expect("decodes");
    let field = created_text_field(&mutations);
    let key_handler = field_handler(&mutations, field, PropertyKind::OnKeyDown)
        .expect("field has OnKeyDown handler");
    let text_handler = field_handler(&mutations, field, PropertyKind::OnValueChange)
        .expect("field has OnValueChange handler");

    // The field pastes at its caret as the key reaches it and reports its new text.
    paste_through_the_renderer(&mut host, field, key_handler, "pasted");
    let (batch, _) = host
        .dispatch(HostEvent::new(
            field,
            text_handler,
            EventPayload::TextChanged("pre-pasted-fix: "),
        ))
        .expect("text change dispatches");

    assert_eq!(
        take_log(),
        vec![
            "onpaste: pasted".to_string(),
            "oninput: pre-pasted-fix: ".to_string(),
        ],
        "the page hears the paste once and the field's own text once"
    );
    let sent_back = decode_batch(batch)
        .expect("decodes")
        .into_iter()
        .any(|m| matches!(m, Mutation::SetProp { node_id, property: PropertyKind::Text, .. } if node_id == field));
    assert!(
        !sent_back,
        "the text the field reported must not be written back over it"
    );
}

#[test]
fn fr34_5_composition_events_from_live_renderer_carry_the_composed_text() {
    take_log();

    fn app() -> Element {
        rsx! {
            input {
                id: "korean-input",
                value: "abc ",
                oncompositionstart: move |evt| log(format!("start: {}", evt.data().data())),
                oncompositionupdate: move |evt| log(format!("update: {}", evt.data().data())),
                oncompositionend: move |evt| log(format!("end: {}", evt.data().data())),
                oninput: move |evt| log(format!("input: {}", evt.value())),
            }
        }
    }

    let mut host = Host::html(app, HtmlConfig::default);
    let first_batch = host.rebuild().expect("rebuild succeeds");
    let mutations = decode_batch(first_batch).expect("batch decodes");
    let field = created_text_field(&mutations);
    let comp_handler = field_handler(&mutations, field, PropertyKind::OnCompositionChange)
        .expect("field has OnCompositionChange handler");
    let text_handler = field_handler(&mutations, field, PropertyKind::OnValueChange)
        .expect("field has OnValueChange handler");

    // 1. Composition starts: composing = true
    host.dispatch(HostEvent::new(
        field,
        comp_handler,
        EventPayload::CompositionChanged { composing: true },
    ))
    .expect("composition start dispatches");

    assert_eq!(take_log(), vec!["start: ".to_string()]);

    // 2. The IME composes after the text already there: TextChanged("abc ㅎ")
    host.dispatch(HostEvent::new(
        field,
        text_handler,
        EventPayload::TextChanged("abc ㅎ"),
    ))
    .expect("text change dispatches");

    assert_eq!(
        take_log(),
        vec!["update: ㅎ".to_string(), "input: abc ㅎ".to_string()]
    );

    // 3. The IME updates the composed syllable: TextChanged("abc 하")
    host.dispatch(HostEvent::new(
        field,
        text_handler,
        EventPayload::TextChanged("abc 하"),
    ))
    .expect("text change dispatches");

    assert_eq!(
        take_log(),
        vec!["update: 하".to_string(), "input: abc 하".to_string()]
    );

    // 4. Composition commits / ends: composing = false
    host.dispatch(HostEvent::new(
        field,
        comp_handler,
        EventPayload::CompositionChanged { composing: false },
    ))
    .expect("composition end dispatches");

    assert_eq!(take_log(), vec!["end: 하".to_string()]);
}
