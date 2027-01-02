# Distribution notices

wrist-rs's own code is licensed under **AGPL-3.0-or-later**; the full text is the package's
[`LICENSE`](../LICENSE). Binaries in this package are object code under AGPL section 6: their
corresponding source is the wrist-rs repository at the `source_commit` in `manifest.json`,
which must stay publicly available for any published release. Third-party material keeps
its own licence, and none of it may be linked into wrist-rs on terms incompatible with the
AGPL; in particular, TouchGFX (SLA0048) must stay out of anything wrist-rs ships.

`licenses/` collects the license and notice files of the Cargo packages linked into the
image and the loader, of Rust's toolchain, and of the fonts; collecting them is not legal
clearance.

Known bundled material:

- **Rust's `core` and compiler builtins**: under `licenses/rust-toolchain/`.
- **InscribedDisc**: MIT.
- **IncisedText** draws the face's text. Its code is MIT OR Apache-2.0; its glyph data is
  rendered from Atkinson Hyperlegible Next, which makes it a Modified Version of that font under
  the SIL Open Font License 1.1, whose text is in
  `licenses/app/incised-text-*/Fonts/`.
- **Bosch Sensortec's BMI270 configuration image**, which the image writes to the IMU before
  its step counter runs: BSD-3-Clause, from the BMI270 Sensor API. The text is
  `crates/wrist-imu/LICENSE-BOSCH`, collected under `licenses/app/wrist-imu-*/`.
- **Embassy**, including the vendored and patched HAL and USB driver: MIT OR Apache-2.0.
  Other Rust crates carry their own licences.
- **pyserial** (BSD) is installed separately and not bundled.

No UNA firmware, private flash dump, decompiled excerpt, key or NDA PixArt material is
included. `wrist-rs-VERSION.ota` holds only wrist-rs's loader and image, encrypted with the
key UNA publishes for its bootloader in `una-kernel-public` (MIT), which the package does not
contain.
