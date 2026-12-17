//! The shell opens the editor window, and the editor's Dioxus tree is written into the same
//! batch, under the box the shell gave it.

use std::ffi::c_int;

use dioxus_compose::boundary::{RendererApi, install_renderer_api};
use dioxus_compose::measure::{MEASURE_RECORD_LEN, MeasureResult, RESULT_OK};
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{EventPayload, PropertyKind, WidgetKind};
use dioxus_compose::window::reset_window_size;

/// Where the nodes of Dioxus trees in a composition are numbered.
const TREE_NODES: std::ops::Range<u32> = 0x2000_0000..0x4000_0000;

extern "C" fn never_run() -> c_int {
    0
}

extern "C" fn no_frames() {}

/// A renderer that knows every node and says each one is 10 by 10.
unsafe extern "C" fn measure_every_node(
    _requests: *const u8,
    length: u32,
    count: u32,
    results: *mut MeasureResult,
) -> i32 {
    assert!(length as usize >= count as usize * MEASURE_RECORD_LEN);
    for index in 0..count as usize {
        // SAFETY: the caller hands room for `count` results.
        unsafe {
            results.add(index).write(MeasureResult {
                width: 10.0,
                height: 10.0,
                status: RESULT_OK,
                ..MeasureResult::default()
            });
        }
    }
    0
}

#[test]
fn opening_the_editor_opens_a_window_holding_the_dioxus_tree() {
    let _ = install_renderer_api(RendererApi {
        run: never_run,
        request_frame: no_frames,
        measure: measure_every_node,
    });
    reset_window_size();
    let mut host = compose_rust::Host::new(dioxus_compose::composition_runtime(
        sample_composition::shell,
    ));
    host.set_window(dioxus_compose::schema::Window::new().with_windows());
    let first = decode_batch(host.rebuild().unwrap()).unwrap();
    let windows = |mutations: &[Mutation<'_>]| {
        mutations
            .iter()
            .filter(|mutation| {
                matches!(
                    mutation,
                    Mutation::Create {
                        widget: WidgetKind::Window,
                        ..
                    }
                )
            })
            .count()
    };
    assert_eq!(windows(&first), 1, "only the main window opens at start");
    let (button, handler) = first
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id,
                property: PropertyKind::OnClick,
                value: PropertyValue::Integer(handler),
            } => Some((*node_id, *handler as u64)),
            _ => None,
        })
        .expect("the main window has a button");

    let (batch, _) = host
        .dispatch(HostEvent::new(button, handler, EventPayload::Clicked))
        .unwrap();
    let opened = decode_batch(batch).unwrap();
    assert_eq!(windows(&opened), 1, "the editor window did not open");
    assert!(
        opened.iter().any(|mutation| matches!(
            mutation,
            Mutation::Insert { node_id, .. } if TREE_NODES.contains(node_id)
        )),
        "the editor's Dioxus tree was not written into the batch: {opened:?}",
    );
}
