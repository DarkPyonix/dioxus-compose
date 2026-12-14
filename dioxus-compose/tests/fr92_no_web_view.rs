//! An application that writes no `WebView` sends the same bytes whether or not the crate
//! was built with the `webview` feature. The test is in both builds and compares with one
//! checked-in batch, so a difference between the two builds fails one of them.

use dioxus_compose::Host;
use dioxus_compose::prelude::*;

fn app() -> Element {
    let mut count = use_signal(|| 0);
    rsx! {
        Column { padding: 16.0,
            Text { text: "Count {count}" }
            Button { text: "More", on_click: move |_| count += 1 }
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn fr92_apps_without_a_webview_unchanged() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/fr92_no_web_view.batch"
    );
    let mut host = Host::new(app);
    let batch = host.rebuild().expect("the first frame builds").to_vec();
    let expected = std::fs::read(fixture)
        .unwrap_or_else(|error| panic!("{fixture}: {error}; this build sends {}", hex(&batch)));
    assert_eq!(
        hex(&batch),
        hex(&expected),
        "an application without a web view sends other bytes in this build"
    );
}
