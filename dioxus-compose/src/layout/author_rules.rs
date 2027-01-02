//! The rules of a document's own stylesheets that apply to it now, for what blitz-dom keeps to
//! itself.

use blitz_dom::BaseDocument;
use blitz_dom::node::SpecialElementData;
use style::shared_lock::SharedRwLockReadGuard;
use style::stylesheets::{CssRule, CustomMediaMap, StylesheetInDocument};

/// Gives `visit` every rule that applies, in the order of the document's stylesheets.
///
/// A rule inside `@media` counts when its query matches the device the document is styled
/// for, and one inside `@supports` when the condition holds, as the style engine decides.
/// An `@import`ed sheet has no rules to give, since the document never loads one: its network
/// provider drops the request.
pub(crate) fn for_each_author_rule(
    doc: &mut BaseDocument,
    mut visit: impl FnMut(&CssRule, &SharedRwLockReadGuard<'_>),
) {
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
            visit(rule, &guard);
        }
    }
}
