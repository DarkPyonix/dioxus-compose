//! A process that ends with a page or a widget tree still mounted, the way an application quit
//! with its windows open does: the Host is not dropped, and the thread's locals go with it.

use std::process::Command;

use compose_rust::runtime::Composable;
use dioxus_compose::prelude::*;
use dioxus_compose::window::reset_window_size;
use dioxus_compose::{DioxusView, Host, composition_runtime};

/// Set in the process that mounts a tree and ends, to the tree it mounts.
const CHILD: &str = "DIOXUS_COMPOSE_TEST_EXIT_WITH";

/// What the child prints once its tree is mounted, so a child that ran nothing is not a pass.
const MOUNTED: &str = "mounted, ending";

mod page {
    use dioxus_compose::html::prelude::*;
    use dioxus_hooks::use_signal;

    pub fn empty() -> Element {
        rsx! { p { "empty" } }
    }

    pub fn with_signal() -> Element {
        let count = use_signal(|| 0_i32);
        rsx! { p { "{count}" } }
    }

    pub fn with_widget() -> Element {
        rsx! {
            WidgetView { app: super::counter, style: "display: block" }
        }
    }
}

fn counter() -> Element {
    let count = use_signal(|| 0_i32);
    rsx! { Text { text: "{count}" } }
}

fn no_island() -> Element {
    rsx! { Text { text: "empty" } }
}

fn island() -> Element {
    rsx! { HtmlView { app: page::with_signal, height: 200.0 } }
}

#[Composable]
fn empty_shell() {
    // The `ui` macros call by bare name, and the prelude has a widget of the same name.
    use compose_rust::ui::Text;
    compose_rust::ui::Text!("empty");
}

#[Composable]
fn tree_shell() {
    DioxusView(counter, compose_rust::ui::Modifier.fill_max_width());
}

/// Draws `host` once and leaves it to the end of the process, as an application's Host is.
fn mount(mut host: Host) {
    host.rebuild().expect("the first batch");
    std::mem::forget(host);
}

/// The same for a composition.
fn mount_composition(shell: fn()) {
    let mut host = compose_rust::Host::new(composition_runtime(shell));
    host.rebuild().expect("the first batch");
    std::mem::forget(host);
}

/// Mounts one kind of tree and returns, so the thread ends with it. An empty screen of the same
/// kind goes first: thread locals are destroyed in the reverse of the order they were first used
/// in, and this puts the registry of trees before the storage of the signals, which is the order
/// that ended an application in a panic.
fn child(kind: &str) {
    reset_window_size();
    match kind {
        "html view" => {
            mount(Host::new(no_island));
            mount(Host::new(island));
        }
        "widget view" => {
            mount(Host::html(page::empty, Default::default));
            mount(Host::html(page::with_widget, Default::default));
        }
        "dioxus view" => {
            mount_composition(empty_shell);
            mount_composition(tree_shell);
        }
        other => panic!("no such tree: {other}"),
    }
    println!("{MOUNTED}");
}

#[test]
fn fr34_3_a_process_ends_cleanly_with_a_tree_mounted() {
    if let Ok(kind) = std::env::var(CHILD) {
        return child(&kind);
    }
    for kind in ["html view", "widget view", "dioxus view"] {
        let ended = Command::new(std::env::current_exe().expect("this test's program"))
            .args([
                "--exact",
                "fr34_3_a_process_ends_cleanly_with_a_tree_mounted",
                "--nocapture",
            ])
            .env(CHILD, kind)
            .output()
            .expect("the child process");
        let out = String::from_utf8_lossy(&ended.stdout);
        let err = String::from_utf8_lossy(&ended.stderr);
        assert!(
            out.contains(MOUNTED),
            "{kind}: the tree was not mounted\n{out}\n{err}"
        );
        assert!(
            ended.status.success(),
            "{kind}: ended with {}\n{err}",
            ended.status
        );
        assert!(!err.contains("panic"), "{kind}: {err}");
    }
}
