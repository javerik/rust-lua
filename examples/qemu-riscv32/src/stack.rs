//! Stack watermarking and RAM layout inspection on `riscv32imc`.
//!
//! Paints the unused gap between `_ebss` and the current stack pointer with a
//! sentinel pattern (`0xA5A5_A5A5`) so peak stack usage and stack-guard
//! integrity can be measured without hardware debuggers.

use core::arch::asm;
use core::ptr::addr_of;

const SENTINEL: u32 = 0xA5A5_A5A5;
/// Number of sentinel bytes kept untouched above `_ebss` to confirm the stack
/// never came close to colliding with `.bss` / the heap buffer.
const GUARD_BYTES: usize = 256;
/// Safety margin left below the current `sp` when painting, so painting never
/// overwrites the active stack frame.
const PAINT_MARGIN_BYTES: usize = 128;

unsafe extern "C" {
    static __sdata: u8;
    static __edata: u8;
    static __sbss: u8;
    static __ebss: u8;
    static _stack_start: u8;
}

#[inline(always)]
fn current_sp() -> usize {
    let sp: usize;
    // SAFETY: Reading the stack pointer register has no side effects.
    unsafe {
        asm!("mv {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags));
    }
    sp
}

fn align_up_4(addr: usize) -> usize {
    (addr + 3) & !3
}

fn align_down_4(addr: usize) -> usize {
    addr & !3
}

/// Address of the top of the stack (highest RAM address).
pub fn stack_top() -> usize {
    addr_of!(_stack_start) as usize
}

/// First aligned address above `.bss` available for the stack.
pub fn stack_bottom() -> usize {
    align_up_4(addr_of!(__ebss) as usize + 16)
}

/// Total static `.data` + `.bss` bytes (this includes the static `HEAP_MEM`
/// buffer in `.bss`).
pub fn static_data_and_bss_bytes() -> usize {
    let data = (addr_of!(__edata) as usize).saturating_sub(addr_of!(__sdata) as usize);
    let bss = (addr_of!(__ebss) as usize).saturating_sub(addr_of!(__sbss) as usize);
    data + bss
}

/// Total bytes reserved for the stack between `_ebss` and `_stack_start`.
#[cfg(feature = "full")]
pub fn available_stack_bytes() -> usize {
    stack_top().saturating_sub(stack_bottom())
}

/// Paints the unused stack region between [`stack_bottom`] and `sp` with the
/// sentinel pattern so subsequent stack peaks can be measured.
#[inline(never)]
pub fn paint_watermark() {
    let start = stack_bottom();
    let end = align_down_4(current_sp().saturating_sub(PAINT_MARGIN_BYTES));
    if end <= start {
        return;
    }
    let mut ptr = start as *mut u32;
    let end_ptr = end as *mut u32;
    // SAFETY: `start..end` lies strictly between `_ebss` and below the active
    // stack frame inside the `RAM` region.
    while ptr < end_ptr {
        unsafe {
            ptr.write_volatile(SENTINEL);
            ptr = ptr.add(1);
        }
    }
}

/// Measures the highest stack usage (in bytes from `_stack_start`) observed
/// since the last [`paint_watermark`] call.
#[inline(never)]
pub fn peak_bytes() -> usize {
    let start = stack_bottom();
    let top = stack_top();
    let mut ptr = start as *const u32;
    let end_ptr = align_down_4(current_sp()) as *const u32;
    while ptr < end_ptr {
        // SAFETY: `start..end_ptr` is within the `RAM` region.
        let word = unsafe { ptr.read_volatile() };
        if word != SENTINEL {
            return top.saturating_sub(ptr as usize);
        }
        // SAFETY: Advancing within `start..end_ptr`.
        ptr = unsafe { ptr.add(1) };
    }
    top.saturating_sub(end_ptr as usize)
}

/// Returns `true` if the [`GUARD_BYTES`] region right above `_ebss` still
/// contains the untouched sentinel pattern.
#[inline(never)]
pub fn guard_intact() -> bool {
    let start = stack_bottom();
    let end = start + GUARD_BYTES;
    let mut ptr = start as *const u32;
    let end_ptr = end as *const u32;
    while ptr < end_ptr {
        // SAFETY: `start..end` is inside the `RAM` stack guard zone.
        if unsafe { ptr.read_volatile() } != SENTINEL {
            return false;
        }
        // SAFETY: Advancing within `start..end`.
        ptr = unsafe { ptr.add(1) };
    }
    true
}
