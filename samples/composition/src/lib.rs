//! Composition: a shell written as compose-rust composables opens an editor window whose
//! content is a Dioxus tree, with an HTML page inside that tree, in one process.
//!
//! The shell is the application's root. Its main window has a button that opens the editor
//! and says how many times it was opened. The editor window holds [`editor`], a Dioxus app
//! written with the Compose widgets, through `DioxusView`; inside it an `HtmlView` holds
//! [`page`], written with HTML and CSS. Closing the editor window drops the Dioxus tree and
//! everything it started. Opening it again builds a new one.

use compose_rust::runtime::{Composable, mutable_state_of, remember};
use compose_rust::ui::{Button, Column, Modifier, Text, Window};
use dioxus_compose::{DioxusView, composition_runtime};

/// The editor: a Dioxus tree written with the Compose widgets, holding an HTML page.
pub mod editor {
    use dioxus_compose::prelude::*;

    pub fn app() -> Element {
        let mut saves = use_signal(|| 0_u32);
        let window = current_window().id();
        let size = use_window_size();
        rsx! {
            Column { fill_max_width: true, fill_max_height: true, spacing: 8.0,
                Text { text: "Editor (window {window}, {size.width_dp} dp wide)" }
                Button { text: "Save ({saves})", on_click: move |_| saves += 1 }
                HtmlView { app: super::page::app, fill_max_height: true }
            }
        }
    }
}

/// The page inside the editor, written with HTML and CSS.
pub mod page {
    use dioxus_compose::html::prelude::*;
    use dioxus_hooks::use_signal;

    pub fn app() -> Element {
        let mut clicks = use_signal(|| 0_u32);
        rsx! {
            main { style: "padding: 16px; font-family: system-ui, sans-serif",
                h1 { style: "margin: 0 0 8px; font-size: 20px", "A page inside the editor" }
                p {
                    "This paragraph is HTML laid out by the Host, inside a Dioxus tree, "
                    "inside a window a compose-rust composable opened."
                }
                button { id: "count", onclick: move |_| clicks += 1, "Clicked {clicks} times" }
            }
        }
    }
}

/// The shell: the main window while it is open, and the editor window while it is open.
/// The application ends when the last window closes.
#[Composable]
pub fn shell() {
    let main_open = remember(|| mutable_state_of(true));
    let editor_open = remember(|| mutable_state_of(false));
    let opened = remember(|| mutable_state_of(0_u32));
    if main_open.get() {
        Window!(
            move || main_open.set(false),
            title = "Composition",
            size = (480.0, 240.0),
            {
                Column!(modifier = Modifier.fill_max_width(), {
                    Text!(format!("The editor was opened {} times", opened.get()));
                    Button!("Open the editor", move || {
                        if !editor_open.get() {
                            opened.set(opened.get() + 1);
                            editor_open.set(true);
                        }
                    });
                });
            }
        );
    }
    if editor_open.get() {
        Window!(
            move || editor_open.set(false),
            title = "Editor",
            size = (900.0, 640.0),
            {
                DioxusView(editor::app, Modifier.fill_max_width().fill_max_height());
            }
        );
    }
}

/// Opens the shell. Does not return while it runs.
pub fn launch() {
    compose_rust::LaunchBuilder::new()
        .windows()
        .launch_runtime(composition_runtime(shell));
}
