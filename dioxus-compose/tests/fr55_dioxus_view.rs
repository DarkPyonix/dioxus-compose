//! A Dioxus tree inside a compose-rust composition: the composition is written with
//! `#[Composable]` and launched with `composition_runtime`, and `DioxusView` holds a Dioxus
//! app in a box of it, in the same Host and the same batch.

use std::cell::RefCell;
use std::ffi::c_int;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use compose_rust::runtime::{Composable, MutableState, mutable_state_of, remember};
use dioxus_compose::boundary::{RendererApi, install_renderer_api};
use dioxus_compose::measure::{MEASURE_RECORD_LEN, MeasureResult, RESULT_OK};
use dioxus_compose::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{EventPayload, Modifier as Mod, PropertyKind, WidgetKind};
use dioxus_compose::window::reset_window_size;
use dioxus_compose::{DioxusView, composition_runtime};

/// Where the nodes of Dioxus trees in a composition start, and where the widget trees of
/// HTML pages start, which is where the Dioxus trees' range ends.
const TREE_NODES: std::ops::Range<u32> = 0x2000_0000..0x4000_0000;
/// Where the handlers of Dioxus trees in a composition start.
const TREE_HANDLERS: u64 = 1 << 56;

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

/// One test at a time. What a worker thread asks for waits in one queue for the whole
/// process, which has one Host in an application, so a test drawing a frame beside another
/// could take that test's request into its own batch.
static TURN: Mutex<()> = Mutex::new(());

thread_local! {
    /// Held until the test's thread ends.
    static MY_TURN: MutexGuard<'static, ()> =
        TURN.lock().unwrap_or_else(PoisonError::into_inner);
}

fn install() {
    MY_TURN.with(|_| {});
    let _ = install_renderer_api(RendererApi {
        run: never_run,
        request_frame: no_frames,
        measure: measure_every_node,
    });
    reset_window_size();
}

fn texts<'a>(mutations: &'a [Mutation<'a>]) -> Vec<(u32, &'a str)> {
    mutations
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id,
                property: PropertyKind::Text,
                value: PropertyValue::String(text),
            } => Some((*node_id, *text)),
            _ => None,
        })
        .collect()
}

/// The click handlers in a batch, as `(node, handler)`.
fn clicks(mutations: &[Mutation<'_>]) -> Vec<(u32, u64)> {
    mutations
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id,
                property: PropertyKind::OnClick,
                value: PropertyValue::Integer(handler),
            } => Some((*node_id, *handler as u64)),
            _ => None,
        })
        .collect()
}

/// The node the composition asked to have measured: the `DioxusView`'s box.
fn observed_box(mutations: &[Mutation<'_>]) -> Option<u32> {
    mutations.iter().find_map(|mutation| match mutation {
        Mutation::SetModifier {
            node_id,
            modifier: Mod::ObserveSize { .. },
            ..
        } if !TREE_NODES.contains(node_id) => Some(*node_id),
        _ => None,
    })
}

fn window_nodes(mutations: &[Mutation<'_>]) -> Vec<u32> {
    mutations
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::Create {
                node_id,
                widget: WidgetKind::Window,
            } => Some(*node_id),
            _ => None,
        })
        .collect()
}

fn resize(width_dp: f32, height_dp: f32) -> EventPayload<'static> {
    EventPayload::WindowSizeChanged {
        width_dp,
        height_dp,
        class: WindowSizeClass::from_width_dp(width_dp),
        height_class: WindowHeightClass::from_height_dp(height_dp),
        safe_area_leading: 0.0,
        safe_area_top: 0.0,
        safe_area_trailing: 0.0,
        safe_area_bottom: 0.0,
    }
}

mod one_tree {
    use super::*;

    pub static COMPOSED: AtomicUsize = AtomicUsize::new(0);

    pub fn counter() -> Element {
        let mut count = use_signal(|| 0_i32);
        rsx! {
            Column {
                Text { text: "n: {count}" }
                Button { text: "bump", on_click: move |_| count += 1 }
            }
        }
    }

    #[Composable]
    pub fn one_tree_shell() {
        // The `ui` macros call by bare name, and the prelude has widgets of the same names.
        use compose_rust::ui::{Column, Text};
        COMPOSED.fetch_add(1, Ordering::SeqCst);
        compose_rust::ui::Column!({
            compose_rust::ui::Text!("shell");
            DioxusView(counter, compose_rust::ui::Modifier.fill_max_width());
        });
    }
}

#[test]
fn fr55_dioxus_tree_renders_and_handles_events_under_a_composable() {
    install();
    let mut host = compose_rust::Host::new(composition_runtime(one_tree::one_tree_shell));
    let first = decode_batch(host.rebuild().unwrap()).unwrap();

    let host_box = observed_box(&first).expect("the DioxusView's box is not measured");
    let root = first
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::Insert {
                parent_id, node_id, ..
            } if *parent_id == host_box => Some(*node_id),
            _ => None,
        })
        .expect("the Dioxus tree was not inserted under the DioxusView's box");
    assert!(
        TREE_NODES.contains(&root),
        "the tree's root {root:#x} is not in the tree's own range",
    );
    let texts_first = texts(&first);
    assert!(
        texts_first.iter().any(|(_, text)| *text == "shell"),
        "the composition around the tree was not written: {texts_first:?}",
    );
    assert!(
        texts_first
            .iter()
            .any(|(node, text)| *text == "n: 0" && TREE_NODES.contains(node)),
        "the tree's text was not written in its range: {texts_first:?}",
    );

    let (button, handler) = clicks(&first)
        .into_iter()
        .find(|(_, handler)| *handler >= TREE_HANDLERS)
        .expect("the tree's button has no click handler in the tree's range");
    let composed_before = one_tree::COMPOSED.load(Ordering::SeqCst);
    let (batch, _) = host
        .dispatch(HostEvent::new(button, handler, EventPayload::Clicked))
        .unwrap();
    let after = decode_batch(batch).unwrap();
    assert!(
        texts(&after).iter().any(|(_, text)| *text == "n: 1"),
        "the click did not reach the tree's handler: {after:?}",
    );
    assert_eq!(
        one_tree::COMPOSED.load(Ordering::SeqCst),
        composed_before,
        "a change inside the tree recomposed the composition around it",
    );
    assert!(
        after.iter().all(|mutation| match mutation {
            Mutation::SetProp { node_id, .. } | Mutation::SetModifier { node_id, .. } =>
                TREE_NODES.contains(node_id),
            _ => true,
        }),
        "the click wrote to nodes outside the tree: {after:?}",
    );
}

mod two_windows {
    use super::*;

    pub fn sized() -> Element {
        let size = use_window_size();
        let window = current_window().id();
        rsx! {
            Text { text: "w{window}: {size.width_dp}" }
        }
    }

    #[Composable]
    pub fn two_windows_shell() {
        // The `ui` macros call by bare name, and the prelude has widgets of the same names.
        use compose_rust::ui::{Text, Window};
        compose_rust::ui::Window!(|| {}, title = "Main", {
            compose_rust::ui::Text!("main");
        });
        compose_rust::ui::Window!(|| {}, title = "Editor", {
            DioxusView(sized, compose_rust::ui::Modifier.fill_max_width());
        });
    }
}

#[test]
fn fr55_dioxus_tree_reads_the_window_it_is_in() {
    install();
    let mut host = compose_rust::Host::new(composition_runtime(two_windows::two_windows_shell));
    host.set_window(dioxus_compose::schema::Window::new().with_windows());
    let first = decode_batch(host.rebuild().unwrap()).unwrap();
    let windows = window_nodes(&first);
    assert_eq!(windows.len(), 2, "the composition opens two windows");
    let (main, editor) = (windows[0], windows[1]);
    assert!(
        texts(&first)
            .iter()
            .any(|(_, text)| *text == format!("w{editor}: 0")),
        "the tree does not name the window it is in: {:?}",
        texts(&first),
    );

    let (batch, _) = host
        .dispatch(HostEvent::new(main, 0, resize(1200.0, 800.0)))
        .unwrap();
    let after_main = decode_batch(batch).unwrap();
    assert!(
        texts(&after_main)
            .iter()
            .all(|(node, _)| !TREE_NODES.contains(node)),
        "the tree woke for the other window's size: {after_main:?}",
    );

    let (batch, _) = host
        .dispatch(HostEvent::new(editor, 0, resize(1000.0, 700.0)))
        .unwrap();
    let after_editor = decode_batch(batch).unwrap();
    assert!(
        texts(&after_editor)
            .iter()
            .any(|(_, text)| *text == format!("w{editor}: 1000")),
        "the tree did not read its own window's size: {after_editor:?}",
    );
}

mod closing {
    use super::*;

    pub static DROPPED: AtomicUsize = AtomicUsize::new(0);
    pub static BUILT: AtomicUsize = AtomicUsize::new(0);

    thread_local! {
        pub static OPEN: RefCell<Option<MutableState<bool>>> = const { RefCell::new(None) };
    }

    pub fn editor() -> Element {
        use_hook(|| BUILT.fetch_add(1, Ordering::SeqCst));
        dioxus_core::use_drop(|| {
            DROPPED.fetch_add(1, Ordering::SeqCst);
        });
        rsx! {
            Text { text: "editor" }
        }
    }

    #[Composable]
    pub fn closing_shell() {
        // The `ui` macros call by bare name, and the prelude has widgets of the same names.
        use compose_rust::ui::{Button, Window};
        let open = remember(|| mutable_state_of(true));
        OPEN.with(|slot| *slot.borrow_mut() = Some(open));
        compose_rust::ui::Window!(|| {}, title = "Main", {
            compose_rust::ui::Button!("open", move || open.set(true));
        });
        if open.get() {
            compose_rust::ui::Window!(move || open.set(false), title = "Editor", {
                DioxusView(editor, compose_rust::ui::Modifier.fill_max_width());
            });
        }
    }
}

#[test]
fn fr55_closing_the_window_frees_the_dioxus_tree() {
    install();
    let mut host = compose_rust::Host::new(composition_runtime(closing::closing_shell));
    host.set_window(dioxus_compose::schema::Window::new().with_windows());
    let first = decode_batch(host.rebuild().unwrap()).unwrap();
    let windows = window_nodes(&first);
    let editor = windows[1];
    let first_root = first
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::Insert { node_id, .. } if TREE_NODES.contains(node_id) => Some(*node_id),
            _ => None,
        })
        .expect("the editor's tree was not inserted");
    let close = first
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id,
                property: PropertyKind::OnWindowCloseRequested,
                value: PropertyValue::Integer(handler),
            } if *node_id == editor => Some(*handler as u64),
            _ => None,
        })
        .expect("the editor window has no close handler");
    let (open_button, open_handler) = clicks(&first)[0];
    assert_eq!(closing::BUILT.load(Ordering::SeqCst), 1);

    let (batch, _) = host
        .dispatch(HostEvent::new(
            editor,
            close,
            EventPayload::WindowCloseRequested,
        ))
        .unwrap();
    let closed = decode_batch(batch).unwrap();
    assert!(
        closed.contains(&Mutation::Remove { node_id: editor }),
        "the editor window was not removed: {closed:?}",
    );
    // Effects that leave run when the frame that removed them ends.
    let _ = host.render_frame(0).unwrap();
    assert_eq!(
        closing::DROPPED.load(Ordering::SeqCst),
        1,
        "the editor's tree was not dropped with its window",
    );

    let (batch, _) = host
        .dispatch(HostEvent::new(
            open_button,
            open_handler,
            EventPayload::Clicked,
        ))
        .unwrap();
    let reopened = decode_batch(batch).unwrap();
    assert_eq!(
        closing::BUILT.load(Ordering::SeqCst),
        2,
        "opening the window again did not build a new tree",
    );
    assert!(
        reopened.iter().any(|mutation| matches!(
            mutation,
            Mutation::Insert { node_id, .. } if TREE_NODES.contains(node_id)
        )),
        "the new tree was not inserted: {reopened:?}",
    );
    let _ = first_root;
}

mod html_inside {
    use super::*;

    thread_local! {
        pub static LOG: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    }

    pub mod page {
        use super::LOG;
        use dioxus_compose::html::prelude::*;

        pub fn app() -> Element {
            rsx! {
                div {
                    style: "width: 200px; height: 40px",
                    onclick: move |_| LOG.with(|log| log.borrow_mut().push("page")),
                    "go"
                }
            }
        }
    }

    pub fn tree() -> Element {
        rsx! {
            Column {
                HtmlView { app: page::app, height: 200.0 }
            }
        }
    }

    #[Composable]
    pub fn html_inside_shell() {
        DioxusView(tree, compose_rust::ui::Modifier.fill_max_width());
    }
}

#[test]
fn fr55_html_view_works_inside_a_dioxus_tree() {
    install();
    html_inside::LOG.with(|log| log.borrow_mut().clear());
    let mut host = compose_rust::Host::new(composition_runtime(html_inside::html_inside_shell));
    let mut mutations = decode_batch(host.rebuild().unwrap()).unwrap();
    // The page is laid out once its box has a size, which takes a frame or two.
    let mut click = None;
    for _ in 0..4 {
        click = mutations.iter().find_map(|mutation| match mutation {
            Mutation::SetModifier {
                node_id,
                modifier: Mod::Clickable { handler_id },
                ..
            } if (1 << 40..1 << 48).contains(handler_id) => Some((*node_id, *handler_id)),
            _ => None,
        });
        if click.is_some() {
            break;
        }
        mutations = decode_batch(host.render_frame(0).unwrap()).unwrap();
    }
    let (node, handler) = click.expect("the page inside the tree drew no clickable box");
    host.dispatch(HostEvent::new(node, handler, EventPayload::Clicked))
        .unwrap();
    assert_eq!(
        html_inside::LOG.with(|log| log.borrow().clone()),
        vec!["page"],
        "a click on the page inside the tree did not reach its handler",
    );
}

mod plain {
    use super::*;

    #[Composable]
    pub fn plain_shell() {
        // The `ui` macros call by bare name, and the prelude has widgets of the same names.
        use compose_rust::ui::{Column, Text};
        compose_rust::ui::Column!({
            compose_rust::ui::Text!("plain");
        });
    }
}

#[test]
fn fr55_composable_app_without_dioxus_view_unchanged() {
    install();
    let mut plain =
        compose_rust::Host::new(compose_rust::runtime::recomposer_for(plain::plain_shell));
    let expected = plain.rebuild().unwrap().to_vec();
    let mut wrapped = compose_rust::Host::new(composition_runtime(plain::plain_shell));
    let actual = wrapped.rebuild().unwrap().to_vec();
    assert_eq!(
        actual, expected,
        "a composition with no DioxusView wrote different bytes under the composition runtime",
    );
}

mod two_pages {
    use super::*;

    thread_local! {
        /// The window each page named, as it drew and as its click handler ran.
        pub static DREW: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        pub static CLICKED: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    }

    pub mod page {
        use super::{CLICKED, DREW};
        use dioxus_compose::html::prelude::*;

        pub fn app() -> Element {
            let window = dioxus_compose::current_window().id();
            DREW.with(|drew| drew.borrow_mut().push(window));
            rsx! {
                div {
                    style: "width: 200px; height: 40px",
                    onclick: move |_| {
                        let window = dioxus_compose::current_window().id();
                        CLICKED.with(|clicked| clicked.borrow_mut().push(window));
                    },
                    "go"
                }
            }
        }
    }

    pub fn tree() -> Element {
        rsx! {
            Column {
                HtmlView { app: page::app, height: 200.0 }
            }
        }
    }

    #[Composable]
    pub fn two_pages_shell() {
        // The `ui` macros call by bare name, and the prelude has widgets of the same names.
        use compose_rust::ui::Window;
        compose_rust::ui::Window!(|| {}, title = "First", {
            DioxusView(tree, compose_rust::ui::Modifier.fill_max_width());
        });
        compose_rust::ui::Window!(|| {}, title = "Second", {
            DioxusView(tree, compose_rust::ui::Modifier.fill_max_width());
        });
    }
}

/// Two windows each hold a Dioxus tree with an HTML page in it, as two editor windows of one
/// application do. Each page, as it draws and in its handlers, is in its own window.
#[test]
fn fr55_html_view_inside_a_dioxus_tree_reads_the_window_it_is_in() {
    install();
    two_pages::DREW.with(|drew| drew.borrow_mut().clear());
    two_pages::CLICKED.with(|clicked| clicked.borrow_mut().clear());
    let mut host = compose_rust::Host::new(composition_runtime(two_pages::two_pages_shell));
    host.set_window(dioxus_compose::schema::Window::new().with_windows());
    let mut mutations = decode_batch(host.rebuild().unwrap()).unwrap();
    let windows = window_nodes(&mutations);
    assert_eq!(windows.len(), 2, "the composition opens two windows");
    let mut both: Vec<u32> = windows.clone();
    both.sort_unstable();

    let mut seen_clicks: Vec<(u32, u64)> = Vec::new();
    for _ in 0..6 {
        for mutation in &mutations {
            if let Mutation::SetModifier {
                node_id,
                modifier: Mod::Clickable { handler_id },
                ..
            } = mutation
                && (1 << 40..1 << 48).contains(handler_id)
                && !seen_clicks.iter().any(|(_, h)| h == handler_id)
            {
                seen_clicks.push((*node_id, *handler_id));
            }
        }
        if seen_clicks.len() == 2 {
            break;
        }
        mutations = decode_batch(host.render_frame(0).unwrap()).unwrap();
    }

    let mut drew = two_pages::DREW.with(|drew| drew.borrow().clone());
    drew.sort_unstable();
    drew.dedup();
    assert_eq!(drew, both, "each page must draw in its own window");

    assert_eq!(seen_clicks.len(), 2, "both pages draw a clickable box");
    for (node, handler) in seen_clicks {
        host.dispatch(HostEvent::new(node, handler, EventPayload::Clicked))
            .unwrap();
    }
    let mut clicked = two_pages::CLICKED.with(|clicked| clicked.borrow().clone());
    clicked.sort_unstable();
    assert_eq!(
        clicked, both,
        "each page's handler must run in its own window"
    );
}

mod callbacks {
    use super::*;

    thread_local! {
        /// The window each clipboard answer ran in.
        pub static ANSWERED: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        pub static SECOND_OPEN: RefCell<Option<MutableState<bool>>> = const { RefCell::new(None) };
    }

    pub fn reader() -> Element {
        rsx! {
            Button {
                text: "paste",
                on_click: move |_| {
                    compose_rust::clipboard::read_text(|_| {
                        let window = dioxus_compose::current_window().id();
                        ANSWERED.with(|answered| answered.borrow_mut().push(window));
                    });
                },
            }
        }
    }

    #[Composable]
    pub fn two_readers_shell() {
        // The `ui` macros call by bare name, and the prelude has widgets of the same names.
        use compose_rust::ui::Window;
        let second = remember(|| mutable_state_of(true));
        SECOND_OPEN.with(|slot| *slot.borrow_mut() = Some(second));
        compose_rust::ui::Window!(|| {}, title = "First", {
            DioxusView(reader, compose_rust::ui::Modifier.fill_max_width());
        });
        if second.get() {
            compose_rust::ui::Window!(move || second.set(false), title = "Second", {
                DioxusView(reader, compose_rust::ui::Modifier.fill_max_width());
            });
        }
    }
}

/// Clicks `button` and answers the clipboard read it asks for, as the renderer does.
fn click_and_answer(host: &mut compose_rust::Host, button: (u32, u64)) {
    let request = click_and_take_request(host, button);
    answer(host, request);
}

fn click_and_take_request(host: &mut compose_rust::Host, (node, handler): (u32, u64)) -> u32 {
    let (batch, _) = host
        .dispatch(HostEvent::new(node, handler, EventPayload::Clicked))
        .unwrap();
    decode_batch(batch)
        .unwrap()
        .into_iter()
        .find_map(|mutation| match mutation {
            Mutation::ReadClipboard { request } => Some(request),
            _ => None,
        })
        .expect("the click asked for no clipboard read")
}

fn answer(host: &mut compose_rust::Host, request: u32) {
    host.dispatch(HostEvent::new(
        0,
        0,
        EventPayload::ClipboardText {
            request,
            status: 1,
            len: 2,
            text: "hi",
        },
    ))
    .unwrap();
}

/// A callback the Host answers later (here a clipboard read) runs in the tree that asked for
/// it, so it names that tree's window; one whose window has closed runs nowhere.
#[test]
fn fr55_a_host_answer_runs_in_the_tree_that_asked() {
    install();
    callbacks::ANSWERED.with(|answered| answered.borrow_mut().clear());
    let mut host = compose_rust::Host::new(composition_runtime(callbacks::two_readers_shell));
    host.set_window(dioxus_compose::schema::Window::new().with_windows());
    let first = decode_batch(host.rebuild().unwrap()).unwrap();
    let windows = window_nodes(&first);
    assert_eq!(windows.len(), 2, "the composition opens two windows");
    let mut buttons: Vec<(u32, u64)> = clicks(&first)
        .into_iter()
        .filter(|(node, _)| TREE_NODES.contains(node))
        .collect();
    // The first window's tree takes the first id range.
    buttons.sort_unstable();
    assert_eq!(buttons.len(), 2, "each tree draws its button");

    click_and_answer(&mut host, buttons[1]);
    click_and_answer(&mut host, buttons[0]);
    assert_eq!(
        callbacks::ANSWERED.with(|answered| answered.borrow().clone()),
        vec![windows[1], windows[0]],
        "each answer must run in the window of the tree that asked",
    );

    // The second window closes before its answer arrives: the answer runs nowhere.
    callbacks::ANSWERED.with(|answered| answered.borrow_mut().clear());
    let request = click_and_take_request(&mut host, buttons[1]);
    callbacks::SECOND_OPEN.with(|slot| slot.borrow().unwrap().set(false));
    let _ = host.render_frame(0).unwrap();
    answer(&mut host, request);
    assert!(
        callbacks::ANSWERED.with(|answered| answered.borrow().is_empty()),
        "an answer for a closed window's tree ran somewhere else",
    );
}

mod positions {
    use super::*;

    thread_local! {
        /// The window each position answer ran in.
        pub static ANSWERED: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        pub static SECOND_OPEN: RefCell<Option<MutableState<bool>>> = const { RefCell::new(None) };
    }

    pub fn asker() -> Element {
        let handle = use_code_editor();
        rsx! {
            Column {
                CodeEditor { text: "let a = 1;\n", handle }
                Button {
                    text: "where",
                    on_click: move |_| {
                        handle.query_position_rect(compose_rust::code::Position::new(0, 4), |_| {
                            let window = dioxus_compose::current_window().id();
                            ANSWERED.with(|answered| answered.borrow_mut().push(window));
                        });
                    },
                }
            }
        }
    }

    #[Composable]
    pub fn two_askers_shell() {
        // The `ui` macros call by bare name, and the prelude has widgets of the same names.
        use compose_rust::ui::Window;
        let second = remember(|| mutable_state_of(true));
        SECOND_OPEN.with(|slot| *slot.borrow_mut() = Some(second));
        compose_rust::ui::Window!(|| {}, title = "First", {
            DioxusView(asker, compose_rust::ui::Modifier.fill_max_width());
        });
        if second.get() {
            compose_rust::ui::Window!(move || second.set(false), title = "Second", {
                DioxusView(asker, compose_rust::ui::Modifier.fill_max_width());
            });
        }
    }
}

/// Clicks `button` and returns the editor and the number of the position query it asks.
fn click_and_take_query(host: &mut compose_rust::Host, (node, handler): (u32, u64)) -> (u32, u32) {
    let (batch, _) = host
        .dispatch(HostEvent::new(node, handler, EventPayload::Clicked))
        .unwrap();
    decode_batch(batch)
        .unwrap()
        .into_iter()
        .find_map(|mutation| match mutation {
            Mutation::QueryPositionRect {
                node_id, request, ..
            } => Some((node_id, request)),
            _ => None,
        })
        .expect("the click asked for no position")
}

fn answer_query(host: &mut compose_rust::Host, (editor, request): (u32, u32)) {
    let rect = compose_rust::code::CodeRect::new(10.0, 20.0, 2.0, 20.0);
    host.dispatch(HostEvent::new(
        editor,
        0,
        EventPayload::PositionRect {
            request,
            rect: Some(rect),
        },
    ))
    .unwrap();
}

/// The answer to a code editor's position query runs in the tree that asked, as every other
/// answer of the Host does, although the query is numbered after the tree has been drawn.
#[test]
fn fr55_a_position_answer_runs_in_the_tree_that_asked() {
    install();
    positions::ANSWERED.with(|answered| answered.borrow_mut().clear());
    let mut host = compose_rust::Host::new(composition_runtime(positions::two_askers_shell));
    host.set_window(dioxus_compose::schema::Window::new().with_windows());
    let first = decode_batch(host.rebuild().unwrap()).unwrap();
    let windows = window_nodes(&first);
    assert_eq!(windows.len(), 2, "the composition opens two windows");
    let mut buttons: Vec<(u32, u64)> = clicks(&first)
        .into_iter()
        .filter(|(node, _)| TREE_NODES.contains(node))
        .collect();
    // The first window's tree takes the first id range.
    buttons.sort_unstable();
    assert_eq!(buttons.len(), 2, "each tree draws its button");

    for button in [buttons[1], buttons[0]] {
        let query = click_and_take_query(&mut host, button);
        answer_query(&mut host, query);
    }
    assert_eq!(
        positions::ANSWERED.with(|answered| answered.borrow().clone()),
        vec![windows[1], windows[0]],
        "each answer must run in the window of the tree that asked",
    );

    // The second window closes before its answer arrives: the answer runs nowhere.
    positions::ANSWERED.with(|answered| answered.borrow_mut().clear());
    let query = click_and_take_query(&mut host, buttons[1]);
    positions::SECOND_OPEN.with(|slot| slot.borrow().unwrap().set(false));
    let _ = host.render_frame(0).unwrap();
    answer_query(&mut host, query);
    assert!(
        positions::ANSWERED.with(|answered| answered.borrow().is_empty()),
        "an answer for a closed window's tree ran somewhere else",
    );
}

/// A callback a worker thread registers (a file dialog asked for through `FileDialogSender`)
/// belongs to no tree, because a worker is in none. With two windows open its answer runs in
/// the composition alone: never inside a Dioxus tree, and so never in the first window's.
#[test]
fn fr55_a_worker_answer_runs_in_no_tree() {
    /// For each answer: whether a Dioxus runtime was current when it ran.
    static IN_A_TREE: Mutex<Vec<bool>> = Mutex::new(Vec::new());

    install();
    IN_A_TREE.lock().unwrap().clear();
    let mut host = compose_rust::Host::new(composition_runtime(callbacks::two_readers_shell));
    host.set_window(dioxus_compose::schema::Window::new().with_windows());
    let first = decode_batch(host.rebuild().unwrap()).unwrap();
    assert_eq!(
        window_nodes(&first).len(),
        2,
        "the composition opens two windows"
    );

    std::thread::spawn(|| {
        compose_rust::FileDialogSender::new().show(compose_rust::FileDialog::open_file(), |_| {
            let in_a_tree = dioxus_core::Runtime::try_current().is_some();
            IN_A_TREE.lock().unwrap().push(in_a_tree);
        });
    })
    .join()
    .unwrap();
    let request = decode_batch(host.render_frame(0).unwrap())
        .unwrap()
        .into_iter()
        .find_map(|mutation| match mutation {
            Mutation::ShowFileDialog { request, .. } => Some(request),
            _ => None,
        })
        .expect("the worker's dialog reaches the next batch");

    host.dispatch(HostEvent::new(
        0,
        0,
        EventPayload::FileDialogResult {
            request,
            status: dioxus_compose::schema::FileDialogStatus::Cancelled,
            filter: u32::MAX,
            paths: "",
        },
    ))
    .unwrap();
    assert_eq!(
        *IN_A_TREE.lock().unwrap(),
        vec![false],
        "the worker's answer runs once, in the composition and in no Dioxus tree",
    );
}
