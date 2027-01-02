//! `Dialog`, `Sheet` and `Popover` make their content only while they are open.

use dioxus_compose::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::{EventPayload, Host, PropertyKind, WidgetKind};
use std::cell::Cell;

thread_local! {
    /// How often the content has been made.
    static MADE: Cell<usize> = const { Cell::new(0) };
}

/// Content that counts how often it is mounted.
#[component]
fn Content() -> Element {
    use_hook(|| MADE.with(|made| made.set(made.get() + 1)));
    rsx! { Text { text: "content" } }
}

fn dialog_app() -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        Button { text: "turn", on_click: move |_| open.set(!open()) }
        Dialog { open: open(), Content {} }
    }
}

fn sheet_app() -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        Button { text: "turn", on_click: move |_| open.set(!open()) }
        Sheet { open: open(), Content {} }
    }
}

fn popover_app() -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        Popover {
            open: open(),
            anchor: rsx! { Button { text: "turn", on_click: move |_| open.set(!open()) } },
            Content {}
        }
    }
}

fn created(batch: &[u8], kind: WidgetKind) -> Vec<u32> {
    decode_batch(batch)
        .unwrap()
        .into_iter()
        .filter_map(|mutation| match mutation {
            Mutation::Create { node_id, widget } if widget == kind => Some(node_id),
            _ => None,
        })
        .collect()
}

fn removed(batch: &[u8]) -> Vec<u32> {
    decode_batch(batch)
        .unwrap()
        .into_iter()
        .filter_map(|mutation| match mutation {
            Mutation::Remove { node_id } => Some(node_id),
            _ => None,
        })
        .collect()
}

/// Opens, closes and reopens the overlay with the one button of `app`.
fn opens_and_closes(app: fn() -> Element, overlay: WidgetKind) {
    MADE.with(|made| made.set(0));
    let mut host = Host::new(app);
    let first = host.rebuild().unwrap().to_vec();
    assert_eq!(
        created(&first, overlay).len(),
        1,
        "the overlay stays in the tree"
    );
    let button = created(&first, WidgetKind::Button)[0];
    assert!(
        created(&first, WidgetKind::Text).is_empty(),
        "closed from the start"
    );
    assert_eq!(MADE.with(Cell::get), 0);
    let click = decode_batch(&first)
        .unwrap()
        .into_iter()
        .find_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id,
                property: PropertyKind::OnClick,
                value: PropertyValue::Integer(handler),
            } if node_id == button => Some(handler as u64),
            _ => None,
        })
        .expect("the button has a handler");
    let mut turn = || {
        let event = HostEvent::new(button, click, EventPayload::Clicked);
        host.dispatch(event).unwrap().0.to_vec()
    };

    for round in 1..=2 {
        let opened = turn();
        let content = created(&opened, WidgetKind::Text);
        assert_eq!(
            content.len(),
            1,
            "round {round}: the content comes with the opening"
        );
        assert_eq!(MADE.with(Cell::get), round, "each opening makes it once");

        let closed = turn();
        assert!(created(&closed, WidgetKind::Text).is_empty());
        assert!(
            removed(&closed).contains(&content[0]),
            "round {round}: it goes with the closing"
        );
    }
}

#[test]
fn fr15_a_dialog_makes_its_content_only_while_open() {
    opens_and_closes(dialog_app, WidgetKind::Dialog);
}

#[test]
fn fr21_a_sheet_makes_its_content_only_while_open() {
    opens_and_closes(sheet_app, WidgetKind::Sheet);
}

#[test]
fn fr21_9_a_popover_makes_its_content_only_while_open_and_keeps_its_anchor() {
    opens_and_closes(popover_app, WidgetKind::Popover);
}
