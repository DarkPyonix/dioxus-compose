//! A row's hidden button shows on hover after a press in a code editor on the same page. The
//! editor is a widget tree of its own, and the press moves the focus into it.

use std::collections::HashMap;
use std::ffi::c_int;

use dioxus_compose::Host;
use dioxus_compose::boundary::{RendererApi, install_renderer_api};
use dioxus_compose::html::HtmlConfig;
use dioxus_compose::measure::{MeasureResult, RESULT_OK};
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{
    Color, EventPayload, Modifier, Paint, PointerKind, PointerType, PropertyKind, WheelDeltaMode,
};

extern "C" fn never_run() -> c_int {
    0
}

extern "C" fn no_frames() {}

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

mod editor {
    use dioxus_compose::prelude::*;

    pub fn app() -> Element {
        let mut focused = use_signal(|| false);
        rsx! {
            CodeEditor {
                text: "let a = 1;\n",
                pointer_kinds: Some(PointerKinds::DOWN),
                on_code_pointer: move |_| {},
                on_editor_focus_change: move |now| focused.set(now),
            }
        }
    }
}

mod page {
    use super::editor;
    use dioxus_compose::html::prelude::*;

    pub fn app() -> Element {
        rsx! {
            div { style: "width: 300px; height: 100px",
                WidgetView { app: editor::app, style: "display: block; width: 300px; height: 100px" }
            }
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
.row:hover > .act, .act:focus-visible { opacity: 1; }
";

const IN_THE_EDITOR: (f32, f32) = (120.0, 30.0);
const ON_THE_ROW: (f32, f32) = (5.0, 110.0);
const PAST_THE_ROW: (f32, f32) = (200.0, 110.0);

/// The page as the renderer holds it: each node's modifiers and whole-number properties.
struct App {
    host: Host,
    modifiers: HashMap<u32, Vec<Modifier>>,
    numbers: Vec<(u32, PropertyKind, i64)>,
}

impl App {
    fn open() -> Self {
        let _ = install_renderer_api(RendererApi {
            run: never_run,
            request_frame: no_frames,
            measure: measure_every_node,
        });
        let mut host = Host::html(page::app, || HtmlConfig {
            stylesheets: vec![SHEET.to_string()],
            ..HtmlConfig::default()
        });
        let first = host.rebuild().expect("the page is built").to_vec();
        let mut app = Self {
            host,
            modifiers: HashMap::new(),
            numbers: Vec::new(),
        };
        app.apply(&first);
        app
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
    fn root(&mut self, kind: PointerKind, (x, y): (f32, f32)) {
        let root = self.listener(PropertyKind::OnPointer);
        let button = u32::from(matches!(kind, PointerKind::Down | PointerKind::Up));
        self.send(
            root,
            EventPayload::Pointer {
                kind,
                pointer_id: 1,
                pointer_type: PointerType::Mouse,
                x,
                y,
                buttons: u32::from(kind == PointerKind::Down),
                button,
                modifiers: 0,
                click_count: button,
                delta_x: 0.0,
                delta_y: 0.0,
                delta_mode: WheelDeltaMode::Pixel,
                timestamp_nanos: 0,
            },
        );
    }

    /// The press the editor hears before the page does.
    fn editor_down(&mut self, (x, y): (f32, f32)) {
        let editor = self.listener(PropertyKind::OnCodePointer);
        self.send(
            editor,
            EventPayload::CodePointer {
                kind: PointerKind::Down,
                pointer_id: 1,
                pointer_type: PointerType::Mouse,
                x,
                y,
                buttons: 1,
                button: 1,
                modifiers: 0,
                click_count: 1,
                delta_x: 0.0,
                delta_y: 0.0,
                delta_mode: WheelDeltaMode::Pixel,
                timestamp_nanos: 0,
                position: None,
                gutter_line: None,
            },
        );
    }

    fn editor_focus(&mut self, focused: bool) {
        let editor = self.listener(PropertyKind::OnEditorFocusChange);
        self.send(editor, EventPayload::EditorFocusChanged { focused });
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
    fn row_answers_the_pointer(&mut self, when: &str) {
        self.root(PointerKind::Move, ON_THE_ROW);
        assert!(self.button_shows(), "{when}: shown on hover");
        self.root(PointerKind::Move, PAST_THE_ROW);
        assert!(!self.button_shows(), "{when}: hidden again");
    }
}

/// The page hears the press as well as the editor, as it does in the text.
#[test]
fn fr34_5_a_row_shows_its_button_after_a_press_in_an_editors_text() {
    let mut app = App::open();
    app.row_answers_the_pointer("before any press");
    for round in 0..2 {
        app.root(PointerKind::Move, IN_THE_EDITOR);
        app.editor_down(IN_THE_EDITOR);
        app.root(PointerKind::Down, IN_THE_EDITOR);
        if round == 0 {
            app.editor_focus(true);
        }
        app.root(PointerKind::Up, IN_THE_EDITOR);
        app.row_answers_the_pointer("after a press in the text");
    }
}

/// The editor's handler used the press, so the page hears only the release.
#[test]
fn fr34_5_a_row_shows_its_button_after_a_press_an_editors_handler_used() {
    let mut app = App::open();
    app.editor_down(IN_THE_EDITOR);
    app.editor_focus(true);
    app.root(PointerKind::Up, IN_THE_EDITOR);
    app.row_answers_the_pointer("after a press the editor used");
}
