//! Fonts a page declares with `@font-face`, registered with the renderer and named by id.
//!
//! blitz-dom asks its network provider for the fonts a linked stylesheet declares and none
//! for a `<style>` element, and the provider this crate gives it drops every request
//! anyway. So the faces are read here, from every stylesheet in the document, and their
//! bytes come from where an image's come from: a `data:` URL is decoded in place, and any
//! other URL is asked of the application's [`ResourceResolver`](super::image::ResourceResolver)
//! through [`font`](super::image::ResourceResolver::font).
//!
//! Each face's bytes are registered once as an `AssetKind::Font` asset, and a URL already
//! loaded is not loaded again, so a page laid out every frame registers nothing new after
//! its first frame. A `font-family` list that names a declared family then carries the
//! asset of the face that matches the text's weight and slant in that position, in what
//! the renderer measures and in what it draws, instead of a system family of that name.
//! The families travel with the document (to its measurer and in its plan), so each page
//! on a screen uses its own.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use blitz_dom::BaseDocument;
use blitz_dom::node::SpecialElementData;
use compose_rust::asset::{AssetHold, hold};
use compose_rust::schema::AssetKind;
use style::font_face::Source;
use style::stylesheets::{CssRule, CustomMediaMap, StylesheetInDocument};
use style::values::computed::font::FontStyle;

use super::image::{ResourceResolver, as_written};

/// The slant a face declares with its `font-style` descriptor.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Slant {
    Normal,
    Italic,
    Oblique,
}

/// One `@font-face` rule that loaded: its asset and the descriptors that pick it.
#[derive(Clone, Debug, PartialEq)]
struct Face {
    font: AssetHold,
    /// The `font-weight` range, both ends inclusive.
    weight: (f32, f32),
    slant: Slant,
}

/// The families one document declares with `@font-face`, each with the faces that loaded.
///
/// Cheap to clone and to compare: the same declarations are one shared list. Each document
/// keeps its own, so two pages on one screen use the faces their own stylesheets declare.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DeclaredFonts(Rc<Vec<(String, Vec<Face>)>>);

impl DeclaredFonts {
    /// The asset of the face of `family` that CSS font matching picks for text of `weight`
    /// (`0` reads as 400) that is or is not `italic`, or `None` when no `@font-face`
    /// declares the family. Family names match without regard to ASCII case.
    ///
    /// Matching follows CSS Fonts 4, 5.2: the slant narrows the faces first (italic text
    /// takes an italic face, then an oblique one, then an upright one; upright text takes
    /// an upright face, then an oblique one, then an italic one), then the weight picks
    /// among those. A face whose range holds the weight wins. Otherwise, for a weight from
    /// 400 to 500 the nearest heavier face up to 500 is taken, then the nearest lighter,
    /// then the nearest heavier past 500; below 400 the nearest lighter, then the nearest
    /// heavier; above 500 the nearest heavier, then the nearest lighter.
    pub(crate) fn face(&self, family: &str, weight: f32, italic: bool) -> Option<u32> {
        let faces = &self
            .0
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(family))?
            .1;
        let order: [Slant; 3] = if italic {
            [Slant::Italic, Slant::Oblique, Slant::Normal]
        } else {
            [Slant::Normal, Slant::Oblique, Slant::Italic]
        };
        let slant = order
            .into_iter()
            .find(|slant| faces.iter().any(|face| face.slant == *slant))?;
        let weight = if weight > 0.0 { weight } else { 400.0 };
        faces
            .iter()
            .filter(|face| face.slant == slant)
            .min_by(|a, b| {
                weight_rank(a.weight, weight)
                    .partial_cmp(&weight_rank(b.weight, weight))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|face| face.font.id())
    }
}

/// How well a face of weight range `range` serves `wanted`: lower is better, as a tier
/// (the order CSS tries the directions in) and a distance within it.
fn weight_rank(range: (f32, f32), wanted: f32) -> (u8, f32) {
    let (min, max) = range;
    if min <= wanted && wanted <= max {
        return (0, 0.0);
    }
    let heavier = min > wanted;
    let distance = if heavier { min - wanted } else { wanted - max };
    if (400.0..=500.0).contains(&wanted) {
        if heavier && min <= 500.0 {
            (1, distance)
        } else if !heavier {
            (2, distance)
        } else {
            (3, distance)
        }
    } else if wanted < 400.0 {
        if heavier {
            (2, distance)
        } else {
            (1, distance)
        }
    } else if heavier {
        (1, distance)
    } else {
        (2, distance)
    }
}

thread_local! {
    /// The faces of the document whose layout pass is running on this thread, which the
    /// renderer measurer builds its font lists against. Set only for the length of a pass.
    static IN_LAYOUT: RefCell<DeclaredFonts> = RefCell::new(DeclaredFonts::default());
}

/// Puts back the faces that were current before a layout pass began, when the pass ends.
pub(crate) struct LayoutFonts(Option<DeclaredFonts>);

/// Makes `fonts` the faces the running layout pass measures with, until the returned guard
/// is dropped.
pub(crate) fn enter_layout(fonts: &DeclaredFonts) -> LayoutFonts {
    LayoutFonts(Some(IN_LAYOUT.with_borrow_mut(|current| {
        std::mem::replace(current, fonts.clone())
    })))
}

impl Drop for LayoutFonts {
    fn drop(&mut self) {
        if let Some(previous) = self.0.take() {
            IN_LAYOUT.with_borrow_mut(|current| *current = previous);
        }
    }
}

/// The faces of the layout pass running now; none outside a pass.
pub(crate) fn in_layout() -> DeclaredFonts {
    IN_LAYOUT.with_borrow(DeclaredFonts::clone)
}

/// The faces a document declares, and the URLs already loaded for it.
#[derive(Default)]
pub(crate) struct FontFaces {
    /// What each URL loaded to: a share in its asset, or `None` when it could not be loaded, so a
    /// URL nobody can answer is not asked about again on every pass.
    loaded: HashMap<String, Option<AssetHold>>,
    families: DeclaredFonts,
}

impl FontFaces {
    /// The families as last collected.
    pub(crate) fn families(&self) -> &DeclaredFonts {
        &self.families
    }

    /// Reads every `@font-face` rule that applies in the document's stylesheets, loads the
    /// faces not loaded yet and keeps the result. Returns whether the families changed.
    ///
    /// A rule inside `@media` counts when its query matches the device the document is
    /// styled for, and one inside `@supports` when the condition holds, as the style
    /// engine decides for any other rule. The rules of an `@import`ed sheet are read the
    /// same way, but the document never loads one (its network provider drops the
    /// request), so an imported sheet has no rules to give.
    pub(crate) fn collect(
        &mut self,
        doc: &mut BaseDocument,
        mut resolver: Option<&mut dyn ResourceResolver>,
    ) -> bool {
        let mut sheets: Vec<(crate::html::NodeId, _)> = doc
            .tree()
            .iter()
            .filter_map(|(id, node)| match &node.element_data()?.special_data {
                SpecialElementData::Stylesheet(sheet) => Some((id, sheet.clone())),
                _ => None,
            })
            .collect();
        sheets.sort_by_key(|(id, _)| *id);
        // The lock is shared with the document, and holding a handle of its own lets the
        // device be borrowed from the document while the rules are read under it.
        let lock = doc.guard().clone();
        let guard = lock.read();
        // A `@media` block may name a `@custom-media` condition. The cascade keeps the
        // definitions it collected for each origin, and a sheet's queries are evaluated
        // against its own origin's, as the cascade evaluates them. blitz-dom keeps its
        // stylist private, and the workspace patch is what lends it out; without the patch
        // no definitions are known and a query that names one does not match.
        //
        // `stylist_device` brings the device up to date with any viewport or preference
        // change first.
        #[cfg(not(feature = "patched-blitz"))]
        let device = doc.stylist_device();
        #[cfg(feature = "patched-blitz")]
        let (stylist, device) = {
            doc.stylist_device();
            let doc: &BaseDocument = doc;
            (doc.stylist(), doc.stylist().device())
        };
        #[cfg(not(feature = "patched-blitz"))]
        let no_custom_media = CustomMediaMap::default();

        let mut families: Vec<(String, Vec<Face>)> = Vec::new();
        for (_, sheet) in &sheets {
            let contents = sheet.0.contents(&guard);
            #[cfg(feature = "patched-blitz")]
            let custom_media: &CustomMediaMap = stylist
                .cascade_data()
                .borrow_for_origin(contents.origin)
                .custom_media_map();
            #[cfg(not(feature = "patched-blitz"))]
            let custom_media: &CustomMediaMap = &no_custom_media;
            for rule in contents.effective_rules(device, custom_media, &guard) {
                let CssRule::FontFace(face) = rule else {
                    continue;
                };
                let face = face.read_with(&guard);
                let descriptors = &face.descriptors;
                let (Some(family), Some(sources)) = (&descriptors.font_family, &descriptors.src)
                else {
                    continue;
                };
                let name: &str = family.name.as_ref();
                // A face is the first source of its list that loads, as in a browser.
                let font = sources.0.iter().find_map(|source| match source {
                    Source::Url(url) => {
                        let written = match url.url.url() {
                            Some(resolved) => as_written(resolved.as_str()),
                            None => as_written(url.url.as_str()),
                        };
                        self.load(&written, &mut resolver)
                    }
                    Source::Local(_) => None,
                });
                let Some(font) = font else {
                    continue;
                };
                // A range whose bounds are a `calc()` that cannot be resolved here counts as
                // absent, so the face takes the descriptor's initial value.
                let weight = descriptors
                    .font_weight
                    .as_ref()
                    .and_then(|range| range.compute())
                    .map(|range| (range.0.value(), range.1.value()))
                    .unwrap_or((400.0, 400.0));
                let slant = match descriptors
                    .font_style
                    .as_ref()
                    .and_then(|style| style.compute())
                {
                    None => Slant::Normal,
                    Some(range) if range.0 == FontStyle::ITALIC => Slant::Italic,
                    Some(range)
                        if range.0.oblique_degrees() == 0.0 && range.1.oblique_degrees() == 0.0 =>
                    {
                        Slant::Normal
                    }
                    Some(_) => Slant::Oblique,
                };
                let entry = Face {
                    font,
                    weight,
                    slant,
                };
                match families
                    .iter_mut()
                    .find(|(known, _)| known.eq_ignore_ascii_case(name))
                {
                    Some((_, faces)) => {
                        if !faces.contains(&entry) {
                            faces.push(entry);
                        }
                    }
                    None => families.push((name.to_ascii_lowercase(), vec![entry])),
                }
            }
        }
        drop(guard);

        let changed = *self.families.0 != families;
        if changed {
            self.families = DeclaredFonts(Rc::new(families));
        }
        changed
    }

    /// A share in the face at `url`, registering its bytes the first time. The face stays
    /// registered while the document, or text drawn in it, is left.
    fn load(
        &mut self,
        url: &str,
        resolver: &mut Option<&mut dyn ResourceResolver>,
    ) -> Option<AssetHold> {
        if let Some(known) = self.loaded.get(url) {
            return known.clone();
        }
        let font = if url.starts_with("data:") {
            decode_data_url(url).map(|bytes| hold(AssetKind::Font, bytes))
        } else {
            resolver
                .as_deref_mut()
                .and_then(|resolver| resolver.font(url))
                .map(|bytes| hold(AssetKind::Font, bytes))
        };
        self.loaded.insert(url.to_string(), font.clone());
        font
    }
}

/// The bytes of a `data:` URL, base64 or percent-encoded. `None` when it is malformed.
pub(crate) fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if meta
        .rsplit(';')
        .next()
        .is_some_and(|last| last.trim().eq_ignore_ascii_case("base64"))
    {
        decode_base64(&percent_decode(data))
    } else {
        Some(percent_decode(data))
    }
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && at + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[at + 1]), hex(bytes[at + 2]))
        {
            out.push((high << 4) | low);
            at += 3;
            continue;
        }
        out.push(bytes[at]);
        at += 1;
    }
    out
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Standard base64, padding optional, ASCII white space ignored.
fn decode_base64(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for &byte in text {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}
