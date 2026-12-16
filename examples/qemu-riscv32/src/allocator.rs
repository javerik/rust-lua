//! Counting global allocator wrapping `embedded_alloc::LlffHeap`.
//!
//! Tracks exact requested live bytes and peak bytes across all allocations,
//! while delegating storage to a static buffer inside the 400 KiB RAM region.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;

use embedded_alloc::LlffHeap;

/// Static heap pool size inside the 400 KiB RAM region.
///
/// Leaves ~100 KiB for `.data`, other `.bss`, and the Rust call stack, so
/// static RAM + heap + stack always stay strictly inside 400 KiB.
pub const HEAP_SIZE: usize = 300 * 1024;

#[repr(align(16))]
struct HeapMemory([MaybeUninit<u8>; HEAP_SIZE]);

static mut HEAP_MEM: HeapMemory = HeapMemory([MaybeUninit::uninit(); HEAP_SIZE]);

struct Stats {
    /// Sum of `layout.size()` for currently live allocations.
    current: usize,
    /// Peak of `current` since boot or last `reset_peak()`.
    peak: usize,
    /// Peak of `current` across the entire run (never reset).
    global_peak: usize,
    /// Peak of `LlffHeap::used()` since boot or last `reset_peak()`.
    allocator_peak: usize,
    /// Peak of `LlffHeap::used()` across the entire run (never reset).
    global_allocator_peak: usize,
    /// Total allocation calls since boot.
    alloc_count: usize,
}

pub struct CountingAllocator {
    heap: LlffHeap,
    stats: UnsafeCell<Stats>,
}

// SAFETY: Every access to `stats` happens inside `critical_section::with` on
// a single-hart RISC-V system, and `LlffHeap` is internally synchronized with
// `critical_section`.
unsafe impl Sync for CountingAllocator {}

impl CountingAllocator {
    pub const fn empty() -> Self {
        Self {
            heap: LlffHeap::empty(),
            stats: UnsafeCell::new(Stats {
                current: 0,
                peak: 0,
                global_peak: 0,
                allocator_peak: 0,
                global_allocator_peak: 0,
                alloc_count: 0,
            }),
        }
    }

    /// Initializes the heap over the static `HEAP_MEM` buffer.
    ///
    /// # Safety
    /// Must be called exactly once before any heap allocation.
    pub unsafe fn init(&self) {
        // SAFETY: `HEAP_MEM` is a valid, uniquely owned static buffer of `HEAP_SIZE` bytes,
        // and `init` is called once before any allocation.
        unsafe {
            let start = addr_of_mut!(HEAP_MEM.0) as usize;
            self.heap.init(start, HEAP_SIZE);
        }
    }

    /// Currently live requested bytes (`sum(layout.size())`).
    pub fn current_bytes(&self) -> usize {
        critical_section::with(|_| {
            // SAFETY: Protected by critical section on single-hart target.
            unsafe { (*self.stats.get()).current }
        })
    }

    /// Peak requested bytes since boot or last [`reset_peak`](Self::reset_peak).
    pub fn peak_bytes(&self) -> usize {
        critical_section::with(|_| {
            // SAFETY: Protected by critical section on single-hart target.
            unsafe { (*self.stats.get()).peak }
        })
    }

    /// Currently used bytes as reported by `LlffHeap` (including block headers
    /// and alignment padding).
    pub fn allocator_used_bytes(&self) -> usize {
        self.heap.used()
    }

    /// Peak `LlffHeap::used()` bytes since boot or last [`reset_peak`](Self::reset_peak).
    pub fn allocator_peak_bytes(&self) -> usize {
        critical_section::with(|_| {
            // SAFETY: Protected by critical section on single-hart target.
            unsafe { (*self.stats.get()).allocator_peak }
        })
    }

    /// Lifetime peak requested bytes since boot (unaffected by [`reset_peak`](Self::reset_peak)).
    #[cfg(feature = "full")]
    pub fn global_peak_bytes(&self) -> usize {
        critical_section::with(|_| {
            // SAFETY: Protected by critical section on single-hart target.
            unsafe { (*self.stats.get()).global_peak }
        })
    }

    /// Lifetime peak `LlffHeap::used()` bytes since boot (unaffected by [`reset_peak`](Self::reset_peak)).
    #[cfg(feature = "full")]
    pub fn global_allocator_peak_bytes(&self) -> usize {
        critical_section::with(|_| {
            // SAFETY: Protected by critical section on single-hart target.
            unsafe { (*self.stats.get()).global_allocator_peak }
        })
    }

    /// Total allocation calls since boot.
    #[cfg(feature = "full")]
    pub fn alloc_count(&self) -> usize {
        critical_section::with(|_| {
            // SAFETY: Protected by critical section on single-hart target.
            unsafe { (*self.stats.get()).alloc_count }
        })
    }

    /// Resets peak counters to current usage to measure a single phase.
    pub fn reset_peak(&self) {
        let used = self.heap.used();
        critical_section::with(|_| {
            // SAFETY: Protected by critical section on single-hart target.
            let stats = unsafe { &mut *self.stats.get() };
            stats.peak = stats.current;
            stats.allocator_peak = used;
        });
    }
}

// SAFETY: Delegates allocation to `embedded_alloc::LlffHeap`. Uses the default
// `GlobalAlloc::realloc` (alloc + copy + dealloc), so transient realloc peaks
// are automatically counted in `peak_bytes()` and `allocator_peak_bytes()`.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { self.heap.alloc(layout) };
        if !ptr.is_null() {
            let used = self.heap.used();
            critical_section::with(|_| {
                let stats = unsafe { &mut *self.stats.get() };
                stats.current = stats.current.saturating_add(layout.size());
                if stats.current > stats.peak {
                    stats.peak = stats.current;
                }
                if stats.current > stats.global_peak {
                    stats.global_peak = stats.current;
                }
                if used > stats.allocator_peak {
                    stats.allocator_peak = used;
                }
                if used > stats.global_allocator_peak {
                    stats.global_allocator_peak = used;
                }
                stats.alloc_count = stats.alloc_count.saturating_add(1);
            });
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { self.heap.dealloc(ptr, layout) };
        critical_section::with(|_| {
            let stats = unsafe { &mut *self.stats.get() };
            stats.current = stats.current.saturating_sub(layout.size());
        });
    }
}

#[global_allocator]
pub static ALLOCATOR: CountingAllocator = CountingAllocator::empty();
