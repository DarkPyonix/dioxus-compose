//! The modifiers every widget takes, on `Icon`, which takes them through one list of
//! attributes in place of a prop for each.
//!
//! `Image` has a prop for each, so it says what the same words put on the wire.

use std::cell::Cell;
use std::collections::BTreeMap;

use dioxus_compose::Host;
use dioxus_compose::prelude::dioxus_core::{Attribute, AttributeValue};
use dioxus_compose::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::{EventPayload, PropertyKind, WidgetKind};

thread_local! {
    /// What the page shows. Each test runs on its own thread, and so does its Host.
    static STEP: Cell<usize> = const { Cell::new(0) };
}

/// The modifiers one node carries, by their place in the chain. A cleared place is absent.
type Chain = BTreeMap<u16, String>;

/// Plays the batch's modifier records for `node` over `chain`.
fn play(mutations: &[Mutation<'_>], node: u32, chain: &mut Chain) {
    for mutation in mutations {
        if let Mutation::SetModifier {
            node_id,
            index,
            modifier,
        } = mutation
            && *node_id == node
        {
            if matches!(modifier, Modifier::Empty) {
                chain.remove(index);
            } else {
                chain.insert(*index, format!("{modifier:?}"));
            }
        }
    }
}

fn node_of(mutations: &[Mutation<'_>], widget: WidgetKind) -> u32 {
    mutations
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::Create {
                node_id,
                widget: kind,
            } if *kind == widget => Some(*node_id),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {widget:?} was made: {mutations:?}"))
}

fn text_of(mutations: &[Mutation<'_>], node: u32, property: PropertyKind) -> Option<String> {
    mutations.iter().find_map(|mutation| match mutation {
        Mutation::SetProp {
            node_id,
            property: sent,
            value: PropertyValue::String(text),
        } if *node_id == node && *sent == property => Some(text.to_string()),
        _ => None,
    })
}

fn integer_of(mutations: &[Mutation<'_>], node: u32, property: PropertyKind) -> Option<i64> {
    mutations.iter().find_map(|mutation| match mutation {
        Mutation::SetProp {
            node_id,
            property: sent,
            value: PropertyValue::Integer(number),
        } if *node_id == node && *sent == property => Some(*number),
        _ => None,
    })
}

/// A page moved from one step to the next by pressing its button.
struct Page {
    host: Host,
    button: u32,
    on_click: u64,
}

impl Page {
    /// The page at `step`, and its first batch.
    fn open(app: fn() -> Element, step: usize) -> (Self, Vec<u8>) {
        STEP.set(step);
        let mut host = Host::new(app);
        let batch = host.rebuild().expect("the first frame builds").to_vec();
        let (button, on_click) = {
            let mutations = decode_batch(&batch).expect("the batch decodes");
            let button = node_of(&mutations, WidgetKind::Button);
            let on_click = integer_of(&mutations, button, PropertyKind::OnClick)
                .expect("the button hears its press");
            (button, on_click as u64)
        };
        let page = Self {
            host,
            button,
            on_click,
        };
        (page, batch)
    }

    fn go(&mut self, step: usize) -> Vec<u8> {
        STEP.set(step);
        let (batch, _) = self
            .host
            .dispatch(HostEvent::new(
                self.button,
                self.on_click,
                EventPayload::Clicked,
            ))
            .expect("the press is delivered");
        batch.to_vec()
    }
}

fn bare() -> Element {
    rsx! { Icon { asset_id: 1 } }
}

/// An icon given no modifier writes no modifier record, not even an empty one.
#[test]
fn fr13_an_icon_given_no_modifier_writes_none() {
    let mut host = Host::new(bare);
    let batch = host.rebuild().unwrap().to_vec();
    let written: Vec<_> = decode_batch(&batch)
        .unwrap()
        .into_iter()
        .filter(|mutation| matches!(mutation, Mutation::SetModifier { .. }))
        .collect();
    assert!(written.is_empty(), "{written:?}");
}

/// The same words on an `Image` and on an `Icon`, twice: step 0 and step 1 differ in every
/// pair of props that share one place in the chain.
fn dressed() -> Element {
    let mut bump = use_signal(|| 0_usize);
    let _ = bump();
    let second = STEP.get() == 1;
    let paint = Paint::Role(ColorRole::Primary);
    let semantics = Semantics::new(SemanticsRole::Button);
    let bounds = SizeIn::new().min_width(10.0).max_height(90.0);
    let backdrop = Backdrop::new(8.0, 1.5, paint);
    let size_motion = SizeMotion::new(MotionRole::Quick);
    let radius = second.then_some(6.0_f32);
    let shape_role = (!second).then_some(ShapeRole::Large);
    let padding = second.then_some(3.0_f32);
    let padding_role = (!second).then_some(SpaceRole::Md);
    rsx! {
        Column {
            Button { text: "next", on_click: move |_| bump += 1 }
            Image {
                asset_id: 1,
                weight: 2.0,
                weight_fill: !second,
                width: 24.0,
                height: 20.0,
                padding,
                padding_role,
                background: paint,
                shape_role,
                corner_radius: radius,
                corner_curve: 0.5,
                size_in: bounds,
                backdrop,
                mask: Mask::new(3),
                size_motion,
                aspect_ratio: 1.5,
                match_height_constraints_first: second,
                min_touch_target: 48.0,
                overlay: paint,
                sticky: !second,
                unbounded_width: second,
                semantics,
                accessible_name: "named",
                descendant_key: "image",
                active_descendant: "icon",
                border_width: 1.0,
                border_color: paint,
                elevation: 2.0,
                fill_max_width: true,
                fill_max_height: second,
            }
            Icon {
                asset_id: 1,
                weight: 2.0,
                weight_fill: !second,
                width: 24.0,
                height: 20.0,
                padding,
                padding_role,
                background: paint,
                shape_role,
                corner_radius: radius,
                corner_curve: 0.5,
                size_in: bounds,
                backdrop,
                mask: Mask::new(3),
                size_motion,
                aspect_ratio: 1.5,
                match_height_constraints_first: second,
                min_touch_target: 48.0,
                overlay: paint,
                sticky: !second,
                unbounded_width: second,
                semantics,
                accessible_name: "named",
                descendant_key: "icon",
                active_descendant: "image",
                border_width: 1.0,
                border_color: paint,
                elevation: 2.0,
                fill_max_width: true,
                fill_max_height: second,
            }
        }
    }
}

/// Every modifier written on an `Icon` puts the record on the wire that it puts there on a
/// widget with a prop for each, at first and after a change either way.
#[test]
fn fr13_an_icons_modifiers_are_the_records_any_widget_writes() {
    for (from, to) in [(0, 1), (1, 0)] {
        let (mut page, first) = Page::open(dressed, from);
        let mutations = decode_batch(&first).unwrap();
        let image = node_of(&mutations, WidgetKind::Image);
        let icon = node_of(&mutations, WidgetKind::Icon);
        let (mut on_image, mut on_icon) = (Chain::new(), Chain::new());
        play(&mutations, image, &mut on_image);
        play(&mutations, icon, &mut on_icon);
        assert!(
            on_image.len() > 15,
            "the page sets too few modifiers to say anything: {on_image:?}"
        );
        assert_eq!(on_icon, on_image, "the first frame of step {from}");
        for node in [image, icon] {
            assert_eq!(
                text_of(&mutations, node, PropertyKind::AccessibleName).as_deref(),
                Some("named")
            );
        }
        assert_eq!(
            integer_of(&mutations, image, PropertyKind::ActiveDescendant),
            Some(i64::from(icon)),
            "the icon's own key was not heard"
        );
        assert_eq!(
            integer_of(&mutations, icon, PropertyKind::ActiveDescendant),
            Some(i64::from(image)),
            "the key the icon names was not heard"
        );

        let next = page.go(to);
        let mutations = decode_batch(&next).unwrap();
        let before = on_image.clone();
        play(&mutations, image, &mut on_image);
        play(&mutations, icon, &mut on_icon);
        assert_ne!(on_image, before, "the press changed nothing");
        assert_eq!(on_icon, on_image, "step {from} changed to step {to}");
    }
}

/// Lists that differ in length, in order and in values, and give a name twice.
fn listed(step: usize) -> Vec<Attribute> {
    let given: &[(&'static str, f64)] = match step {
        0 => &[],
        1 => &[("width", 24.0), ("height", 20.0), ("elevation", 2.0)],
        2 => &[("elevation", 2.0), ("width", 24.0)],
        3 => &[
            ("height", 20.0),
            ("padding", 4.0),
            ("width", 24.0),
            ("elevation", 2.0),
            ("corner_radius", 3.0),
        ],
        4 => &[("width", 24.0), ("corner_radius", 3.0), ("padding", 4.0)],
        5 => &[("width", 24.0), ("elevation", 2.0), ("width", 30.0)],
        _ => &[("padding", 4.0)],
    };
    given
        .iter()
        .map(|&(name, value)| Attribute {
            name,
            value: AttributeValue::Float(value),
            namespace: None,
            volatile: false,
        })
        .collect()
}
const LISTS: usize = 7;

fn from_a_list() -> Element {
    let mut bump = use_signal(|| 0_usize);
    let _ = bump();
    rsx! {
        Column {
            Button { text: "next", on_click: move |_| bump += 1 }
            Icon { asset_id: 1, attributes: listed(STEP.get()) }
        }
    }
}

/// Whatever list follows whatever other, the node ends with what the new one gives it.
#[test]
fn fr13_a_list_that_changes_between_renders_loses_no_attribute() {
    let settled = |step: usize| {
        let (_page, batch) = Page::open(from_a_list, step);
        let mutations = decode_batch(&batch).unwrap();
        let mut chain = Chain::new();
        play(
            &mutations,
            node_of(&mutations, WidgetKind::Icon),
            &mut chain,
        );
        chain
    };
    let counts: Vec<usize> = (0..LISTS).map(|step| settled(step).len()).collect();
    assert_eq!(counts, [0, 3, 2, 5, 3, 2, 1], "modifiers of each list");

    for from in 0..LISTS {
        for to in 0..LISTS {
            let (mut page, first) = Page::open(from_a_list, from);
            let mutations = decode_batch(&first).unwrap();
            let icon = node_of(&mutations, WidgetKind::Icon);
            let mut chain = Chain::new();
            play(&mutations, icon, &mut chain);
            let next = page.go(to);
            play(&decode_batch(&next).unwrap(), icon, &mut chain);
            assert_eq!(chain, settled(to), "list {from} changed to list {to}");
        }
    }
}

fn given_twice() -> Element {
    rsx! { Icon { asset_id: 1, attributes: listed(5), elevation: 7.0 } }
}

/// A name given twice is written once, with the value given last, and a prop comes after
/// the list it is written beside.
#[test]
fn fr13_a_name_given_twice_keeps_the_last() {
    let mut host = Host::new(given_twice);
    let batch = host.rebuild().unwrap().to_vec();
    let written: Vec<Modifier> = decode_batch(&batch)
        .unwrap()
        .into_iter()
        .filter_map(|mutation| match mutation {
            Mutation::SetModifier { modifier, .. } => Some(modifier),
            _ => None,
        })
        .collect();
    assert_eq!(written, [Modifier::Elevation(7.0), Modifier::Width(30.0)]);
}

fn role_under_a_radius() -> Element {
    let mut bump = use_signal(|| 0_usize);
    let _ = bump();
    rsx! {
        Column {
            Button { text: "next", on_click: move |_| bump += 1 }
            Icon {
                asset_id: 1,
                shape_role: ShapeRole::Large,
                corner_radius: (STEP.get() == 1).then_some(6.0_f32),
            }
        }
    }
}

/// A shape role and a radius are one place in the chain. The radius wins while both are
/// given, and the role is back once the radius is taken away.
#[test]
fn fr13_a_radius_hides_a_shape_role_only_while_it_is_given() {
    let (mut page, first) = Page::open(role_under_a_radius, 1);
    let mutations = decode_batch(&first).unwrap();
    let icon = node_of(&mutations, WidgetKind::Icon);
    let mut chain = Chain::new();
    play(&mutations, icon, &mut chain);
    let shapes: Vec<&String> = chain.values().collect();
    assert!(
        matches!(shapes[..], [shape] if shape.starts_with("Shape {")),
        "{shapes:?}"
    );

    let next = page.go(0);
    play(&decode_batch(&next).unwrap(), icon, &mut chain);
    let shapes: Vec<&String> = chain.values().collect();
    assert!(
        matches!(shapes[..], [shape] if shape.starts_with("ShapeRole")),
        "{shapes:?}"
    );
}
