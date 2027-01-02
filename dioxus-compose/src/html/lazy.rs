//! A long list of HTML rows, drawn by the renderer's own lazy list.
//!
//! The renderer decides which rows exist: it knows where the list is scrolled and how tall
//! the rows it has shown are, asks for a run of rows, and keeps its place by their keys.
//! The page makes the rows of that run and the one the keyboard focus is in, as the widget
//! lists do ([`use_lazy_items`]), and CSS lays each one out at the list's width. Nothing here
//! reads a scroll offset or guesses a row's height.

use std::cell::RefCell;
use std::rc::Rc;

use compose_rust::RangeRequest;
use dioxus_core::{Attribute, AttributeValue, Callback, Element, Event, use_drop, use_hook};
use dioxus_core_macro::{Props, component, rsx};
use dioxus_html as dioxus_elements;
use dioxus_html::{MountedData, ScrollToOptions};
use dioxus_signals::{CopyValue, WritableExt as _};

use crate::dom::scroll_to_row;
use crate::lazy::{ask, use_lazy_items};

/// The list a [`LazyRowsState`] moves, and a move asked for before there was one.
#[derive(Default)]
struct Target {
    list: Option<Rc<MountedData>>,
    asked: Option<(usize, ScrollToOptions)>,
}

/// Moves a [`LazyRows`] from code. Made with [`use_lazy_rows_state`] and handed to the list
/// as `state`.
#[derive(Clone, Copy, PartialEq)]
pub struct LazyRowsState(CopyValue<Target>);

impl LazyRowsState {
    /// Scrolls the list so that the row at `index` is in view, whether or not the row
    /// exists yet. `options.vertical` says where in the view it goes, and the default
    /// options move only as far as it takes to show the row. Asked while no list is drawn,
    /// the last call takes effect when one is.
    pub fn scroll_to_row(mut self, index: usize, options: ScrollToOptions) {
        let mut target = self.0.write();
        match &target.list {
            Some(list) => scroll_to_row(list, index, &options),
            None => target.asked = Some((index, options)),
        }
    }

    fn mounted(mut self, list: Rc<MountedData>) {
        let mut target = self.0.write();
        if let Some((index, options)) = target.asked.take() {
            scroll_to_row(&list, index, &options);
        }
        target.list = Some(list);
    }

    /// The list went away, so the next move waits for another one. Nothing changes when
    /// another list already took its place, or when the state went first.
    fn unmounted(mut self, list: &Rc<MountedData>) {
        if let Ok(mut target) = self.0.try_write()
            && target
                .list
                .as_ref()
                .is_some_and(|held| Rc::ptr_eq(held, list))
        {
            target.list = None;
        }
    }
}

/// The state of a [`LazyRows`], kept for as long as the component that calls this.
pub fn use_lazy_rows_state() -> LazyRowsState {
    use_hook(|| LazyRowsState(CopyValue::new(Target::default())))
}

/// A list of `count` rows of HTML of which only the rows in view, and a few beside them,
/// exist.
///
/// ```
/// use dioxus_compose::html::prelude::*;
///
/// fn numbers() -> Element {
///     rsx! {
///         LazyRows {
///             class: "numbers",
///             count: 10_000,
///             row: |index: usize| rsx! { div { class: "line", "{index}" } },
///         }
///     }
/// }
/// ```
///
/// The list is a `div` that scrolls down. **CSS has to give it a height** (`height`, or a
/// flex or grid track that is sized from outside): a list that is as tall as its rows is
/// empty at first, so it never has room to ask for one.
///
/// Each row is a block as wide as the list and as tall as CSS makes it, and its height may
/// change at any time. The rows follow each other with nothing between them: `gap`, and
/// padding at the list's top and bottom, have no effect, so space belongs in the rows. A
/// row is the only child of a box of its own, so `:nth-child` and sibling selectors do not
/// see the rows around it: give a row its class from its index.
///
/// A row that leaves the run goes away with the state of its components, unless the
/// keyboard focus is in it. What has to outlive that is kept in the page's own state.
///
/// For rows wider than the list, give the list the width of the widest row and put it in an
/// element that scrolls sideways (`overflow-x: auto; overflow-y: hidden`). All rows then
/// move together.
#[component]
pub fn LazyRows(
    /// How many rows the whole list has.
    count: usize,
    /// A name for the row at an index, unique in the list, that stays with the row when its
    /// index changes. Without it a row is known by its index.
    #[props(default)]
    key_of: Option<Callback<usize, String>>,
    /// The row at an index. Called only for rows the renderer asked for.
    row: Callback<usize, Element>,
    /// Lets code scroll the list.
    #[props(default)]
    state: Option<LazyRowsState>,
    #[props(into, default)] id: Option<String>,
    #[props(into, default)] class: Option<String>,
    #[props(into, default)] style: Option<String>,
    #[props(into, default)] role: Option<String>,
    #[props(into, default)] aria_label: Option<String>,
) -> Element {
    let (items, asked) = use_lazy_items(count, key_of);
    let style = style.unwrap_or_default();
    let drawn = use_hook(|| Rc::new(RefCell::new(None::<Rc<MountedData>>)));
    use_drop({
        let drawn = drawn.clone();
        move || {
            if let (Some(state), Some(list)) = (state, drawn.borrow().as_ref()) {
                state.unmounted(list);
            }
        }
    });
    // `rsx!` has no name for this listener, which only the renderer's list calls.
    let on_range = use_hook(|| {
        Attribute::new(
            "onrangerequest",
            AttributeValue::listener(move |event: Event<RangeRequest>| {
                ask(asked, &event.data());
            }),
            None,
            false,
        )
    });
    rsx! {
        div {
            id,
            class,
            role,
            aria_label,
            // After the page's own, because the list is nothing without its scroll.
            style: "{style}; overflow: hidden auto",
            "data-compose-lazy-rows": "{count}",
            onmounted: move |event: Event<MountedData>| {
                if let Some(state) = state {
                    drawn.replace(Some(event.data()));
                    state.mounted(event.data());
                }
            },
            ..vec![on_range],
            for (index, key) in items {
                // A `flow-root` keeps the margins of the row's content inside it, so a row
                // is as tall whichever row is above it.
                div {
                    key: "{key}",
                    style: "display: flow-root",
                    "data-compose-lazy-index": "{index}",
                    "data-compose-lazy-key": "{key}",
                    {row.call(index)}
                }
            }
        }
    }
}
