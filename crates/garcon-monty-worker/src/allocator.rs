use std::{
    alloc::{GlobalAlloc, Layout},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

use monty_types::{BASELINE_MEMORY, LIVE_MEMORY, OOM_EXIT_CODE, memory_limit_with_headroom};

#[cfg(target_env = "musl")]
static HEAP: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;
#[cfg(not(target_env = "musl"))]
static HEAP: std::alloc::System = std::alloc::System;

const DISABLED: usize = 0;
const STARTUP: usize = usize::MAX;
static HARD_LIMIT: AtomicUsize = AtomicUsize::new(STARTUP);

struct MeteredAllocator;

#[global_allocator]
static ALLOCATOR: MeteredAllocator = MeteredAllocator;

pub(super) fn disable_for_host() {
    HARD_LIMIT.store(DISABLED, Relaxed);
}

pub(super) fn arm(memory: usize) -> Option<()> {
    let live = LIVE_MEMORY.load(Relaxed);
    if live == 0 || HARD_LIMIT.load(Relaxed) != STARTUP {
        return None;
    }
    let budget = memory_limit_with_headroom(Some(memory), false)?;
    let baseline = BASELINE_MEMORY.fetch_min(live, Relaxed).min(live);
    HARD_LIMIT
        .compare_exchange(STARTUP, baseline.checked_add(budget)?, Relaxed, Relaxed)
        .ok()?;
    Some(())
}

#[cold]
fn out_of_memory() -> ! {
    // SAFETY: _exit accepts a process status and skips cleanup that could allocate recursively.
    unsafe { libc::_exit(OOM_EXIT_CODE) }
}

#[inline]
fn allocate(old: usize, new: usize, request: impl FnOnce() -> *mut u8) -> *mut u8 {
    let limit = HARD_LIMIT.load(Relaxed);
    if limit == DISABLED {
        return request();
    }

    let growth = new.saturating_sub(old);
    if limit != STARTUP && growth != 0 {
        let previous = LIVE_MEMORY.fetch_add(growth, Relaxed);
        if growth > limit.saturating_sub(previous) {
            out_of_memory();
        }
    }
    let ptr = request();
    if ptr.is_null() {
        if limit != STARTUP {
            out_of_memory();
        }
        return ptr;
    }
    if new < old {
        LIVE_MEMORY.fetch_sub(old - new, Relaxed);
    } else if limit == STARTUP {
        LIVE_MEMORY.fetch_add(growth, Relaxed);
    }
    ptr
}

// SAFETY: All layouts and pointers go to the same backing allocator for the
// process lifetime. Metering uses only atomics and cannot allocate or unwind.
unsafe impl GlobalAlloc for MeteredAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        allocate(0, layout.size(), || {
            // SAFETY: The caller supplies a valid nonzero layout, forwarded unchanged.
            unsafe { HEAP.alloc(layout) }
        })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        allocate(0, layout.size(), || {
            // SAFETY: The caller supplies a valid nonzero layout, forwarded unchanged.
            unsafe { HEAP.alloc_zeroed(layout) }
        })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if HARD_LIMIT.load(Relaxed) != DISABLED {
            LIVE_MEMORY.fetch_sub(layout.size(), Relaxed);
        }
        // SAFETY: The pointer came from HEAP and the original layout is unchanged.
        unsafe { HEAP.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        allocate(layout.size(), size, || {
            // SAFETY: HEAP owns the allocation and receives its original layout and valid new size.
            unsafe { HEAP.realloc(ptr, layout, size) }
        })
    }
}
