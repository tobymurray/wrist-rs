# Flash layout behind the vendor bootloader

Bank 1. The vendor bootloader installs an `.ota`, wrist-rs's or stock's, over everything from
the loader up, and nothing below it ([HARDWARE.md](../../HARDWARE.md)).

| Region | Address | Size | Holds |
|---|---|---|---|
| bootloader | `0x08000000` | 160 KiB | UNA's bootloader; never written |
| library | `0x08028000` | 224 KiB | UNA's shared C library; never written |
| loader | `0x08060000` | 32 KiB | `wrist-loader`, which the vendor bootloader jumps to |
| active | `0x08068000` | 1016 KiB | `standalone-boot`, the running application; as many pages as one state page counts |
| state | `0x08166000` | 8 KiB | swap and revert state |
| unused | `0x08168000` | 144 KiB | nothing |
| glyph store | `0x0818C000` | 464 KiB | language packs: data, CRC-checked, never executed |

Both [`memory.x`](memory.x) files spell out the loader, active, dfu and state; embassy-boot takes
each as offsets from its own bank's base. Moving dfu or state means replacing the loader, which
has no second slot, so it installs only as an `.ota`.

## Bank 2

`0x08200000`–`0x083FFFFF`, 8 KiB pages. Page numbers repeat across the banks, and an erase that
loses its bank select erases the same page of bank 1 instead, so what is erased at any time is
opposite nothing wrist-rs or UNA keeps. Dfu, erased only while an update is written or
swapped, is opposite the loader and active.

| Region | Pages | Address | Holds | Opposite in bank 1 |
|---|---|---|---|---|
| stock spill | 0–23 | `0x08200000` | the stock kernel's last pages, under stock ([HARDWARE.md](../../HARDWARE.md)) | the vendor bootloader, then the library |
| reserve | 24–47 | `0x08230000` | nothing; never erased by wrist-rs | the library |
| dfu | 48–175 | `0x08260000` | the next application, then the one it replaced; one page more than active, for the swap | the loader and active |
| guard | 176–179 | `0x08360000` | nothing; never erased | active and state |
| settings | 180–181 | `0x08368000` | settings, written at any time | unused |
| workout log | 182–245 | `0x0836C000` | workouts not yet copied off the watch (`crates/wrist-workout`) | unused, then the glyph store |
| alarms | 246–247 | `0x083EC000` | the alarms, written at any time (`crates/wrist-settings`) | the glyph store |
| archive failures | 248–249 | `0x083F0000` | how often the eMMC archive failed, and the last failure (`crates/wrist-settings`) | the glyph store |
| spare | 250–255 | `0x083F4000` | nothing | the glyph store |

Every region past state, and bank 2 past dfu, may move; nothing carries data across a move.

The numbers are in
[`crates/wrist-flash/src/layout.rs`](../../crates/wrist-flash/src/layout.rs), whose
compile-time checks tile both banks with the regions and make dfu, the settings, the workout
log, the alarms and the archive's failures the only bank 2 regions the firmware can erase, and whose
tests hold both `memory.x` files and the tables above to them. `flash survey`
on the console reports which pages hold anything.

## Flows

**First install**: [`tools/combine-image.py`](../../tools/combine-image.py) pads the loader to its slot and appends the
application, [`tools/make-ota.py`](../../tools/make-ota.py) packs that as an `.ota`, and the
vendor bootloader installs it from its USB drive. The install erases dfu, state and everything
above them, so the first boot finds no swap and nothing to revert to.

**Update**: `tools/wrist-update.py app.bin` over the USB console. The running application
checks the image in RAM, writes it to dfu and marks the swap; at the next reset the loader
swaps it into active. The new application keeps itself once it runs well, and a reset
before then reverts it. If the image to swap or revert to has an unreadable word, the loader keeps
the one in active.

**Back to stock**: hold Select into the bootloader's USB mode and copy an official `.ota`.

## Replacing the loader

The loader has no second slot. `tools/wrist-update.py --loader loader.bin` sends it like an
application, checked in RAM, then written over the loader's own pages and read back; it
takes effect at the next reset. A reset while those pages are written leaves a half-written
loader, which only the route back to stock recovers.
