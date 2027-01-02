//! The pointer subscription of an HTML page on the wire: the properties the bridge writes
//! for a node, a pointer event the renderer sends reaching the page's handler, and the
//! restyle that follows. The renderer is the mock one, so these read the records it would
//! receive.

use std::cell::RefCell;

use dioxus_compose::Host;
use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{AssetId, HtmlConfig, PointerKind as Kind, ResourceResolver};
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{
    Color, EventPayload, Modifier, Paint, PointerKind, PointerType, PropertyKind, WheelDeltaMode,
};

thread_local! {
    static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn take_heard() -> Vec<String> {
    HEARD.with(|heard| std::mem::take(&mut *heard.borrow_mut()))
}

const SHEET: &str = "
html, body { margin: 0; padding: 0; }
.row { width: 100px; height: 20px; background-color: rgb(0, 0, 255); }
.row:hover { background-color: rgb(255, 0, 0); }
#a { cursor: col-resize; user-select: none; }
";

fn config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![SHEET.to_string()],
        ..HtmlConfig::default()
    }
}

fn page() -> Element {
    rsx! {
        div { id: "a", class: "row",
            onmousemove: move |_| HEARD.with(|heard| heard.borrow_mut().push("move a".into())),
            oncontextmenu: move |event| {
                HEARD.with(|heard| heard.borrow_mut().push("contextmenu a".into()));
                event.prevent_default();
            },
        }
        div { id: "b", class: "row" }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Record {
    Int(u32, PropertyKind, i64),
    Cleared(u32, PropertyKind),
    Background(u32, Paint),
}

fn records(bytes: &[u8]) -> Vec<Record> {
    decode_batch(bytes)
        .expect("the batch decodes")
        .into_iter()
        .filter_map(|record| match record {
            Mutation::SetProp {
                node_id,
                property,
                value: PropertyValue::Integer(number),
            } => Some(Record::Int(node_id, property, number)),
            Mutation::SetProp {
                node_id,
                property,
                value: PropertyValue::None,
            } => Some(Record::Cleared(node_id, property)),
            Mutation::SetModifier {
                node_id,
                modifier: Modifier::Background(paint),
                ..
            } => Some(Record::Background(node_id, paint)),
            _ => None,
        })
        .collect()
}

fn rgb(r: u8, g: u8, b: u8) -> Paint {
    Paint::Literal(Color::argb(
        0xff00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
    ))
}

fn value_of(records: &[Record], node: u32, property: PropertyKind) -> Option<i64> {
    records.iter().find_map(|record| match record {
        Record::Int(id, given, value) if *id == node && *given == property => Some(*value),
        _ => None,
    })
}

/// The node subscribed to `kinds` and only that, and its handler.
#[track_caller]
fn subscribed(records: &[Record], kinds: u32) -> (u32, u64) {
    let nodes: Vec<u32> = records
        .iter()
        .filter_map(|record| match record {
            Record::Int(node, PropertyKind::PointerKinds, value) if *value == i64::from(kinds) => {
                Some(*node)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        nodes.len(),
        1,
        "one node takes exactly {kinds}: {records:#?}"
    );
    let handler = value_of(records, nodes[0], PropertyKind::OnPointer)
        .expect("a subscribed node has a pointer handler");
    (nodes[0], handler as u64)
}

fn pointer(kind: PointerKind, x: f32, y: f32) -> EventPayload<'static> {
    EventPayload::Pointer {
        kind,
        pointer_id: 1,
        pointer_type: PointerType::Mouse,
        x,
        y,
        buttons: 0,
        button: 0,
        modifiers: 0,
        click_count: 0,
        delta_x: 0.0,
        delta_y: 0.0,
        delta_mode: WheelDeltaMode::Pixel,
        timestamp_nanos: 0,
    }
}

/// Dispatches `payload` and returns the batch the event's own frame wrote, and the result.
/// A dispatch renders the frame it asked for, so the restyle is in this batch and a
/// `render_frame` after it has nothing left to send.
fn send(
    host: &mut Host,
    (node_id, handler_id): (u32, u64),
    payload: EventPayload<'static>,
) -> (Vec<Record>, i64) {
    let (batch, result) = host
        .dispatch(HostEvent::new(node_id, handler_id, payload))
        .expect("the pointer event is dispatched");
    (records(batch), result)
}

#[test]
fn fr34_5_subscription_properties_are_written() {
    let mut host = Host::html(page, config);
    let first = records(host.rebuild().unwrap());
    let (a, _) = subscribed(&first, Kind::Move.bit() | Kind::ContextMenu.bit());
    // Cursor `col-resize` is 21 and `user-select: none` is 1 on the wire.
    assert_eq!(value_of(&first, a, PropertyKind::Cursor), Some(21));
    assert_eq!(value_of(&first, a, PropertyKind::UserSelect), Some(1));
    // A node written a mask has a handler, and no mask of 0 is ever written.
    for record in &first {
        if let Record::Int(node, PropertyKind::PointerKinds, value) = record {
            assert_ne!(*value, 0);
            assert!(value_of(&first, *node, PropertyKind::OnPointer).is_some());
        }
    }
    // The other row has no listener and no cursor or selection of its own.
    let others = first
        .iter()
        .filter(|record| matches!(record, Record::Int(node, PropertyKind::Cursor, _) if *node != a))
        .count();
    assert_eq!(others, 0, "{first:#?}");
}

#[test]
fn fr34_5_pointer_event_reaches_handler_and_hovers() {
    take_heard();
    let mut host = Host::html(page, config);
    let first = records(host.rebuild().unwrap());
    let target = subscribed(&first, Kind::Move.bit() | Kind::ContextMenu.bit());
    let before = first
        .iter()
        .filter(|record| matches!(record, Record::Background(node, _) if *node == target.0))
        .count();
    assert_eq!(before, 1, "{first:#?}");

    let (next, result) = send(&mut host, target, pointer(PointerKind::Move, 5.0, 5.0));
    assert_eq!(result, 0);
    assert_eq!(take_heard(), ["move a"]);
    // The event's own frame carries the `:hover` background.
    assert!(
        next.contains(&Record::Background(target.0, rgb(255, 0, 0))),
        "{next:#?}"
    );

    // A handler that prevents the default answers that the event was used.
    let (_, result) = send(
        &mut host,
        target,
        pointer(PointerKind::ContextMenu, 5.0, 5.0),
    );
    assert_eq!(result, 1);
    assert_eq!(take_heard(), ["contextmenu a"]);

    // The pointer leaving the page takes the hover away again.
    let (after, _) = send(&mut host, target, pointer(PointerKind::Leave, 5.0, -40.0));
    assert!(
        after.contains(&Record::Background(target.0, rgb(0, 0, 255))),
        "{after:#?}"
    );
}

fn changing() -> Element {
    rsx! {
        div { id: "c", class: "row", onmousemove: move |_| {} }
        div { id: "d", class: "row" }
        div { id: "e", class: "row" }
    }
}

fn changing_config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![format!(
            "{SHEET} #e {{ cursor: pointer; }} #e:hover {{ cursor: grab; }}"
        )],
        ..HtmlConfig::default()
    }
}

#[test]
fn fr34_5_root_hover_rule_works_without_a_listener() {
    // The page has `:hover` rules and no listener on `#b`, whose box is not subscribed.
    let mut host = Host::html(page, config);
    let first = records(host.rebuild().unwrap());
    let root = subscribed(&first, 63);
    let b_background = first
        .iter()
        .filter_map(|record| match record {
            Record::Background(node, _) => Some(*node),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(b_background.len() >= 2, "{first:#?}");
    // The renderer reports the pointer at (5, 25) to the root: over the second row.
    let (next, result) = send(&mut host, root, pointer(PointerKind::Move, 5.0, 25.0));
    assert_eq!(result, 0);
    assert!(
        next.iter().any(|record| matches!(
            record,
            Record::Background(_, paint) if *paint == rgb(255, 0, 0)
        )),
        "{next:#?}"
    );
    // Only the row under the pointer turned: the first row stays blue.
    let reds = next
        .iter()
        .filter(|record| matches!(record, Record::Background(_, paint) if *paint == rgb(255, 0, 0)))
        .count();
    assert_eq!(reds, 1, "{next:#?}");
}

#[test]
fn fr34_5_hover_rule_changing_only_the_cursor_is_resent() {
    let mut host = Host::html(changing, changing_config);
    let first = records(host.rebuild().unwrap());
    let root = subscribed(&first, 63);
    // `#e` is pointer (2) before the pointer is over it.
    let e = first
        .iter()
        .find_map(|record| match record {
            Record::Int(node, PropertyKind::Cursor, 2) => Some(*node),
            _ => None,
        })
        .expect("a pointer cursor is written");
    let (next, _) = send(&mut host, root, pointer(PointerKind::Move, 5.0, 45.0));
    // `grab` is 7. The plan node of `#e` did not change, only its cursor.
    assert!(
        next.contains(&Record::Int(e, PropertyKind::Cursor, 7)),
        "{next:#?}"
    );
}

const REVEAL_SHEET: &str = "
html, body { margin: 0; padding: 0; }
.row { display: flex; width: 100px; height: 20px; }
.row:hover { background-color: rgb(255, 0, 0); }
.act { width: 20px; height: 20px; opacity: 0; background-color: rgb(0, 128, 0); }
.row:hover > .act, .act:focus-visible { opacity: 1; }
";

fn reveal_config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![REVEAL_SHEET.to_string()],
        ..HtmlConfig::default()
    }
}

fn reveal_page() -> Element {
    rsx! {
        div { id: "row", class: "row",
            onclick: move |_| {},
            div { style: "width: 40px; height: 20px;" }
            button { id: "act", class: "act", onclick: move |_| {}, span { "x" } }
        }
        div { id: "below", class: "row" }
    }
}

/// The modifiers of every node that draws the action's green ground, as the batches left them.
fn actions(modifiers: &std::collections::HashMap<u32, Vec<Modifier>>) -> Vec<Vec<Modifier>> {
    modifiers
        .values()
        .filter(|list| {
            list.iter()
                .any(|m| *m == Modifier::Background(rgb(0, 128, 0)))
        })
        .cloned()
        .collect()
}

/// Applies the modifier records of `bytes`: the slots each node has after the batch.
fn apply_modifiers(modifiers: &mut std::collections::HashMap<u32, Vec<Modifier>>, bytes: &[u8]) {
    for record in decode_batch(bytes).expect("the batch decodes") {
        if let Mutation::SetModifier {
            node_id,
            index,
            modifier,
        } = record
        {
            let list = modifiers.entry(node_id).or_default();
            let index = usize::from(index);
            if list.len() <= index {
                list.resize(index + 1, Modifier::Empty);
            }
            list[index] = modifier;
        }
    }
}

/// A row shows its action while the pointer is on it: `.row:hover > .act` lifts the action's
/// `opacity: 0`, and the renderer is told so in the frame of the pointer event.
#[test]
fn fr34_5_hovering_a_row_shows_its_hidden_child() {
    let mut host = Host::html(reveal_page, reveal_config);
    let mut modifiers = std::collections::HashMap::new();
    let bytes = host.rebuild().unwrap().to_vec();
    apply_modifiers(&mut modifiers, &bytes);
    let root = subscribed(&records(&bytes), 63);
    let hidden = |list: &Vec<Modifier>| list.contains(&Modifier::Alpha(0.0));
    let before = actions(&modifiers);
    assert!(
        before.len() == 1 && hidden(&before[0]),
        "hidden at first: {before:#?}"
    );

    let mut report = |host: &mut Host, kind, x, y| {
        let (batch, _) = host
            .dispatch(HostEvent::new(root.0, root.1, pointer(kind, x, y)))
            .unwrap();
        apply_modifiers(&mut modifiers, batch);
        actions(&modifiers)
    };
    // On the row, beside the action.
    let over = report(&mut host, PointerKind::Move, 5.0, 5.0);
    assert!(
        over.len() == 1 && !hidden(&over[0]),
        "shown on hover: {over:#?}"
    );
    // On the action itself.
    let on = report(&mut host, PointerKind::Move, 50.0, 5.0);
    assert!(
        on.len() == 1 && !hidden(&on[0]),
        "shown under the pointer: {on:#?}"
    );
    // On the next row.
    let off = report(&mut host, PointerKind::Move, 5.0, 25.0);
    assert!(off.len() == 1 && hidden(&off[0]), "hidden again: {off:#?}");
}

/// The styles of a breakpoint row and its icon buttons in an editor's debug view: nothing but
/// the opacity and the picture says whether a button is there.
const ICON_ROW_SHEET: &str = "
* { box-sizing: border-box; }
html, body { margin: 0; padding: 0; }
.tree { overflow: auto; width: 300px; height: 200px; padding: 8px; }
.tn { display: flex; align-items: center; gap: 6px; height: 28px; padding: 0 8px; border-radius: 6px; cursor: pointer; white-space: nowrap; min-width: 0; }
.tn:hover { background: rgb(240, 238, 233); }
.spacer { flex: 1; }
.ib { width: 28px; height: 28px; border: 0; border-radius: 6px; background: none; display: grid; place-items: center; cursor: pointer; flex: none; padding: 0; }
.ib:hover { background: rgb(220, 220, 220); }
.rowbtn { width: 22px; height: 22px; opacity: 0; }
.tn:hover > .rowbtn, .rowbtn:focus-visible { opacity: 1; }
";

/// Names one asset for each icon of the page.
struct RowIcons;

impl ResourceResolver for RowIcons {
    fn resolve(&mut self, url: &str) -> Option<AssetId> {
        match url {
            "icon:edit" => Some(AssetId(9_001)),
            "icon:close" => Some(AssetId(9_002)),
            _ => None,
        }
    }
}

fn icon_row_config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![ICON_ROW_SHEET.to_string()],
        resources: Some(Box::new(RowIcons)),
        ..HtmlConfig::default()
    }
}

fn icon_row_page() -> Element {
    rsx! {
        div { class: "tree", role: "list",
            for line in 0..3 {
                div { key: "{line}", class: "tn", role: "listitem", title: "a.rs:{line}",
                    onclick: move |_| {},
                    span { "a.rs" }
                    div { class: "spacer" }
                    span { "{line}" }
                    button { class: "ib rowbtn", title: "Edit", "aria-label": "Edit",
                        onclick: move |e| e.stop_propagation(),
                        img { src: "icon:edit", width: "16", height: "16" }
                    }
                    button { class: "ib rowbtn", title: "Remove", "aria-label": "Remove",
                        onclick: move |e| e.stop_propagation(),
                        img { src: "icon:close", width: "16", height: "16" }
                    }
                }
            }
        }
    }
}

/// The renderer's tree as the batches leave it.
#[derive(Default, Debug)]
struct Drawn {
    parents: std::collections::HashMap<u32, u32>,
    modifiers: std::collections::HashMap<u32, Vec<Modifier>>,
    pictures: std::collections::BTreeMap<u32, i64>,
}

impl Drawn {
    fn apply(&mut self, bytes: &[u8]) {
        apply_modifiers(&mut self.modifiers, bytes);
        for record in decode_batch(bytes).expect("the batch decodes") {
            match record {
                Mutation::Insert {
                    parent_id, node_id, ..
                }
                | Mutation::Move {
                    parent_id, node_id, ..
                } => {
                    self.parents.insert(node_id, parent_id);
                }
                Mutation::Remove { node_id } => {
                    self.parents.remove(&node_id);
                    self.pictures.remove(&node_id);
                }
                Mutation::SetProp {
                    node_id,
                    property: PropertyKind::Asset,
                    value: PropertyValue::Integer(asset),
                } => {
                    self.pictures.insert(node_id, asset);
                }
                _ => {}
            }
        }
    }

    /// The node's ancestors, itself first.
    fn above(&self, node: u32) -> Vec<u32> {
        let mut path = vec![node];
        while let Some(&parent) = path.last().and_then(|at| self.parents.get(at)) {
            assert!(path.len() < 100, "a cycle above {node}: {path:?}");
            path.push(parent);
        }
        path
    }

    /// Where each visible picture starts, from the top of the page: `(asset, top)`. A picture is
    /// visible when no node above it is fully transparent.
    fn visible(&self) -> Vec<(i64, i32)> {
        let mut seen = Vec::new();
        for (&node, &asset) in &self.pictures {
            let path = self.above(node);
            let list = path
                .iter()
                .filter_map(|at| self.modifiers.get(at))
                .flatten();
            let (mut top, mut hidden) = (0.0, false);
            for modifier in list {
                match modifier {
                    Modifier::Offset { y, .. } => top += y,
                    Modifier::Alpha(alpha) if *alpha <= 0.0 => hidden = true,
                    _ => {}
                }
            }
            if !hidden {
                seen.push((asset, top.round() as i32));
            }
        }
        seen.sort_unstable();
        seen
    }
}

/// The buttons of the row under the pointer show their icons, and no other row's do.
#[test]
fn fr34_5_hovering_a_row_shows_the_icons_of_its_buttons() {
    let mut host = Host::html(icon_row_page, icon_row_config);
    let mut drawn = Drawn::default();
    let bytes = host.rebuild().unwrap().to_vec();
    drawn.apply(&bytes);
    let root = records(&bytes)
        .iter()
        .find_map(|record| match record {
            Record::Int(node, PropertyKind::OnPointer, handler) => Some((*node, *handler as u64)),
            _ => None,
        })
        .expect("a node hears the pointer");
    assert_eq!(drawn.pictures.len(), 6, "two icons in each row: {drawn:#?}");
    assert!(drawn.visible().is_empty(), "hidden at first: {drawn:#?}");

    // Beside the buttons of each row in turn, then on a button, then past the rows. The rows
    // start 8 px down and are 28 px high; an icon starts 6 px into its row.
    for (x, y, row) in [
        (20.0, 20.0, Some(0)),
        (20.0, 48.0, Some(1)),
        (20.0, 76.0, Some(2)),
        (270.0, 48.0, Some(1)),
        (20.0, 150.0, None),
    ] {
        let (batch, _) = host
            .dispatch(HostEvent::new(
                root.0,
                root.1,
                pointer(PointerKind::Move, x, y),
            ))
            .unwrap();
        let batch = batch.to_vec();
        drawn.apply(&batch);
        let wanted: Vec<(i64, i32)> = row
            .map(|row| 8 + 28 * row + 6)
            .map(|top| vec![(9_001, top), (9_002, top)])
            .unwrap_or_default();
        assert_eq!(
            drawn.visible(),
            wanted,
            "the pointer at {x}, {y}: {drawn:#?}"
        );
    }
}
