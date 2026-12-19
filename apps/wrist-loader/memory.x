/* Must agree with apps/standalone-boot/memory.x; LAYOUT.md describes it. */
MEMORY
{
  FLASH            : ORIGIN = 0x08060000, LENGTH = 32K
  ACTIVE           : ORIGIN = 0x08068000, LENGTH = 1016K
  DFU              : ORIGIN = 0x08260000, LENGTH = 1024K
  BOOTLOADER_STATE : ORIGIN = 0x08166000, LENGTH = 8K
  RAM              : ORIGIN = 0x20000000, LENGTH = 0x270000
}

/* embassy-boot takes each partition's offsets from its own bank's base: dfu is in bank 2. */
__bootloader_state_start  = ORIGIN(BOOTLOADER_STATE) - 0x08000000;
__bootloader_state_end    = ORIGIN(BOOTLOADER_STATE) + LENGTH(BOOTLOADER_STATE) - 0x08000000;
__bootloader_active_start = ORIGIN(ACTIVE) - 0x08000000;
__bootloader_active_end   = ORIGIN(ACTIVE) + LENGTH(ACTIVE) - 0x08000000;
__bootloader_dfu_start    = ORIGIN(DFU) - 0x08200000;
__bootloader_dfu_end      = ORIGIN(DFU) + LENGTH(DFU) - 0x08200000;

/* Below the words the vendor bootloader's handoff reads and the mailbox uses
 * (HARDWARE.md, "Boot handoff"). */
_stack_start = ORIGIN(RAM) + LENGTH(RAM) - 32;
