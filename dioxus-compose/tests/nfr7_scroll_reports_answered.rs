//! Every scroll report a page can get is answered, on every screen it shows.
//!
//! An HTML page puts a handler on every scroll container it draws, whether or not the
//! application listens, and the renderer reports to all of them when a screen first lays
//! out. A report the Host refuses is printed as `dispatch_event returned -1`. So the page
//! has to take the report of every container on screen, through any number of screen
//! changes, and refuse only one whose container is gone.

use std::collections::{HashMap, HashSet};

use dioxus_compose::Host;
use dioxus_compose::html::HtmlConfig;
use dioxus_compose::html::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, ProtocolError, decode_batch};
use dioxus_compose::schema::{EventPayload, PropertyKind};

const SHEET: &str = "
html, body { margin: 0; padding: 0; }
.list { width: 200px; height: 20px; overflow-x: hidden; overflow-y: auto; }
.tall { height: 100px; }
";

/// How many lists a full screen has. The screen after it has one, so the rest go.
const LISTS: usize = 10;

fn config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![SHEET.to_string()],
        ..HtmlConfig::default()
    }
}

/// Screens that follow each other: a full one, then one with a single list, and so on. The
/// last list on a screen brings the next screen when it scrolls.
fn screens() -> Element {
    let mut screen = use_signal(|| 0_usize);
    let lists = if screen().is_multiple_of(2) { LISTS } else { 1 };
    rsx! {
        for index in 0..lists {
            div {
                key: "{index}",
                class: "list",
                onscroll: move |_| {
                    if index + 1 == lists {
                        screen += 1;
                    }
                },
                div { class: "tall" }
            }
        }
    }
}

/// The handlers of the scroll containers the renderer would have on screen.
#[derive(Default)]
struct Screen {
    parents: HashMap<u32, u32>,
    removed: HashSet<u32>,
    handlers: HashMap<u32, u64>,
}

impl Screen {
    fn apply(&mut self, bytes: &[u8]) {
        for record in decode_batch(bytes).expect("the batch decodes") {
            match record {
                Mutation::Create { node_id, .. } => {
                    self.removed.remove(&node_id);
                    self.parents.remove(&node_id);
                    self.handlers.remove(&node_id);
                }
                Mutation::Insert {
                    parent_id,
                    node_id,
                    ..
                } => {
                    self.parents.insert(node_id, parent_id);
                }
                Mutation::Remove { node_id } => {
                    self.removed.insert(node_id);
                }
                Mutation::SetProp {
                    node_id,
                    property: PropertyKind::OnScrollChanged,
                    value: PropertyValue::Integer(handler),
                } => {
                    self.handlers.insert(node_id, handler as u64);
                }
                _ => {}
            }
        }
    }

    /// Whether the node is on screen: neither it nor anything it is in was removed.
    fn shows(&self, node_id: u32) -> bool {
        let mut at = Some(node_id);
        while let Some(id) = at {
            if self.removed.contains(&id) {
                return false;
            }
            at = self.parents.get(&id).copied();
        }
        true
    }

    /// The containers on screen with their handlers, in the order they were made.
    fn containers(&self) -> Vec<(u32, u64)> {
        let mut on_screen: Vec<(u32, u64)> = self
            .handlers
            .iter()
            .filter(|(node, _)| self.shows(**node))
            .map(|(node, handler)| (*node, *handler))
            .collect();
        on_screen.sort_by_key(|(_, handler)| *handler);
        on_screen
    }
}

fn report(node_id: u32, handler_id: u64) -> HostEvent<'static> {
    HostEvent::new(
        node_id,
        handler_id,
        EventPayload::ScrollChanged {
            item: 0,
            settled: true,
            can_scroll_backward: true,
            can_scroll_forward: true,
            x_px: 0.0,
            y_px: 10.0,
            max_x_px: 0.0,
            max_y_px: 80.0,
            viewport_width_px: 200.0,
            viewport_height_px: 20.0,
        },
    )
}

#[test]
fn nfr7_every_scroll_container_on_screen_has_its_report_taken() {
    let mut host = Host::html(screens, config);
    let mut screen = Screen::default();
    screen.apply(host.rebuild().expect("the first batch encodes"));

    let mut gone_in_all = 0;
    for turn in 0..6_usize {
        let before = screen.containers();
        let lists = if turn.is_multiple_of(2) { LISTS } else { 1 };
        assert!(
            before.len() >= lists,
            "screen {turn} has {lists} lists, and handlers on {before:?}"
        );
        // The last list's report brings the next screen, so all the others come before it.
        for (node, handler) in &before {
            let (batch, _) = host
                .dispatch(report(*node, *handler))
                .unwrap_or_else(|refused| {
                    panic!("screen {turn} refused the report of node {node}: {refused:?}")
                });
            screen.apply(batch);
        }
        screen.apply(host.render_frame(0).expect("the frame encodes"));

        let after = screen.containers();
        // A container that went is not known any more. The refusal is all that comes of it:
        // the next screen's reports are taken.
        for (node, handler) in before.iter().filter(|old| !after.contains(old)) {
            gone_in_all += 1;
            assert_eq!(
                host.dispatch(report(*node, *handler)).map(|_| ()),
                Err(ProtocolError::InvalidValueKind(0)),
                "node {node} of screen {turn} is gone"
            );
        }
    }
    assert!(
        gone_in_all >= 3 * (LISTS - 1),
        "each full screen's lists go but one, and {gone_in_all} went"
    );
}
