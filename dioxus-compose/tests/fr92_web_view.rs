//! `WebView` written in rsx: what it sends, how its handle reaches the page, and what its
//! handlers hear. What a page does with any of it is the Renderer's, tested there.
#![cfg(feature = "webview")]

use std::cell::{Cell, RefCell};

use dioxus_compose::Host;
use dioxus_compose::prelude::*;
use dioxus_compose::protocol::{HostEvent, Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{EventPayload, PropertyKind, WebTextEvent, WebViewOp, WidgetKind};

thread_local! {
    static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn heard(line: String) {
    HEARD.with_borrow_mut(|lines| lines.push(line));
}

fn take_heard() -> Vec<String> {
    HEARD.with_borrow_mut(std::mem::take)
}

fn page() -> Element {
    let web = use_web_view();
    let mut shown = use_signal(|| true);
    rsx! {
        Column {
            if shown() {
                WebView {
                    source: "https://example.com/",
                    width: 320.0,
                    height: 200.0,
                    handle: web.clone(),
                    config: WebViewConfig {
                        schemes: vec!["app".to_owned()],
                        ..WebViewConfig::default()
                    },
                    on_navigation_starting: move |navigation: WebNavigation| {
                        if navigation.url().ends_with("/blocked") {
                            navigation.consume();
                        }
                        heard(format!("navigation {}", navigation.url()));
                    },
                    on_message: move |json: String| heard(format!("message {json}")),
                    on_resource_requested: move |request: WebResourceRequest| {
                        heard(format!("request {} {}", request.method, request.url));
                        request.responder.answer(200, "text/plain", &[], b"ok".to_vec());
                    },
                    Text { text: "No web view here" }
                }
            }
            Button {
                text: "Ask",
                on_click: {
                    let web = web.clone();
                    move |_| {
                        heard(format!("posted {}", web.post_message("{\"n\":1}")));
                        heard(format!("script {:?}", web.evaluate_javascript("1 + 1")));
                        web.reload();
                    }
                },
            }
            Button { text: "Close", on_click: move |_| shown.set(false) }
        }
    }
}

fn decoded(batch: &[u8]) -> Vec<Mutation<'_>> {
    decode_batch(batch).expect("the Host produced a batch it cannot decode")
}

fn node_of(mutations: &[Mutation<'_>], kind: WidgetKind) -> u32 {
    mutations
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::Create { node_id, widget } if *widget == kind => Some(*node_id),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {kind:?} was created: {mutations:?}"))
}

fn handler_of(mutations: &[Mutation<'_>], node: u32, property: PropertyKind) -> u64 {
    mutations
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id,
                property: sent,
                value: PropertyValue::Integer(handler),
            } if *node_id == node && *sent == property => Some(*handler as u64),
            _ => None,
        })
        .unwrap_or_else(|| panic!("node {node} was not sent {property:?}: {mutations:?}"))
}

/// The click handlers of the screen's buttons, in the order they were written.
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

fn text_event(event: WebTextEvent, text: &str) -> EventPayload<'_> {
    EventPayload::WebText {
        event,
        request_id: 0,
        flags: 0,
        text,
    }
}

/// The view is sent its source and what it is made with, and only the handlers the screen
/// gave it: no listener is announced for a report nobody reads, except the cancellations a
/// view that answers requests always hears and the script results a view with a handle
/// always hears, since `eval_js` may be awaiting one.
#[test]
fn fr92_a_web_view_sends_its_source_its_schemes_and_only_its_handlers() {
    let mut host = Host::new(page);
    let batch = host.rebuild().expect("the first frame builds").to_vec();
    let mutations = decoded(&batch);
    let view = node_of(&mutations, WidgetKind::WebView);
    let sent: Vec<PropertyKind> = mutations
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id, property, ..
            } if *node_id == view => Some(*property),
            _ => None,
        })
        .collect();
    for property in [
        PropertyKind::WebUrl,
        PropertyKind::WebSchemes,
        PropertyKind::OnWebNavigationStarting,
        PropertyKind::OnWebMessage,
        PropertyKind::OnWebResourceRequested,
        PropertyKind::OnWebResourceCancelled,
        PropertyKind::OnWebScriptResult,
    ] {
        assert!(
            sent.contains(&property),
            "{property:?} was not sent: {sent:?}"
        );
    }
    for property in [
        PropertyKind::WebHtml,
        PropertyKind::WebProfile,
        PropertyKind::WebDevTools,
        PropertyKind::OnWebTitleChanged,
        PropertyKind::OnWebProcessGone,
        PropertyKind::OnNativeViewFocus,
    ] {
        assert!(
            !sent.contains(&property),
            "{property:?} was sent unasked: {sent:?}"
        );
    }
}

/// A navigation about to start is answered with whether the handler consumed it, and a
/// message reaches the handler written for it.
#[test]
fn fr92_a_consumed_navigation_is_answered_and_a_message_is_heard() {
    let mut host = Host::new(page);
    let batch = host.rebuild().expect("the first frame builds").to_vec();
    let mutations = decoded(&batch);
    let view = node_of(&mutations, WidgetKind::WebView);
    let on_navigation = handler_of(&mutations, view, PropertyKind::OnWebNavigationStarting);
    let on_message = handler_of(&mutations, view, PropertyKind::OnWebMessage);
    take_heard();

    let (_, let_through) = host
        .dispatch(HostEvent::new(
            view,
            on_navigation,
            text_event(WebTextEvent::NavigationStarting, "https://example.com/next"),
        ))
        .expect("the navigation is delivered");
    assert_eq!(let_through, 0);
    let (_, stopped) = host
        .dispatch(HostEvent::new(
            view,
            on_navigation,
            text_event(
                WebTextEvent::NavigationStarting,
                "https://example.com/blocked",
            ),
        ))
        .expect("the navigation is delivered");
    assert_eq!(stopped, 1, "the handler consumed it");
    host.dispatch(HostEvent::new(
        view,
        on_message,
        text_event(WebTextEvent::Message, "{\"hello\":1}"),
    ))
    .expect("the message is delivered");
    assert_eq!(
        take_heard(),
        [
            "navigation https://example.com/next",
            "navigation https://example.com/blocked",
            "message {\"hello\":1}",
        ]
    );

    // A web view's report has its own handlers and no other: a click handler is not one.
    let (button, on_click) = clicks(&mutations)[0];
    assert!(
        host.dispatch(HostEvent::new(
            button,
            on_click,
            text_event(WebTextEvent::Message, "{}"),
        ))
        .is_err()
    );
}

/// What the handle is asked goes to the view that carries it, in the batch of the call
/// that asked; the answer to a page's request goes out the same way; and once the view has
/// left the screen the handle asks nothing.
#[test]
fn fr92_the_handle_and_the_responder_reach_the_page_until_the_view_leaves() {
    let mut host = Host::new(page);
    let batch = host.rebuild().expect("the first frame builds").to_vec();
    let mutations = decoded(&batch);
    let view = node_of(&mutations, WidgetKind::WebView);
    let on_request = handler_of(&mutations, view, PropertyKind::OnWebResourceRequested);
    let buttons = clicks(&mutations);
    let (ask, on_ask) = buttons[0];
    let (close, on_close) = buttons[1];
    take_heard();

    let (batch, _) = host
        .dispatch(HostEvent::new(ask, on_ask, EventPayload::Clicked))
        .expect("the press is delivered");
    let batch = batch.to_vec();
    let asked = decoded(&batch);
    assert_eq!(take_heard(), ["posted true", "script Some(1)"]);
    assert!(
        asked.iter().any(
            |mutation| matches!(mutation, Mutation::WebPostMessage { node_id, .. } if *node_id == view)
        ),
        "{asked:?}"
    );
    assert!(
        asked.iter().any(|mutation| matches!(
            mutation,
            Mutation::WebEvaluateJavascript { node_id, request_id: 1, .. } if *node_id == view
        )),
        "{asked:?}"
    );
    assert!(
        asked.iter().any(|mutation| matches!(
            mutation,
            Mutation::WebViewAction { node_id, op: WebViewOp::Reload, .. } if *node_id == view
        )),
        "{asked:?}"
    );

    let (batch, _) = host
        .dispatch(HostEvent::new(
            view,
            on_request,
            EventPayload::WebResourceRequest {
                request_id: 9,
                method: "GET",
                url: "app://pages/index.html",
                headers: "",
                body: &[],
            },
        ))
        .expect("the request is delivered");
    let batch = batch.to_vec();
    let answered = decoded(&batch);
    assert_eq!(take_heard(), ["request GET app://pages/index.html"]);
    assert!(
        answered.iter().any(|mutation| matches!(
            mutation,
            Mutation::WebAnswerResource { node_id, request_id: 9, status: 200, .. } if *node_id == view
        )),
        "{answered:?}"
    );

    host.dispatch(HostEvent::new(close, on_close, EventPayload::Clicked))
        .expect("the press is delivered");
    let (batch, _) = host
        .dispatch(HostEvent::new(ask, on_ask, EventPayload::Clicked))
        .expect("the press is delivered");
    let batch = batch.to_vec();
    assert_eq!(take_heard(), ["posted false", "script None"]);
    assert!(
        !decoded(&batch).iter().any(|mutation| matches!(
            mutation,
            Mutation::WebPostMessage { .. }
                | Mutation::WebEvaluateJavascript { .. }
                | Mutation::WebViewAction { .. }
        )),
        "a view that left the screen is asked nothing"
    );
}

fn web_text(event: WebTextEvent, request_id: u32, flags: u32, text: &str) -> EventPayload<'_> {
    EventPayload::WebText {
        event,
        request_id,
        flags,
        text,
    }
}

fn props_of(mutations: &[Mutation<'_>], node: u32) -> Vec<PropertyKind> {
    mutations
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::SetProp {
                node_id, property, ..
            } if *node_id == node => Some(*property),
            _ => None,
        })
        .collect()
}

/// A view whose handle runs scripts with `eval_js`, with no `on_script_result` of its own.
fn evaluating() -> Element {
    let web = use_web_view();
    let mut shown = use_signal(|| true);
    rsx! {
        Column {
            if shown() {
                WebView { source: "https://example.com/", handle: web.clone() }
            }
            Button {
                text: "Run",
                on_click: {
                    let web = web.clone();
                    move |_| {
                        let answer = web.eval_js("1 + 1");
                        dioxus_core::spawn(async move {
                            heard(format!("eval {:?}", answer.await));
                        });
                    }
                },
            }
            Button { text: "Close", on_click: move |_| shown.set(false) }
        }
    }
}

/// `eval_js` sends the script in the batch of the call that made it, and its future ends
/// with what the page gave for that request: a value, the page's error, an error when the
/// view leaves first, and an error at once when the handle is bound to no view.
#[test]
fn fr92_eval_js_resolves_with_its_result() {
    let mut host = Host::new(evaluating);
    let batch = host.rebuild().expect("the first frame builds").to_vec();
    let mutations = decoded(&batch);
    let view = node_of(&mutations, WidgetKind::WebView);
    let on_result = handler_of(&mutations, view, PropertyKind::OnWebScriptResult);
    let buttons = clicks(&mutations);
    let (run, on_run) = buttons[0];
    let (close, on_close) = buttons[1];
    take_heard();

    let (batch, _) = host
        .dispatch(HostEvent::new(run, on_run, EventPayload::Clicked))
        .expect("the press is delivered");
    let batch = batch.to_vec();
    assert!(
        decoded(&batch).iter().any(|mutation| matches!(
            mutation,
            Mutation::WebEvaluateJavascript { node_id, request_id: 1, .. } if *node_id == view
        )),
        "the script goes out with the press that asked"
    );
    host.render_frame(0).expect("a frame");
    assert!(take_heard().is_empty(), "no answer yet");

    host.dispatch(HostEvent::new(
        view,
        on_result,
        web_text(WebTextEvent::ScriptResult, 1, 0, "2"),
    ))
    .expect("the result is delivered");
    host.render_frame(0).expect("a frame");
    assert_eq!(take_heard(), ["eval Ok(\"2\")"]);

    host.dispatch(HostEvent::new(run, on_run, EventPayload::Clicked))
        .expect("the press is delivered");
    host.dispatch(HostEvent::new(
        view,
        on_result,
        web_text(
            WebTextEvent::ScriptResult,
            2,
            dioxus_compose::schema::web_flags::ERROR,
            "ReferenceError: x is not defined",
        ),
    ))
    .expect("the failure is delivered");
    host.render_frame(0).expect("a frame");
    assert_eq!(
        take_heard(),
        ["eval Err(Script(\"ReferenceError: x is not defined\"))"]
    );

    host.dispatch(HostEvent::new(run, on_run, EventPayload::Clicked))
        .expect("the press is delivered");
    host.dispatch(HostEvent::new(close, on_close, EventPayload::Clicked))
        .expect("the press is delivered");
    host.render_frame(0).expect("a frame");
    assert_eq!(take_heard(), ["eval Err(Gone)"]);

    let (batch, _) = host
        .dispatch(HostEvent::new(run, on_run, EventPayload::Clicked))
        .expect("the press is delivered");
    let batch = batch.to_vec();
    host.render_frame(0).expect("a frame");
    assert_eq!(take_heard(), ["eval Err(Unbound)"]);
    assert!(
        !decoded(&batch)
            .iter()
            .any(|mutation| matches!(mutation, Mutation::WebEvaluateJavascript { .. })),
        "a handle bound to no view runs nothing"
    );
}

thread_local! {
    static NEXT_STEP: Cell<u32> = const { Cell::new(0) };
}

/// A view whose source and configuration follow a number the test sets, and a button that
/// moves the screen to that number.
fn changing() -> Element {
    let mut step = use_signal(|| 0u32);
    let mut presses = use_signal(|| 0u32);
    let source = match step() {
        0 | 3 => WebSource::url("https://example.com/"),
        1 => WebSource::url("https://example.com/next"),
        _ => WebSource::html_with_base("<p>Hello</p>", "https://example.com/"),
    };
    let schemes = if step() == 3 {
        vec!["app".to_owned()]
    } else {
        Vec::new()
    };
    rsx! {
        Column {
            WebView {
                source,
                config: WebViewConfig { schemes, ..WebViewConfig::default() },
            }
            Button {
                text: "{presses}",
                on_click: move |_| {
                    step.set(NEXT_STEP.with(Cell::get));
                    presses += 1;
                },
            }
        }
    }
}

fn set_content(host: &mut Host, button: (u32, u64), step: u32) -> Vec<u8> {
    NEXT_STEP.with(|next| next.set(step));
    let (batch, _) = host
        .dispatch(HostEvent::new(button.0, button.1, EventPayload::Clicked))
        .expect("the press is delivered");
    batch.to_vec()
}

/// A new source is sent as the source alone, a document replaces the URL, a change of what
/// the view is made with is sent as that, and a render that changes nothing of the view
/// sends nothing for it.
#[test]
fn fr92_content_changes_reach_the_wire() {
    let mut host = Host::new(changing);
    let batch = host.rebuild().expect("the first frame builds").to_vec();
    let view = node_of(&decoded(&batch), WidgetKind::WebView);
    let button = clicks(&decoded(&batch))[0];

    let batch = set_content(&mut host, button, 1);
    assert_eq!(props_of(&decoded(&batch), view), [PropertyKind::WebUrl]);

    let batch = set_content(&mut host, button, 2);
    let sent = props_of(&decoded(&batch), view);
    assert!(sent.contains(&PropertyKind::WebHtml), "{sent:?}");
    assert!(sent.contains(&PropertyKind::WebBaseUrl), "{sent:?}");
    assert!(!sent.contains(&PropertyKind::WebSchemes), "{sent:?}");

    let batch = set_content(&mut host, button, 3);
    let sent = props_of(&decoded(&batch), view);
    assert!(sent.contains(&PropertyKind::WebUrl), "{sent:?}");
    assert!(sent.contains(&PropertyKind::WebSchemes), "{sent:?}");

    // The number on screen changes and the view does not: step 3 shows what step 0 did,
    // with the schemes step 3 already sent.
    let batch = set_content(&mut host, button, 3);
    assert!(props_of(&decoded(&batch), view).is_empty());
}

/// A view that listens to everything, and answers a request only when the test says so.
fn listening() -> Element {
    rsx! {
        WebView {
            source: "https://example.com/",
            config: WebViewConfig { schemes: vec!["app".to_owned()], ..WebViewConfig::default() },
            on_new_window_requested: move |(url, asked): (String, bool)| heard(format!("window {url} {asked}")),
            on_load_finished: move |(url, loaded): (String, bool)| heard(format!("loaded {url} {loaded}")),
            on_title_changed: move |title: String| heard(format!("title {title}")),
            on_message: move |json: String| heard(format!("message {json}")),
            on_resource_requested: move |request: WebResourceRequest| {
                heard(format!("request {} {}", request.request_id, request.url));
                LATER.with_borrow_mut(|kept| *kept = Some(request.responder));
            },
            on_resource_cancelled: move |request: u32| heard(format!("cancelled {request}")),
            on_script_result: move |(request, result): (u32, Result<String, String>)| {
                heard(format!("script {request} {result:?}"))
            },
            on_focus_leaving: move |direction: WebFocusDirection| heard(format!("leaving {direction:?}")),
            on_focus_change: move |focused: bool| heard(format!("focus {focused}")),
            on_process_gone: move |reason: String| heard(format!("gone {reason}")),
            on_unavailable: move |unavailable: WebViewUnavailable| {
                heard(format!("unavailable {}", unavailable.reason()))
            },
        }
    }
}

thread_local! {
    static LATER: RefCell<Option<dioxus_compose::WebResourceResponder>> = const { RefCell::new(None) };
}

/// Each report a web view makes reaches the handler written for it, with its value.
#[test]
fn fr92_webview_events_reach_their_handlers() {
    use dioxus_compose::schema::web_flags;

    let mut host = Host::new(listening);
    let batch = host.rebuild().expect("the first frame builds").to_vec();
    let mutations = decoded(&batch);
    let view = node_of(&mutations, WidgetKind::WebView);
    take_heard();

    let reports = [
        (
            PropertyKind::OnWebNewWindowRequested,
            web_text(
                WebTextEvent::NewWindowRequested,
                0,
                web_flags::USER_INITIATED,
                "https://example.org/",
            ),
            "window https://example.org/ true",
        ),
        (
            PropertyKind::OnWebLoadFinished,
            web_text(
                WebTextEvent::LoadFinished,
                0,
                web_flags::SUCCESS,
                "https://example.com/",
            ),
            "loaded https://example.com/ true",
        ),
        (
            PropertyKind::OnWebTitleChanged,
            web_text(WebTextEvent::TitleChanged, 0, 0, "Example"),
            "title Example",
        ),
        (
            PropertyKind::OnWebMessage,
            web_text(WebTextEvent::Message, 0, 0, "{\"n\":1}"),
            "message {\"n\":1}",
        ),
        (
            PropertyKind::OnWebResourceCancelled,
            web_text(WebTextEvent::ResourceCancelled, 7, 0, ""),
            "cancelled 7",
        ),
        (
            PropertyKind::OnWebScriptResult,
            web_text(WebTextEvent::ScriptResult, 3, 0, "true"),
            "script 3 Ok(\"true\")",
        ),
        (
            PropertyKind::OnWebProcessGone,
            web_text(WebTextEvent::ProcessGone, 0, 0, "crashed"),
            "gone crashed",
        ),
        (
            PropertyKind::OnWebViewUnavailable,
            web_text(WebTextEvent::Unavailable, 0, 0, "no runtime"),
            "unavailable no runtime",
        ),
        (
            PropertyKind::OnNativeViewFocus,
            EventPayload::NativeViewFocus { focused: true },
            "focus true",
        ),
    ];
    for (property, payload, expected) in reports {
        let handler = handler_of(&mutations, view, property);
        host.dispatch(HostEvent::new(view, handler, payload))
            .unwrap_or_else(|error| panic!("{property:?} is delivered: {error:?}"));
        assert_eq!(take_heard(), [expected], "{property:?}");
    }

    let on_leaving = handler_of(&mutations, view, PropertyKind::OnWebFocusLeaving);
    host.dispatch(HostEvent::new(
        view,
        on_leaving,
        web_text(
            WebTextEvent::FocusLeaving,
            0,
            WebFocusDirection::Forward as u32,
            "",
        ),
    ))
    .expect("the focus report is delivered");
    assert_eq!(take_heard(), ["leaving Forward"]);
}

/// A request may be answered after its handler returned, from a worker thread: the answer
/// goes out in the next batch, and nothing is sent for it before.
#[test]
fn fr92_scheme_response_may_come_later() {
    let mut host = Host::new(listening);
    let batch = host.rebuild().expect("the first frame builds").to_vec();
    let mutations = decoded(&batch);
    let view = node_of(&mutations, WidgetKind::WebView);
    let on_request = handler_of(&mutations, view, PropertyKind::OnWebResourceRequested);
    take_heard();

    let (batch, _) = host
        .dispatch(HostEvent::new(
            view,
            on_request,
            EventPayload::WebResourceRequest {
                request_id: 4,
                method: "GET",
                url: "app://pages/late.html",
                headers: "",
                body: &[],
            },
        ))
        .expect("the request is delivered");
    let batch = batch.to_vec();
    assert_eq!(take_heard(), ["request 4 app://pages/late.html"]);
    assert!(
        !decoded(&batch)
            .iter()
            .any(|mutation| matches!(mutation, Mutation::WebAnswerResource { .. })),
        "nothing is answered before the application answers"
    );

    let responder = LATER
        .with_borrow_mut(Option::take)
        .expect("the handler kept the responder");
    std::thread::spawn(move || responder.answer(200, "text/html", &[], b"<p>late</p>".to_vec()))
        .join()
        .expect("the worker answers");
    let batch = host.render_frame(0).expect("a frame").to_vec();
    assert!(
        decoded(&batch).iter().any(|mutation| matches!(
            mutation,
            Mutation::WebAnswerResource { node_id, request_id: 4, status: 200, .. } if *node_id == view
        )),
        "the answer goes out in the next batch"
    );
}

/// A view that asks for the page's developer tools.
fn inspected() -> Element {
    rsx! {
        WebView {
            source: "https://example.com/",
            config: WebViewConfig { dev_tools: true, ..WebViewConfig::default() },
        }
    }
}

/// The developer tools are asked for only by a build with debug assertions: a release
/// build sends nothing for them, whatever the application wrote.
#[test]
fn fr92_devtools_off_in_release_builds() {
    let mut host = Host::new(inspected);
    let batch = host.rebuild().expect("the first frame builds").to_vec();
    let mutations = decoded(&batch);
    let view = node_of(&mutations, WidgetKind::WebView);
    assert_eq!(
        props_of(&mutations, view).contains(&PropertyKind::WebDevTools),
        cfg!(debug_assertions)
    );
}
