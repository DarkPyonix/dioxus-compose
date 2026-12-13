//! `WebView` written in rsx: what it sends, how its handle reaches the page, and what its
//! handlers hear. What a page does with any of it is the Renderer's, tested there.
#![cfg(feature = "webview")]

use std::cell::RefCell;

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
/// view that answers requests always hears.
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
        PropertyKind::OnWebScriptResult,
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
