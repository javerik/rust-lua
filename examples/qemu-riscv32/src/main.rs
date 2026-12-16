//! Bare-metal `riscv32imc-unknown-none-elf` smoke firmware for `rust-lua`.
//!
//! Runs under `qemu-system-riscv32 -machine virt -bios none -nographic` within
//! the ESP32-C3's 400 KiB RAM budget (no `esp-hal`).

#![no_std]
#![no_main]

extern crate alloc;

mod allocator;
mod smoke;
mod stack;
mod virt;

use allocator::{ALLOCATOR, HEAP_SIZE};
use riscv_rt::entry;

/// ESP32-C3 total SRAM budget (400 KiB).
const RAM_BUDGET_BYTES: usize = 400 * 1024;

#[entry]
fn main() -> ! {
    // SAFETY: Called once at boot before any heap allocation.
    unsafe {
        ALLOCATOR.init();
    }
    stack::paint_watermark();

    uart_println!("[qemu-riscv32] boot riscv32imc-unknown-none-elf");

    let mut passed: usize = 0;
    let mut failed: usize = 0;

    let mut report = |name: &str, result: Result<(), alloc::string::String>| match result {
        Ok(()) => {
            uart_println!("[qemu-riscv32] PASS {name}");
            passed += 1;
        }
        Err(reason) => {
            uart_println!("[qemu-riscv32] FAIL {name}: {reason}");
            failed += 1;
        }
    };

    #[cfg(feature = "full")]
    {
        // Measure Lua::empty() baseline before running the full suite.
        {
            ALLOCATOR.reset_peak();
            let empty = rust_lua::Lua::empty();
            uart_println!(
                "[qemu-riscv32] METRIC lua_empty_baseline estimate={}B true_live={}B allocator_used={}B",
                empty.used_memory(),
                ALLOCATOR.current_bytes(),
                ALLOCATOR.allocator_used_bytes()
            );
        }

        for case in smoke::STDOUT_CASES {
            report(case.name, smoke::run_stdout_case(case));
        }

        report("c_stack_overflow", smoke::run_c_stack_overflow());
        report("memory_limit", smoke::run_memory_limit());

        let overall_heap_peak = ALLOCATOR.global_peak_bytes();
        let overall_alloc_peak = ALLOCATOR.global_allocator_peak_bytes();
        let smoke_stack_peak = stack::peak_bytes();
        let guard_ok_before_probe = stack::guard_intact();

        // Separate measurement of stack bytes per C-call level (20 vs 30 levels).
        smoke::measure_stack_per_c_call();

        let probe_stack_peak = stack::peak_bytes();
        let guard_ok = guard_ok_before_probe && stack::guard_intact();
        let static_total = stack::static_data_and_bss_bytes();
        let static_non_heap = static_total.saturating_sub(HEAP_SIZE);
        let peak_ram_with_heap = static_non_heap + overall_alloc_peak + smoke_stack_peak;

        uart_println!(
            "[qemu-riscv32] METRIC ram_summary static_non_heap={}B heap_pool={}B heap_peak_requested={}B heap_peak_allocator={}B stack_available={}B stack_peak_smoke={}B stack_peak_probe={}B total_used_peak={}B budget={}B alloc_calls={}",
            static_non_heap,
            HEAP_SIZE,
            overall_heap_peak,
            overall_alloc_peak,
            stack::available_stack_bytes(),
            smoke_stack_peak,
            probe_stack_peak,
            peak_ram_with_heap,
            RAM_BUDGET_BYTES,
            ALLOCATOR.alloc_count()
        );

        let budget_res = if !guard_ok {
            Err(alloc::string::String::from(
                "stack guard above _ebss was overwritten",
            ))
        } else if peak_ram_with_heap > RAM_BUDGET_BYTES {
            Err(alloc::format!(
                "peak RAM {peak_ram_with_heap} B exceeds {RAM_BUDGET_BYTES} B budget"
            ))
        } else {
            Ok(())
        };
        report("ram_budget", budget_res);
    }

    #[cfg(not(feature = "full"))]
    {
        let res = smoke::run_minimal_binary_chunk();
        let heap_peak = ALLOCATOR.peak_bytes();
        let alloc_peak = ALLOCATOR.allocator_peak_bytes();
        report("minimal_binary_chunk", res);

        let stack_peak = stack::peak_bytes();
        let guard_ok = stack::guard_intact();
        let static_non_heap = stack::static_data_and_bss_bytes().saturating_sub(HEAP_SIZE);
        let peak_ram = static_non_heap + alloc_peak + stack_peak;
        uart_println!(
            "[qemu-riscv32] METRIC ram_minimal static_non_heap={}B heap_peak_requested={}B heap_peak_allocator={}B stack_peak={}B total_used_peak={}B budget={}B",
            static_non_heap,
            heap_peak,
            alloc_peak,
            stack_peak,
            peak_ram,
            RAM_BUDGET_BYTES
        );
        let budget_res = if !guard_ok {
            Err(alloc::string::String::from(
                "stack guard above _ebss was overwritten",
            ))
        } else if peak_ram > RAM_BUDGET_BYTES {
            Err(alloc::format!(
                "peak RAM {peak_ram} B exceeds {RAM_BUDGET_BYTES} B budget"
            ))
        } else {
            Ok(())
        };
        report("ram_budget", budget_res);
    }

    uart_println!("[qemu-riscv32] SUMMARY {passed} passed, {failed} failed");

    if failed == 0 {
        virt::exit_success();
    } else {
        virt::exit_failure(1);
    }
}
