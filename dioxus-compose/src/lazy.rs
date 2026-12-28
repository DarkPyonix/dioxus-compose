//! Which items of a windowed list exist. The Renderer asks for a range, and the Host makes
//! those items and the one the keyboard focus is in. When items are added or removed before
//! the first one in view, the range moves with it, so the reader keeps the place.

use compose_rust::RangeRequest;
use dioxus_core::{Callback, use_hook};
use dioxus_hooks::use_signal;
use dioxus_signals::{ReadableExt as _, Signal, WritableExt as _};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The items a list makes: a range of them, and one more while the focus is out of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Window {
    start: usize,
    count: usize,
    first_visible: usize,
    focused: Option<usize>,
}

impl Window {
    /// The indices to make out of `total`, in order.
    fn indices(&self, total: usize) -> impl Iterator<Item = usize> + use<> {
        let first = self.start.min(total);
        let last = first.saturating_add(self.count).min(total);
        let focused = self.focused.filter(|index| *index < total);
        focused
            .filter(|index| *index < first)
            .into_iter()
            .chain(first..last)
            .chain(focused.filter(|index| *index >= last))
    }
}

/// A range the Renderer asked for. Numbered, because asking for a range again after items
/// moved is a new request although it reads the same.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Asked {
    serial: u64,
    window: Window,
}

/// What the Renderer was last sent. Its next request counts in this order.
#[derive(Default)]
struct Sent {
    /// The request this answers.
    serial: u64,
    window: Window,
    total: usize,
    /// The index and the key of every item made.
    items: Vec<(usize, String)>,
}

impl Sent {
    /// The window to make now: the one asked for, or the last one again, moved to where its
    /// items are among the new ones.
    fn next(&self, asked: Asked, total: usize, key: &dyn Fn(usize) -> String) -> Window {
        let mut window = if asked.serial == self.serial {
            self.window
        } else {
            asked.window
        };
        // With its first item in view a list shows what is put before it.
        if window.first_visible > 0 {
            let first = window.first_visible;
            // The first visible item, or the nearest one sent that is still there: those
            // after it first, then those before it.
            let after = self.items.partition_point(|(index, _)| *index < first);
            let nearest: Vec<&(usize, String)> = self.items[after..]
                .iter()
                .chain(self.items[..after].iter().rev())
                .collect();
            if let Some((was, is)) = moved(&nearest, self.total, total, key) {
                window.start = (window.start + is).saturating_sub(was);
                window.first_visible = (first + is).saturating_sub(was);
            }
        }
        window.focused = window.focused.and_then(|focused| {
            let item = self.items.iter().find(|(index, _)| *index == focused)?;
            moved(&[item], self.total, total, key).map(|(_, is)| is)
        });
        window
    }
}

/// Where the first of `wanted` that is still in the list was, and where it is. Looks at the
/// place it had, at the place it has if everything that changed is before it, and then at
/// every place outwards from its own.
fn moved(
    wanted: &[&(usize, String)],
    total_before: usize,
    total: usize,
    key: &dyn Fn(usize) -> String,
) -> Option<(usize, usize)> {
    let (was, first) = *wanted.first()?;
    let shifted = (was + total).checked_sub(total_before);
    for place in [Some(*was), shifted.filter(|place| place != was)]
        .into_iter()
        .flatten()
    {
        if place < total && key(place) == *first {
            return Some((*was, place));
        }
    }
    let ranks: HashMap<&str, usize> = wanted
        .iter()
        .enumerate()
        .map(|(rank, (_, key))| (key.as_str(), rank))
        .collect();
    let mut found: Option<(usize, usize)> = None;
    for distance in 0..=total.max(*was) {
        let below = was.checked_sub(distance);
        let above = Some(was + distance).filter(|_| distance > 0);
        for place in [below, above].into_iter().flatten() {
            if place >= total {
                continue;
            }
            match ranks.get(key(place).as_str()) {
                Some(0) => return Some((*was, place)),
                Some(rank) if found.is_none_or(|(best, _)| *rank < best) => {
                    found = Some((*rank, place));
                }
                _ => {}
            }
        }
    }
    found.map(|(rank, place)| (wanted[rank].0, place))
}

/// The index and the key of each item a list of `total` makes now, and the signal its
/// request listener writes with [`ask`]. An item's key is what `key_of` says, or its index.
pub(crate) fn use_lazy_items(
    total: usize,
    key_of: Option<Callback<usize, String>>,
) -> (Vec<(usize, String)>, Signal<Asked>) {
    let asked = use_signal(Asked::default);
    let sent = use_hook(|| Rc::new(RefCell::new(Sent::default())));
    let key = |index: usize| key_of.map_or_else(|| index.to_string(), |key_of| key_of.call(index));
    let request = asked();
    let window = sent.borrow().next(request, total, &key);
    let items: Vec<(usize, String)> = window
        .indices(total)
        .map(|index| (index, key(index)))
        .collect();
    *sent.borrow_mut() = Sent {
        serial: request.serial,
        window,
        total,
        items: items.clone(),
    };
    (items, asked)
}

/// Takes one request of the Renderer.
pub(crate) fn ask(mut asked: Signal<Asked>, request: &RangeRequest) {
    let serial = asked.peek().serial + 1;
    asked.set(Asked {
        serial,
        window: Window {
            start: request.start(),
            count: request.count(),
            first_visible: request.first_visible(),
            focused: request.focused(),
        },
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(start: usize, count: usize, first_visible: usize, focused: Option<usize>) -> Window {
        Window {
            start,
            count,
            first_visible,
            focused,
        }
    }

    fn sent(keys: &[u32], window: Window) -> Sent {
        Sent {
            serial: 1,
            window,
            total: keys.len(),
            items: window
                .indices(keys.len())
                .map(|index| (index, keys[index].to_string()))
                .collect(),
        }
    }

    /// The window after the list became `keys`, and how many keys were looked up for it.
    fn after(sent: &Sent, keys: &[u32]) -> (Window, usize) {
        let asked = Asked {
            serial: sent.serial,
            window: sent.window,
        };
        let looked = std::cell::Cell::new(0);
        let next = sent.next(asked, keys.len(), &|index| {
            looked.set(looked.get() + 1);
            keys[index].to_string()
        });
        (next, looked.get())
    }

    #[test]
    fn fr8_the_window_moves_with_its_first_visible_item() {
        let before: Vec<u32> = (0..1000).collect();
        let shown = sent(&before, window(96, 28, 100, None));
        let put = |at: usize, count: u32| {
            let mut keys = before.clone();
            keys.splice(at..at, 5000..5000 + count);
            keys
        };
        assert_eq!(after(&shown, &before), (window(96, 28, 100, None), 1));
        assert_eq!(after(&shown, &put(0, 200)), (window(296, 28, 300, None), 2));
        assert_eq!(after(&shown, &put(98, 200)).0, window(296, 28, 300, None));
        // Put after the first visible item, it is below it and moves nothing.
        assert_eq!(after(&shown, &put(101, 200)), (shown.window, 1));
        assert_eq!(after(&shown, &before[50..]).0, window(46, 28, 50, None));
        // The first visible item is gone: the next one sent takes its place.
        let mut gone = put(0, 200);
        gone.remove(300);
        assert_eq!(after(&shown, &gone).0, window(295, 28, 299, None));
        assert_eq!(after(&shown, &[]).0, window(96, 28, 100, None));
    }

    #[test]
    fn fr8_a_window_at_the_first_item_stays() {
        let before: Vec<u32> = (0..1000).collect();
        let shown = sent(&before, window(0, 20, 0, None));
        let more: Vec<u32> = (5000..5200).chain(0..1000).collect();
        assert_eq!(after(&shown, &more), (shown.window, 0));
    }

    #[test]
    fn fr8_a_focused_item_is_one_more_and_goes_with_its_data() {
        let before: Vec<u32> = (0..1000).collect();
        let shown = sent(&before, window(500, 20, 504, Some(3)));
        assert_eq!(shown.items.len(), 21);
        let more: Vec<u32> = (5000..5200).chain(0..1000).collect();
        assert_eq!(after(&shown, &more).0, window(700, 20, 704, Some(203)));
        let without: Vec<u32> = (0..1000).filter(|key| *key != 3).collect();
        assert_eq!(after(&shown, &without).0, window(499, 20, 503, None));
        assert_eq!(window(500, 20, 504, Some(510)).indices(1000).count(), 20);
        assert_eq!(
            window(500, 20, 504, Some(900)).indices(1000).last(),
            Some(900)
        );
    }
}
