# ImageInstaller

A utility app for the stock firmware that replaces the vendor kernel with wrist-rs's loader
and application, the image [`tools/combine-image.py`](../../tools/combine-image.py) makes.
[release/README.md](../../release/README.md) builds it, and
[release/INSTALL.md](../../release/INSTALL.md) is how to use it.

It appears in the launcher as **Wrist-rs**, and its file is
`wrist-rs-installer_VERSION.uapp`. Its one input is `image.bin`, in this app's folder on the
watch beside the `.uapp`.

## How it runs

It is two processes. The service, in [`Libs/`](Libs), does every check
and every write to flash. The GUI shows what the service found and sends the confirm; it does
not link the flash code, and the release recipe checks that it does not. It is Rust,
[`crates/wrist-installer-ui`](../../crates/wrist-installer-ui), which holds the confirm's
rules, the text of each verdict and the drawing, all tested on the host. It runs through the
SDK's CustomGUI entry point, behind the C++ shell in [`GUI/`](GUI), which carries the kernel's
messages to it and sends the confirm it asks for.

1. **Opening Wrist-rs from the launcher** starts the service, then the GUI. Once the GUI is
   up, the service runs the dry run: the isolation gate, a check that the stock kernel ends
   where the installer allows for it, reading `image.bin` and its
   CRC-32, the plan, the flash unlock self-test and an erase-and-program self-test on a
   scratch page in bank 2. It writes `install.log` and reports to the screen.
2. **The screen shows the verdict.** A passing dry run shows the image's CRC-32, to be
   checked against the package's `INSTALL-CRC.txt`.
3. **A hold installs.** On the ready screen, R1 (Select, top right) pressed and held opens
   "Hold to install", a 3, 2, 1 countdown with a ring that fills; when it ends the GUI sends
   the confirm. Letting go, R2 or leaving the screen before then cancels, and a press that
   began before the ready screen appeared does not count. The rules and their tests are in
   [`flow.rs`](../../crates/wrist-installer-ui/src/flow.rs).
4. **The confirm names the image by its CRC.** The service installs only if that is the
   CRC its own dry run passed in this run, and only once per run. It stages the image,
   checks it, and commits; the watch restarts into wrist-rs.

A service started any other way, with no GUI, leaves after `kNoGuiGraceMs` without checking anything,
so nothing but the launcher runs even the dry run's self-test. The release recipe refuses
an installer whose header marks it as anything but a utility app, or sets the autostart or
glance bit.

There is no arm file. A file on the watch's drive would install whenever the app next
started, with nobody at the watch to see which image it named; the confirm on screen needs
the person installing to be there, and to have seen the CRC.

## What the screen says

<p>
<img src="../../release/images/installer-checking.png" width="160" alt="Checking: reading the wrist-rs image and testing flash, nothing is replaced; Back to exit">
<img src="../../release/images/installer-ready.png" width="160" alt="Ready: the wrist-rs image's CRC-32, dry run passed, compare with INSTALL-CRC.txt; Hold Select to install">
<img src="../../release/images/installer-hold.png" width="160" alt="Hold to install wrist-rs: the countdown at 2 over the CRC, the ring filling">
</p>
<p>
<img src="../../release/images/installer-installing.png" width="160" alt="Installing: replacing the stock firmware with wrist-rs, do not interrupt power">
<img src="../../release/images/installer-no-image.png" width="160" alt="No image: the wrist-rs image.bin is missing, empty or unreadable; Back to exit">
<img src="../../release/images/installer-refused.png" width="160" alt="Refused -3: stock is unchanged, keep install.log and stage.log; Back to exit">
<img src="../../release/images/installer-stock.png" width="160" alt="Stock 2: this stock firmware is too large for the installer, nothing was attempted; Back to exit">
</p>

| Screen | Meaning |
| --- | --- |
| `Checking` | The dry run is under way. |
| `XXXXXXXX`, "wrist-rs image CRC-32", "Dry run passed" | Ready: the image with that CRC-32 passed every check. Holding R1 installs it. |
| "Hold to install", `wrist-rs`, 3, 2, 1 | R1 is held; letting go cancels. |
| `Refused`, "isolates apps" | The firmware isolates apps; nothing was attempted. |
| `Stock N` | The stock kernel reaches N of bank 2 pages 24 to 47 (but 46), which it must leave blank: it is larger than the installer allows. Nothing was attempted. |
| `No image` | `image.bin` is missing, empty or unreadable. |
| `Unlock N` | The flash unlock self-test failed. |
| `Flash NN` | The erase-and-program self-test on the scratch page failed (its result bits). |
| `Refused -N` | A check refused the image: `plan::Refusal` in [`crates/wrist-flash`](../../crates/wrist-flash), or the `kErr` codes in [`Libs/Header/Service.hpp`](Libs/Header/Service.hpp). After a confirm, staging may have written bank 2. |
| `Installing` | Confirmed: staging, then the commit. |
| (the watch restarts) | It installed. |

None of the others has touched the stock firmware. The pictures are drawn on the host by the
code the watch runs, with a made-up CRC:
`cargo run -p wrist-installer-ui --features preview --example screens -- release/images`.

## How it stays safe

- The isolation gate ([`IsolationGate.hpp`](Libs/Header/IsolationGate.hpp)) refuses
  unless the service runs privileged with the MPU off and TrustZone off, reading
  `CONTROL`, then `MPU_CTRL`, then `FLASH_OPTR`, an order in which no read can fault. It
  runs before the dry run and again before staging.
- Before anything writes flash, the dry run reads bank 2 pages 24 to 47, but for the
  self-test's 46, and refuses unless all are blank
  ([`plan::past_stock_pages`](../../crates/wrist-flash/src/plan.rs)). The stock kernel is
  one image from page 48 of bank 1, so this shows it ends within the 24 bank 2 pages the
  installer allows it, well short of the self-test's page; it stands in for a version
  check, since the kernel does not tell an app its version. It runs after the isolation
  gate, which shows the read cannot fault.
- The image is staged in bank 2 and checked against the confirmed CRC while the kernel's
  filesystem, which the commit erases, still exists.
- The commit copies flash to flash from code already in RAM, with interrupts masked; the
  release recipe refuses a build whose commit path branches outside RAM.
- The kernel write starts at page 48 or not at all (`plan::Refusal::WouldEraseBootloader`):
  below it are UNA's bootloader and shared library, which an `.ota` does not restore.
- The self-test's scratch page is opposite a page the library leaves blank, so an erase that
  lost its bank select would erase only blank flash
  ([`LAYOUT.md`](../wrist-loader/LAYOUT.md#bank-2)).
- Every wait is bounded, and every erase and program is read back.

`install.log` and `stage.log` stay on the watch's storage. The outcome record a commit
leaves in a blank page of the library's partition is defined in [`crates/wrist-flash/src/commit.rs`](../../crates/wrist-flash/src/commit.rs),
and the next dry run reports it. An `.ota` leaves it in place, so a dry run after a
return to stock reports the last install.

## Building

The release recipe builds it against the SDK commit in
[`release/toolchain.json`](../../release/toolchain.json). Its CMake builds the two Rust
halves as static libraries from the repository's workspace, `wrist-flash` for the service and
`wrist-installer-ui` for the GUI, each with its own panic handler.
[`Resources/make-icons.py`](Resources/make-icons.py) renders the launcher icons a utility app
needs from the project's mark, [`release/images/icon.svg`](../../release/images/icon.svg).
