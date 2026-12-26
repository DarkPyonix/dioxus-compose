//! A page in an `HtmlView` shows what `:hover` changes when nothing but the pointer moves.
//!
//! The renderer here draws a frame only when the Host asked for one, as a window at rest does.
//! A test that draws frames unasked would hide a change nobody asked a frame for, and one that
//! only counts the requests would miss a frame that was asked for and changed nothing.

use std::collections::HashMap;
use std::ffi::c_int;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use compose_rust::Host;
use compose_rust::runtime::Composable;
use dioxus_compose::boundary::{RendererApi, install_renderer_api};
use dioxus_compose::html::HtmlConfig;
use dioxus_compose::measure::{MeasureResult, RESULT_OK};
use dioxus_compose::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{
    Color, EventPayload, Modifier, Paint, PointerKind, PointerType, PropertyKind, WheelDeltaMode,
};
use dioxus_compose::{DioxusView, composition_runtime};

/// The frames the Host asked for and has not been given. One count for the process, as there is
/// one renderer in it, so the tests take turns.
static ASKED: AtomicUsize = AtomicUsize::new(0);
static TURN: Mutex<()> = Mutex::new(());

/// Frames a page may take to come to rest before the test calls it one that never does.
const FRAMES_TO_REST: usize = 20;

extern "C" fn never_run() -> c_int {
    0
}

extern "C" fn frame_asked() {
    ASKED.fetch_add(1, Ordering::SeqCst);
}

/// A renderer that says every node is 300 by 100.
unsafe extern "C" fn measure_every_node(
    _requests: *const u8,
    _length: u32,
    count: u32,
    results: *mut MeasureResult,
) -> i32 {
    for index in 0..count as usize {
        // SAFETY: the caller hands room for `count` results.
        unsafe {
            results.add(index).write(MeasureResult {
                width: 300.0,
                height: 100.0,
                status: RESULT_OK,
                ..MeasureResult::default()
            });
        }
    }
    0
}

mod page {
    use dioxus_compose::html::prelude::*;

    pub fn app() -> Element {
        rsx! {
            div { class: "row", onclick: move |_| {},
                div { style: "width: 40px; height: 20px" }
                button { class: "act", onclick: move |_| {}, span { "x" } }
            }
        }
    }
}

const SHEET: &str = "
html, body { margin: 0; padding: 0; }
.row { display: flex; width: 100px; height: 20px; }
.row:hover { background-color: rgb(255, 0, 0); }
.act { width: 20px; height: 20px; opacity: 0; background-color: rgb(0, 128, 0); }
.row:hover > .act { opacity: 1; }
";

const ON_THE_ROW: (f32, f32) = (5.0, 10.0);
const PAST_THE_ROW: (f32, f32) = (200.0, 10.0);

fn config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![SHEET.to_string()],
        ..HtmlConfig::default()
    }
}

/// The page in a tree of widgets.
fn screen() -> Element {
    rsx! {
        HtmlView { app: page::app, config: Some(config as fn() -> HtmlConfig), fill_max_height: true }
    }
}

/// The page in a Dioxus tree of a composition, as an application with several windows has it.
#[Composable]
fn shell() {
    DioxusView(screen, compose_rust::ui::Modifier.fill_max_size());
}

/// The page as the renderer holds it: each node's modifiers and whole-number properties.
struct App {
    host: Host,
    modifiers: HashMap<u32, Vec<Modifier>>,
    numbers: Vec<(u32, PropertyKind, i64)>,
}

impl App {
    fn open(make: impl FnOnce() -> Host) -> Self {
        let _ = install_renderer_api(RendererApi {
            run: never_run,
            request_frame: frame_asked,
            measure: measure_every_node,
        });
        let mut host = make();
        let first = host.rebuild().expect("the page is built").to_vec();
        let mut app = Self {
            host,
            modifiers: HashMap::new(),
            numbers: Vec::new(),
        };
        app.apply(&first);
        // The renderer draws the window once whether or not the Host asks.
        app.frame();
        app.rest();
        app
    }

    fn frame(&mut self) {
        ASKED.store(0, Ordering::SeqCst);
        let batch = self.host.render_frame(0).expect("the frame is drawn");
        let batch = batch.to_vec();
        self.apply(&batch);
    }

    /// Draws the frames the Host asks for, and no other, until it asks for none.
    #[track_caller]
    fn rest(&mut self) {
        for _ in 0..FRAMES_TO_REST {
            if ASKED.load(Ordering::SeqCst) == 0 {
                return;
            }
            self.frame();
        }
        panic!("the page still asks for frames after {FRAMES_TO_REST} of them");
    }

    fn apply(&mut self, bytes: &[u8]) {
        for record in decode_batch(bytes).expect("the batch decodes") {
            match record {
                Mutation::SetModifier {
                    node_id,
                    index,
                    modifier,
                } => {
                    let list = self.modifiers.entry(node_id).or_default();
                    let index = usize::from(index);
                    if list.len() <= index {
                        list.resize(index + 1, Modifier::Empty);
                    }
                    list[index] = modifier;
                }
                Mutation::SetProp {
                    node_id,
                    property,
                    value: PropertyValue::Integer(value),
                } => {
                    self.numbers
                        .retain(|(node, given, _)| (*node, *given) != (node_id, property));
                    self.numbers.push((node_id, property, value));
                }
                _ => {}
            }
        }
    }

    /// The one node with `property`, and the handler it names.
    #[track_caller]
    fn listener(&self, property: PropertyKind) -> (u32, u64) {
        let found: Vec<(u32, u64)> = self
            .numbers
            .iter()
            .filter(|(_, given, _)| *given == property)
            .map(|(node, _, handler)| (*node, *handler as u64))
            .collect();
        assert_eq!(found.len(), 1, "one node has {property:?}: {found:?}");
        found[0]
    }

    fn send(&mut self, (node, handler): (u32, u64), payload: EventPayload<'static>) {
        let (batch, _) = self
            .host
            .dispatch(HostEvent::new(node, handler, payload))
            .expect("the event is dispatched");
        let batch = batch.to_vec();
        self.apply(&batch);
    }

    /// What the page's root hears of the pointer.
    fn move_to(&mut self, (x, y): (f32, f32)) {
        let root = self.listener(PropertyKind::OnPointer);
        self.send(
            root,
            EventPayload::Pointer {
                kind: PointerKind::Move,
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
            },
        );
    }

    /// Whether the row's button is drawn.
    #[track_caller]
    fn button_shows(&self) -> bool {
        let green = Modifier::Background(Paint::Literal(Color::argb(0xff00_8000)));
        let found: Vec<&Vec<Modifier>> = self
            .modifiers
            .values()
            .filter(|list| list.contains(&green))
            .collect();
        assert_eq!(found.len(), 1, "the button is one node: {found:#?}");
        !found[0].contains(&Modifier::Alpha(0.0))
    }

    #[track_caller]
    fn row_answers_the_pointer(&mut self) {
        for round in 0..2 {
            self.move_to(ON_THE_ROW);
            self.rest();
            assert!(self.button_shows(), "round {round}: shown on hover");
            self.move_to(PAST_THE_ROW);
            self.rest();
            assert!(!self.button_shows(), "round {round}: hidden again");
        }
    }
}

/// The baseline: a page that is the whole window.
#[test]
fn fr34_5_hover_shows_with_no_other_update_in_a_page_that_is_the_window() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    App::open(|| Host::new(dioxus_compose::html::runtime_for(page::app, config)))
        .row_answers_the_pointer();
}

#[test]
fn fr34_5_hover_shows_with_no_other_update_in_an_html_view() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    App::open(|| Host::new(dioxus_compose::runtime_for(screen))).row_answers_the_pointer();
}

#[test]
fn fr34_5_hover_shows_with_no_other_update_in_an_html_view_in_a_composition() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    App::open(|| Host::new(composition_runtime(shell))).row_answers_the_pointer();
}
