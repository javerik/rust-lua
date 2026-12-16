/*
 * Memory map for QEMU `virt` emulating an ESP32-C3's 400 KiB SRAM budget.
 *
 * `qemu-system-riscv32 -machine virt -bios none -kernel <elf>` loads ELF
 * segments at their physical addresses in DRAM starting at 0x8000_0000 and
 * starts execution at the entry point. Splitting `.text`/`.rodata` (FLASH)
 * from `.data`/`.bss`/heap/stack (RAM) keeps code out of the 400 KiB RAM
 * budget, matching a microcontroller that executes from flash, and makes the
 * linker reject any firmware whose static RAM + stack exceeds 400 KiB.
 */
MEMORY
{
    FLASH : ORIGIN = 0x80000000, LENGTH = 2M
    RAM   : ORIGIN = 0x80200000, LENGTH = 400K
}

REGION_ALIAS("REGION_TEXT", FLASH);
REGION_ALIAS("REGION_RODATA", FLASH);
REGION_ALIAS("REGION_DATA", RAM);
REGION_ALIAS("REGION_BSS", RAM);
REGION_ALIAS("REGION_HEAP", RAM);
REGION_ALIAS("REGION_STACK", RAM);
