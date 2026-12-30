//! Shared counter for isolated test executables. Use one measured test
//! per fresh process (--ignored --test-threads=1). Keep counting off during
//! timing trials. Allocation totals cover all Rust threads, not native heaps.
use serde::Serialize;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

struct Meter;
#[global_allocator]
static ALLOCATOR: Meter = Meter;

static ON: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static REQUESTS: AtomicUsize = AtomicUsize::new(0);
static NET: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

fn allocated(size: usize, old: usize) {
    if ON.load(Relaxed) {
        ALLOCS.fetch_add(1, Relaxed);
        REQUESTS.fetch_add(size, Relaxed);
        let delta = size as isize - old as isize;
        PEAK.fetch_max(NET.fetch_add(delta, Relaxed) + delta, Relaxed);
    }
}

// SAFETY: Forward every allocation to System unchanged, including null on
// failure. Bookkeeping uses only atomics and performs no allocation.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            allocated(layout.size(), 0)
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            allocated(layout.size(), 0)
        }
        ptr
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(ptr, layout, size) };
        if !next.is_null() {
            allocated(size, layout.size())
        }
        next
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ON.load(Relaxed) {
            NET.fetch_sub(layout.size() as isize, Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[derive(Debug, Serialize)]
pub struct RustHeap {
    pub allocations: usize,
    // A successful realloc counts as one request for the full new size.
    pub requested_bytes: usize,
    // Signed: later stages may free allocations held across a boundary.
    pub net_bytes: isize,
    pub peak_above_start_bytes: isize,
}

pub fn enable(count: bool) {
    ON.store(count, Relaxed);
}

/// Net bytes can be negative if a stage releases allocations it inherited.
/// Peak is relative to the starting Rust heap, not process high-water RSS.
pub fn measure<T>(f: impl FnOnce() -> T) -> (T, Duration, Option<RustHeap>) {
    let (calls, bytes, live) = (
        ALLOCS.load(Relaxed),
        REQUESTS.load(Relaxed),
        NET.load(Relaxed),
    );
    PEAK.store(live, Relaxed);
    let start = Instant::now();
    let value = f();
    let elapsed = start.elapsed();
    let rust = ON.load(Relaxed).then(|| RustHeap {
        allocations: ALLOCS.load(Relaxed) - calls,
        requested_bytes: REQUESTS.load(Relaxed) - bytes,
        net_bytes: NET.load(Relaxed) - live,
        peak_above_start_bytes: PEAK.load(Relaxed) - live,
    });
    (value, elapsed, rust)
}
