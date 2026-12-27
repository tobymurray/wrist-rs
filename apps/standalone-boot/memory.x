/* The partitions of ../wrist-loader/LAYOUT.md; its memory.x must agree. */
MEMORY
{
  LOADER           : ORIGIN = 0x08060000, LENGTH = 32K
  FLASH            : ORIGIN = 0x08068000, LENGTH = 1016K
  DFU              : ORIGIN = 0x08260000, LENGTH = 1024K
  BOOTLOADER_STATE : ORIGIN = 0x08166000, LENGTH = 8K
  /* SRAM1 but its last three pages. SRAM5's top page holds the stack. */
  RAM              : ORIGIN = 0x20000000, LENGTH = 576K
  /* What of an update SRAM3 has no room for (src/update.rs). */
  STAGING          : ORIGIN = 0x20090000, LENGTH = 192K
}

__staging_tail = ORIGIN(STAGING);
ASSERT(ORIGIN(RAM) + LENGTH(RAM) <= ORIGIN(STAGING), "RAM runs into the staged update");
/* The staging pages are powered down in Stop on their own. */
ASSERT(ORIGIN(STAGING) % 64K == 0, "the staged update shares a page of SRAM1");
ASSERT(LENGTH(FLASH) <= 832K + LENGTH(STAGING), "the slot holds more than can be staged");

__bootloader_state_start = ORIGIN(BOOTLOADER_STATE) - 0x08000000;
__bootloader_state_end   = ORIGIN(BOOTLOADER_STATE) + LENGTH(BOOTLOADER_STATE) - 0x08000000;
__bootloader_dfu_start   = ORIGIN(DFU) - 0x08200000;
__bootloader_dfu_end     = ORIGIN(DFU) + LENGTH(DFU) - 0x08200000;

/* Below the loader's mailbox and the failure record: HARDWARE.md, "Boot handoff". */
_stack_start = 0x2026FFE0;
