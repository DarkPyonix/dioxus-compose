//! The page the window opens: the stylesheet the window hands over, a first frame that
//! reaches the renderer, and the records the toggle's transitions reach it as.

use dioxus_compose::Host;
use dioxus_compose::protocol::{HostEvent, Mutation, decode_batch};
use dioxus_compose::schema::{
    AnimatedProperty, Animation, AnimationEventKind, EventPayload, KeyframeValue, Modifier,
    WidgetKind,
};
use sample_html_motion as sample;

/// The window's page is the one the tests lay out: it carries `STYLE`, and its first
/// batch draws text through the bridge.
#[test]
fn fr34_motion_window_draws_the_page_through_the_bridge() {
    assert_eq!(
        sample::config().stylesheets,
        vec![sample::STYLE.to_string()]
    );
    let mut host = Host::html(sample::app, sample::config);
    let first = decode_batch(host.rebuild().unwrap()).unwrap();
    assert!(
        first.iter().any(|record| matches!(
            record,
            Mutation::Create {
                widget: WidgetKind::Text,
                ..
            }
        )),
        "the first frame draws the page's text"
    );
}

fn owned(batch: &[u8]) -> Vec<Mutation<'static>> {
    // Leaked: a test keeps a few small batches past the call that produced them.
    let bytes: &'static [u8] = Box::leak(batch.to_vec().into_boxed_slice());
    decode_batch(bytes).expect("the batch decodes")
}

fn click(host: &mut Host, (node_id, handler_id): (u32, u64)) -> Vec<Mutation<'static>> {
    let (batch, _) = host
        .dispatch(HostEvent::new(node_id, handler_id, EventPayload::Clicked))
        .expect("the click is dispatched");
    owned(batch)
}

fn started(batch: &[Mutation<'static>]) -> Vec<Animation<'static>> {
    batch
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::StartAnimation(animation) => Some(animation.clone()),
            _ => None,
        })
        .collect()
}

/// The renderer reports that `animation` played to its end.
fn ended(host: &mut Host, animation: &Animation<'static>) {
    host.dispatch(HostEvent::new(
        animation.node_id,
        0,
        EventPayload::AnimationEvent {
            animation_id: animation.animation_id,
            kind: AnimationEventKind::End,
            property: animation.property,
            slot: animation.slot,
            iteration: 0,
            elapsed_ms: animation.duration_ms,
            time_nanos: 1,
        },
    ))
    .expect("the report is dispatched");
}

/// The value the renderer starts `animation` from, as it decides it: what the node shows
/// when the keyframe says to carry on from there, which for a node nothing animates is its
/// modifier as `batch` left it, and the keyframe's own value otherwise.
fn start_value(batch: &[Mutation<'static>], animation: &Animation<'static>) -> KeyframeValue {
    let first = &animation.keyframes[0];
    if !first.from_presented {
        return first.value.clone();
    }
    let node = animation.node_id;
    let underlying = batch.iter().rev().find_map(|mutation| match mutation {
        Mutation::SetModifier {
            node_id, modifier, ..
        } if *node_id == node => match (animation.property, modifier) {
            (AnimatedProperty::Alpha, Modifier::Alpha(alpha)) => Some(KeyframeValue::Alpha(*alpha)),
            (AnimatedProperty::Background, Modifier::Background(paint)) => {
                Some(KeyframeValue::Paint(*paint))
            }
            _ => None,
        },
        _ => None,
    });
    match (animation.property, underlying) {
        (_, Some(value)) => value,
        (AnimatedProperty::Alpha, None) => KeyframeValue::Alpha(1.0),
        (_, None) => first.value.clone(),
    }
}

/// Checks the fader's transitions one click started, from `from` opacity to `to`: all
/// three are there, 0.4 seconds long, and halfway through each shows a value between its
/// two ends rather than the one it lands on.
#[track_caller]
fn assert_plays(way: &str, batch: &[Mutation<'static>], from: f32, to: f32) {
    let sent = started(batch);
    assert_eq!(sent.len(), 3, "{way}: {batch:#?}");
    for property in [
        AnimatedProperty::Alpha,
        AnimatedProperty::Background,
        AnimatedProperty::Transform,
    ] {
        assert!(
            sent.iter().any(|animation| animation.property == property),
            "{way}: no {property:?} transition in {batch:#?}"
        );
    }
    for animation in &sent {
        assert_eq!(animation.duration_ms, 400.0, "{way}: {animation:#?}");
        let end = &animation.keyframes[animation.keyframes.len() - 1].value;
        let start = start_value(batch, animation);
        assert_ne!(
            &start, end,
            "{way}: the {:?} transition starts where it ends, so it lands in one frame",
            animation.property
        );
        if animation.property == AnimatedProperty::Alpha {
            let (KeyframeValue::Alpha(a), KeyframeValue::Alpha(b)) = (&start, end) else {
                panic!("{way}: an opacity transition from {start:?} to {end:?}");
            };
            assert!(
                (a - from).abs() < 1e-4,
                "{way}: it starts at {a}, not {from}"
            );
            assert!((b - to).abs() < 1e-4, "{way}: it ends at {b}, not {to}");
            // Halfway in time; whatever the easing, a value strictly between the ends.
            let halfway = a + (b - a) * 0.5;
            assert!(
                halfway > from.min(to) + 0.01 && halfway < from.max(to) - 0.01,
                "{way}: halfway the opacity is {halfway}, not between {from} and {to}"
            );
        }
    }
}

/// The fader's `opacity`, `background-color` and `transform` play over 0.4 seconds on the
/// renderer, both ways. Halfway through, the fader is neither where it was nor where it
/// goes: its opacity is between 0.3 and 1, and its colour and its transform start from the
/// values before the click.
///
/// This is what was seen to fail in the window: each click landed in one frame. The batch
/// that starts a transition also sets the node's modifier to the end value, and a record
/// that told the renderer to start from what the node shows started from that end value.
#[test]
fn fr34_2_motion_the_toggle_plays_halfway_values_both_ways() {
    let mut host = Host::html(sample::app, sample::config);
    let first = owned(host.rebuild().unwrap());
    let clickables: Vec<(u32, u64)> = first
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::SetModifier {
                node_id,
                modifier: Modifier::Clickable { handler_id },
                ..
            } => Some((*node_id, *handler_id)),
            _ => None,
        })
        .collect();
    // The toggle is the clickable whose click starts an opacity transition; the boxes
    // before it only write the status line.
    let mut found = None;
    for target in clickables {
        let batch = click(&mut host, target);
        if started(&batch)
            .iter()
            .any(|animation| animation.property == AnimatedProperty::Alpha)
        {
            found = Some((target, batch));
            break;
        }
    }
    let (target, on) = found.expect("a click starts the fader's transitions");
    assert_plays("on", &on, 0.3, 1.0);

    // The renderer plays them to their end, and the next click turns the fader back.
    for animation in started(&on) {
        ended(&mut host, &animation);
    }
    let off = click(&mut host, target);
    assert_plays("off", &off, 1.0, 0.3);
}
