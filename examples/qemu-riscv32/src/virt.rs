//! QEMU `virt` machine peripherals: NS16550A UART and SiFive test finisher.

use core::fmt::{self, Write};
use core::panic::PanicInfo;

/// NS16550A UART transmit holding register on QEMU `riscv32 -machine virt`.
const UART0_BASE: usize = 0x1000_0000;

/// SiFive test finisher MMIO address on QEMU `riscv32 -machine virt`.
const SIFIVE_TEST_ADDR: usize = 0x0010_0000;
const FINISHER_PASS: u32 = 0x5555;
const FINISHER_FAIL: u32 = 0x3333;

pub struct Uart;

impl Uart {
    pub fn write_byte(byte: u8) {
        // SAFETY: 0x1000_0000 is the NS16550A THR on QEMU's `virt` board.
        unsafe {
            (UART0_BASE as *mut u8).write_volatile(byte);
        }
    }
}

impl Write for Uart {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for &b in s.as_bytes() {
            Self::write_byte(b);
        }
        Ok(())
    }
}

pub fn _print(args: fmt::Arguments<'_>) {
    let _ = Uart.write_fmt(args);
}

#[macro_export]
macro_rules! uart_print {
    ($($arg:tt)*) => {
        $crate::virt::_print(core::format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! uart_println {
    () => {
        $crate::uart_print!("\n")
    };
    ($($arg:tt)*) => {
        $crate::virt::_print(core::format_args!("{}\n", core::format_args!($($arg)*)))
    };
}

/// Exits QEMU cleanly with status code 0 via the SiFive test finisher.
pub fn exit_success() -> ! {
    // SAFETY: 0x0010_0000 is the SiFive test device on QEMU `virt`.
    unsafe {
        (SIFIVE_TEST_ADDR as *mut u32).write_volatile(FINISHER_PASS);
    }
    loop {
        riscv::asm::wfi();
    }
}

/// Exits QEMU with non-zero status `code` via the SiFive test finisher.
pub fn exit_failure(code: u16) -> ! {
    let code = if code == 0 { 1 } else { code };
    let value = ((code as u32) << 16) | FINISHER_FAIL;
    // SAFETY: 0x0010_0000 is the SiFive test device on QEMU `virt`.
    unsafe {
        (SIFIVE_TEST_ADDR as *mut u32).write_volatile(value);
    }
    loop {
        riscv::asm::wfi();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    crate::uart_println!("[qemu-riscv32] PANIC: {info}");
    exit_failure(1);
}
