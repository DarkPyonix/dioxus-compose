//! A font a page declares with `@font-face` is registered with the renderer, and text whose
//! `font-family` names it is measured and drawn in it.
//!
//! A workbench draws its icons as private-use-area letters of an icon font: the font is
//! declared with `@font-face { font-family: codicon; src: url(...) }`, and each icon is a
//! `::before` whose `content` is one letter such as `"\eb99"`. Without the font that letter
//! is an empty box. The face's bytes come from a `data:` URL, decoded in place, or from the
//! application's image resolver for any other URL; either way they are registered once as a
//! font asset and every font list naming the family carries that asset in its place.

use std::cell::RefCell;
use std::ffi::c_int;
use std::rc::Rc;

use dioxus_compose::Host;
use dioxus_compose::asset::StaticBytes;
use dioxus_compose::boundary::{RendererApi, install_renderer_api};
use dioxus_compose::fonts::{FontRef, FontRefs};
use dioxus_compose::html::prelude::*;
use dioxus_compose::html::{
    AssetId, HtmlConfig, HtmlDom, LiteralColours, PlanBridge, ResourceResolver,
};
use dioxus_compose::measure::{
    MEASURE_RECORD_LEN, MEASURE_TEXT, MeasureResult, RESULT_OK, RESULT_UNKNOWN_NODE,
    TEXT_FONT_COUNT_AT, TEXT_FONT_OFFSET_AT, TEXT_TEXT_LENGTH_AT, TEXT_TEXT_OFFSET_AT,
};
use dioxus_compose::protocol::{Mutation, PropertyValue, decode_batch};
use dioxus_compose::schema::{AssetKind, GenericFamily, PropertyKind};
use dioxus_compose::window::reset_window_size;

/// Stand-in font bytes: what is checked is that these exact bytes reach the renderer as a
/// font asset, not that they shape, so no font file is needed.
const LABEL_FACE: &[u8] = b"\x00\x01\x00\x00label-face-for-fr34-5";
/// `LABEL_FACE` as a base64 `data:` URL.
const LABEL_FACE_URL: &str = "data:font/ttf;base64,AAEAAGxhYmVsLWZhY2UtZm9yLWZyMzQtNQ==";

/// Stand-in bytes for the icon font, which the resolver hands out for its URL.
static CODICON_FACE: &[u8] = b"\x00\x01\x00\x00codicon-face-for-fr34-5";
const CODICON_URL: &str = "https://example.test/media/codicon.ttf";

const GLYPH: &str = "\u{eb99}";

thread_local! {
    /// Every text the renderer was asked to measure, with the font list it was asked with.
    static MEASURED: RefCell<Vec<(String, Vec<FontRef>)>> = const { RefCell::new(Vec::new()) };
}

extern "C" fn never_run() -> c_int {
    0
}

extern "C" fn no_frames() {}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Records the text and the asset and generic entries of each text request, and answers
/// with one fixed line.
unsafe extern "C" fn capture(
    requests: *const u8,
    length: u32,
    count: u32,
    results: *mut MeasureResult,
) -> i32 {
    // SAFETY: the caller hands `length` bytes of requests.
    let buffer = unsafe { std::slice::from_raw_parts(requests, length as usize) };
    for index in 0..count as usize {
        let record = &buffer[index * MEASURE_RECORD_LEN..(index + 1) * MEASURE_RECORD_LEN];
        let result = if u16::from_le_bytes([record[0], record[1]]) == MEASURE_TEXT {
            let text_at = read_u32(record, TEXT_TEXT_OFFSET_AT) as usize;
            let text_len = read_u32(record, TEXT_TEXT_LENGTH_AT) as usize;
            let text = String::from_utf8_lossy(&buffer[text_at..text_at + text_len]).to_string();
            let font_at = read_u32(record, TEXT_FONT_OFFSET_AT) as usize;
            let font_count = read_u32(record, TEXT_FONT_COUNT_AT) as usize;
            let mut refs = Vec::new();
            for i in 0..font_count {
                let rec = font_at + i * 12;
                let kind = read_u32(buffer, rec);
                let value = read_u32(buffer, rec + 4);
                let len = read_u32(buffer, rec + 8);
                match kind {
                    1 => refs.push(FontRef::Asset(value)),
                    2 => refs.push(FontRef::System(
                        String::from_utf8_lossy(&buffer[value as usize..(value + len) as usize])
                            .to_string(),
                    )),
                    _ => {}
                }
            }
            MEASURED.with(|slot| slot.borrow_mut().push((text, refs)));
            MeasureResult {
                width: 16.0,
                height: 16.0,
                first_baseline: 12.0,
                line_count: 1,
                status: RESULT_OK,
                ..MeasureResult::default()
            }
        } else {
            MeasureResult {
                status: RESULT_UNKNOWN_NODE,
                ..MeasureResult::default()
            }
        };
        // SAFETY: the caller hands room for `count` results.
        unsafe { results.add(index).write(result) };
    }
    0
}

fn install() {
    let _ = install_renderer_api(RendererApi {
        run: never_run,
        request_frame: no_frames,
        measure: capture,
    });
    MEASURED.with(|slot| slot.borrow_mut().clear());
    reset_window_size();
}

/// Hands out the icon font for its URL and counts how often it was asked.
struct Fonts(Rc<RefCell<u32>>);

impl ResourceResolver for Fonts {
    fn resolve(&mut self, _url: &str) -> Option<AssetId> {
        None
    }

    fn font(&mut self, url: &str) -> Option<&'static [u8]> {
        *self.0.borrow_mut() += 1;
        (url == CODICON_URL).then_some(CODICON_FACE)
    }
}

thread_local! {
    static ASKED: Rc<RefCell<u32>> = Rc::default();
}

fn sheet() -> String {
    format!(
        "html, body {{ margin: 0; padding: 0; }} \
         @font-face {{ font-family: \"Label Face\"; src: url({LABEL_FACE_URL}) format(\"truetype\"); }} \
         @font-face {{ font-family: codicon; src: local(\"Nowhere\"), url(\"{CODICON_URL}\") format(\"truetype\"); }} \
         .label {{ font-family: \"Label Face\", sans-serif; }} \
         .plain {{ font-family: Menlo, monospace; }} \
         .codicon {{ font: normal normal normal 16px/1 codicon; display: inline-block; }} \
         .codicon-account::before {{ content: \"\\eb99\"; }}"
    )
}

fn config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![sheet()],
        resources: Some(Box::new(Fonts(ASKED.with(Rc::clone)))),
        ..HtmlConfig::default()
    }
}

fn app() -> Element {
    rsx! {
        div { class: "label", "Label text" }
        div { class: "plain", "Plain text" }
        div { a { class: "codicon codicon-account" } }
    }
}

/// The font assets a batch registers, and the font list each node is given.
#[derive(Default)]
struct Seen {
    fonts: Vec<(u32, Vec<u8>)>,
    font_props: Vec<(u32, Vec<FontRef>)>,
    span_fonts: Vec<u32>,
    texts: Vec<(u32, String)>,
}

fn seen(bytes: &[u8]) -> Seen {
    let mut seen = Seen::default();
    for record in decode_batch(bytes).expect("the batch decodes") {
        match record {
            Mutation::RegisterAsset {
                asset_id,
                kind: AssetKind::Font,
                bytes,
            } => seen.fonts.push((asset_id, bytes.to_vec())),
            // A font that is part of the program is named by where it is, on the targets
            // whose Renderer reads it there.
            Mutation::RegisterStaticFont { asset_id, font } => {
                assert_eq!(font, StaticBytes::new(CODICON_FACE), "the icon font");
                seen.fonts.push((asset_id, CODICON_FACE.to_vec()));
            }
            Mutation::SetProp {
                node_id,
                property: PropertyKind::Font,
                value: PropertyValue::Bytes(bytes),
            } => seen
                .font_props
                .push((node_id, FontRefs::from_bytes(bytes.to_vec()).refs())),
            Mutation::SetProp {
                node_id,
                property: PropertyKind::SpanFonts,
                value: PropertyValue::Bytes(_),
            } => seen.span_fonts.push(node_id),
            Mutation::SetProp {
                node_id,
                value: PropertyValue::String(text),
                ..
            } => seen.texts.push((node_id, text.to_string())),
            _ => {}
        }
    }
    seen
}

#[track_caller]
fn asset_of(seen: &Seen, bytes: &[u8]) -> u32 {
    let matching: Vec<u32> = seen
        .fonts
        .iter()
        .filter(|(_, registered)| registered.as_slice() == bytes)
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(
        matching.len(),
        1,
        "the face is registered exactly once in the first batch: {:?}",
        seen.fonts.iter().map(|(id, _)| id).collect::<Vec<_>>()
    );
    matching[0]
}

#[track_caller]
fn font_of_text(seen: &Seen, text: &str) -> Vec<FontRef> {
    let nodes: Vec<u32> = seen
        .texts
        .iter()
        .filter(|(_, written)| written.contains(text))
        .map(|(node, _)| *node)
        .collect();
    assert!(
        !nodes.is_empty(),
        "no node draws {text:?}: {:?}",
        seen.texts
    );
    seen.font_props
        .iter()
        .find(|(node, _)| nodes.contains(node))
        .map(|(_, refs)| refs.clone())
        .unwrap_or_else(|| {
            panic!(
                "the node drawing {text:?} has no font list: {:?}",
                seen.font_props
            )
        })
}

#[track_caller]
fn measured_with(text: &str) -> Vec<FontRef> {
    MEASURED.with(|slot| {
        slot.borrow()
            .iter()
            .find(|(asked, _)| asked == text)
            .map(|(_, refs)| refs.clone())
            .unwrap_or_else(|| panic!("the renderer was not asked to measure {text:?}"))
    })
}

/// A family declared with `@font-face` from a `data:` URL is registered once as a font
/// asset, and the font list of text in that family names the asset in the family's place,
/// both in what the renderer measures and in what it draws. A family nobody declares stays
/// a system family, and a later frame registers nothing again.
#[test]
fn fr34_5_font_face_registers_family() {
    install();
    let mut host = Host::html(app, config);
    let first = seen(host.rebuild().unwrap());

    let label = asset_of(&first, LABEL_FACE);
    let expected = vec![
        FontRef::Asset(label),
        FontRef::Generic(GenericFamily::SansSerif),
    ];
    assert_eq!(
        font_of_text(&first, "Label text"),
        expected,
        "the drawn font list of the declared family"
    );
    assert_eq!(
        measured_with("Label text").first(),
        Some(&FontRef::Asset(label)),
        "the measured font list of the declared family"
    );
    assert_eq!(
        font_of_text(&first, "Plain text"),
        vec![
            FontRef::System("Menlo".to_string()),
            FontRef::Generic(GenericFamily::Monospace)
        ],
        "a family no @font-face declares is unchanged"
    );
    assert_eq!(
        measured_with("Plain text"),
        vec![FontRef::System("Menlo".to_string())],
        "a family no @font-face declares is measured as a system family"
    );

    // The same bytes registered again are the same asset: nothing new goes out.
    assert_eq!(
        dioxus_compose::asset::register_owned(AssetKind::Font, LABEL_FACE.to_vec()),
        label,
        "the face is registered under one id for its bytes"
    );

    // An unchanged frame registers nothing and sets no font again.
    let asked = ASKED.with(|asked| *asked.borrow());
    let later = seen(host.render_frame(16_666_667).unwrap());
    assert!(
        later.fonts.is_empty() && later.font_props.is_empty(),
        "an unchanged frame sends no font records: {} assets, {} font lists",
        later.fonts.len(),
        later.font_props.len()
    );

    // A second document asks the resolver for the icon font once, and laying it out again
    // asks nothing.
    let mut dom = HtmlDom::with_config(app, config());
    dom.layout(400.0, 300.0, 1.0);
    dom.layout(400.0, 300.0, 1.0);
    dom.layout(500.0, 300.0, 1.0);
    let _ = dom.plan(&mut LiteralColours).expect("laid out");
    assert_eq!(
        ASKED.with(|asked| *asked.borrow()),
        asked + 1,
        "the icon font's URL is asked about once per document"
    );
}

/// A `::before` whose `content` is a private-use-area letter, in an element whose
/// `font-family` is an `@font-face` family loaded through the resolver, is measured and drawn
/// with that face's asset.
#[test]
fn fr34_5_codicon_glyph_draws_from_before() {
    install();
    let mut host = Host::html(app, config);
    let first = seen(host.rebuild().unwrap());

    let codicon = asset_of(&first, CODICON_FACE);
    // The `::before` text is the only text of the inline-block's formatting context, so it
    // is one run in the pseudo-element's style: a Text whose own Font names the face, with
    // no span font table.
    assert_eq!(
        font_of_text(&first, GLYPH),
        vec![FontRef::Asset(codicon)],
        "the icon letter is drawn in the icon font"
    );
    let glyph_nodes: Vec<u32> = first
        .texts
        .iter()
        .filter(|(_, written)| written.contains(GLYPH))
        .map(|(node, _)| *node)
        .collect();
    assert!(
        !first
            .span_fonts
            .iter()
            .any(|node| glyph_nodes.contains(node)),
        "the icon letter carries its font as the Text's Font, not in a span font table"
    );
    assert_eq!(
        measured_with(GLYPH),
        vec![FontRef::Asset(codicon)],
        "the icon letter is measured in the icon font"
    );
}

const DUO_REGULAR: &[u8] = b"\x00\x01\x00\x00duo-regular-400";
const DUO_BOLD: &[u8] = b"\x00\x01\x00\x00duo-bold-700";
const MEDIA_FACE: &[u8] = b"\x00\x01\x00\x00media-face";
const NEVER_FACE: &[u8] = b"\x00\x01\x00\x00never-face";

fn matching_config() -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![
            "html, body { margin: 0; padding: 0; } \
             @font-face { font-family: Duo; font-weight: 700; \
                 src: url(data:font/ttf;base64,AAEAAGR1by1ib2xkLTcwMA==); } \
             @font-face { font-family: Duo; font-weight: 400; font-style: normal; \
                 src: url(data:font/ttf;base64,AAEAAGR1by1yZWd1bGFyLTQwMA==); } \
             @media (min-width: 1px) { @font-face { font-family: \"Media Face\"; \
                 src: url(data:font/ttf;base64,AAEAAG1lZGlhLWZhY2U=); } } \
             @media (max-width: 0px) { @font-face { font-family: \"Never Face\"; \
                 src: url(data:font/ttf;base64,AAEAAG5ldmVyLWZhY2U=); } } \
             .duo { font-family: Duo; } \
             .bold { font-weight: 700; } \
             .semibold { font-weight: 600; } \
             .light { font-weight: 300; } \
             .italic { font-style: italic; } \
             .media { font-family: \"Media Face\"; } \
             .never { font-family: \"Never Face\"; }"
                .to_string(),
        ],
        ..HtmlConfig::default()
    }
}

fn matching_app() -> Element {
    rsx! {
        div { class: "duo", "Duo regular" }
        div { class: "duo bold", "Duo bold" }
        div { class: "duo semibold", "Duo semibold" }
        div { class: "duo light", "Duo light" }
        div { class: "duo italic", "Duo italic" }
        div { class: "duo bold italic", "Duo bold italic" }
        div { class: "media", "Media text" }
        div { class: "never", "Never text" }
    }
}

/// Of two faces of one family, 400 and 700, the face CSS font matching picks for the text's
/// weight and slant is the one its font list names: bold text gets the 700 face, 600 the
/// nearest heavier (700), 300 the nearest heavier (400), and italic text with no italic face
/// falls back to the upright face of its weight. An `@font-face` inside an `@media` block
/// counts when the query matches the device and not when it does not.
#[test]
fn fr34_5_font_face_matches_weight_and_style() {
    install();
    let mut host = Host::html(matching_app, matching_config);
    let first = seen(host.rebuild().unwrap());

    let regular = asset_of(&first, DUO_REGULAR);
    let bold = asset_of(&first, DUO_BOLD);
    for (text, face) in [
        ("Duo regular", regular),
        ("Duo bold", bold),
        ("Duo semibold", bold),
        ("Duo light", regular),
        ("Duo italic", regular),
        ("Duo bold italic", bold),
    ] {
        assert_eq!(
            font_of_text(&first, text),
            vec![FontRef::Asset(face)],
            "the face drawn for {text:?}"
        );
        assert_eq!(
            measured_with(text),
            vec![FontRef::Asset(face)],
            "the face measured for {text:?}"
        );
    }

    let media = asset_of(&first, MEDIA_FACE);
    assert_eq!(
        font_of_text(&first, "Media text"),
        vec![FontRef::Asset(media)],
        "a face declared in a matching @media block is used"
    );
    assert!(
        !first
            .fonts
            .iter()
            .any(|(_, bytes)| bytes.as_slice() == NEVER_FACE),
        "a face declared in an @media block that does not match is not registered"
    );
    assert_eq!(
        font_of_text(&first, "Never text"),
        vec![FontRef::System("Never Face".to_string())],
        "a family declared only in a non-matching @media block is a system family"
    );
}

const ISLAND_A: &[u8] = b"\x00\x01\x00\x00island-a";
const ISLAND_B: &[u8] = b"\x00\x01\x00\x00island-b";

fn island(data: &str) -> HtmlConfig {
    HtmlConfig {
        stylesheets: vec![format!(
            "html, body {{ margin: 0; padding: 0; }} \
             @font-face {{ font-family: Island; src: url(data:font/ttf;base64,{data}); }} \
             div {{ font-family: Island, sans-serif; }}"
        )],
        ..HtmlConfig::default()
    }
}

fn island_app() -> Element {
    rsx! { div { "Island text" } }
}

/// The font list the bridge sends for the island's text.
fn island_font(dom: &mut HtmlDom, bridge: &mut PlanBridge) -> Vec<FontRef> {
    let mut batch = dioxus_compose::Batch::new();
    batch.begin();
    let plan = dom.plan(&mut LiteralColours).expect("laid out");
    bridge.apply(plan, (400.0, 300.0), &*dom, &mut batch);
    let bytes = batch.finish().unwrap().to_vec();
    font_of_text(&seen(&bytes), "Island text")
}

/// Two documents on one thread that declare the same family with different bytes each draw
/// their text in their own face, however their layouts and plans interleave.
#[test]
fn fr34_5_font_face_is_per_document() {
    install();
    let mut a = HtmlDom::with_config(island_app, island("AAEAAGlzbGFuZC1h"));
    let mut b = HtmlDom::with_config(island_app, island("AAEAAGlzbGFuZC1i"));
    a.layout(400.0, 300.0, 1.0);
    b.layout(400.0, 300.0, 1.0);

    let id_a = dioxus_compose::asset::register_owned(AssetKind::Font, ISLAND_A.to_vec());
    let id_b = dioxus_compose::asset::register_owned(AssetKind::Font, ISLAND_B.to_vec());
    assert_ne!(id_a, id_b, "different bytes are different assets");

    let mut bridge_a = PlanBridge::new();
    let mut bridge_b = PlanBridge::new();
    let sans = FontRef::Generic(GenericFamily::SansSerif);
    assert_eq!(
        island_font(&mut a, &mut bridge_a),
        vec![FontRef::Asset(id_a), sans.clone()],
        "the first document, planned after the second was laid out, uses its own face"
    );
    assert_eq!(
        island_font(&mut b, &mut bridge_b),
        vec![FontRef::Asset(id_b), sans],
        "the second document uses its own face"
    );
}

const LATE_FACE: &[u8] = b"\x00\x01\x00\x00late-face";

fn late_app() -> Element {
    rsx! {
        div { class: "late", "Late text" }
        select { class: "late", option { "One" } option { "Two" } }
    }
}

/// A face that starts to apply after the page was first drawn (here a `@media` block that
/// begins to match) reaches text already drawn: the Text and every option of a `<select>`
/// are sent the new font list.
#[test]
fn fr34_5_font_face_applied_later_reaches_drawn_text_and_options() {
    install();
    let mut dom = HtmlDom::with_config(
        late_app,
        HtmlConfig {
            stylesheets: vec![
                "html, body { margin: 0; padding: 0; } \
                 @media (prefers-reduced-motion: reduce) { @font-face { font-family: Late; \
                     src: url(data:font/ttf;base64,AAEAAGxhdGUtZmFjZQ==); } } \
                 .late { font-family: Late, sans-serif; }"
                    .to_string(),
            ],
            ..HtmlConfig::default()
        },
    );
    let mut bridge = PlanBridge::new();
    let mut apply = |dom: &mut HtmlDom| {
        dom.layout(400.0, 300.0, 1.0);
        let mut batch = dioxus_compose::Batch::new();
        batch.begin();
        let plan = dom.plan(&mut LiteralColours).expect("laid out");
        bridge.apply(plan, (400.0, 300.0), &*dom, &mut batch);
        seen(batch.finish().unwrap())
    };
    let sans = FontRef::Generic(GenericFamily::SansSerif);
    let before = apply(&mut dom);
    assert_eq!(
        font_of_text(&before, "Late text"),
        vec![FontRef::System("Late".to_string()), sans.clone()],
        "before the block matches, the family is a system family"
    );

    dom.set_reduced_motion(true);
    let after = apply(&mut dom);
    let late = dioxus_compose::asset::register_owned(AssetKind::Font, LATE_FACE.to_vec());
    let expected = vec![FontRef::Asset(late), sans];
    let sent = after
        .font_props
        .iter()
        .filter(|(_, refs)| *refs == expected)
        .count();
    assert!(
        sent >= 3,
        "the drawn text and both options are sent the face, {sent} lists were: {:?}",
        after.font_props
    );
}

/// The definition of a `@custom-media` condition lives in the cascade's data, which
/// blitz-dom lends out only with the patch 0006-expose-stylist.
#[cfg(feature = "patched-blitz")]
mod custom_media {
    use super::*;

    const WIDE_FACE: &[u8] = b"\x00\x01\x00\x00wide-face";

    fn wide_app() -> Element {
        rsx! {
            div { class: "wide", "Wide text" }
        }
    }

    /// The font lists the first plan of a page laid out `width` wide sends.
    fn first_fonts_at(width: f32) -> Seen {
        let mut dom = HtmlDom::with_config(
            wide_app,
            HtmlConfig {
                stylesheets: vec![
                    "html, body { margin: 0; padding: 0; } \
                 @custom-media --wide (min-width: 600px); \
                 @media (--wide) { @font-face { font-family: Wide; \
                     src: url(data:font/ttf;base64,AAEAAHdpZGUtZmFjZQ==); } } \
                 .wide { font-family: Wide, sans-serif; }"
                        .to_string(),
                ],
                ..HtmlConfig::default()
            },
        );
        let mut bridge = PlanBridge::new();
        dom.layout(width, 300.0, 1.0);
        let mut batch = dioxus_compose::Batch::new();
        batch.begin();
        let plan = dom.plan(&mut LiteralColours).expect("laid out");
        bridge.apply(plan, (width, 300.0), &dom, &mut batch);
        seen(batch.finish().unwrap())
    }

    /// An `@font-face` inside an `@media` block that names a `@custom-media` condition counts
    /// when the condition matches the device, on the first frame, and not when it does not.
    /// The definition lives in the cascade's data, which blitz-dom lends out only with the
    /// workspace patch.
    #[test]
    fn fr34_5_font_face_in_a_custom_media_block_follows_the_viewport() {
        install();
        // A bare batch holds no asset registrations (only the Host's frame drains the
        // asset queue), so the face is told by its id, which the same bytes always get.
        let face = dioxus_compose::asset::register_owned(AssetKind::Font, WIDE_FACE.to_vec());
        let wide = first_fonts_at(800.0);
        assert_eq!(
            font_of_text(&wide, "Wide text"),
            vec![
                FontRef::Asset(face),
                FontRef::Generic(GenericFamily::SansSerif)
            ],
            "at 800px the --wide block matches and the face is used"
        );

        install();
        let narrow = first_fonts_at(400.0);
        let narrow_font = font_of_text(&narrow, "Wide text");
        assert!(
            !narrow_font.contains(&FontRef::Asset(face)),
            "at 400px the --wide block does not match and the face is not used: {narrow_font:?}"
        );
        assert_eq!(
            narrow_font,
            vec![
                FontRef::System("Wide".to_string()),
                FontRef::Generic(GenericFamily::SansSerif)
            ],
            "at 400px the family is a system family"
        );
    }
}
