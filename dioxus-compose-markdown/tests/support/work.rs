//! How much work a piece of code does, counted by what it allocates on this thread.
//!
//! A timing also measures whatever else the machine is doing; these counts do not. A test
//! or bench that uses them installs the allocator:
//! `#[global_allocator] static GLOBAL: Counting = Counting;`.

// Each test binary and the bench compile this file, and not all of them use all of it.
#![allow(dead_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// What a piece of code allocated: how often, and how many bytes in all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    pub allocations: usize,
    pub bytes: usize,
}

thread_local! {
    static TRACKING: Cell<bool> = const { Cell::new(false) };
    static WORK: Cell<Work> = const { Cell::new(Work { allocations: 0, bytes: 0 }) };
}

/// The system allocator, counting on the thread that asked for a count.
pub struct Counting;

fn record(bytes: usize) {
    let _ = TRACKING.try_with(|tracking| {
        if tracking.get() {
            let _ = WORK.try_with(|work| {
                let Work {
                    allocations,
                    bytes: before,
                } = work.get();
                work.set(Work {
                    allocations: allocations + 1,
                    bytes: before + bytes,
                });
            });
        }
    });
}

// SAFETY: Every operation delegates to the process System allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        // SAFETY: Delegating the caller-provided layout to System.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: Delegating the original pointer and layout to System.
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(size.saturating_sub(layout.size()));
        // SAFETY: Delegating the original allocation and requested size to System.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

/// What `action` allocates on this thread.
pub fn work_of(action: impl FnOnce()) -> Work {
    WORK.with(|work| work.set(Work::default()));
    TRACKING.with(|tracking| tracking.set(true));
    action();
    TRACKING.with(|tracking| tracking.set(false));
    WORK.with(Cell::get)
}

/// The usual cost of one step: the median of `steps` of them, each part on its own. A buffer
/// that doubles once in a while costs a step now and then, not the usual one.
pub fn usual_work(steps: usize, mut step: impl FnMut()) -> Work {
    let each: Vec<Work> = (0..steps).map(|_| work_of(&mut step)).collect();
    let median = |part: fn(&Work) -> usize| {
        let mut parts: Vec<usize> = each.iter().map(part).collect();
        parts.sort_unstable();
        parts[parts.len() / 2]
    };
    Work {
        allocations: median(|work| work.allocations),
        bytes: median(|work| work.bytes),
    }
}
