//! A `WebView` in a page written with HTML and CSS: the root of a `WidgetView`, sized as a
//! replaced element of that page.
#![cfg(feature = "webview")]

use std::ffi::c_int;

use dioxus_compose::Host;
use dioxus_compose::boundary::{RendererApi, install_renderer_api};
use dioxus_compose::html::HtmlConfig;
use dioxus_compose::measure::{MEASURE_RECORD_LEN, MeasureResult, RESULT_OK};
use dioxus_compose::protocol::{Mutation, decode_batch};
use dioxus_compose::schema::{Modifier, WidgetKind};
use dioxus_compose::window::reset_window_size;

extern "C" fn never_run() -> c_int {
    0
}

extern "C" fn no_frames() {}

/// A renderer that knows every node and says each one is 10 by 10, which is not the size
/// of anything here: a size that shows up below was not read from it.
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

mod pages {
    use dioxus_compose::WebView;
    use dioxus_compose::html::prelude::*;

    /// The tree's root component, drawing the view with a handler, as an application
    /// would.
    fn browser() -> Element {
        rsx! {
            WebView {
                source: "https://example.com/",
                on_load_finished: move |_: (String, bool)| {},
            }
        }
    }

    /// The stylesheet says nothing of the view's size.
    pub fn unsized_view() -> Element {
        rsx! {
            div { style: "width: 800px; height: 600px",
                WidgetView { app: browser, style: "display: inline-block" }
            }
        }
    }

    /// The stylesheet gives the view both sides.
    pub fn sized_view() -> Element {
        rsx! {
            div { style: "width: 800px; height: 600px",
                WidgetView { app: browser, style: "display: block; width: 500px; height: 400px" }
            }
        }
    }

    /// The stylesheet gives the view its width and leaves its height.
    pub fn wide_view() -> Element {
        rsx! {
            div { style: "width: 800px; height: 600px",
                WidgetView { app: browser, style: "display: block; width: 100%" }
            }
        }
    }
}

/// The size the web view was last given, over the first frames of `page`.
fn settled_size(page: fn() -> dioxus_compose::Element) -> (f32, f32) {
    reset_window_size();
    let mut host = Host::html(page, HtmlConfig::default);
    let mut view = None;
    let (mut width, mut height) = (None, None);
    let mut read = |batch: &[u8]| {
        for mutation in decode_batch(batch).expect("the Host produced a batch it cannot decode") {
            match mutation {
                Mutation::Create {
                    node_id,
                    widget: WidgetKind::WebView,
                } => {
                    view = Some(node_id);
                }
                Mutation::SetModifier {
                    node_id, modifier, ..
                } if Some(node_id) == view => match modifier {
                    Modifier::Width(dp) => width = Some(dp),
                    Modifier::Height(dp) => height = Some(dp),
                    _ => {}
                },
                _ => {}
            }
        }
    };
    read(host.rebuild().expect("the first frame builds"));
    for _ in 0..4 {
        read(host.render_frame(0).expect("a frame"));
    }
    (
        width.expect("the web view was given a width"),
        height.expect("the web view was given a height"),
    )
}

/// In a page written with HTML and CSS the view takes the size the stylesheet gives its
/// box, and where the stylesheet gives none it is 300 by 150, as an `iframe` is.
#[test]
fn fr92_webview_is_a_replaced_element_in_html() {
    let _ = install_renderer_api(RendererApi {
        run: never_run,
        request_frame: no_frames,
        measure: measure_every_node,
    });
    assert_eq!(settled_size(pages::unsized_view), (300.0, 150.0));
    assert_eq!(settled_size(pages::sized_view), (500.0, 400.0));
    assert_eq!(settled_size(pages::wide_view), (800.0, 150.0));
}
