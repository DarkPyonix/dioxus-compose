//! What a windowed list sends when the Renderer asks for a range and when its items move:
//! the place of each item in the whole list, the focused item, and the range that goes with
//! the first item in view.

use dioxus_compose::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::{EventPayload, Host, PropertyKind, WidgetKind};

/// 1,000 items named by number. The button puts 200 others before them.
#[component]
fn Screen(kind: WidgetKind) -> Element {
    let mut before = use_signal(|| 0_usize);
    let item_count = 1000 + before();
    let key_of = move |index: usize| match index.checked_sub(before()) {
        Some(index) => format!("row-{index}"),
        None => format!("new-{index}"),
    };
    let item = move |index: usize| rsx! { Text { text: "{index}" } };
    rsx! {
        Button { text: "more", on_click: move |_| before.set(200) }
        {match kind {
            WidgetKind::LazyColumn => rsx! { LazyColumn { item_count, key_of, item } },
            WidgetKind::LazyRow => rsx! { LazyRow { item_count, key_of, item } },
            _ => rsx! { LazyGrid { columns: 2, item_count, key_of, item } },
        }}
    }
}

fn column() -> Element {
    rsx! { Screen { kind: WidgetKind::LazyColumn } }
}

fn row() -> Element {
    rsx! { Screen { kind: WidgetKind::LazyRow } }
}

fn grid() -> Element {
    rsx! { Screen { kind: WidgetKind::LazyGrid } }
}

fn handler(batch: &[u8], wanted: PropertyKind) -> (u32, u64) {
    decode_batch(batch)
        .unwrap()
        .into_iter()
        .find_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id,
                property,
                value: PropertyValue::Integer(handler),
            } if property == wanted => Some((node_id, handler as u64)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no node carries {wanted:?}"))
}

/// The places a batch gives items, in order.
fn places(batch: &[u8]) -> Vec<i64> {
    let mut places: Vec<i64> = decode_batch(batch)
        .unwrap()
        .into_iter()
        .filter_map(|mutation| match mutation {
            Mutation::SetProp {
                property: PropertyKind::ItemIndex,
                value: PropertyValue::Integer(place),
                ..
            } => Some(place),
            _ => None,
        })
        .collect();
    places.sort_unstable();
    places
}

fn boxes(batch: &[u8]) -> usize {
    decode_batch(batch)
        .unwrap()
        .into_iter()
        .filter(|mutation| {
            matches!(
                mutation,
                Mutation::Create {
                    widget: WidgetKind::Box,
                    ..
                }
            )
        })
        .count()
}

#[test]
fn fr8_items_carry_their_place_and_the_window_moves_with_them() {
    for app in [column, row, grid] {
        let mut host = Host::new(app);
        let first = host.rebuild().unwrap().to_vec();
        let (list, request) = handler(&first, PropertyKind::OnRangeRequested);
        let (button, click) = handler(&first, PropertyKind::OnClick);

        let asked = EventPayload::RangeRequested {
            start: 96,
            count: 28,
            first_visible: 100,
            focused: Some(3),
        };
        let batch = host
            .dispatch(HostEvent::new(list, request, asked))
            .unwrap()
            .0
            .to_vec();
        // The focused item is out of the range and is made all the same.
        let wanted: Vec<i64> = std::iter::once(3).chain(96..124).collect();
        assert_eq!(places(&batch), wanted);
        assert_eq!(boxes(&batch), 29);

        // 200 items come before them. The same items stay, each at its new place, and the
        // Host makes none anew.
        let batch = host
            .dispatch(HostEvent::new(button, click, EventPayload::Clicked))
            .unwrap()
            .0
            .to_vec();
        let wanted: Vec<i64> = std::iter::once(203).chain(296..324).collect();
        assert_eq!(places(&batch), wanted);
        assert_eq!(boxes(&batch), 0);
    }
}
