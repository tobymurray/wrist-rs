# Flash layout behind the vendor bootloader

Bank 1. The vendor bootloader installs an `.ota`, wrist-rs's or stock's, over everything from
the loader up, and nothing below it ([HARDWARE.md](../../HARDWARE.md)).

| Region | Address | Size | Holds |
|---|---|---|---|
| bootloader | `0x08000000` | 160 KiB | UNA's bootloader; never written |
| library | `0x08028000` | 224 KiB | UNA's shared C library; never written |
| loader | `0x08060000` | 32 KiB | `wrist-loader`, which the vendor bootloader jumps to |
| active | `0x08068000` | 512 KiB | `standalone-boot`, the running application |
| dfu | `0x080E8000` | 520 KiB | the next application; one page more than active, for the swap |
| state | `0x0816A000` | 8 KiB | swap and revert state |
| unused | `0x0816C000` | 128 KiB | nothing; a guard next to state, opposite the reserve's tail and settings |
| glyph store | `0x0818C000` | 464 KiB | language packs: data, CRC-checked, never executed; opposite the workout log |

Both [`memory.x`](memory.x) files spell out the numbers from loader to state; embassy-boot takes them as offsets from bank
1's base. They are fixed for the life of the project: moving dfu or state means replacing
the loader, which has no second slot.

## Bank 2

`0x08200000`–`0x083FFFFF`, 8 KiB pages. Nothing here is part of an update. Page numbers repeat across the banks, and an erase that loses its bank select
erases the same page of bank 1 instead, so each region is placed for what bank 1 holds there
while the region is written.

| Region | Pages | Address | Holds | Opposite in bank 1 |
|---|---|---|---|---|
| stock spill | 0–23 | `0x08200000` | the stock kernel's last pages, under stock ([HARDWARE.md](../../HARDWARE.md)) | the vendor bootloader, then the library |
| reserve | 24–195 | `0x08230000` | nothing; never erased by wrist-rs | the library, the loader, active, dfu, state and unused |
| settings | 196–197 | `0x08388000` | settings, written at any time | unused |
| workout log | 198–255 | `0x0838C000` | workouts not yet copied off the watch (`crates/wrist-workout`) | the glyph store |

Unlike dfu and state, every region past state and all of bank 2 may move; nothing carries data
across a move.

Nothing of ours erases bank 2 below the settings. The numbers are in
[`crates/wrist-flash/src/layout.rs`](../../crates/wrist-flash/src/layout.rs), whose
compile-time checks tile both banks with the regions, and whose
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
before then reverts it.

**Back to stock**: hold Select into the bootloader's USB mode and copy an official `.ota`.

## Replacing the loader

The loader has no second slot. `tools/wrist-update.py --loader loader.bin` sends it like an
application, checked in RAM, then written over the loader's own pages and read back; it
takes effect at the next reset. A reset while those pages are written leaves a half-written
loader, which only the route back to stock recovers.
