//! The attributes every widget takes, in one list.
//!
//! In Compose a Modifier applies to any composable, and the same has to be true here or an
//! application cannot give a widget padding, a background, a corner or a border. The list
//! below is read twice: by `modifier_attributes!`, which declares the attributes on every
//! element `rsx!` resolves, and by [`ModifierExtension`], which a widget's props take as
//! typed methods.
//!
//! A widget takes the methods with `#[props(extends = modifier)] attributes:
//! Vec<Attribute>` and writes what it was given with `..common_attributes(attributes)`.

use dioxus_core::{Attribute, AttributeValue, HasAttributes, SuperInto};

use crate::widgets::{Backdrop, Semantics, SizeIn, opt_dp, opt_paint, opt_role};
use compose_rust::schema::{Paint, ShapeRole, SpaceRole};

/// Hands the list to the macro named. An entry is an attribute's name, then `= "..."` where
/// the name it is written under differs, then, for one a widget's props take, the argument,
/// its type and the attribute value made of it.
macro_rules! modifier_list {
    ($read:ident) => {
        $read! {
            weight(dp: Option<f32> => opt_dp(dp));
            weight_unfilled;
            fill_max_width(fill: bool => fill.then_some(true));
            fill_max_height(fill: bool => fill.then_some(true));
            width(dp: Option<f32> => opt_dp(dp));
            height(dp: Option<f32> => opt_dp(dp));
            padding(dp: Option<f32> => opt_dp(dp));
            padding_role(role: Option<SpaceRole> => opt_role(role));
            background(paint: Option<Paint> => opt_paint(paint));
            shape_role(
                /// The shape the design system gives a role. Given with `corner_radius`, the
                /// radius is the one drawn.
                role: Option<ShapeRole> => opt_role(role)
            );
            corner_radius(dp: Option<f32> => opt_dp(dp));
            border_width(dp: Option<f32> => opt_dp(dp));
            border_color(paint: Option<Paint> => opt_paint(paint));
            elevation(dp: Option<f32> => opt_dp(dp));
            onclickable;
            observe_size;
            // How important this node's changes are. Every widget takes it, because
            // anything that appears, moves or resizes has changes to run.
            motion;
            // What this node's surface is made of, where it has one.
            material;
            backdrop(
                /// What the application drew behind the node, blurred, desaturated and tinted
                /// inside its outline. Left out, nothing is sent.
                backdrop: Option<Backdrop> => backdrop.map(Backdrop::attribute)
            );
            mask(
                /// A registered brush the node and its children are seen through, as CSS
                /// `mask-image`: where the brush is clear, so is the node. Left out, nothing
                /// is sent.
                mask: Option<compose_rust::ui::Mask> => mask.map(AttributeValue::any_value)
            );
            size_motion(
                /// Moves the node's size to the size it is laid out at, while its children
                /// keep theirs and are cut by the moving bounds. Left out, a change of size
                /// is at once.
                motion: Option<compose_rust::ui::SizeMotion> => motion.map(AttributeValue::any_value)
            );
            // Willingness to have files dropped, said by having somewhere to report them.
            // A node without a handler is never told files are over it, which is what
            // keeps a screen from lighting up every container it has.
            onfilesentered;
            onfilesleft;
            onfilesdropped;
            // Pointer input is subscribed to by naming the kinds, and a handler is only
            // announced to the Renderer for a node that names some.
            pointer_kinds;
            onpointer;
            // The scrolls inside a node are subscribed to the same way: the phases as a
            // mask, and the handler that hears them.
            nested_scroll_kinds;
            onnestedscroll;
            // A container that draws its own text takes it from the input method by having
            // somewhere to report it, and says where its caret is drawn.
            ontextinput;
            text_input_caret;
            // What the Host resolved from CSS for the node, or the application chose.
            cursor;
            user_select;
            // The elements an HTML and CSS screen is drawn with. The ones with more than one
            // number carry the whole `compose_rust::Modifier`, so the numbers of one box
            // arrive together as one record.
            offset;
            required_size;
            border_each;
            corner_each;
            shadow;
            clip;
            alpha;
            transform;
            // Values the Renderer animates to on its own clock whenever they change.
            animated_alpha;
            animated_background;
            animated_offset;
            tear_off_key;
            onwindowdragover;
            #[cfg(feature = "webview")]
            onwebnavigationstarting;
            #[cfg(feature = "webview")]
            onwebnewwindowrequested;
            #[cfg(feature = "webview")]
            onwebloadfinished;
            #[cfg(feature = "webview")]
            onwebtitlechanged;
            #[cfg(feature = "webview")]
            onwebmessage;
            #[cfg(feature = "webview")]
            onwebresourcerequested;
            #[cfg(feature = "webview")]
            onwebresourcecancelled;
            #[cfg(feature = "webview")]
            onwebscriptresult;
            #[cfg(feature = "webview")]
            onwebfocusleaving;
            #[cfg(feature = "webview")]
            onwebprocessgone;
            #[cfg(feature = "webview")]
            onwebviewunavailable;
            on_window_drag_over = "onwindowdragover";
            match_parent_size;
            window_drag;
            press_feedback;
            // A CSS 3D transform, carried as the whole `Modifier::Transform3D`. It takes the
            // chain position a 2D `transform` takes, so a node has one or the other.
            transform_3d;
            // What the node is to assistive technology, as a `Modifier::Semantics`, and the
            // name it reads, which is a property because a string does not fit a modifier.
            semantics(semantics: Option<Semantics> => semantics.map(Semantics::attribute));
            accessible_name(name: Option<String> => name);
            // The option a combobox's keys point at while focus stays on the combobox, as
            // `aria-activedescendant` does on a page: the option names itself with
            // `descendant_key`, and the combobox names that key with `active_descendant`.
            descendant_key(key: Option<String> => key);
            active_descendant(key: Option<String> => key);
            // How the node's rounded corners curve, from 0 to 1.
            corner_curve(curve: Option<f32> => opt_dp(curve));
            // Background image layers over the background colour, up to four, each a
            // `BackgroundBrush` modifier of its own.
            background_brush;
            // The bounds the node's size is kept within, as a `Modifier::SizeIn`, and the
            // width over height it is sized to, as a number or a `Modifier::AspectRatio`.
            size_in(bounds: Option<SizeIn> => bounds.map(SizeIn::attribute));
            aspect_ratio(ratio: Option<f32> => opt_dp(ratio));
            // The least size in dp of the area that takes the node's presses.
            min_touch_target(dp: Option<f32> => opt_dp(dp));
            // A paint laid over the node and its content, in its background's outline.
            overlay(paint: Option<Paint> => opt_paint(paint));
            // Pinned to the start edge of the scrolling container it is in.
            sticky(on: bool => on.then_some(true));
            // Measured with no maximum width, so an observed size is what its content asks.
            unbounded_width(on: bool => on.then_some(true));
        }
    };
}

/// The name an attribute is written under.
macro_rules! modifier_name {
    ($name:ident) => {
        stringify!($name)
    };
    ($name:ident = $written:literal) => {
        $written
    };
}

macro_rules! declare_modifiers {
    ($(
        $(#[$cfg:meta])*
        $name:ident $(= $written:literal)?
        $(( $(#[$doc:meta])* $argument:ident: $type:ty => $value:expr ))?;
    )*) => {
        $(
            $(#[$cfg])*
            pub const $name: AttributeDescription =
                (modifier_name!($name $(= $written)?), None, false);
        )*
    };
}

/// The attributes every widget accepts, as the constants `rsx!` resolves on an element.
macro_rules! modifier_attributes {
    () => {
        modifier_list!(declare_modifiers);
    };
}

macro_rules! modifier_methods {
    ($(
        $(#[$cfg:meta])*
        $name:ident $(= $written:literal)?
        $(( $(#[$doc:meta])* $argument:ident: $type:ty => $value:expr ))?;
    )*) => {
        /// The modifiers a widget's props take. `rsx!` calls these on the widget's builder,
        /// so the trait has to be in scope where the widget is written; the prelude has it.
        pub trait ModifierExtension: HasAttributes + Sized {
            $($(
                $(#[$doc])*
                fn $name<M>(self, $argument: impl SuperInto<$type, M>) -> Self {
                    let $argument: $type = $argument.super_into();
                    self.push_attribute(stringify!($name), None, $value, false)
                }
            )?)*

            /// With `false`, `weight` takes up to its share of the room left without
            /// stretching a shorter child to fill it, as Compose's `weight(w, fill = false)`.
            fn weight_fill(self, fill: bool) -> Self {
                self.push_attribute(WEIGHT_FILL, None, fill, false)
            }

            /// With `true`, `aspect_ratio` tries the height's constraints before the width's.
            fn match_height_constraints_first(self, first: bool) -> Self {
                self.push_attribute(HEIGHT_FIRST, None, first, false)
            }
        }
    };
}

/// The two names that say how another attribute is written. [`common_attributes`] takes them
/// out, so neither reaches an element.
const WEIGHT_FILL: &str = "weight_fill";
const HEIGHT_FIRST: &str = "match_height_constraints_first";

modifier_list!(modifier_methods);

/// The value `name` was given last.
fn last<'a>(attributes: &'a [Attribute], name: &str) -> Option<&'a AttributeValue> {
    attributes
        .iter()
        .rev()
        .find(|attribute| attribute.name == name)
        .map(|attribute| &attribute.value)
}

/// What a widget was given through [`ModifierExtension`], as its element takes it: each name
/// once, with the value given last, in the order of the names.
///
/// The order is not for looks. Dioxus compares the old and the new list side by side and
/// takes both to be sorted by name. In any other order it takes an attribute that only moved
/// for one that is gone, and clears it after writing it.
pub(crate) fn common_attributes(mut given: Vec<Attribute>) -> Vec<Attribute> {
    let fills = !matches!(last(&given, WEIGHT_FILL), Some(AttributeValue::Bool(false)));
    let height_first = matches!(last(&given, HEIGHT_FIRST), Some(AttributeValue::Bool(true)));
    // A radius and a shape role are one place in the chain, where the radius wins.
    let has_radius = !matches!(
        last(&given, "corner_radius"),
        None | Some(AttributeValue::None)
    );
    given.retain(|attribute| match attribute.name {
        WEIGHT_FILL | HEIGHT_FIRST => false,
        "shape_role" => !has_radius,
        _ => true,
    });
    for attribute in &mut given {
        match attribute.name {
            "weight" if !fills => attribute.name = "weight_unfilled",
            "aspect_ratio" if height_first => {
                if let AttributeValue::Float(ratio) = attribute.value {
                    attribute.value =
                        AttributeValue::any_value(compose_rust::Modifier::AspectRatio {
                            ratio: ratio as f32,
                            match_height_constraints_first: true,
                        });
                }
            }
            _ => {}
        }
    }
    // A stable sort, so of two with one name the one given last is still the later.
    given.sort_by_key(|attribute| attribute.name);
    given.dedup_by(|later, kept| {
        let same = later.name == kept.name;
        if same {
            std::mem::swap(later, kept);
        }
        same
    });
    given
}
