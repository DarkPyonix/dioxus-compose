//! Pointer input on a widget: `pointer_kinds` says what is asked for, and `on_pointer` hears it.

use std::cell::RefCell;

use dioxus_compose::Host;
use dioxus_compose::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{
    EventPayload, PointerKind, PointerType, PropertyKind, WheelDeltaMode,
};

thread_local! {
    static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn record(event: &PointerEvent) {
    HEARD.with(|heard| {
        heard
            .borrow_mut()
            .push(format!("{:?}:{}:{}", event.kind(), event.x(), event.y()));
    });
}

fn pointer_payload(kind: PointerKind) -> EventPayload<'static> {
    EventPayload::Pointer {
        kind,
        pointer_id: 1,
        pointer_type: PointerType::Mouse,
        x: 12.0,
        y: 24.0,
        buttons: 0,
        button: 0,
        modifiers: 0,
        click_count: 1,
        delta_x: 3.0,
        delta_y: -6.0,
        delta_mode: WheelDeltaMode::Pixel,
        timestamp_nanos: 100,
    }
}

/// The pointer properties a batch sets: the node, the property and its number.
fn pointer_props(batch: &[u8]) -> Vec<(u32, PropertyKind, i64)> {
    decode_batch(batch)
        .expect("batch decodes")
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id,
                property: property @ (PropertyKind::PointerKinds | PropertyKind::OnPointer),
                value: PropertyValue::Integer(number),
            } => Some((*node_id, *property, *number)),
            _ => None,
        })
        .collect()
}

#[test]
fn fr18_a_widget_that_asks_for_no_pointer_input_sends_no_kinds() {
    fn app() -> Element {
        rsx! {
            Column {
                Row { pointer_kinds: PointerKinds::NONE, Text { text: "plain" } }
            }
        }
    }
    let mut host = Host::new(app);
    let props = pointer_props(host.rebuild().unwrap());
    assert!(
        props
            .iter()
            .all(|(_, property, _)| *property != PropertyKind::PointerKinds),
        "{props:?}"
    );
}

#[test]
fn fr18_on_pointer_hears_the_kinds_it_asked_for_and_can_consume_one() {
    fn app() -> Element {
        rsx! {
            Card {
                pointer_kinds: PointerKinds::DOWN | PointerKinds::CONTEXT_MENU,
                on_pointer: move |event: PointerEvent| {
                    record(&event);
                    if event.kind() == PointerKind::ContextMenu {
                        event.consume();
                    }
                },
                Text { text: "card" }
            }
        }
    }
    let mut host = Host::new(app);
    let props = pointer_props(host.rebuild().unwrap());
    let kinds = PointerKinds::DOWN | PointerKinds::CONTEXT_MENU;
    let node = props
        .iter()
        .find(|(_, property, number)| {
            *property == PropertyKind::PointerKinds && *number == i64::from(kinds.bits())
        })
        .expect("the card asks for its kinds")
        .0;
    let handler = props
        .iter()
        .find(|(owner, property, _)| *owner == node && *property == PropertyKind::OnPointer)
        .expect("the card announces its handler")
        .2 as u64;
    let mut send = |kind| {
        host.dispatch(HostEvent::new(node, handler, pointer_payload(kind)))
            .expect("pointer event dispatches")
            .1
    };
    assert_eq!(send(PointerKind::Down), 0);
    assert_eq!(send(PointerKind::ContextMenu), 1, "consumed");
    HEARD.with(|heard| {
        assert_eq!(*heard.borrow(), ["Down:12:24", "ContextMenu:12:24"]);
    });
}
