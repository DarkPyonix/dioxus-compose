//! An input method on a focusable box, driven through the reports a renderer sends: a box
//! that listens for composition is marked, what the input method says of it reaches the
//! page, and a key the page leaves alone goes on to the input method.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use dioxus_compose::Host;
use dioxus_compose::html::HtmlConfig;
use dioxus_compose::html::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{EventPayload, Key as WireKey, PropertyKind};
use dioxus_hooks::use_signal;
use dioxus_html::Key;
use dioxus_signals::{Signal, WritableExt};

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static LISTENS: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

fn log(entry: impl Into<String>) {
    LOG.with(|log| log.borrow_mut().push(entry.into()));
}

fn take_log() -> Vec<String> {
    LOG.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

/// A terminal inside a page that listens for keys too. The terminal keeps Return for itself.
/// The button turns its composition listeners off.
fn page() -> Element {
    let mut listens = use_signal(|| true);
    LISTENS.with(|slot| slot.set(Some(listens)));
    rsx! {
        div { style: "width: 400px; height: 300px",
            onkeydown: move |e| log(format!("page key {}", e.key())),
            if listens() {
                div { tabindex: "0", style: "width: 200px; height: 40px",
                    onkeydown: move |e| {
                        log(format!("key {} composing={}", e.key(), e.is_composing()));
                        if e.key() == Key::Enter {
                            e.prevent_default();
                        }
                    },
                    oncompositionstart: move |e| log(format!("start {:?}", e.data().data())),
                    oncompositionupdate: move |e| log(format!("update {:?}", e.data().data())),
                    oncompositionend: move |e| log(format!("end {:?}", e.data().data())),
                    oninput: move |e| log(format!("input {:?}", e.value())),
                    span { "ready" }
                }
            } else {
                div { tabindex: "0", style: "width: 200px; height: 40px",
                    onkeydown: move |e| log(format!("plain key {}", e.key())),
                    span { "ready" }
                }
            }
            div { tabindex: "0", style: "width: 200px; height: 40px",
                onkeydown: move |e| log(format!("other key {}", e.key())),
            }
            button { onclick: move |_| listens.set(false), "off" }
        }
    }
}

struct App {
    host: Host,
    handlers: BTreeMap<(u32, u32), u64>,
    /// The text input marks written, in order: the box, and its handler or `None`.
    marks: Vec<(u32, Option<u64>)>,
}

impl App {
    fn open() -> Self {
        let mut host = Host::html(page, HtmlConfig::default);
        let first = host.rebuild().expect("rebuild encodes").to_vec();
        let mut app = Self {
            host,
            handlers: BTreeMap::new(),
            marks: Vec::new(),
        };
        app.read(&first);
        take_log();
        app
    }

    fn read(&mut self, batch: &[u8]) {
        for record in decode_batch(batch).expect("batch decodes") {
            let Mutation::SetProp {
                node_id,
                property,
                value,
            } = record
            else {
                continue;
            };
            let handler = match value {
                PropertyValue::Integer(id) => Some(id as u64),
                _ => None,
            };
            if property == PropertyKind::OnTextInput {
                self.marks.push((node_id, handler));
            }
            match handler {
                Some(id) => self.handlers.insert((node_id, property as u32), id),
                None => self.handlers.remove(&(node_id, property as u32)),
            };
        }
    }

    /// Sends `payload` to the handler `property` of `node` and returns the answer.
    #[track_caller]
    fn send(&mut self, node: u32, property: PropertyKind, payload: EventPayload<'_>) -> i64 {
        let handler = self.handlers[&(node, property as u32)];
        let (batch, answer) = self
            .host
            .dispatch(HostEvent::new(node, handler, payload))
            .expect("the event dispatches");
        let batch = batch.to_vec();
        self.read(&batch);
        answer
    }

    fn report(&mut self, node: u32, phase: u32, text: &str) {
        self.send(
            node,
            PropertyKind::OnTextInput,
            EventPayload::TextInput { phase, text },
        );
    }

    fn key(&mut self, node: u32, key: WireKey, text: &str) -> i64 {
        self.send(
            node,
            PropertyKind::OnKeyDown,
            EventPayload::KeyDown {
                key,
                shift_key: false,
                ctrl_key: false,
                alt_key: false,
                meta_key: false,
                repeat: false,
                code: 0,
                text,
            },
        )
    }

    /// The one marked box.
    #[track_caller]
    fn terminal(&self) -> u32 {
        assert_eq!(self.marks.len(), 1, "one box is marked, once");
        assert!(self.marks[0].1.is_some());
        self.marks[0].0
    }

    /// The boxes that take keys, other than the terminal: the page's, then the other one.
    fn key_boxes(&self) -> Vec<u32> {
        let terminal = self.terminal();
        self.handlers
            .keys()
            .filter(|(node, property)| {
                *property == PropertyKind::OnKeyDown as u32 && *node != terminal
            })
            .map(|(node, _)| *node)
            .collect()
    }
}

#[test]
fn fr34_5_box_that_listens_for_composition_is_marked_to_the_renderer() {
    let mut app = App::open();
    let terminal = app.terminal();
    app.host.render_frame(16_000_000).expect("frame");
    let mut listens = LISTENS.with(Cell::get).expect("the page is open");
    listens.set(false);
    let batch = app.host.render_frame(32_000_000).expect("frame").to_vec();
    app.marks.clear();
    app.read(&batch);
    let kept: Vec<_> = app
        .marks
        .iter()
        .filter(|(_, handler)| handler.is_some())
        .collect();
    assert!(
        kept.is_empty(),
        "no box is marked without a listener: {kept:?}"
    );
    let removed = decode_batch(&batch)
        .expect("batch decodes")
        .iter()
        .any(|record| matches!(record, Mutation::Remove { node_id } if *node_id == terminal));
    assert!(
        removed || app.marks == vec![(terminal, None)],
        "the mark goes with the listener or with the box: {:?}",
        app.marks
    );
}

#[test]
fn fr34_5_box_hears_a_korean_composition_from_the_renderer() {
    let mut app = App::open();
    let terminal = app.terminal();
    app.report(terminal, 0, "");
    app.report(terminal, 1, "ㅎ");
    app.report(terminal, 1, "하");
    app.report(terminal, 1, "한");
    app.report(terminal, 2, "한");
    app.report(terminal, 3, "a");
    assert_eq!(
        take_log(),
        vec![
            "start \"\"",
            "update \"ㅎ\"",
            "update \"하\"",
            "update \"한\"",
            "end \"한\"",
            "input \"a\"",
        ]
    );
}

#[test]
fn fr34_5_box_leaves_a_key_the_page_did_not_prevent_to_the_input_method() {
    let mut app = App::open();
    let terminal = app.terminal();
    let page = app.key_boxes()[0];
    assert_eq!(app.key(terminal, WireKey::Other, "g"), 0, "the key goes on");
    let heard = vec!["key g composing=false", "page key g"];
    assert_eq!(take_log(), heard);
    // The renderer offers a key nobody used to the boxes around the terminal.
    assert_eq!(app.key(page, WireKey::Other, "g"), 0);
    assert!(take_log().is_empty(), "the page heard it once already");

    assert_eq!(
        app.key(terminal, WireKey::Enter, "Enter"),
        1,
        "Return is used"
    );
    assert_eq!(
        take_log(),
        vec!["key Enter composing=false", "page key Enter"]
    );
}

#[test]
fn fr34_5_box_key_passed_to_the_input_method_hides_no_later_key() {
    let mut app = App::open();
    let terminal = app.terminal();
    let (page, other) = (app.key_boxes()[0], app.key_boxes()[1]);
    app.key(terminal, WireKey::Other, "g");
    take_log();
    assert_eq!(app.key(other, WireKey::Other, "g"), 1);
    assert_eq!(take_log(), vec!["other key g", "page key g"]);

    app.key(terminal, WireKey::Other, "g");
    app.report(terminal, 3, "g");
    take_log();
    assert_eq!(app.key(page, WireKey::Other, "g"), 1);
    assert_eq!(take_log(), vec!["page key g"], "a new key is heard");
}

#[test]
fn fr34_5_box_refuses_a_phase_it_does_not_know() {
    let mut app = App::open();
    let terminal = app.terminal();
    let handler = app.handlers[&(terminal, PropertyKind::OnTextInput as u32)];
    let payload = EventPayload::TextInput {
        phase: 4,
        text: "x",
    };
    assert!(
        app.host
            .dispatch(HostEvent::new(terminal, handler, payload))
            .is_err()
    );
    assert!(take_log().is_empty());
}
