# Hardware notes

What the watch-face image relies on, derived from
[UNAWatch/una-hardware](https://github.com/UNAWatch/una-hardware) (CC BY 4.0, Una Watch
Ltd), UNAcore Rev3.2 unless stated, and from measurements on a watch. The schematics are
PDFs with no netlist, so every claim is tagged:

- **CONFIRMED**: printed as text in the schematic, or matched by a measurement on a watch.
- **MEASURED**: seen on a watch running this project's firmware.
- **LIKELY**: read off a rendered image, not cross-checked.
- **UNKNOWN**: not answered by the schematics.

Primary sources: the UNAcore Rev3.2 schematic and BOM, ST's `STM32U5A5.svd` and
`stm32u5a5xx.h`, ST's CubeMX pin database (`STM32_open_pin_data`), RM0456 Rev 7 (the
STM32U5 reference manual), DS13543 Rev 3 (the STM32U5Axxx datasheet), the PCA9420
datasheet Rev 4.2, the NX20P0407 datasheet Rev 1.3, and UNA's kernel source and images
([UNAWatch/una-kernel-public](https://github.com/UNAWatch/una-kernel-public), commit `50fafb6`, the first after
stock 1.7.0's tag `v1.7.0` (`114fe12`); the rows that matter to the `.ota` and the backup registers are checked at
the tag too). The ordering key decodes
`STM32U5A5QJI6Q` as 5A5 line, Q = 132 balls, J = 4 Mbytes, I = UFBGA, 6 = industrial,
Q = SMPS pinout.

## Debug and boot

| Claim | Status |
|---|---|
| Test points for SWDIO, SWCLK, BOOT0, RST_L, SWO and DEBUG_TX on the core board (sheet 2) | CONFIRMED |
| SWD can also route through the USB-C connector, only with `R27`–`R30` fitted (marked NOPOP) | CONFIRMED |
| `DEBUG_TX` is on PC4 | CONFIRMED on the schematic itself, not only the ECN 4 note: sheet 2 draws `DEBUG_TX` on `PC4` at ball **M3** (ST's package database puts PC4 at M3), with test point **TP35** directly on the net and an off-sheet port to sheet 6. Nothing sits between the ball and TP35. |
| Stock's backup registers: `BKP0R` to `BKP2R` whether the time is set, the time zone and the DST offset, each a 16-bit value over the magic `0x32F2` (`Rtc::set`, `Rtc::setTimeZone`, `Rtc::setDstOffset`); `BKP3R` the power-off flag, 1 before the PMIC cuts power so a long press powers on (`Power::hPowerOff`); `BKP4R` unused; `BKP5R` the DRV2625's auto-calibration, `BEMF_GAIN`, `A_CAL_COMP` and `A_CAL_BEMF` from the low byte up, so `0x00A60602` is gain 2, compensation `0x06` and back-EMF `0xA6` (`Vibro::saveConfig`); `BKP6R` to `BKP10R` the GPS reference fix, its UTC second, latitude, longitude and altitude, then the UTC second again as its check (`Aiding::onAidingRefLocationSave`); `BKP11R` and `BKP12R` the watch's altitude and its CRC32 (`RtcAltitudeStorage::set`); `BKP13R` to `BKP22R` the magnetometer's hard- and soft-iron calibration and `BKP23R` its CRC32 (`MagCalibrationStoreRtc::save`). Nothing touches `BKP24R` to `BKP31R` | CONFIRMED by source: [UNAWatch/una-kernel-public](https://github.com/UNAWatch/una-kernel-public), the map in `Software/App/UnaWatch-CubeIDE/Core/Inc/main.h` ("RTC backup registers", `BKP4R` commented out) and the functions named. Its `Rtc::writeBackupReg` writes only `BKP3R` and up; the RTC driver keeps `BKP0R` to `BKP2R` itself. The map, the driver and every caller are the same at stock 1.7.0's tag `v1.7.0` (`114fe12`) and at `v1.8.0-rc1` (`b17ad92`); 1.6.2's source is not published. The calendar stock keeps is UTC: every caller of `Rtc::set` passes UTC (`Software/Libs/Source/Components/Time/TimePorting.cpp`, and the GPS fix in `Backend.cpp`), and the zone and DST offset ride beside it in `BKP1R` and `BKP2R`. The bootloader that clears `BKP3R` is not published |
| Backup registers across a system reset: `TAMP_BKP3R` is **zeroed on every reset** before this image runs (the vendor bootloader, presumably, taking stock's power-off flag), and `BKP0R`, `BKP1R`, `BKP2R`, `BKP4R`, `BKP6R` to `BKP10R` and `BKP31R` survive. The image keeps out of stock's registers, and reads but never writes `BKP5R`: `BKP4R` how far the alarms are checked, `0b10101` in bits 27 to 31, then bit 26 while a missed alarm waits for a press, and the local minute since 2000 in bits 0 to 25 (2026-12-22 07:00 reads `0xA8D87B24`; [`crates/wrist-logic/src/time/alarms.rs`](crates/wrist-logic/src/time/alarms.rs)); `BKP24R` the zone, tag `TZ` and minutes east of UTC; `BKP25R` to `BKP28R` the zone's next two changes, tags `T1` and `T2` with the new offset, then the UTC second each takes effect ([`crates/wrist-logic/src/time/zone.rs`](crates/wrist-logic/src/time/zone.rs)); `BKP29R` tag `W` in its top byte, bits 4 and 5 who last set the calendar, 1 the host and 2 GPS, bit 6 while the Bluetooth radio is chosen on, and bits 7 to 9 how the last recording ended: 1 it filled the log, 2 not all of it was saved, 3 a reset cut it, each until seen, and 4 seen or stopped; `BKP30R` the receiver's last position for its next first fix, bit 31 set, latitude plus 90° in hundredths of a degree in bits 16 to 30 and longitude plus 180° in bits 0 to 15; `BKP31R` the local time last set, seconds since 1970. It reads and writes no other register ([`crates/wrist-logic/src/time/backup.rs`](crates/wrist-logic/src/time/backup.rs)). All are lost with the backup domain on a PMIC hard reset | **MEASURED**: markers written, reset, read back. `BKP16R` as the radio's record survived a reset and an update's reset (2026-10-24). `BKP4R` as a single alarm's record survived two resets with its ring spent, so neither rang it again (install 223). this map's `BKP4R`, `BKP24R` to `BKP29R` and `BKP31R` survived a reset, an update's reset and a reset through the bootloader's USB mode, read back through the console (2026-11-13) |
| I2C1 is embassy's async DMA driver: **a blocking call on it after async transfers have run put every later read a byte out** (PMIC and gauge garbage) until a reset | **MEASURED**. Blocking calls are used only at boot, before the first async transfer. The mechanism is not pinned down |
| **`DEBUG_TX` reaches the UNA Dev Tool 2.0 only while the MCU drives `DAM_DETECT` (PB15) high** — the tap is *not* firmware-independent | CONFIRMED (sheet 6). The only route from `DEBUG_TX` to the outside is `R40` (200 Ω) → `U22` NX20P0407 SBU switch → USB-C `SBU1` (`J6`). `U22`'s `SBUEN` is the net `DEBUG_EN`, which header `J11` (the "debug-enable jumper") connects to `DAM_DETECT`; `DAM_DETECT` is MCU pin **PB15** (ball K12, ECN 7: "Connected DAM_DETECT to U1.K12") and nothing else. NX20P0407 datasheet Rev 1.3, pin table and Table 4: `SBUEN` is active high with a **460 kΩ internal pull-down**, and the SBU switch is OFF while it is low. The vendor kernel detects Debug Accessory Mode and drives PB15; a standalone image that leaves PB15 at its reset state (input, floating) has its UART physically disconnected from the connector, at every baud. **A standalone image must set PB15 high before its first byte.** `U22` is also powered from `3V3_USB` (`U23`, enabled by `5V0_USB`), so the path only exists with VBUS present — which is the real reason the watch must be powered through the tool. The tool is a T-shaped PCB the watch clips onto at J1; `U1` is an **FTDI FT231X** (`0403:6015`) that enumerates as `/dev/ttyUSB0` and takes the watch's `DEBUG_TX` at **1.8 V logic** into its RX. It taps the pin rather than riding a kernel-side USB channel, so a standalone image's output *can* reach it with no kernel running — **but only through `U22`, and only if the image itself drives PB15 high** (above). Four conditions all have to hold: PB15 high; the **debug-enable jumper** is fitted (pads by the battery, T3 screws to get in); the watch is powered **through the dev tool, not a data cable** (a data cable forces charge mode, where apps do not run); and the host baud matches. |
| **The dev tool is monitor-only — no SWD, and no RX path to the watch** | CONFIRMED for the data path; **one caveat from sheet 6**: `U22`'s second channel joins USB-C `SBU2` to `RST_L` through `R39`. ECN 9 (Rev 3.2, BOM only) made `R39` NOPOP, but the Rev 3.1 core module these notes were taken on has **`R39` fitted (200 Ω)** — so whenever `DAM_DETECT` is high and the tool is attached, the tool's SBU2 line sits on the MCU's `NRST`. Whether the tool ever drives it is UNKNOWN (no tool schematic). Same source otherwise. It cannot program or dump flash, so it does not substitute for a debug probe; recovery stays the bootloader long-press rollback. No RX also means an image that only transmits, and never waits on input, loses nothing. |
| The vendor kernel logs at **921600 baud**, which a standalone image on the post-reset clock **cannot match** | CONFIRMED by arithmetic on the confirmed post-reset clock: with `OVER8` = 0 `USARTDIV` must be ≥ 16, so at 4 MHz the ceiling is 250000 baud and 921600 needs `USARTDIV` 4.34. Reachable cleanly at 4 MHz: 115200 (−0.79%), 57600 (+0.64%), 38400/19200 (+0.16%), 9600 (−0.08%); 230400 is +2.12% and marginal. **So the host has to be re-set to the image's rate after the install resets** — capturing at 921600 out of habit shows nothing and looks exactly like an image that never ran. (921600 would need the clock raised to MSIS range 0, where `BRR` 52 gives +0.16%.) |
| The bootloader at `0x08000000` does not verify the image at `0x08060000` | CONFIRMED (see "Boot handoff") |

## MCU pin map

All 76 pins that carry a net are in [`crates/wrist-board/src/pins.rs`](crates/wrist-board/src/pins.rs), generated by
[`tools/extract_pinmap.py`](tools/extract_pinmap.py) from the schematic PDF's text layer. Net labels sit a fixed
distance above their pin row; the script applies that offset and refuses to run unless
every pin in the schematic's own "Interrupts" table comes out as the table says (17
pins, all agree).

Checked independently against the STM32U5A5 datasheet's alternate-function table
(DS13543), none contradicted:

| Net group | Pins | Peripheral | Status |
|---|---|---|---|
| `MAIN_SCL/SDA` | PB6, PB7 | I2C1 (AF4 per ST's GPIO database), which an I2C scan found hosting 0x36, 0x5A, 0x61; sheet 5 wires it to the PCA9420 `SCL`/`SDA` and the MAX17262 | CONFIRMED; run at 400 kHz, the maximum of the MAX17262, the STUSB4500 and the DRV2625 (each datasheet's `fSCL`; the PCA9420's is 1 MHz, datasheet Rev 4.2, and the view's N24S64B's 1 MHz; the pull-ups unknown). MEASURED: 124 readings over 30 min, through an unplug and a charge, with no failed read |
| `SENSOR1_SCL/SDA` | PC0, PC1 | I2C3 | CONFIRMED; MEASURED: the Bluetooth module's EEPROM answers at 0x50 at 100 kHz |
| `SENSOR2_SCL/SDA` | PD12, PD13 | I2C4, which hosts the BMI270 (0x68) and the BMM350 (0x14) | CONFIRMED; MEASURED: BMI270 chip id 0x24, BMM350 chip id 0x33. **MEASURED**: data-ready on the BMI270's `INT2` reaches PA1 at its rate, on `INT1` never. The BMI270 keeps its configuration, its feature engine and its count across a software reset and an update: neither the vendor bootloader nor the loader touches it. With advanced power save on, a feature-page read returned the step counter's enables clear; with power save off around it, as Bosch's driver does, it reads what was written. The image counts steps on it ([`imu.rs`](apps/standalone-boot/src/imu.rs)) and resets the BMM350 into suspend |
| `SENSORBODY_SCL/SDA` | PB13, PB14 | I2C2 | CONFIRMED |
| `SENSOR1_SCK/MISO/MOSI` | PG2, PG3, PB5 | SPI1 (found configured on the watch) | CONFIRMED |
| `SENSOR2_SCK/MISO/MOSI` | PD1, PC2, PC3 | SPI2 | CONFIRMED |
| `SENSORBODY_SCK/MISO/MOSI` | PG9, PG10, PD6 | SPI3 (found unconfigured on the watch) | CONFIRMED |
| `SDIO_D0..D3/CK/CMD` | PC8–PC11, PC12, PD2 | SDMMC1 | CONFIRMED |
| `SW1`, `SW3`, `SW4` | PD4, PA5, PD8 | buttons, labelled **Up, Down, Back** on the case (MEASURED, pressed one at a time); SW2 is the PMIC power button, seen at PD15 as `PWR_ON_1V8_L` | CONFIRMED |
| Button positions, the watch upright | — | `SW1` (Up) top-left, `SW3` (Down) bottom-left, `SW2` (Select) top-right, `SW4` (Back) bottom-right: `wrist_logic::wear::PhysicalButton` | CONFIRMED by the owner on the watch, 2026-12-16 |
| `DEBUG_TX` | PC4 | USART3_TX, **AF7** | CONFIRMED — derived from ST's CubeMX GPIO database (`GPIO-STM32U59x_gpio_v1_0_Modes.xml`): PC4 offers `USART3_TX` as `AF7_USART3`, `I2C6_SMBA` as AF2, `OCTOSPIM_P1_IO7` as AF10; PC5 offers `USART3_RX` as AF7. Re-read in DS13543 Rev 3 Table 28: the PC4 row is `-, -, I2C6_SMBA, -, -, -, -, USART3_TX` across AF0–AF7. |
| `DAM_DETECT` | PB15 | plain GPIO output; **enables the SBU switch that carries `DEBUG_TX` (and, on Rev 3.1, `RST_L`) to the USB-C connector** | CONFIRMED, sheet 6 (see "Debug and boot") |
| `USB_D_N/P` | PA11, PA12 | USB | CONFIRMED |
| `SWDIO/SWCLK/SWO` | PA13, PA14, PB3 | debug | CONFIRMED |
| `BUZZER_PWM` | PB8 | TIM4_CH3, `DIN` of `U7` PAM8904E; `BUZZER_EN1` PB9 and `BUZZER_EN2` PD5 are its `EN1`/`EN2`, 0/0 shutdown (DS41667 Rev. 4-2) | CONFIRMED; MEASURED |
| `LCD_FRP`, `LCD_XFRP` | PB2, PD14 | LPTIM1_CH1 (AF1), LPTIM3_CH1 (AF14): both timers are in the SmartRun domain and run in Stop2 from the LSE. They generate `VCOM`, and the time driver is on LPTIM4 | CONFIRMED (pins); AF numbers from stm32-data / CubeMX for STM32U5A5QJ |
| `LCD_QSPI_IO3_HCK`, `LCD_QSPI_IO2_ENB` | PA6, PA7 | TIM16_CH1, TIM3_CH2 | CONFIRMED |
| `LCD_R1/G1/B1/R2/G2/B2` | PE0, PE2, PE4, PE8, PE10, PE12 | plain GPIO (LTDC is absent on this die) | CONFIRMED |

## Modules and slots

The core board has four module connectors: Sensor 1 (I2C3, SPI1, USART1), Sensor 2
(I2C4, SPI2, USART2), Body (I2C2, SPI3) and the display. The two sensor slots carry the
same ten signals (`SCL`, `SDA`, `SCK`, `MISO`, `MOSI`, `CS`, `RST_L`, `TX_INT0`,
`RX_INT1`, `INT2`), and `SENSOR*_TX_INT0/RX_INT1` are PA9/PA10 and PA2/PA3, which are
USART1 and USART2 pins. **Electrically** a module can therefore use either slot as I2C,
SPI or UART. **LIKELY**, from the schematics alone.

What each module carries, from its own schematic:

| Module | Parts | Slot signals used |
|---|---|---|
| UNAlink_BLUENRG2 | BlueNRG-2 (BlueNRG-234N), N24S64B EEPROM | SPI (`BLE_SPI_*`), reset, IRQ, I2C for the EEPROM |
| UNAlink_AG3335M | AG3335M GNSS, **BMI270 (0x68), BMM350 (0x14, `MAG_INT` to the slot's MISO, PC2)**, N24S64B EEPROM | UART (`TXD_GNSS_TO_HOST`, `RXD_HOST_TO_GNSS`), `GNSS_EN`, wake lines, I2C for IMU, magnetometer and EEPROM |
| UNAbody_PAH8316 | PAH8316LS, N24S64B EEPROM | Body slot |
| UNAview_LS012 | LS012B7DD06A panel, N24S64B EEPROM | display connector, `MAIN_SCL/SDA` |
| UNAaltimeter_MS5837 | MS5837 | `SENSORBODY` I2C, powered by the core's `ALTIMETER_EN` LDO |

**Module connector pinout, from the two module schematics** (`UNAlink_BLUENRG2` Rev 1.4
and `UNAlink_AG3335M` Rev 1.4, sheet 1; the BLE one names the slot nets
on its pins 9 and 10, which fixes the numbering, and the GNSS one is laid over it). Pin 1
slot `MOSI`, 2 `MISO`, 3 `CS`, 4 `SCK`, 5 `RST_L`, 6 `SCL`, 7 `TX_INT0`, 8 `SDA`, 9
`RX_INT1`, 10 `INT2`; ground and power on 11–24. So on the BLE module: `BLE_SPI_MOSI/MISO/CS/SCK` are the slot's SPI (Sensor 1: PB5, PG3, PA15, PG2), `BLE_RST_L` is `RST_L` (PA8),
and **`BLE_BOOT_SPI_IRQ` is `TX_INT0` (PA9)**. On the GNSS module: **`GNSS_EN` is `RST_L`
(Sensor 2: PG5)**, `RXD_HOST_TO_GNSS` is `TX_INT0` (**PA2**, `USART2_TX`), `TXD_GNSS_TO_HOST`
is `RX_INT1` (**PA3**, `USART2_RX`), `WAKE_HOST_TO_GNSS` is `SCK` (PD1), `WAKE_GNSS_TO_HOST`
is `MOSI` (PC3), `MAG_INT` is `MISO` (PC2), `RTC_EINT` is `CS` (PB12), `IMU_INT` is `INT2`
(PA1). `GNSS_EN` goes to the AG3335M's enable and, via the chip's `EXT_PWR_EN`, switches
the module's own 1.8 V LDO. **MEASURED**: with PG5 and PD1 high the receiver sends NMEA on PA3 at 921600 8N1, and
the first fix from power-on, with no aiding, outdoors, came 2 min 4 s later (2026-12-17, one run).
At power-on it asks for aiding, `$PAIR010,1,-1` (time) and `$PAIR010,2,-1` (position), then says
it is on with `$PAIR001,002,0` (2026-12-18).

The IMU and magnetometer are on the GNSS module, so a watch without that module has no
IMU. GNSS talks UART, not I2C; the I2C pair on that module reaches the IMU,
magnetometer and EEPROM.

The image drives the display and the IMU's step counter. It holds each slot's reset or enable
low and sets the slot's other lines to analog ("What the image turns off", below).

## The module EEPROM

Part: onsemi N24S64B, 8 KB array. Checked against its datasheet (rev. 3, June 2025):

- The array answers at `0x50 | A2A1A0`. The same address with `0x58 | A2A1A0` reaches
  three other things, chosen by the word address sent first: the 32-byte Secure Data
  Page (`0x0000`), a **16-byte read-only unique ID** (`0x0200`) and the Device
  Configuration Register (`0x0600`). A2:A0 default to 0 and can be reprogrammed.
- The same `0x58` header also writes the page lock, the write-protect bit and A2:A0, so
  [`wrist_logic::eeprom`](crates/wrist-logic/src/eeprom.rs) only ever sends the two address bytes of a read.
- So 0x50 and 0x58 answer on all four module buses because a module with an EEPROM sits
  on each. CONFIRMED against the datasheet.

### Module records, read from one watch under the stock kernel

All four buses answered at 0x50, all with A2:A0 = 0 and the configuration register at
`0x1D`, the datasheet's delivery state. Every Secure Data Page is blank (`FF`), so nothing
is locked or stored there. The unique IDs are 16 bytes as the datasheet says; they are
per-unit and are not recorded here.

| Bus | Slot | Record | Name | Revision |
|---|---|---|---|---|
| I2C1 | view | **not an `MI` record**: the ASCII text `view_LS012-1_3`, NUL, then `FF` | | |
| I2C3 | link1 (Sensor 1) | `MI` v1 | `BLUENRG2` | `1.3` |
| I2C4 | link2 (Sensor 2) | `MI` v1 | `AG3335M` | `1.2` |
| I2C2 | body | `MI` v1 | `PAH8316` | `1.0` |

- The layout read from the kernel is right: names at byte 4, revisions at byte 36, serials
  (byte 68) empty on all three.
- **The display module carries an older format.** The kernel image has no parser for it
  (no `view_` string), so its `MODULE_INFO` presumably reports `view` as a read error.
  A firmware that identifies modules has to accept both. [`wrist_logic::eeprom`](crates/wrist-logic/src/eeprom.rs) reads it as
  `<slot>_<name>-<revision>` (`view`, `LS012`, `1_3`), a shape inferred from this one label
  and parsed strictly: anything looser is "unrecognised", which refuses nothing.
- **The fitted revisions are older than the published schematics** for the radios: BLE
  1.3 against schematic Rev1.4, GNSS 1.2 against Rev1.4. Display (1.3) and body (1.0)
  match. Pin-level claims from those two schematics are about a later board.
- The slot assignment on this watch is the one the vendor firmware assumes.

**Read by this project's firmware: the same four records**, each
read twice at boot in four 25-byte pieces and identical both times. Two reads take 22.0 to
22.2 ms at 100 kHz (I2C2, I2C3, and I2C1 before it ran at 400 kHz) and 6.2 to 6.4 ms at 400 kHz
(I2C4, I2C1). The body EEPROM
answered with `ALTIMETER_EN` (PG0) high and the body slot's `RST_L`/`CS` (PF13/PG12) not
yet configured, so it needs neither `PPG_EN` candidate; whether it needs PG0 was not tried.
The image reads the display's, link1's and the GNSS module's records at boot, and a slot
whose record names another module is not driven ([`apps/standalone-boot/src/modules.rs`](apps/standalone-boot/src/modules.rs)).

So:

- **The modules are not interchangeable under the vendor firmware.** Its kernel builds a
  driver by slot, from the EEPROM's presence, never reading the record. Our own firmware
  can read the record and choose the driver from what is plugged in.
- **UNA's `architecture-deep-dive.md` has the structure right and two details wrong.** It
  describes an 8-byte unique ID and a step that checks whether the ID "matches a known
  LCD/BLE/GPS". The ID is 16 bytes, and nothing is compared.
- The unique ID cannot say what a module is, but the module record can. That is the
  thing to read from the four buses.

Not GPIO and so not in the table (sheet 2): `BOOT0` (PH3, ball B5) pulled
to GND by `R9` 10 kΩ, so with `nSWBOOT0` = 1 in `FLASH_OPTR` the part always boots from
flash; `NRST` (ball G2) is the net `RST_L`, which is the **PCA9420's `SYSRST` output** (sheet 5)
with `C23` 100 nF to GND, no external pull-up on the core board and test point TP4;
`HSE_CLK_IN/OUT` (PH0/PH1, balls F1/G1) carry **`X1`, a fitted 16 MHz crystal** (BOM item 51,
ECS-160-8-37-CWY-TR3, `C69`/`C70` 8 pF); and `CLK_32K` into `PC14-OSC32_IN` (ball C1) comes from
`U2`, a **SiT1532 MEMS oscillator** (BOM item 36), not a crystal. The pin→ball pairs on sheet 2
were checked against ST's package database for the STM32U5A5QJI6Q: 65 pairs, 65 agree.

**The backup domain at handoff (MEASURED):** the vendor bootloader
configures it and leaves `RCC_BDCR` = `0x0C00A987`: LSE on, ready and in
bypass (the SiT1532), `LSESYSEN` and `LSESYSRDY` set, `RTCSEL` = LSE with `RTCEN`, and the
LSI on. After a PMIC hard reset it hands over the LSE running but the RTC not started:
`0x0C002887` at `wrist-loader`'s entry, then `0x00002000`, the domain reset, at the image's
(MEASURED 2026-11-02 on battery, with a diagnostic build). The loader mirrors the domain
only with the RTC running, so it gives embassy the LSE off, and embassy resets the domain
(LIKELY: nothing else runs between the two readings). It does not reset the domain: a word in
`TAMP_BKP0R` and a running calendar survive a reset through it. Only a PMIC hard reset (Select held 16 s), which cycles
`1V8_RTC`, clears it (MEASURED 2026-10-28: the PCA9420's reset monitor `0x71` went from
`0x88` to `0x89`, `LONG_ON_DONE`; `TAMP_BKP0R` read 0, the zone record was gone and the
calendar uninitialised; `RCC_CSR` at handoff stayed `0x14004400`, so it does not show the
hard reset). From wrist-rs, Select held 10 s reaches the bootloader's USB mode without it,
and the domain survives: a zone record set the day before came through that, stock 1.6.2
installed over it, two installer dry runs and two installs from stock. Any embassy-based image must give `embassy_stm32::init` a low-speed
config that matches those bits, `LSESYSEN` included, or embassy resets the domain and the
RTC calendar with it; both `wrist-loader` and `standalone-boot` mirror what they find.

**RTC alarm A (MEASURED, installs 61, 223 and 225):** `RTC_ALRMAR` with `MSK4` set (the date
masked) and `MASKSS` 0 matches `hh:mm:00` every day, once, on the non-secure `RTC`
interrupt, IRQ 2. On USB the match reached the console 14 to 26 ms after the host clock's
minute (install 223, with the calendar just set from the host). Writing `RTC_CR`, as `time
set` and a zone's change do, disarms it, so the image arms it again after each. A match while
the image was down left `ALRAF` set (install 61); the image doesn't rely on that, since its
check at boot goes by the calendar. To wake the core from Stop, the RTC's bus clock must run
there: bit 21 of `RCC_APB3SMENR` and of `RCC_SRDAMR` (RM0456 RCC; `stm32-metapac` 21), which
the image sets when it arms. It wakes the core from Stop 2: on battery, armed for a second 30 s
from the minute's redraw, its interrupt ran 1 ms before that second by the uptime clock,
within the RTC's 4 ms resolution, the core 117.8 s of the run in Stop 2 (install 225,
`alarm wake-test`; the same on USB, where the core never enters Stop, read −4 ms). A ring
on battery started on its minute by the owner's reference clock (install 223).

**`VCK` and `VST` are fixed by the display module's drawing** (UNAview_LS012
Rev 1.3 sheet 2): its 30-pin connector carries `LCD_VST` on pin 17 and
`LCD_VCK` on pin 27, matching the core's `LCD_QSPI_SCK_VST` (PB10) and `LCD_QSPI_CS_VCK`
(PA4), and its 21-pin FPC maps those, through the TXB0108 shifters, onto the panel pin for
pin: `VST` → `GSP` (gate start, FPC 3), `VCK` → `GCK` (gate clock, 4), `ENB` → `GEN` (5),
`XRST` → `INTB` (6), `FRP` → both `VB` (7) and `VCOM` (20), `XFRP` → `VA` (8), `HST` → `BSP`
(11), `HCK` → `BCK` (12), `R1/G1/B1` → `R[0]/G[0]/B[0]` (odd pixels, 13/15/17) and
`R2/G2/B2` → `R[1]/G[1]/B[1]` (even, 14/16/18); `VDD1` is `3V3`, `VDD2` is `5V0`. So the
core table's TIM2_CH3 label is simply wrong about which pin; `VCK` is PA4. The panel is a
Sharp LS012B7DD06A (datasheet LCP-2619063C): 240 × 240, 2 bits per colour sent as two
planes per row, 483 `GCK` edges per frame, 123 `BCK` per line, `VCOM`/`VB`/`VA` 50 % square
waves (duty 48 to 52 %) with `VA` inverted, at 0.5 to 45 Hz in reflective mode but 30 to
45 Hz in transmissive mode (light on) (Table 6-3-3, split by mode in Rev A; Note 6-3-2:
flicker may be seen at slower rates), no maximum pulse widths and no minimum frame rate,
an all-black initialization frame required before `VCOM` starts, and a still image to be
rewritten against sticking (the precautions say both "less than two days" and "longer than
two hour"; the image rewrites every column each hour).
**CONFIRMED.** The image runs `VCOM` at 0.5 Hz with the light off and about
31 Hz while `BACKLIGHT_ON` is driven. LPTIM1 and LPTIM3 generate it on
`FRP` and `XFRP` without the core: `page vcom` read 0.5 Hz, and 31.0 Hz lit, from both.
**Measured on the panel:** the bit-banged driver in
[`apps/standalone-boot/src/lcd.rs`](apps/standalone-boot/src/lcd.rs) drew colour bands and a four-level grey ramp correctly, so
the colour channels, both bit planes (MSB plane first, then LSB, per line) and the odd/even
pixel pairing are as the datasheet says. **Orientation as worn:** gate line 0 is the right
edge of the screen and pixel pair 0 of each line is the top, i.e. the panel is mounted
rotated 90° relative to the datasheet's drawing. **Reading the datasheet's horizontal chart**:
the numbers 1 to 123 on `BCK` label half-periods, exactly as 1 to 483 on
`GCK` do, and pixel data is latched on both edges; one `BCK` edge per label with a new pixel
pair on each of edges 2 to 121 gives the right picture, one full cycle per label stretches
the pixel axis 2×. With that, the eight-colour test pattern rendered in screen orientation:
white, red, green,
blue, yellow, cyan, magenta, black top to bottom, red bar left, blue bar right. A frame takes
about 1.2 s at a 4 MHz core with 2 µs `BCK` half-periods, and about 500 ms at 48 MHz. The
image writes only the gate lines under glyphs that changed and fast-forwards the rest with
`GCK` half-periods of at least 2 µs and no `GEN`: the datasheet's partial update (Figure
6-5-4, Note 6-3-1: a reference, not guaranteed), with `INTB` still high for `thwINTB`'s
30.3 ms. `page` counted 35 of 240 columns for a minute, and by eye a 7 turned to an 8 with
no leftover pixels or garbled columns. **MEASURED**: `cortex_m::asm::delay` takes three
cycles an iteration on this core, so the driver's nominal 1 µs `BCK` half-periods were about
3.2 µs and a full frame took 395 ms. The driver now paces every wait on the cycle counter
from the edge before it, never shorter than [`wrist_display::panel`](crates/wrist-display/src/panel.rs)'s minimums:
data held 300 ns after a `BCK` edge and set up 300 ns before the next (Table 6-3-3: 200 ns),
which comes to about 1.1 µs a half-period with the loop's own cycles, 216 of the 240 lines in
87 ms of which 81 ms is the CPU's, and a minute's 40 lines in 16 ms of CPU inside the 31 ms
`INTB` holds. By eye at this rate the pages draw cleanly.
**Labels 122 and 123 latch too, into pixels past the 240 the datasheet counts, and this
watch shows them** (MEASURED under a 200X microscope with a
single-row sweep: a lit row 238 or 239, the last pair, drew a second, shorter line beyond
the edge; rows 237 and 236 did not). Whatever the bus holds at those labels is what those
pixels show, so the driver puts a black word there after the last pair. The datasheet's
active area is φ30.24 mm at a 0.126 mm pitch, exactly 240 dots, so those pixels are outside
the specification; the glass shows roughly two to four unlit rows beyond row 239 at the
bottom of the screen and one beyond row 0 at the top. **Do not shift the picture to
even that out**: the bezel's printed ticks at 12, 3 and 9 o'clock, measured against a
ruler pattern drawn on the panel, put the case's centre within
0.4 px (rows) and 0.8 px (columns) of the centre of the addressed 240 × 240 array, inside
the photo's own uncertainty. The circle drawn by `wrist_display::glass` is centred on the case; the
extra pixels are simply more panel under the glass on one side, and they stay black.

## The Bluetooth module (BlueNRG-2)

What the image ([`apps/standalone-boot/src/ble.rs`](apps/standalone-boot/src/ble.rs)) relies on, all **MEASURED** on one watch with
the link1 module `BLUENRG2` rev 1.3, from Linux (BlueZ 5.87) unless a row says otherwise.

**Radio off.** The module pulls `BLE_RST_L` to `1V8` through 10 kΩ and `BLE_BOOT_SPI_IRQ` to
ground through 1 kΩ (UNAlink_BLUENRG2 Rev 1.4 sheet 3, `R1` and `R3`): reset held low costs
180 µA, and an event left unread 1.8 mA. So with the radio off the image resets the chip,
reads its `ACI_BLUE_INITIALIZED` and leaves it out of reset with IRQ low
(`wrist_bluenrg2::driver::Driver::sleep`) and CS held high by the module's 10 kΩ to `1V8` (`R5`),
watching IRQ in case it restarts; a chip that does not
come up so is held in reset, as it is after a fault and in a build without `ble`. Out of reset
and given no command the stack has nothing on air (in PM0257 Rev 4 §3.1's order every radio
procedure follows `ACI_GAP_INIT`) and ST's application loop sleeps on the 32 kHz oscillator (the
same section; DS12166 Rev 10 §3.4.1.4, and 2.1 µA in its supply current table for the ring
oscillator: the module has no 32 kHz crystal). **LIKELY**: neither that the DTM firmware sleeps
before it is initialised nor the current is measured.

| Fact | Evidence |
|---|---|
| ST's network-coprocessor stack answers: HCI version 11, LMP 11, manufacturer `0x0030` (ST), firmware build 2353 | `ble version` after `ble on` |
| SPI1 in mode 1 at 1 MHz from PCLK2 (48 MHz) reads clean headers; reset is 5 ms low, then `ACI_BLUE_INITIALIZED` within 3 s | every `ble on`; mode 0 bit-slips headers (ST's X-CUBE-BLE2 uses mode 1 too) |
| The chip keeps its bonds through MCU resets and image updates: a bond made under an earlier image was still listed | `ble bonds` |
| The stack (firmware build 2353) removes one bond with `ACI_GAP_REMOVE_BONDED_DEVICE`, opcode `0xFCAA` (identity address type, then the address), though PM0257 Rev 5 doesn't list it: status 00, that central gone from `ACI_GAP_GET_BONDED_DEVICES` and the other three kept | `ble forget <address>`; the trace |
| **A characteristic that offers write alone gets no write from a bonded central**: BlueZ's write requests were neither answered nor reported (`ACI_GATT_ATTRIBUTE_MODIFIED`), with or without security permissions. Offering write without response as well, they arrive | four builds with write alone, the same bond and host; not tried unbonded |
| With `ATTR_PERMISSION_AUTHEN_WRITE \| ENCRY_WRITE` on RX, an unbonded central's write request is refused and its write without response reaches no handler; a bonded central's, over the encrypted link, arrive | `wrist-ble.py` and a probe after `bluetoothctl remove` |
| Numeric comparison between a `DisplayYesNo` watch and a `DisplayYesNo` BlueZ agent pairs and bonds, the watch's half answered with `ble yes`. The watch asks for neither security nor an MTU at connect: BlueZ sends the Pairing Request (LE Secure Connections, key size 16) and, after encryption, Exchange MTU 517, answered 220 | `wrist-ble.py --pair`; btmon |
| A BlueZ host with Secure Connections off is refused: Pairing Failed, reason 0x03 (Authentication Requirements) | `btmgmt sc off`, `wrist-ble.py --pair`; btmon |
| Pairing failed at the `DHKey` check until an address had been written to the public slot (`ACI_HAL_WRITE_CONFIG_DATA` offset 0), as ST's samples do first | pairing before and after the write |
| A bonded BlueZ central starts encryption 45 to 65 ms after the connection and is encrypted within 0.7 s; an unbonded one sends its Pairing Request within 0.1 s, or nothing at all if it only writes without response | btmon |
| An ATT MTU request or an SMP security request from the watch at connect, beside the watch's interval request then also sent at connect, ends a bonded macOS central's link with a MIC failure: reconnects with both 0 of 6, the security request alone 1 of 4, the MTU request alone 0 of 3, neither 3 of 3 | one Mac and one bond, an image per case |
| ST's stack keeps each bonded central's view of the GATT table from its last disconnect and, on its next connection, indicates Service Changed for the range that differs, 40 to 90 ms after connect and before encryption. Once that connection ends the indication is not sent again, through resets too | a table toggled at run time; macOS Bluetooth log |
| The interval request at connect, beside that indication, ended a bonded macOS central's link with a MIC failure 11 of 13 times; held until the link was encrypted, 0 of 29, the indication delivered each time and a new service found | the same Mac and bond; table toggles, updates over the air, USB installs |
| BlueZ keeps a bonded watch's GATT table and does not rediscover it: a later build's characteristic properties were not seen until the host removed the watch and paired again. BlueZ's per-characteristic `MTU` property stays 23 for the bonded watch; `AcquireWrite` on RX reports the 220 negotiated | bleak 3.0.2 |
| At the default ATT MTU of 23 the chip queues nine 18-byte prepare writes to the console's RX, 162 bytes, and answers a tenth with ATT error `0x09` (Prepare Queue Full): an Android phone's write of 232 bytes ended there, the phone cancelled it, and nothing reached the console. 150 bytes, also nine prepare writes, arrived whole in one event. No length between the two was tried | nRF Connect on a Pixel (Android 14), which never asked for a larger MTU; the phone's HCI log and the USB console, the same each time |
| BlueZ grants the battery timing's request: 195 ms, latency 4 | `ble profile battery` on a live link |
| As peripheral the chip holds one L2CAP connection parameter request at a time: another sent before the central answers gets Command Status `0x46` within 2 ms and never goes on air, 15 of 15 times. It takes the next once the answer (`ACI_L2CAP_CONNECTION_UPDATE_RESP_EVENT`) arrives, before that update's LE Connection Update Complete (2026-11-13, a bonded Mac, both timing profiles) | `ble interval now` two, three and ten times running on a `ble-trace` image; `crates/wrist-bluenrg2/tests/fixtures/f134-ten-asks.txt` |
| As peripheral, a connection parameter request the central never answers ends in `ACI_L2CAP_PROC_TIMEOUT_EVENT` (`0x0801`: the link's handle, then a zero data length) 30.036 to 30.062 s after the watch sent `ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_REQ` (median 30.040 s, 11 of 11). The link stays up, but the chip then refuses every further request on it with Command Status `0x42` (`BLE_STATUS_INVALID_PARAMS`) and sends none, 5 of 5 asks over 2 links, so the core asks that link nothing more (2026-12-10, a Bumble central at 30 ms that drops the request) | `ble interval now` after pairing, and again after the timeout, the central on the RTL8761CU dongle; installs 695–697 |
| From a bonded BlueZ central on the battery timing (195 ms, latency 4) too, every overlapping request is refused `0x46`, never `0x0C` or another code: 45 of 45, the 9 after the first of 10 asks sent 5 to 60 ms apart, on each of 5 links (2026-11-15) | `ble interval now` ten times running, 3 s after encryption, on a `ble` image; its console's "interval request held" lines |
| On battery, a `time set` sent over BlueZ at a 15 ms interval (`ble interval now 12 12`, granted at once from 195 ms, latency 4) sets the clock 0.03 to 0.06 s behind the host's, read back from `time`'s calendar and `RTC_SSR` to within 0.05 s, five runs; the whole run, scan to read-back, takes about 25 s (2026-11-08, a `0.4.0+ble` build) | `wrist-time.py --ble` |
| An application image of 167,644 bytes arrives in 24 to 25 s at a 15 ms interval and MTU 220; the executor is never more than 5 ms late while it arrives. The flash phase then held it for 0.2 and 1.6 s, as over USB, before the CRC came from a table: over USB a 226,684-byte image's update now holds it once, for 1.9 s, against twice, the longer 2.2 s, before | `page` after `wrist-ble.py --update --no-reset`, and over USB after `wrist-update.py` |
| `ACI_GAP_INIT` takes peripheral and central together (roles `0x05`), and the chip then advertises and scans while it stays connectable for a phone | `ble on`, `ble scan` with advertising running |
| **A scan started beside advertising was never refused; advertising at 100 ms started or re-timed during a scan was refused `0x85` and taken once the scan ended, while advertising at 495 ms was taken during a scan of 60 ms every 100 ms.** Scans started beside advertising every 100 ms (cable) and 1022.5 ms (battery), up to full duty (1000 ms every 1000 ms), were taken; advertising at 100 ms was refused `0x85` when a host's link ended during a scan every 100 ms, and when cable timing replaced battery timing during a scan every 1000 ms | `ble scan` with advertising running, `ble profile auto` on the cable mid-scan; installs 330, 334, 591, 592, 595 |
| **Advertising off a central link's anchor was refused `0x85`, shorter or longer.** With advertising every 495 ms, a link made at 50 ms and re-timed to 500 ms kept a 50 ms anchor period; with advertising then stopped, advertising at 30 ms and at 20 ms (25 ms, which divides the anchor) was refused `0x85`, and at 95 and 495 ms was taken | `ble probe adv` beside `hr` on a `ble-probe` image; install 655 |
| ST's general discovery delivers advertising reports, but lets repeats through with duplicate filtering on, and reports an advertiser without a discoverable flag only by its scan responses | `ble scan` in a room of advertisers |
| While the watch advertises, a scan gets about one window per advertising period: advertising every 995 ms, 6 s scans heard 3 reports at 20 ms every 100 ms, 7 at 30 ms every 50 ms, 20 at 100 ms every 500 ms and 51 at 200 ms every second. So a scan's own interval does not move its windows: advertising every 1022.5 ms, 5 s scans heard an advertiser of 1 s period in 2 to 5 of 12 runs at every interval from 1000 to 1250 ms (20% each), 1 in 10 at 60 and 90 ms every 100 ms, and 10 in 10 at 900 and 1000 ms every second | `ble scan 6 <interval> <window>` |
| ST ends a general discovery by itself about 10.2 s after it starts, with `GAP_PROC_COMPLETE` status 0: a scan asked for 30 s reported done at 10.2 s | `ble scan 30` on a cable |
| The chip runs DTM 3.2.0 (variant 2) around stack 2.1.3 (variant `0x000f`, build 2353), and refuses `ACI_HAL_GET_UPDATER_VERSION` with status `0x01` | `ble probe` |
| **The GATT table holds 8 services**, as ST's DTM reference configuration (`DTM_config.h`: 8 services, 68 attributes, a 1344-byte value array) says. Beside the image's GAP, GATT, Device Information and console, 4 more services were added and the fifth was refused with `0x48` (`BLE_STATUS_OUT_OF_MEMORY`). One more service could reserve at most 49 records, and 24 two-record characteristics filled it exactly. Fixed-length values took 584 bytes more (512 + 64 + 8, plus 5 for each declaration, PM0257) before even 1 byte was refused. Each refusal was `0x48`. Services added under a bonded BlueZ link were followed at once by `GATT_SERVER_CONFIRMATION` (`0x0C17`): the indication was sent and confirmed | `ble probe gatt services\|records\|values`, each after `ble restart`; install 262 |
| **`0xFC20` starts the chip's updater on firmware 2353**: it is STM32WB's opcode for `aci_hal_set_slave_latency`, but this chip answers it with status `0x00`, then `ACI_BLUE_INITIALIZED` with reason `0x02` (updater entered by command, `04 FF 03 01 00 02`), then status `0x01` to every command after. Sent under a live link, it left a driver that took no notice reporting `connected` while the watch never advertised again, until the next image's bring-up reset the chip through `BLE_RST_L`; that brought the stack back, firmware 2353 and the bonds intact, nothing written | install 252 (Linux check 8, a build that sent it at connect), install 253 the recovery |
| `ACI_HAL_GET_ANCHOR_PERIOD` reads 0 for both the period and the longest free slot with nothing on air, and beside one link as peripheral (a Mac's, 30 ms, latency 0); advertising every 100 ms, it reads a 105 ms period with an 86.875 ms slot free | `ble probe` |
| **A scan started beside advertising keeps the advertising anchor.** A scan alone reads its own interval as the period, with the interval less its window less 3.125 ms free: 200 ms with 96.875 ms free for 100 ms every 200 ms, 50 ms with 21.875 ms for 25 ms every 50 ms, and 0 for both once it ends. Beside advertising every 100 and 1022.5 ms the period stayed advertising's, 105 and 1027.5 ms, under scans of nine tenths of the advertising interval, 100 ms every 200, 25 every 50 and 100 every 1000, the free slot falling to 0, 35.625, 60.625 and 35.625 ms at 105 ms, and 87.5, 908.125, 983.125 and 908.125 ms at 1027.5 ms. Every repeat read the same | `ble probe snapshot` during `ble scan`, advertising stopped by `ble probe stop` for the scans alone; install 657 |
| **The first thing to start sets the anchor, a link can shorten it, and it is kept until nothing runs.** Advertising at 100, 495 or 1022.5 ms with a scan of nine tenths of it started beside it, then stopped, left the scan on advertising's anchor (105, 500, 1027.5 ms), and new advertising had to fit that: from 105 ms, 495, 995 and 1022.5 ms were refused `0x85`, as 995 was from 1027.5 ms, 100 ms again was refused `0x86`, and 995 ms was taken from 500 ms. A scan of 25 ms every 50 set 50 ms, kept by advertising at 95 ms after it ended (5.625 ms free during the scan, 25 ms after), by a new scan of 100 ms every 200, and by the scan with advertising gone. A 50 ms link made beside advertising every 495 ms shortened its 500 ms anchor to 50 ms, read before the link was up; that link, or one made first, left its 50 ms to the advertising, or to a scan, when the watch ended it. A 50 ms attempt cancelled beside advertising every 495 ms left it 50 ms too, where a scan of 25 ms every 50, left alone, had 14.375 ms free and advertising at 95 ms was refused `0x86`; a lone 50 ms link re-timed to 500 ms read 500 ms once the update completed. Each read 0 once the last ended | One change at a time and the anchor read after each on a local build, a Mac as the strap; the scans three runs, the links two, every period and status alike (install 874); the attempt and the re-time three runs (install 878) |
| **Advertising beside a scan alone needs room as beside a link.** A scan of 90 ms every 100 left 6.875 ms and advertising at 495 ms was refused `0x86`; one of 25 ms every 50 left 21.875 ms and advertising at 95 ms was taken | The same runs (install 874) |
| **A scan beside a central link was always taken, kept the link's anchor and took from its free slot.** Beside a strap's link at a 50 ms anchor with advertising every 495 ms started before the link (28.125 ms free, as at 995 ms), scans of 25 ms every 50 ms, 100 every 200 and 100 every 1000 left 1.25 ms free, and one of 445.6 ms every 495 left none or 0.625 ms; with advertising started again after the link (14.375 ms free, at 495 and 995 ms alike), scans of 445.6 ms every 495 and 895.6 every 995 left 11.875 ms. The free slot was back once each scan ended; none was refused. Advertising moved from 495 to 995 ms during the scan of 445.6 ms was refused `0x86` | `ble scan` beside `hr` on a `ble-probe` image, the Mac as the strap, advertising started again by `ble probe adv` or `ble profile battery`, installs 657, 685 and 687; `ble profile battery` mid-scan, install 686 |
| **As a peripheral, the chip runs its link outside the time base (PM0257 §4.2.5) at every interval tried.** With a BlueZ central's link re-timed by the watch's own request to 35, 50, 100, 250 and 500 ms (latency 0), advertising at 95, 100, 495, 995, 2495 and 975 ms was taken beside it, and with advertising running the link took each interval, all 60 cells in both orders: every `ACI_GAP_SET_DISCOVERABLE`, every `ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_REQ`, the central's answer and LE Connection Update Complete `0x00`, the granted interval the one asked, the link up after each 3 s hold. The anchor period follows advertising alone: 0 beside the link only, then advertising's interval plus 5 ms (100, 105, 500, 1000, 2500, 980 ms) with the free slot that period less 14.6 ms of advertising event and two 1.5 ms guards, rounded down to 0.625 ms, whatever the link's interval; so 975 ms advertising, which no anchor divides, is no constraint either. Three runs gave the same 60 lines (`crates/wrist-bluenrg2/tests/fixtures/bluenrg2-probe.txt`), whose anchors the model reads alike (`tests/probe_matrix.rs`); the model, holding a peripheral link outside its time base, admits every cell's advertising and has no say in the link's update. Central links, scans and CE lengths wait for the watch as a central | `ble probe matrix` on a `ble-probe` image, `tools/ble-probe-host.py matrix`; installs 530, 532, 534 |
| **The first central link takes the midpoint without advertising and a compatible submultiple with advertising.** A 30–200 ms request granted 115 ms with the radio idle and 171.25 ms beside 1022.5 ms advertising (an initial 1027.5 ms anchor). Each granted interval became the anchor, with advertising still active in the second case. A lone 35 ms central link beside 975 ms advertising re-timed to 490 ms and kept its 35 ms anchor. | BlueNRG-2 controller probe with a Bumble peripheral, three runs per case (install 743) |
| **Connectable advertising needs a free incoming link slot.** With zero or one incoming link, `ACI_GAP_SET_DISCOVERABLE` at 100 ms returned `0x00`. With two incoming links held, the same command returned `0x0C` and advertising stayed off. The anchor read zero with both links held. | Controller probe with BlueZ and Bumble as the two centrals, three runs (install 743) |
| **With eight links up the chip refuses connectable advertising, and with seven up and advertising it refuses a link out.** Eight held at once, as seven opened and one taken and as six and two. `ACI_GAP_SET_DISCOVERABLE` at 100 ms was then refused `0x0C`, 3 of 3 with one taken, so with an incoming place free, and 1 of 1 with two. Beside that advertising, `ACI_GAP_CREATE_CONNECTION` with seven links up was refused `0x41`, 5 of 5; with six up it was taken and advertising ran on once the link formed, 2 of 2; with seven up and nothing advertising it was taken. So advertising seems to hold a link's place (inferred); one central linking in took the eighth place and ended the advertising. Advertising no central may link to was not tried | Controller probe with two Bumble radios, three Android phones and a heart-rate strap, 2026-12-26 |
| **Six mixed-role links held at once.** The watch opened five 105 ms links, three to an ASUS RTL8761CU, one to an Intel AX200 and one to a Pixel on Android 14. The Pixel also held a bonded incoming link to the watch. The Realtek refused to enable a fourth identity with its own `0x09`. The AX200 enabled further identities, but the watch's second link to it ended with `0x3E` before the AX200 reported a connection, including with the AX200 alone. | Controller probe and Bumble, installs 784–785 (2026-12-21) |
| **Config `0x2C` (`CONFIG_DATA_LL_WITHOUT_HOST`) takes the chip's host off the air but gives the MCU no ACL data.** Written 1 as the first command after a reset it answers `0x00`, and so do the event mask, `ACI_GATT_INIT` and the HCI advertising commands after it; a BlueZ central then connects (LE Connection Complete and LE Data Length Change reach the MCU), but its ATT requests go unanswered: given 30 s, BlueZ's discovery ended with no services, and in 30 s on the link not one ACL packet reached the MCU. The same boot with `0x2C` written 0 answers at once: the central discovers the GATT service (1–4), and the MTU exchange (220) and Service Changed subscription reach the MCU as ST's events. A reset ends it: the driver then brought the chip back as from a restart of its own. So build 2353 offers no host on the MCU by this switch, with the HCI's default controller-to-host flow control (off) | `ble probe ll [control]`, `tools/ble-probe-host.py ll [--control]`; 0x2C = 1 at installs 530, 531, 534 (the GATT step at 531 and 534), 0 at 531 and 534 |
| **Beside the image's own attributes, one more service takes at most 49 records, and the table still has room after it**: the image's run handles 1–24 without a gap (GATT 1–4, GAP 5–11, Device Information 12–18, the console 19–24, as BlueZ discovers them); the probe's service of 49 records (50 refused `0x48`) began at `0x0019`, and 24 one-byte characteristics filled it, the 24th at `0x0048`; a one-record service was then taken (`0x00`). So `DTM_config.h`'s 68 attributes is not what stops the 50-record service; what does is unmeasured | `ble probe gatt records` after `ble restart`, the handles from its replies; install 534 |
| **The chip keeps at most 4 bonds safely: past that, a disconnect drops the earliest-bonded down to 4, and says nothing.** Bumble test centrals, each its own static random identity, bonded one after another from a cleared database (`ble forget`): 5 bonds hold; the 6th is listed (6) while linked, then at its disconnect the two earliest-bonded go and 4 are left; each 2 bonds after that, the same (6 to 4 at the 8th and 10th). Identical in every run (about 30 overflows, two batches), whoever hangs up. The order is bonding order, which is also `ACI_GAP_GET_BONDED_DEVICES`' order (a new bond is always listed last): a central reconnected and encrypted just before the overflow still went first. It happens when the chip processes a disconnect, never at the bond: a link held 10 s lists 6 throughout; after a chip reset under the 6th's link, 6 were listed until that central's next disconnect. A disconnect with no new bond can do it too: with 5 bonded, the earliest reconnected, subscribed to both notifications and hung up, and was itself dropped. The bond that caused an overflow always stayed. No event says so: the trace (`ble-trace`) around an overflowing bond has the same events as one that fits, only the listing changes. A bond removed with `ble forget` (`ACI_GAP_REMOVE_BONDED_DEVICE`) still counts until an overflow, and neither `ble off`/`on` nor a chip reset frees it; `ble forget` of the whole database does. With one forgotten, the 5th listed overflows to 4 (one dropped). With two or four forgotten, the overflow came at the 6th listed as from empty, so they were cleared without a visible loss. Reading (inferred): a store of 6 records, forgotten ones included, compacted at a disconnect when full: forgotten records cleared, then the earliest-bonded until 4 remain. Neither keys (signing key distributed too) nor subscriptions moved the overflow. A central that neither gives nor asks for an identity key pairs but is not bonded: nothing is listed. A bond can't be counted on past the fourth | `tools/ble-probe-host.py bonds --scenario …` (two batches of scenarios, the bonds listed at each link stage, a `ble-trace` image), installs 536 |
| **At 4 bonds, a bonded central pairing again replaces its own bond, and `ACI_GAP_RESOLVE_PRIVATE_ADDR` (`0xFCA0`) finds a bond's identity from its private address with GAP privacy off.** From a cleared database, 4 Bumble test centrals bonded, then 5 of them paired again with 4 listed (2 from resolvable private addresses made with their own keys): each time 4 stayed listed, the re-paired bond moved to the end of the list, and none was lost at that or any later disconnect. Four rounds of `ble forget` one and bond a new one, 4 reconnects that subscribed to every notification, and the re-pairs after them lost none either. The resolve command answered a bonded central's private address with its identity (6 bytes, no type), and status `0x70` for one no bond's key resolves; with privacy off the connection reports the private address itself. A central with no display or input (Just Works) is refused by the chip itself, pairing failed with reason `03` (authentication requirements), with 0 bonds as with 4: no bond forms without the comparison or passkey the firmware answers | `tools/ble-probe-host.py bonds --steps …` with `rpa` and `io=none`, `ble` images, installs 539–540 |
| **The chip keeps one bond per six address bytes, whatever their type: a central pairing with a bonded central's bytes and the other type replaces that bond.** Bumble centrals on a second adapter, first with the store below its 4: a random central with the bytes of a bonded public one (the adapter's own public address) replaced it, the count unchanged, and in the other order the public one replaced the random; a static random central with a bonded public central's bytes did the same. With 4 bonds held, the adapter's public address and the same bytes as a random one (top bits `10`, not a valid static address) replaced each other in both orders: 4 listed before the hang-up and after it, the other three kept, the new bond listed last where the one replaced had been first. So `ACI_GAP_REMOVE_BONDED_DEVICE` never has two bonds to choose between by type, and `ble forget` with the other type is refused by the firmware before it reaches the chip ("not bonded: … (public); bonded as … (random)") | `ble bonds` after each pairing, `ble forget`; build `ea026921a666`, 2026-12-20, no install; at 4 bonds, build `56e191a21ca1`, install 915, 2026-12-26 |
| `ACI_GAP_GET_SECURITY_LEVEL` reports the link's encryption, not the bond: in five connect races a bonded Mac read `01 01` before its Encryption Change and `01 03` after, and once `01 03` 1 ms before the event reached the host, so the level can lead the event; with the Mac connected and encrypted the snapshot read `encrypted=1` (2026-11-13). So the snapshot takes LE security mode 1 at level 2 or above as the link encrypted (`bluenrg2`'s `SecurityLevel::is_encrypted`) | `ble-probe` and `ble-trace` images |
| **A second `ACI_GAP_SET_DISCOVERABLE` while advertising is refused with `0x46`** and the old interval stays: advertising every 100 ms, asks for 1022 ms and for 100 ms again were each refused, the anchor period still read 105 ms, and a Mac's scan saw 100 ms advertising until `ACI_GAP_SET_NON_DISCOVERABLE` came first. 9 of 9 refusals over three runs on battery, and 9 of 9 over three on the cable. `ACI_GAP_SET_NON_DISCOVERABLE` with nothing advertising was refused with `0x46` too: 3 of 3 on battery just after the probe ended the Mac's link, and two in a row on the cable, nothing between, answered `0x00` then `0x46` while advertising (4 of 4), `0x46` and `0x46` with nothing advertising and with a Linux host connected | `ble probe adv`, on battery over the air from a Mac in a build that first ends its own link, on the cable over USB; a Mac's scan; `ble probe stop` |
| **Advertising can be kept to bonded centrals by the chip's whitelist, but not while discoverable.** `ACI_GAP_SET_DISCOVERABLE` with advertising filter policy 2 or 3 was refused `0x42` and nothing advertised, idle and beside a link. `ACI_GAP_SET_UNDIRECTED_CONNECTABLE` (`0xFC8C`: interval min and max, own address type, filter policy; it carries no advertising data) took policy 0 and 3, and `ACI_GAP_CONFIGURE_WHITELIST` (`0xFC92`, no parameters) answered `0x00` idle and beside a link, the watch holding a bond. Under policy 3 a bonded Mac reconnected 4 of 4 in 0.7 to 1.1 s and a bonded Pixel 3 of 3, each from its public identity address; a Pixel whose bond the watch had forgotten was refused below the host, 10 attempts in 60 s, with no event (2026-12-18). `ACI_GAP_CONFIGURE_WHITELIST` replaces the list rather than adding to it: after one bond was forgotten and the list made again, that central, still keeping its own bond, was refused at once while a bonded one linked. `ACI_GAP_UPDATE_ADV_DATA` (`0xFC8E`, the name as AD data `05 04 09 'U' 'N' 'A'`) after `0xFC8C` answered `0x00` and puts the name on air: a name BlueZ had never cached was seen on two adapters, and a bonded central that scans by name found the watch while locked (2026-12-21). Not read: a central connecting from a resolvable private address, the command with no bond kept (ST's header says it errors) or while filtered advertising runs (the Core specification forbids the list changing then, so the driver stops that advertising first), and whether the list survives a chip restart (the driver makes it again) | a probe build that sent each command and printed its status and each link's peer address, a Mac and a Pixel, installs 761, 762, 764 and 765; the release driver with Linux centrals, install 781 |
| **The chip takes a resolving list of its bonds with GAP privacy off, and the locked watch then takes a bonded phone from its private address as from its public one.** With nothing advertising, `HCI_LE_Set_Address_Resolution_Enable` (`0x202D`) 0, `ACI_GAP_ADD_DEVICES_TO_RESOLVING_LIST` (`0xFCA9`: how many, each one's identity address type and address, 1 to clear the list first) with 4 bonds, `HCI_LE_Set_Privacy_Mode` (`0x204E`) device mode for each of them and `0x202D` 1 all answered `0x00`, at boot and after `ble off` and `ble on`. A bonded phone on its public address then reconnected to the locked watch and encrypted, 5 of 5. A Pixel 9a (Android 17), which connects from a resolvable private address, new after each restart of its Bluetooth, did too, 5 of 5, and 2 of 2 after it forgot the watch and paired again; without the list it was refused, 3 of 3, as it was with the list once the watch had forgotten it, 3 of 3. Not read: a phone that pairs again with a new identity key, as the 9a kept its own | the release driver, which prints each command's status; installs 841, 879 to 881 |
| **Advertising directed at one bonded phone keeps its reconnections from being lost to another device's scan requests.** `ACI_GAP_SET_DIRECT_CONNECTABLE` (`0xFC84`: own address type, `0x04` for low duty, the phone's address type and address, interval min and max) at 100 ms answered `0x00`, and a Pixel linked 3 s and more after it started, past the 1.28 s that ST's header gives for directed advertising. With a Mac scanning actively near by, a locked watch taking turns lost 1 of 171 of the Pixel's connections in the directed turn and 10 of 148 in the turn to every bonded central (p = 0.003): the phone believed it was linked for about 0.3 s, then gave up with `0x3E`, and the watch had no event. That the requests collide on the air is inferred, not seen. Started while that phone is linked, it ended the link, 6 of 6. **Beside a live Polar H10** at 495 ms and at 995 ms the chip took every start, and the strap stayed live with no reading more than 1.4 s old; lost with the Mac scanning, 5 of 89 directed and 13 of 59 to every bonded central (p = 0.004), and 2 of 35 directed with it not scanning. Not read: a refusal of it, high duty, its draw on battery, and beside a PM5 | `ble dump`'s commands against the phone's own log of each try; installs 897, 905 to 906, 917, 919, 924 |
| **An initiation reads as scanning in `ACI_HAL_GET_LINK_STATUS`, and advertising beside it is refused `0x0C`.** With `ACI_GAP_CREATE_CONNECTION` to an absent static random address taken (`0x00`), the link states read scanning (`0x03`) and never initiating (`0x04`), so the driver's snapshot cannot tell the two apart; `ACI_GAP_SET_DISCOVERABLE` was then refused `0x0C` as the model predicts (`Exclusion::NoAdvertiseWhileInitiating`), and `ACI_GAP_TERMINATE_GAP_PROC` (`0x40`) ended the initiation, the next reading idle. Alone, each menu interval (100, 495, 1022.5, 995 and 2495 ms) read back the anchor the model gives, the start's server took handles 12–24 in table order, and the firmware identified as the driver declares | `ble selftest`, installs 543–547 |
| **A second `ACI_GAP_CREATE_CONNECTION` during an initiation is refused `0x46`**, not `0x0C`, and the first goes on: 3 of 3, both to absent static random addresses. The link states read scanning (`0x03`) before and after the refusal, and once the first was cancelled the second was taken (`0x00`). `ACI_GAP_TERMINATE_GAP_PROC` (`0x40`) with nothing initiating, or as the link comes up, is refused `0x46` too, 6 of 6 | A temporary probe command sending each by hand, 2026-12-23; the cancels, 2026-12-26 |
| **The watch as central reaches a BlueZ heart-rate peripheral and keeps it live.** `ACI_GAP_CREATE_CONNECTION` (scan 50 ms, window 25 ms) to `hr-sim.py`'s public address connected in three runs. In two, the first attempt failed to be established (`0x3E`): once as LE Connection Complete with that status, once as a link up and then lost with that reason. The core tried again and the next attempt held. Service by UUID, characteristic by UUID, its descriptors, the CCCD write and 1 Hz notifications followed, and `ACI_GAP_START_CONNECTION_UPDATE` to 500 ms completed. BlueZ, on the host that is also the watch's bonded phone, made each link encrypted with no request from the watch: `GAP_PAIRING_COMPLETE` `0x00`, then Encryption Change `0x00`, its address listed among the bonds. With `hr-sim.py` stopped, BlueZ kept the link up with no notifications, so the profile's silence ended it (`0x16`) and the strap reconnected once it was back. An initiation to an absent address, cancelled by the core after 10 s with `ACI_GAP_TERMINATE_GAP_PROC` (`0x40`), was answered `0x00` and ended 2 ms later by LE Connection Complete with status `0x02`, with no `GAP_PROC_COMPLETE`; four of four, as the fake ends one. Unmeasured: `0xFC9F` (the central's pairing request) | `ble probe strap <address>` on a `ble-probe` image, `tools/hr-sim.py` on `hci0`; `ble dump` (2026-12-01) |
| **A strap advertising each second takes 14–18 s to reach from the cable, as the watch's initiation gets about one window per advertising period.** With the watch advertising every 495 ms (a peripheral chosen, on the cable) and `ACI_GAP_CREATE_CONNECTION` scanning 25 ms in every 50 ms, `hr-sim-bumble.py` (Bumble's default 1 s advertising, on an RTL8761CU dongle) connected 13.7, 13.7, 14.8, 16.9, 16.9 and 17.9 s after `hr <address>`; restarted after its link ended, it was back in 1.1 s | `hr <address>`, `ble-suite.py` strap scenarios; install 571 |
| **The watch as central re-times a strap without a request the strap can refuse.** `ACI_GAP_START_CONNECTION_UPDATE` to 500 ms on a link to `hr-sim-bumble.py --refuse-updates` took effect, the strap's host seeing the interval change, with no LE Remote Connection Parameter Request reaching it to refuse; one run | `ble-suite.py --scenarios strap_refused_updates`; install 571 |
| **As the central, an `ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_RESP` accepting with the link's own parameters goes on air as accepted, and the link stays as it is.** `hr-sim-bumble.py --ask 400,650,6000` on a link at 500 ms, latency 0, 6 s: the response named 500 ms both ways, latency 0, 6 s; Bumble's capture shows *Connection Parameters accepted* (`0x0000`) and no connection update after it. A refusal went as *rejected* (`0x0001`). An acceptance naming other parameters went as a refusal (earlier, with BlueZ), so the watch accepts only what the link already runs | `ble-suite.py --scenarios strap_refused_updates`, Bumble's btsnoop; install 580 |
| **`ACI_GAP_TERMINATE_GAP_PROC` ends a general discovery with `GAP_PROC_COMPLETE`**: a 2 s `ble scan` stopped by the core with the procedure code `0x02` was answered, and `GAP_PROC_COMPLETE` for the general discovery, status `0x00`, followed 5 ms later; unlike a cancelled initiation's, which ends with LE Connection Complete `0x02` alone | `ble scan 2`, `ble dump`; install 572 |
| **The RTL8761CU dongle ends its links with `0x13` when reset**, not silently: `hr-sim-bumble.py --vanish-after` (an `HCI_Reset`) left the watch a disconnect with reason `0x13`, not a supervision timeout (`0x08`) | `ble-suite.py --scenarios strap_vanish`; install 571 |
| **As the central, the chip answers a peripheral's SMP Security Request by itself, and refuses every pairing a strap without a screen can offer.** The core sends no pairing request to a strap, so a strap that asks is answered by the chip, under the authentication requirements set for the phone (bonding, MITM, Secure Connections only, 16-byte keys, DisplayYesNo). To `hr-sim-bumble.py --secure` (Security Request `BONDING|SC`, NoInputNoOutput) the chip sent a Pairing Request with DisplayYesNo, `BONDING|SC` and no MITM bit, key size 16, keys ENC, ID and SIGN both ways; the strap answered Just Works, and the chip sent Pairing Failed `0x03` (Authentication Requirements): `GAP_PAIRING_COMPLETE` status `0x02` reason `0x03`. The same with the strap able to compare (`--io yesno`, no MITM asked). A Security Request without SC (`--legacy`) was refused `0x03` at once, no Pairing Request sent. One asking MITM with a yes/no strap was refused at once with reason `0x59`, which SMP does not define. In every case the link stayed up, the strap was subscribed and live, no prompt reached the wearer and the bonds were unchanged; the subscription went out about 50 ms later than without the request. A Polar H10 on 4.3.2 gives the same status `0x02` at every connect | `hr-sim-bumble.py --secure`; installs 614, 615 |
| **The chip refuses a GATT client command `0x64` (`BLE_STATUS_INSUFFICIENT_RESOURCES`) while the phone's link is busy with notifications.** With the console attached over the air at battery timing (the phone's link at 195 ms, latency 4), the strap's next discovery or CCCD write was refused `0x64` in 3 of 6 runs and in 3 of 10 more, never with no phone link (4 runs). Asked again after 1–4 s, each was taken and the strap went live | `ble-suite.py --air --profile battery --scenarios strap_live`; installs 575, 576 |
| **On battery the chip sent `ACI_HAL_FW_ERROR` (vendor event `0x0006`, ST's `bluenrg1_events.c`) 0.2 s and 0.5 s after two strap links came up, and neither link's discovery then ended for 30 s.** Not seen in any run on the cable, with or without the phone's link. The event's type and data were not yet logged | `ble-suite.py --air --scenarios strap_soak`, unplugged; install 574 |
| `ACI_GAP_TERMINATE` takes reason `0x29`, which ST's `aci_gap_terminate` doesn't list, and sends it: a Mac's link ended at once and macOS logged the reason as 741 (its 700 plus the reason; `0x13` gave 719, `0x05` 705), twice | `ble probe drop 29`; macOS Bluetooth log |
| An unanswered numeric comparison ends at the chip's Security Manager timeout, `GAP_PAIRING_COMPLETE` status `0x01`, 30.0 s after the value: BlueZ cancels 0.6 s later; Android 14's dialog closes 30.1 s after it opened and the phone hangs up 3 s later | `ble-trace` captures, `crates/wrist-ble-sim/fixtures/traces/*-comparison-unanswered.log`; Android's logcat |
| An unanswered security request ends the same way: `GAP_PAIRING_COMPLETE` status `0x01` 30.0 s after it, on both links an Android 17 phone neither encrypted nor paired | `android17-bond-not-recognised.log` |
| **`GAP_PAIRING_COMPLETE` status `0x00` does not mean a new bond.** A bonded central encrypting with the keys it kept draws it too, within 3 ms before Encryption Change. A new pairing's comes 0.1–1.4 s after Encryption Change, the wearer asked first | `crates/wrist-ble-sim/fixtures/traces/`: `bluez-pairing.log`, `android14-pairing.log`, `android14-bond-forgotten*.log` for new pairings, `*-reconnects.log`, `*-cable.log` for kept keys, `android17-bond-not-recognised.log` for both; the longest, 1.4 s, in a capture not kept there |
| **As a peripheral, the chip refuses a new central's pairing beside another central's encrypted link.** With a bonded Pixel connected and encrypted, a Mac connected with no bond and began to pair: about 60 ms later the chip sent Pairing Failed `0x08` (Unspecified Reason), and its own `GAP_PAIRING_COMPLETE` read status `0x02` reason `0x08`, as it does when the central cancels. Both attempts ended so; in the one with the watch's packets recorded, the watch had sent the chip no command since the Mac connected. A central bonded before encrypts with its kept keys beside another. Unmeasured: beside an unencrypted link, or beside a strap's | macOS's Bluetooth log and the watch's `ble-trace`, 2026-12-24 |
| **The release firmware held the interval request through a BlueZ re-pair.** BlueZ connected with both bonds removed and the watch initiated pairing. In 60 of 60 trials the controller saw Encryption Change enable AES-CCM before the first L2CAP parameter request, by 45.2–47.5 ms (median 46.1 ms). No trial ended with supervision timeout (reason 0x08) within 10 s of pairing. | BlueZ 5.88 on an Intel AX200, USB power, `ble` release build `3f842d5c6631` (install 740) |
| **The release firmware held the interval request through an unanswered security request.** A Bumble central that stayed unencrypted received the first parameter request 30.0 s after the security request in all 10 trials, 35.08–35.10 s from the start of the connection attempt. The watch reported pairing timeout (status 0x01) in every trial. | RTL8761CU, USB power, `ble` release build `3f842d5c6631` (install 740) |
| **After that timeout, `ACI_GAP_SLAVE_SECURITY_REQ` on the same link is refused with status `0x40`, ST's unknown connection ID,** and nothing goes on air: a BlueZ link held through a comparison the watch never answered (the host's own answer 25 s late, so its timer ran on), the chip's timeout 29.8 and 30.0 s after the value, then the request 3 s and 10 s after it, refused at once both times; btmon saw no SMP PDU after the host's DHKey Check, and BlueZ ended the link with reason `0x05` 30.3 s after that check. So the chip reports no outcome of a request it refused | `ble probe security`; btmon |
| Each connection gets the next handle, `0x0801` upward, and the count starts at `0x0801` again only after the chip boots, so within a boot a handle is never reused; where it wraps, and whether it skips one still in use, is unmeasured | `ble-trace` captures (`crates/wrist-ble-sim/fixtures/traces/*.log`, LE Connection Complete) |
| An Android 14 phone that forgot the watch and paired again from its own settings replaced the bond with no `GAP_BOND_LOST`, twice; the event came when a central the chip had keys for answered the watch's security request by pairing, before the comparison. It names no link, and is not only a phone's: with a strap linked and no phone, it came 1 ms before the strap's encryption failed with status `0x06` (PIN or key missing) | `android14-bond-forgotten*.log`, `android17-bond-not-recognised.log`; PM0257; a `ble-trace` console capture, install 693 |
| An Android 17 phone bonded through the vendor app did not encrypt and was asked to pair again. Android listed the bond under a public address; the watch advertises a static random one, not shown to be the cause. Once, the vendor app reconnected by itself and held the watch's one phone link | `android17-bond-not-recognised.log`, `android14-comparison-unanswered.log`; `dumpsys bluetooth_manager` |
| An Android 17 phone's Settings never connects to the bonded watch: Connect stays on "Connecting" and the watch sees no connection, with the bond listed under a public address or mapped to the random one. Settings connects only profiles Android carries and finds none ("No profiles. Maybe we will connect later"); a link needs an app that connects over GATT. After pairing from Settings the phone hangs up (`13`) within seconds | Pixel 9a logcat, `CachedBluetoothDevice`; the watch's console |
| BlueZ answers a parameter request that changes nothing with no update event; macOS, connecting with a 720 ms supervision timeout, was never sent one. BlueZ grants 7.5 ms on request, macOS refuses it | `bluez-*.log`, `mac-*.log` |
| Android 14 connects at 45 ms. Connecting unbonded, it ran 7.5 ms for about 0.3 s, 0.74 to 1.14 s in, on 5 of 7 connects, and for 0.5 s, 1 s after 1 of 3 pairings, each time going back to the interval it had. It granted the battery request as 195 ms, latency 4 and held it for 3 minutes with its screen off | `android14-*.log`, one phone's links (not the vendor app's) |
| **The chip restores a bonded central's client configuration from its bond, and reports nothing; `ACI_GATT_READ_HANDLE_VALUE` (`0xFD2A`) reads it back, two bytes for each link in `ACI_HAL_GET_LINK_STATUS`'s order.** After a clean disconnect and after a chip restart, a bonded Pixel subscribed before was notified with no CCCD write and no `ACI_GATT_ATTRIBUTE_MODIFIED`; one that had unsubscribed read `00 00`. TX's descriptor read 16 bytes long. With the Mac on `0x0803` and then the Pixel on `0x0804` beside it, link status put them first and second and the descriptor read `01 00 01 00`. When the Mac left, its place went idle and read `00 00` while the Pixel's stayed second, not moved up. The Mac back on `0x0805` took the first place again and read `01 00` from its bond. Each central's write changed only its own two bytes | `ble probe cccd` on a local beside probe, nRF Connect on a Pixel (Android 14) and `bleak` on a Mac |
| **A bonded Pixel on Android 14 rediscovers the GATT table after an update moves the console's handles.** It confirmed Service Changed before encryption and discovered the new Device Information characteristic and the moved UART service without clearing its bond or cache. The moved TX descriptor read disabled, and enabling notifications restored replies. Reverting the firmware triggered rediscovery again. After re-enabling notifications the Pixel got `pong` from the restored image. | nRF Connect on a Pixel running LineageOS 21, Android HCI snoop and the watch's USB console, installs 782–783 (2026-12-21) |
| **One `ACI_GATT_UPDATE_CHAR_VALUE` (`0xFD06`) notifies every subscribed central.** The chip held a Mac and a Pixel, both encrypted, for 2 minutes, whichever joined second. While the Mac held the console the Pixel received 137 notifications on TX, about 200 reaching the Mac, on a subscription the chip had restored from the Pixel's bond with no CCCD write on that link. Unmeasured: `ACI_GATT_UPDATE_CHAR_VALUE_EXT` (`0xFD2C`), which names the one link to notify | a local beside probe, nRF Connect on a Pixel (Android 14) and `bleak` on a Mac; the Pixel's HCI log |

## Haptics (DRV2625)

Sheet 4 ("Vibration Motor Driver and ERM Motor"), the Rev 3.2 BOM and TI's DRV2625 datasheet
(SLOS879C, revised June 2025). The image
([`apps/standalone-boot/src/haptic.rs`](apps/standalone-boot/src/haptic.rs), registers in
[`wrist_logic::haptic`](crates/wrist-logic/src/haptic.rs)) relies on these; first run on the watch
2026-10-31, on USB. An earlier driver, since removed, measured the same part on 2026-10-16.

| Claim | Status |
|---|---|
| `U6` is a DRV2625YFF on `MAIN_SCL`/`MAIN_SDA` (I2C1), address 0x5A printed beside it | CONFIRMED (sheet 4, BOM). MEASURED: an I2C scan finds 0x5A only with PF2 high |
| Its `NRST` (B2) is `HAPTIC_RST_N`, PF2; nothing else resets it. Low is shutdown, 105 nA typical, and loses every register; out of shutdown it takes 1 ms (`t(on)`) | CONFIRMED (sheets 2 and 4); figures from SLOS879C 5.5 and 5.6, not measured |
| `VDD` (C2) is `VSYS` through `R26` 0 Ω; `R25` to `VBAT` is NOPOP (ECN 4: "U6 VDD connected to VSYS"). `C43` and `C44`, 100 nF, decouple `VDD` and `REG`. So the driver sees about 5 V on a cable and the cell on battery, inside its 2.7 to 5.5 V | CONFIRMED (sheet 4); the voltage at the pin on this watch UNKNOWN. The chip reports it while playing (`VBAT`, 5.6 V / 255 a step), which `haptic tap` prints |
| `TRIG/INTZ` (A1) goes to ground, which SLOS879C asks of an unused pin; no MCU pin carries a haptic trigger or interrupt net | LIKELY: the text layer places a `GND` under A1, though the earlier driver's notes (2026-10-16) call it unconnected; either way nothing drives it; CONFIRMED that the 76 nets of `pins.rs` hold only `HAPTIC_RST_N` for the haptics. So playback starts and stops on the `GO` bit, with `TRIG_PIN_FUNC` set to 0: the reset value, 1, is level trigger, which ignores `GO` |
| `M1` is an **ERM**, Vybronics `VZ30C1T8219732L`: "Vibration ERM motor, 2.7V DC, 3.4mm Height"; its casing is grounded (ECN 4) | CONFIRMED (BOM item, sheet 4) |
| The motor is rated 2.7 V and runs from 2.3 to 3.2 V; it draws 75 mA at most running and 90 mA starting; it measures 33 ± 6 Ω; it takes 30 ms to reach 50 % of its vibration and 65 ms to reach 90 %, and no stop time is given | CONFIRMED ([Vybronics datasheet](https://www.vybronics.com/wp-content/uploads/datasheet-files/Vybronics-VZ30C1T8219732L-datasheet.pdf)); not measured |
| `CHIP_ID` reads `0x13` after reset: chip 1 (DRV2625), revision 3; revisions 2 and 3 were both released | **MEASURED 2026-10-31**: `0x13`, and `MODE`, `CONTROL1`, `RATED_VOLTAGE` and `OD_CLAMP` read back as written (as on 2026-10-16) |
| `TRIG_PIN_FUNC` 0 (pulse trigger) lets `GO` play; the reset value 1 (level) does not; 2 (interrupt output) does | **MEASURED**: 0 on 2026-10-31 (`haptic alarm`'s six buzzes felt on the wrist); 1 and 2 on 2026-10-16, the motor's movement seen by the accelerometer: 7 to 12 mg at 1, about 900 mg peak-to-peak at 2 |
| How hard the motor feels at 2.7 V, and how long a tap must be to be felt | **MEASURED 2026-10-31**, on USB (`VDD` 4.81 to 4.92 V): `Alarm`'s six 350 ms buzzes are clear on the wrist; a 40 ms `Tap` feels much the same as a buzz, so with no brake the spin-up and run-down set its feel, not its length. On battery UNKNOWN |
| `STATUS` after a pattern is `0x08`, no fault bits (UVLO, over-temperature, over-current) | **MEASURED 2026-10-31**, on USB, every pattern |

What the image does with it, chosen without a measurement:

- **Open-loop ERM through real-time playback.** `CONTROL1` = `0x40` (ERM, open loop, no
  automatic braking, which needs a calibrated closed loop); `MODE` = `0x40` (RTP, `GO`
  trigger). The ROM library's ERM set (library B) is tuned for a 1.3 V motor overdriven at
  3 V, so it is not used.
- **Full scale is the rated 2.7 V and never more**: `OD_CLAMP` 125 is 2.699 V at 21.59 mV a
  step (Equation 8); `RATED_VOLTAGE` 123, which open loop ignores, is 2.69 V. The reset value
  of `OD_CLAMP`, 137, would be 2.96 V.
- **In shutdown except while a pattern plays.** Each pattern releases PF2, waits 2 ms, checks
  the ID, writes and reads back the four registers, plays, and drives PF2 low again whatever
  happened. `report` prints PF2's level under `[step] park`.
- **Stopped by PF2, not the bus.** `stop()` drives PF2 low, so the motor stops even while a
  power reading holds I2C1. A transfer that waits more than 2 ms for the bus drops PF2 too;
  the pulse is skipped and the next one brings the chip back up.
- **`Tap` is one 40 ms pulse; `Alarm` repeats 350 ms on, 250 ms off** until `stop()`, for
  60 s at most (`ALARM_FOR_MS`), the face's ring.

## What the schematics settle

| Question | Answer | Status |
|---|---|---|
| Where is the MS5837? | On `SENSORBODY_SCL/SDA` (I2C2, PB13/PB14), behind a TXS0102 level translator, powered by a 3.0 V LDO gated by `ALTIMETER_EN` (**PG0**, sheet 4) | **MEASURED**: with PG0 high it answers at 0x76 (an MS5837-02BA). The image holds PG0 low |
| Display interface | `LCD_R1/R2/G1/G2/B1/B2` plus `LCD_QSPI_*` named signals (`VST`, `HST`, `XRST`, `ENB`, `HCK`, `VCK`) and `FRP`/`XFRP`, through a TXB0108 level shifter on the display module. A memory-LCD parallel interface, not plain SPI. | LIKELY |
| Touch controller | `TOUCH_INT_L` (PC13) and `TOUCH_RST_L` reach the display connector, so a touch-capable module is wired for. | CONFIRMED wiring, UNKNOWN fitted |
| I2C addresses | PCA9420 0x61, MAX17262 0x36, DRV2625 0x5A, STUSB4500 0x29 | CONFIRMED; DRV2625 MEASURED: it answers only once `HAPTIC_RST_N` (PF2) is high, and the image holds PF2 low except while it plays a pattern or the console's probe runs ("Haptics") |
| STUSB4500 (I2C1 0x29) | USB-PD sink controller on the USB-C port | MEASURED: `DEVICE_ID` 0x25 (STUSB4500, not the B cut), answering with VBUS present. Its NVM offers **one sink PDO, 5 V 1 A** (`DPM_SNK_PDO_NUMB` 1; PDO2/3 hold 15 V and 20 V but are not offered). The laptop's USB-C port and a USB-C PD charger both read Rp 3.0 A with **no PD contract** (RDO 0). Our images never write to it. **MEASURED**: on battery, STUSB4500 read failed while PCA9420 CHG_STATUS_1=0x00 (VIN below UVLO); after reconnection, STUSB4500 PORT_STATUS_1=0x41 and PCA9420 CHG_STATUS_1=0xC0. Use PMIC input status as well as PD attachment for power-source detection |
| eMMC power | Behind two NCP335 load switches on `EMMC_EN` (sheet 3: `3V3_EMMC` for VCC, `1V8_EMMC` for VCCQ, 10 kOhm on `EN`); firmware must enable them before the card appears. | CONFIRMED; MEASURED: **the bootloader hands over with the card on** (PD10 output high, SDMMC1 clocked, `POWER` 0x3, `CLKCR` 0x00025000: 4-bit bus, divider bypassed). Card on and idle costs about 3 mA. |
| eMMC regions under stock | The stock kernel cuts the user area (7,476,480 sectors) into four fixed runs, each addressed from its own sector 0: **`UPD`** LBA 0–204,799 (100 MiB, FatFs volume `0:` "UNA BOOT", update files), **`SYS`** 204,800–409,599 (100 MiB, `1:` "UNA SYS", e.g. `modinfo_core.bin`), **`GUI`** 409,600–614,399 (100 MiB, "GUI resources": not a FatFs volume, not on USB), and **`USR`** 614,400 to the end (6,862,080 sectors, 3350.6 MiB, `2:` "UNA WATCH", the user files and the USB drive). Each FatFs volume is an MBR with one exFAT partition (FatFs R0.15, `FF_FS_EXFAT` 1, `FF_MULTI_PARTITION` 1; formatted exFAT, 4 KiB clusters). At boot stock formats a volume that has no filesystem, and one that still fails to mount after three retries; what the bootloader's Factory Reset does to them is not published. Apps write activities to `2:/Apps/<app>/Activity/*.fit`, listed in `2:/Apps/latest_activity.txt`. **The `GUI` run is reserved, not free**, though nothing in the kernel reads or writes it | CONFIRMED by source: una-kernel-public `3edbb48`, under `Software/`: `Libs/Header/Components/flash_diskio.h` and `Libs/Source/Components/flash_diskio.cpp` (the runs), `Libs/Source/Components/FileSystem/diskio.c` (volumes and labels), `App/UnaWatch-CubeIDE/Core/Inc/ffconf.h`, `Libs/Source/Components/FileSystem/FileSystem.cpp` (`format`), `App/UnaWatch-CubeIDE/Core/Src/main.cpp` (the mount policy; its comment says earlier versions formatted on any failure), `App/UnaWatch-CubeIDE/Core/Inc/main.h` and `Libs/Source/Components/App/Application.cpp` (activity paths). `GUI` appears only in the map and a disabled `#if 0`. MEASURED by a read-only survey: exFAT volumes at LBA 0, 204,800 and 614,400, nothing at 409,600 (zero in its first 8 MiB). The stock version on the watch is not published, so its behaviour is inferred from this source |
| MCU part | **`STM32U5A5QJI6Q`**, CONFIRMED three ways: BOM Rev 3.2 item 35 (U1, "4MB Flash, 2.5MB RAM, UFBGA132"), the sheet 2 symbol title, and the watch's own `DBGMCU_IDCODE` `DEV_ID` = `0x481`, which OpenOCD's `stm32l4x.c` names `STM32U59/U5Axx`. The ECN 4 note "U1 changed to STM32U595QII6Q" belongs to Rev 2.0 (10/04/25) and was superseded. The watch measured here has a **Rev 3.1** core module; Rev 3.2 differs only by ECN 9, a BOM-only change (`R39` → NOPOP), so every Rev 3.2 wiring claim applies, and `R39` is fitted on Rev 3.1. | CONFIRMED |

## MCU facts a standalone image at `0x08060000` depends on

Pulled from the primary documents, not from the vendor firmware: **RM0456 Rev 7** (the
STM32U5 reference manual) and **DS13543 Rev 3** (the STM32U5Axxx datasheet). Section and
table numbers are given so each line can be re-checked. The part is `STM32U5A5QJI6Q`
(sheet 2's U1 marking), and DS13543 Rev 3's ordering-information key reads that as
132 balls, **4 Mbytes** of flash, UFBGA, industrial, SMPS pinout.

Derived from ST's `STM32U5A5.svd` and `stm32u5a5xx.h` (non-secure aliases,
right because `TZEN` = 0), and re-read in RM0456 Rev 7 Table 6 (bases), Table 79
and 7.9.7/7.9.9/7.9.13 (FLASH), 8.7.1 (ICACHE), 61.7.2 (IWDG), 66.8.6/66.8.15 (USART),
75.12.4 (`DEV_ID` `0x481` = STM32U59x/5Ax), Table 45 and 2.3.2 (SRAM); all CONFIRMED as the code uses them: `RCC` `0x46020C00`; `GPIOB`
`0x42020400`, `GPIOC` `0x42020800`; `USART3` `0x40004800` on APB1 with `USART3EN` =
`RCC_APB1ENR1` bit 18 (`APB1ENR1` at offset `0x9C`), `GPIOBEN`/`GPIOCEN` = `RCC_AHB2ENR1`
bits 1/2 (offset `0x8C`); USART offsets `CR1` 0, `CR2` 4, `CR3` 8, `BRR` 0xC, `ISR` 0x1C,
`TDR` 0x28, `PRESC` 0x2C, `TXFNF` bit 7, `TC` bit 6, `OVER8` bit 15; `FLASH` `0x40022000`
with `NSKEYR` 0x08, `NSSR` 0x20, `NSCR` 0x28, `OPTR` 0x40, `SECHDPCR` 0xC0, `NSCR` reset
`0xC0000000` and bits `PG` 0 / `PER` 1 / `PNB` 10:3 / `BKER` 11 / `BWR` 14 / `STRT` 16 /
`EOPIE` 24 / `LOCK` 31, `NSSR` `BSY` 16 / `WDW` 17 / error mask `0x20FA`; `ICACHE` `0x40030400`
with `EN` bit 0 and `CACHEINV` bit 1; `IWDG` `0x40003000` with `KR` 0 / `PR` 4 / `RLR` 8 /
`SR` 0xC; `DBGMCU_IDCODE` `0xE0044000`, `DEV_ID` bits 11:0; SRAM1 768 K at `0x20000000`,
SRAM2 64 K at `0x200C0000`, SRAM3 832 K at `0x200D0000`, SRAM5 832 K at `0x201A0000`, so the
contiguous block ends at `0x20270000` as the bootloader's range check assumes; the I2C bases
`I2C1` `0x40005400`, `I2C3` `0x46002800`, `I2C4` `0x40008400` and `I2C2` `0x40005800`. The
PCA9420's 7-bit address is `1100001` = `0x61` (datasheet Table 7) on `MAIN_SCL/SDA` =
PB6/PB7 = I2C1.

| Claim | Status |
|---|---|
| `USART3_TX` on PC4 is **AF7** | CONFIRMED — DS13543 Rev 3, Section 4.3, Table 28 ("Alternate function AF0 to AF7"). The PC4 row is empty at AF0/AF1/AF3/AF4/AF5/AF6, carries `I2C6_SMBA` at AF2, and `USART3_TX` at AF7; the AF7 column group header is "LCD/USART1/2/3/6". |
| PC5 is `USART3_RX` at AF7 but carries no net on this board | CONFIRMED both halves: AF7 per ST's GPIO database; sheet 2 draws PC5 at ball **J3** with no net label, and `pins.rs` has no net on it. |
| Post-reset system clock is **MSIS at range 4, nominally 4 MHz** | CONFIRMED — RM0456 Rev 7: `RCC_CR` reset `0x00000035` has `MSISON` = 1 (11.8.1); `RCC_CFGR1` reset `0x00000000` has `SW[1:0]` = 00 = MSIS (11.8.6); `MSIRGSEL` is 0 after reset so the live range is `MSISSRANGE[3:0]` in `RCC_CSR`, whose reset `0x0C004400` gives 0b0100 = range 4 ≈ 4 MHz, and 11.8.50 adds "after a NRST pin or a power-on reset [...] the range is always 4 MHz". |
| Post-reset `HCLK` = `PCLK1` = `SYSCLK` | CONFIRMED — `RCC_CFGR2` reset is `0x00006000` on STM32U59x/5Ax (RM0456 11.8.7); only `DPRE[2:0]` is non-zero, `HPRE[3:0]` and `PPRE1[2:0]` are both 0. |
| USART3's kernel clock post-reset is `PCLK1` | CONFIRMED — `RCC_CCIPR1` reset `0x00000000`, `USART3SEL[1:0]` = 00 = PCLK1 (RM0456 11.8.46); `USART_PRESC` reset 0 does not divide it (66.8.15). So a divisor computed against 4 MHz is right, and `BRR` = `USARTDIV` with `OVER8` = 0 (66.8.6). |
| Whether the bootloader leaves HSI/HSE/PLL1 touched before handoff | **MEASURED**, by the image printing its RCC registers before touching anything, on the dev tool and on battery alike: `RCC_CR` = `0x00003005` (MSIS on and ready, HSI/HSE/PLL1 all off), `RCC_ICSCR1` = `0x048945ED` (**`MSIRGSEL` = 1, `MSISRANGE` = 0, i.e. MSIS at ~48 MHz**; `MSIKRANGE` = 4), `RCC_CFGR1` = `0` (SYSCLK = MSIS), **`RCC_CFGR2` = `0x00000000`** (not the documented reset `0x6000`; no prescalers), `RCC_CSR` = `0x14004400` (`SFTRSTF` and `PINRSTF` set), `RCC_CCIPR1` = `0`, `RCC_PLL1CFGR` = `0`, `FLASH_ACR` = `0x101` (one wait state, prefetch on). So the bootloader hands over on **MSIS range 0, 48 MHz** whatever the power source, and an image assuming 4 MHz transmits at 12x its intended rate: `BRR` 417 at 48 MHz is 115 kbaud. The reset values elsewhere in this table are right as reset values (`STM32U5A5.svd`, RM0456 Rev 7 11.8.1/11.8.2/11.8.6/11.8.7/11.8.46/11.8.50); `RCC_CFGR2` resets to `0x00006000` on STM32U59x/5Ax and `0` on U575/585. |
| Flash is **dual-bank, 8 KiB pages, 256 pages per 2 MB bank**; bank 1 is `0x08000000`–`0x081FFFFF`, bank 2 `0x08200000`–`0x083FFFFF` | CONFIRMED — RM0456 Rev 7, Section 7.3.1 and Table 53 ("Flash module 4-Mbyte dual-bank organization for STM32U59x/5Ax/5Fx/5Gx"). On a 4 Mbyte part dual-bank is the fixed organization; the `DUALBANK` option bit (7.9.13) only applies to the 2 Mbyte and smaller variants. |
| `0x08060000` is **bank 1, page 48**; the kernel region is bank 1 pages 48–255 then bank 2 pages 0–255 | CONFIRMED by arithmetic on Table 53: page N of bank 1 begins at `0x08000000 + N * 0x2000`, and `0x60000 / 0x2000` = 48. |
| Below the kernel, bank 1 pages 0–19 (`0x08000000`–`0x08027FFF`) are **UNA's bootloader**, its info block at `0x08027F80`, and pages 20–47 (`0x08028000`–`0x0805FFFF`) **UNA's shared C library**, which the stock kernel and apps call into, its info block at `0x0805FF80`. The library image UNA publishes fills pages 20–37 and 47 and leaves 38–46 blank; the bootloader's fills pages 0–15 and 19 | CONFIRMED — una-kernel-public: `una-libs/Software/App/UnaWatch-STM32U595QIIXQ-LibC-CubeIDE/STM32U575ZITXQ_FLASH.ld` (`FLASH` from `0x08028000`, `SL_INFO` at `0x0805FF80`; the names are of other parts, the addresses this one's), `Software/App/UnaWatch-CubeIDE/Core/Inc/main.h` (`BOOT_INFO_BLOCK_ADDR`), `Software/Libs/Source/Components/App/Loader.cpp` (`relocateArray` leaves `0x08028000`–`0x08060000` alone); the extents read from `una-libs/Exe/UnaWatch-STM32U595QIIXQ-Libc-CubeIDE_0.0.3.hex` and `una-bootloader/Exe/UnaBootloader_0.1.4.hex`. |
| How far each stock kernel reaches: it is linked from `0x08060000` with the rest of flash as its region, and at stock 1.7.0 writes no internal flash at run time (no erase or program outside ST's HAL in `Software/`), so it holds exactly its image. Stock **1.6.2**'s image is 1,854,944 bytes, to bank 2 page 18 (19 pages); **1.7.0**'s 1,872,992 bytes, `0x08060000`–`0x0822945F`, to bank 2 page 20 (21 pages); `v1.8.0-rc1`'s 1,857,008 bytes, to page 18. All are within the stock spill's 24 bank 2 pages ([`apps/wrist-loader/LAYOUT.md`](apps/wrist-loader/LAYOUT.md)), 1.7.0 by three. 1.7.0 links against the same shared library, libc 0.0.3, as 1.6.2: its `.ota` header's word at `0x30` is `3` in both, and the library image in the repository is the same file at `v1.7.0` and `v1.8.0-rc1`. 1.7.0 also leaves the MPU and TrustZone off and runs every task privileged | CONFIRMED for 1.7.0 and 1.8.0-rc1 from UNA's published images, `UnaWatch-Kernel-1.7.0.hex` and `UnaWatch-Kernel-1.8.0-rc1.hex` on una-kernel-public's releases (their address ranges), and the source at `v1.7.0`: `Software/App/UnaWatch-CubeIDE/STM32U5A5QJIXQ_FLASH.ld` (`FLASH` from `0x08060000`, 3712K), `Core/Inc/FreeRTOSConfig.h` (`configENABLE_MPU` 0, `configENABLE_TRUSTZONE` 0), no `HAL_MPU_Enable` or `CONTROL` write in `Software/` outside the HAL. DERIVED for 1.6.2 from its `.ota`'s payload length less the 16 bytes every 1.7.0 and 1.8.0-rc1 `.ota` adds to its `.bin`; under wrist-rs over 1.6.1, bank 2 pages 0–18 held data (below). **MEASURED for 1.7.0** at the 0.6.0 gate (2026-12-08): `flash survey` under wrist-rs installed from stock 1.7.0 reads `stock spill: 21 of 24 not blank`, bank 2 pages 0–20 holding data and 21–23 blank, and both dry runs on 1.7.0 read `past stock : bank 2 pages 24-45 and 47, 0 of 23 not blank` |
| `FLASH_OPTR` = `0x1FEFF8AA` decodes as `TZEN` = 0, `DUALBANK` = 1, `SWAP_BANK` = 0, `BOR_LEV` = 0, `RDP` = `0xAA` (Level 0) | CONFIRMED — bit positions from RM0456 Rev 7, 7.9.13. `SWAP_BANK` = 0 matters: bank addresses are *not* swapped, so page 48 really is at `0x08060000`. |
| FLASH register offsets from base `0x40022000` (Table 6 names it; non-secure alias): `FLASH_ACR` 0x00, **`FLASH_NSKEYR` 0x08**, `FLASH_SECKEYR` 0x0C, `FLASH_OPTKEYR` 0x10, `FLASH_PDKEY1R` 0x18, `FLASH_PDKEY2R` 0x1C, **`FLASH_NSSR` 0x20**, `FLASH_SECSR` 0x24, **`FLASH_NSCR` 0x28**, `FLASH_SECCR` 0x2C, `FLASH_ECCR` 0x30, `FLASH_OPSR` 0x34, `FLASH_OPTR` 0x40 | CONFIRMED — RM0456 Rev 7, Section 7.9.35, Table 79 ("FLASH register map and reset values"), cross-checked against each register's own section (7.9.2 for `NSKEYR`, 7.9.7 for `NSSR`, 7.9.9 for `NSCR`). **There is no register called `FLASH_CR` on this part**; the nonsecure control register is `FLASH_NSCR` at 0x28, and with `TZEN` = 0 that is the one to use. |
| Which pages hold anything under wrist-rs, and the flash controller's state | **MEASURED** with `flash survey`, on the pages build after a USB update, with the image installed over stock 1.6.1 by the Install glance: bank 1 pages 48–49 (loader), 52–69 (the active image), 116–133 (the DFU slot's previous image) and 181 (embassy-boot state) hold data; **bank 1 182–255 all hold data**, which nothing of ours writes, so the stock kernel's tail is still there. **Bank 2 pages 0–18 hold data** (the stock kernel's spill, also stale), and 128–129 and 132–148 hold the installer's staged copy. Bank 2 19–127 and **196–255 are blank**. `FLASH_ACR` = `0x101` (one wait state, prefetch on), `NSSR` = 0, `NSCR` = `0xC0000000` (`LOCK` and `OPTLOCK`), `OPTR` = `0x1FEFF8AA`, `WRP1AR`/`WRP1BR`/`WRP2AR`/`WRP2BR` = `0xFF00FFFF` each (start page 255 past end page 0: no area protected), `OPSR` = 0, `ECCR` = 0 before and after reading every page. Bank 1 pages 0–47, UNA's bootloader and library, were not read. With one wait state, ES0553 2.2.13's flash condition for a hang at low-power entry (prefetch with four or more) does not hold at this clock. |
| A double ECC error raises an NMI the image can return from, and what `FLASH_ECCR` reports for system flash | **MEASURED** with `flash ecc-test`, twice, on the pages build after a USB update. Reading ST's 1-bit test word `0x0BFA1F00` (RM0456 7.3.2) sets `ECCR` = `0x40411F00`: `ECCC`, `SYSF_ECC`, `BK_ECC` = 0, and `ADDR_ECC` = `0x11F00`, the offset from system flash's base `0x0BF90000`; no interrupt, since `ECCIE` = 0. Reading the 2-bit word `0x0BFA1F80` raises the NMI with `ECCR` = `0x80411F80` (`ECCD`, `SYSF_ECC`, offset `0x11F80`). Writing `ECCD` back clears it (`ECCR` then `0x00411F80`: the address stays, the flags clear), and **returning from the NMI resumes the read with no fault, no reset and no crash record**; the console and the face carried on. Both errors were reported again on the second run after `ECCC`/`ECCD` were cleared and the ICACHE invalidated. The image's NMI returns only for a double error in the one page a read has armed: this word during `flash ecc-test`, or the page `flash survey` is reading. Any other NMI still resets. |
| Unlock keys and the page-erase sequence | CONFIRMED — `KEY1` = `0x45670123` then `KEY2` = `0xCDEF89AB` into `FLASH_NSKEYR` clears `FLASH_NSCR.LOCK` (bit 31) (RM0456 7.9.2, 7.9.9). Page erase (7.3.6): wait `NSSR.BSY` (bit 16) clear → clear the error flags in `FLASH_NSSR` → set `NSCR.PER` (bit 1) with `PNB[7:0]` (bits 10:3) and `BKER` (bit 11) → set `NSCR.STRT` (bit 16) → wait `BSY` clear. Programming is **quad-word only**, four consecutive 32-bit writes to one 128-bit-aligned address, with `NSCR.PG` (bit 0) set (7.3.7). |
| The SRAM window the bootloader range-checks the image's initial SP against, `0x20000000`–`0x20270000`, is exactly the contiguous SRAM1+SRAM2+SRAM3+SRAM5 block | CONFIRMED — RM0456 Rev 7, Table 45 ("SRAM structure"): on STM32U59x/5Ax that is 768 + 64 + 832 + 832 KiB = 2496 KiB = `0x270000`, and the Section 2.3.2 memory map shows the block running up to `0x20270000`. Note `0x270000` is **2496 KiB, not 2528 KiB**. |

<a id="boot-handoff"></a>
### Boot handoff: the core state the bootloader leaves behind

The bootloader reaches the image by a branch, not a reset, so the image inherits core state
rather than reset defaults. Rows marked CONFIRMED without a test were read from a stock
firmware image.

| Claim | Status |
|---|---|
| The bootloader accepts an initial SP word from `0x20000000` to `0x20270000` inclusive, and after loading it into MSP pops 16 bytes at and above it, so the SP word must sit at least 16 bytes below the top of SRAM (`SP_MAX` in [`crates/wrist-flash/src/vectors.rs`](crates/wrist-flash/src/vectors.rs), `_stack_start` in `memory.x`) | CONFIRMED |
| The bootloader does not verify the image: the SP word is all it checks, which is why a replacement kernel boots | CONFIRMED |
| The image starts with interrupts masked (`PRIMASK` = 1), possibly on PSP, with `VTOR` already set to `0x08060000`; the loader's `__pre_init` loads MSP from its own vector table, clears `CONTROL` and writes `VTOR` itself | CONFIRMED; LIKELY for PSP |
| NVIC enables, pending bits and SysTick are inherited, and a SysTick is already pending, so the loader sets `PENDSTCLR` and `PENDSVCLR` before enabling interrupts | CONFIRMED by test |
| Firmware update and factory reset live in the bootloader, which draws its own menu, so recovery needs no debugger, no UART and no working kernel | CONFIRMED by test with the kernel erased |
| Factory reset returns to the firmware the watch shipped with, not the previous version, so every update since has to be installed again | CONFIRMED by test |
| A long-press combination in the bootloader rolls the watch back to an earlier firmware version, with no host; `UNA BOOT` carries the shipped image it restores, which differs between watches: `UnaWatch-Kernel_1.0.2.gld` on one, `UnaWatch-Kernel_1.0.3.gld` (1,689,840 bytes, SHA-256 `30f60742a656054f487fc705cd14ff62921a930ba9f1f3af501929b57b992323`) on another | CONFIRMED by test with a working kernel; each file seen on its watch's drive; the format is in [UNA's image header](#una-image-header) |
| An `.ota` or `.gld` install erases from `0x08060000` up. A library image (`.lib`, header type 4) erases from `0x08028000` up and writes the library there; nothing but a `.lib` or the full `.hex` restores the library | CONFIRMED — una-kernel-public: `una-bootloader/Exe/UnaBootloader_0.1.4.hex` read as code (the erase's first page, 48 or 20, by type); `Software/Utilities/Scripts/firmware_packer/post_build.py` (`.lib` is type 4); `README.md` (the `.hex` is "bootloader, shared C library and kernel together") |
| An app on the stock kernel can write the FLASH control registers. A key write while the controller was mid-operation faulted, so write the keys only while `LOCK` is set | MEASURED (the fault); LIKELY that the busy controller, not a second unlock, caused it |
| A write to `FLASH_NSCR` while `LOCK` is set is discarded with no flag and no fault, so read `NSCR` back after each command | CONFIRMED by test |
| `PNB` is `NSCR[10:3]` and `BKER` is bit 11, so a page number of 256 or more silently selects the other bank, so set `BKER` from the page and check it | CONFIRMED |
| With the instruction cache on, data reads of flash are cached too (RM0456 8.7.1). embassy-stm32's U5 flash driver invalidates it around each erase and program, by turning it off; code that writes flash without the driver must invalidate it itself | MEASURED (the cache); the driver's from its source, [`flash/cache.rs`](vendor/embassy-stm32/src/flash/cache.rs) |
| The stock kernel starts every glance service at once when the carousel opens, so nothing destructive can sit behind a glance being shown | CONFIRMED by test |
| The stock 1.0.2 launcher shows two utility apps at most, while every glance is reachable from the carousel. How many it shows on 1.6.1 is not known, nor whether the Wrist-rs app appears beside others | CONFIRMED on 1.0.2 (2026-10-05: `FW Dump` registered by `App.Manager` but unreachable). SEEN on 1.7.0 at the 0.6.0 gate (2026-12-08): the launcher lists Wrist-rs, the only utility app installed; how many it would show beside others is UNKNOWN |

<a id="una-image-header"></a>
### UNA's image header (`.gld` and `.ota`)

A `.gld` (the shipped image on `UNA BOOT`) and an `.ota` (an update) share one format: a
64-byte header, then AES-256-CBC over a 16-byte subheader (length and CRC-32 of the image,
then two zero words) and the image, zero-padded to 16 bytes, with 16 more when its length
is 16 past a multiple of 512. Every watch's bootloader takes the same key and IV, which UNA
publishes. Words are little-endian. [`tools/make-ota.py`](tools/make-ota.py) writes the
format, and its `pack`, given UNA's 1.7.0 `.bin` and library version, gives UNA's 1.7.0
`.ota` byte for byte.

| Offset | Size | Field |
|---|---|---|
| `0x00` | 4 | Header format version, `1` |
| `0x04` | 4 | CRC-32 of the payload |
| `0x08` | 4 | Payload length, file size − 64 |
| `0x0C` | 4 | CRC-32 of the padded image |
| `0x10` | 1 | Format version of the fields after it, `1` |
| `0x11` | 1 | Image type: 1 update (`.ota`), 2 shipped (`.gld`), 4 library and kernel (`.lib`) |
| `0x12` | 2 | Zero |
| `0x14` | 4 | Version: patch, minor, major, then a zero byte |
| `0x18` | 24 | Version suffix, ASCII, zero-padded (`rc3` in 1.5.0-rc3; empty in releases) |
| `0x30` | 4 | Shared library version: patch, minor, major, then a zero byte (`3`, 0.0.3, from 1.0.3 to 1.7.0) |
| `0x34` | 8 | Zero |
| `0x3C` | 4 | CRC-32 of header bytes `0x00`–`0x3B` |

Before it installs, the bootloader checks the size (at most the flash from `0x08060000`, and
a multiple of 16), the header CRC, that the type matches the file's extension, the payload
CRC and, while writing, the image CRC. It compares the payload CRC only once it has read as
many bytes as `0x08` gives, so a file cut short skips that check; whether the image CRC
then stops the install is not known. It compares the library version with the installed
library's only when `0x30` is nonzero, and accepts any kernel version. The CRCs catch a
corrupted copy, not a forged one.

Sources: una-kernel-public `v1.7.0`, `Software/Utilities/Scripts/firmware_packer/`
(`encrypt_firmware.py`, `post_build.py`), `una-bootloader/Software/Keys/SecurityKeys.pem`,
and `una-bootloader/Exe/UnaBootloader_0.1.4.hex` read as code for the checks; the stock
1.6.0, 1.6.2 and 1.7.0 `.ota` decrypted.

## DMA channels the image uses

GPDMA1 channels 0 and 1 carry I2C1's transmit and receive: embassy-stm32 0.6's async I2C
needs a channel each way, and the driver sets the request lines. Nothing else in the image
uses DMA. The HAL indexes GPDMA channels through its controller-aware accessor:
casting GPDMA to the four-channel LPDMA type panics for channels 4 and 5.

The firmware also takes channels 12 to 15, through registers and with
no interrupt, with TIM1 to TIM4, to write the panel's bus
([`apps/standalone-boot/src/panel_dma.rs`](apps/standalone-boot/src/panel_dma.rs)).

| Claim | Status |
|---|---|
| A GPDMA burst of two to four beats to TIM3 never completes: the channel stays enabled with its FIFO full (`FIFOL` 3), on either port, with or without a hardware request on the destination, block repeat or a list, on `tim3_cc1/cc4/upd_dma`. Single beats reach TIM3's registers | MEASURED, `page bus test` on a diagnostic build |
| TIM3's own DMA burst works: `DCR` = `(5 << 16) \| (2 << 8) \| 13` (on compare 4, three transfers from `CCR1`) with single beats to `DMAR` writes `CCR1` to `CCR3` and leaves `CCR4` | MEASURED, same build |
| That three-write burst takes about 29 timer cycles at 48 MHz from compare 4: 999 of 999 repeated blocks completed at a period of 29 cycles or more, 876 at 28, 669 at 25 | MEASURED, same build, no other channel running |
| A single-beat GPDMA write lands 11 to 13 timer cycles after its TIM3 request, on either port, a list load adding about one; the same at 64-, 28- and 24-cycle ticks with both channels running | MEASURED, `page bus probe` |
| `E`'s half-word writes to `GPIOE_ODR` reach the pins 3 to 9 timer cycles after TIM3's update: `R1` (`PE0`) and `BCK` stamped through EXTI 0 and 6 and two GPDMA channels, `BCK`'s known compare taking out the path (9 cycles, constant) | MEASURED, `page bus pins` |
| At a 26-cycle tick, `D` reading each compare's source on its request failed 11 of 113 frames with its list and sources in SRAM5, 4 of 192 in SRAM2, and 1 of 266 in SRAM5 with interrupts masked during frames; `D` reading its sources ahead failed 0 of 259 in SRAM5 and 0 of 261 in SRAM2 | MEASURED, `page bus` on a diagnostic build |
| `tim3_cc1_dma` fires every tick, not only on toggles: with `CCR1` above `ARR`, `CC1IF` is set at the overflow (RM0456 55.5.6). A channel counting it counted ticks | MEASURED, a diagnostic build |

## USB device (OTG_HS)

| Claim | Status |
|---|---|
| A standalone image can enumerate on `USB_D_N/P` (PA11/PA12) with no vendor code | **MEASURED**: `standalone-boot` with `embassy-stm32` 0.6.0's OTG driver and `embassy-usb` CDC-ACM enumerates as 1209:D1A1 (`/dev/ttyACM…` on Linux, `/dev/cu.usbmodem…` on macOS), **Device Speed 2 = high speed** (`DSTS` = `0x0030CC00`, `ENUMSPD` = 00), address 1 (`DCFG` = `0x10`). Commands sent from the host are answered. |
| The OTG_HS block needs AHB above 30 MHz | CONFIRMED, RM0456 Rev 7 Section 73.3 (caution under the block description): "the AHB frequency must be higher than 30 MHz". The image runs the core at MSIS range 0 (48 MHz) from `embassy_stm32::init` on; the panel driver's cycle constant and the UART divisor follow. |
| A register or FIFO access to OTG_HS with `PCGCCTL.GATEHCLK` set hangs the core until the IWDG resets it; with `STPPCLK` alone it does not | **MEASURED**: with `GATEHCLK` set by hand, alone or with `STPPCLK`, the next console line hung the image in the USB task; with `STPPCLK` alone it ran on. An unplug did the same while the HAL gated HCLK in suspend. |
| The OTG_HS PHY reference is the 16 MHz crystal, selected by `OTGHSSEL`; no 48 MHz USB kernel clock exists on this part | CONFIRMED, RM0456 11.4.19: the kernel clock is generated by the PHY from HSE, HSE/2, PLL1_P or PLL1_P/2, at 16/19.2/20/24/26/32 MHz. `SYSCFG_OTGHSPHYCR` reads `0x0D` running: `EN` = 1, `CLKSEL` = 0b0011 = 16 MHz, `PDCTRL` = 0. `ICLKSEL` (RM0456 11.8.46) does not reach it: here it feeds SDMMC1, from MSIK while the eMMC is on. |
| **The OTG_HS EPOD booster is clocked from the PLL1 input through `PLL1MBOOST`, so PLL1 must be configured even when the system clock is MSIS** | **MEASURED**: with `RCC_PLL1CFGR` = 0 the booster never reports ready, and embassy's unbounded wait for `USBBOOSTRDY` starves the executor until the IWDG resets the part, every 32 s. RM0456 10.7.12 step 3b: "Make sure the EPOD booster clock is enabled (using `PLL1MBOOST[3:0]`)". The image runs PLL1 from HSE (16 MHz, ×10, R/2 = 80 MHz unused); embassy programs `PLL1MBOOST` only inside a PLL1 configuration whose R output is at least 55 MHz. `PWR_VOSR` reads `0x001BA000` running: `USBBOOSTEN`, `USBPWREN`, `VOS` = range 1, `VOSRDY`, `USBBOOSTRDY`. The vendor bootloader also leaves `BOOSTEN` on, which the image clears. |
| `PWR_SVMSR` is at offset `0x3C`; `VDDUSBRDY` is its bit 24 | CONFIRMED, RM0456 10.10.16 and `stm32-metapac` 21.0.0; offset `0x14` is `PWR_WUCR1`. Running value `0x05038002`: `VDDUSBRDY` set, and `REGS` (bit 1) set, so the core runs from the SMPS, not the LDO. `PWR_CR1` reads `0`: `ULPMEN` is clear, and the image leaves it so: it acts only in Standby with BOR level 0 (RM0456 10.10.1), and the image goes no deeper than Stop 2. |
| The supply sequence of RM0456 10.7.12 (UVM, `VDDUSBRDY`, `USV`, `USBPWREN` + `USBBOOSTEN`, `USBBOOSTRDY`) completes within a few ms on this board | MEASURED: the image's bounded pre-check passes before embassy's own unbounded waits run. |
| The PHY tuner step of RM0456 15.2.3 (`COMPDISTUNE` = 0b010, `SQRXTUNE` = 0b000 in `SYSCFG_OTGHSPHYTUNER2`) | APPLIED by the image; `0x81CD0682` running. embassy does not write it. Not shown to be necessary. |
| `vbus_detection` off is right for this board | CONFIRMED by use: nothing tells the MCU about VBUS directly (no net on `OTG_HS_VBUS`), so the device enumerates whenever a host is present; `GCCFG` = `0x01800000` running (`VBVALOVEN`, `VBVALOVAL`). On battery the image powers the block, its supplies, the crystal and PLL1 down, and brings them back when external power returns ("What the image turns off"). |
| **The UNA Dev Tool 2.0 does not pass USB data through**; the data cable is the USB path for the image | MEASURED: on the tool the Mac enumerates only the tool's FT231X; on a data cable the watch enumerates. The stock kernel's "charge mode on a data cable" is kernel behaviour, not hardware: the standalone image runs normally on the data cable. |
| macOS asks "Allow accessory to connect?" for a new USB device | OBSERVED; until it is allowed the console does not appear. |
| The stock kernel also exposes a CDC console on the data cable, prompt `una> ` with ANSI colour | OBSERVED by the host logger opening `/dev/cu.usbmodem2061317256412` while stock was running. Not used; noted so a stray `una>` in a log is not mistaken for this image. |
| **The device task must never be starved for more than a few milliseconds**: a host's `SET_ADDRESS` status stage and its retries are over in tens of ms, and a reset it then sends while `embassy-usb` 0.6 is inside a control transfer is never serviced, since the control path has no bus poll beside it | **MEASURED** (the watch's own log on the dev tool): with synchronous UART output at 9600 baud (1 ms/byte; three 2.5 KiB reports in the first 10 s), `SET_ADDRESS` goes unanswered, then `GINTSTS` holds `USBRST` + `ENUMDNE` pending for hours with `DCFG.DAD` = 1, and no re-plug clears it. So UART output is interrupt-driven, the panel frame yields per line, and the console service rebuilds the link if a reset sits unserviced for 500 ms. |
| `embassy-usb-synopsys-otg` 0.3.3 reports a stale `USBSUSP` after a reset as a Suspend event, which parks `embassy-usb` in `wait_resume` where SETUP packets are ignored until the next reset or resume | CONFIRMED in source; 0.4.0 and later, which the image uses, clear `USBSUSP` when it services `USBRST`/`ENUMDNE`. Seen in the watch's log ("reset" then "suspend" at the same ms). With the executor responsive the flag is not stale, and the service task's rebuild covers the rest. |

## Power and reset domain (sheets 5 and 6, PCA9420 datasheet Rev 4.2)

| Claim | Status |
|---|---|
| **The MCU's `NRST` is driven by the PCA9420's `SYSRST` pin** (`U8` D3 → net `RST_L` → `U1` G2), with `C23` 100 nF and no external pull-up on the core board | CONFIRMED, sheets 5 and 2. PCA9420 §8.9: `SYSRSTn` is open-drain, asserted low whenever **any enabled rail is below 90 % or above 110 % of target**, during power-up/down sequencing, on **watchdog expiry** (§8.11), and on an **ON-pin long press** (§8.5, `ON_GLT_LONG` default 01 = 8 s). It does not assert for commanded voltage changes or mode switches. |
| Rails: `SW1_OUT` → `1V0` (modules), `SW2_OUT` → **`1V8` = MCU `VDD`, `VDDIO2`, `VDDSMPS`**, `LDO1_OUT` → `1V8_RTC` = MCU `VBAT`, `LDO2_OUT` → **`3V3`** = `VDDA`, `VDDUSB`, `VREF+`; `VIN` = `5V0_USB`; `ASYS` = `VSYS`; `VBAT_BKUP` tied to `VBAT` | CONFIRMED, sheets 5 and 2; the part is `PCA9420UKZ` (UNAcore BOM, `U9`). The datasheet's defaults are 1.0 V / 1.8 V / 1.8 V / 3.3 V (Tables 45 to 51), each "MTP programmable", but **this watch's mode 0 reads 1.2 V / 1.8 V / 1.8 V / 3.2 V** (`MODECFG_0_0..3` `1C 0C 4F 34`, below) when this project's image starts, after the vendor bootloader. Whether the part's programmed defaults or the bootloader set them is not known; either way `1V0` and `3V3` are names, not voltages. The MCU's own supplies (`1V8`) match; a standalone image need not reprogram any rail to keep the MCU up. The MCU core (`VDD11`) comes from its own SMPS (`L1`, 1V1). |
| **PC4 is in the 1.8 V I/O domain** | CONFIRMED: `VDD` and `VDDIO2` are both `1V8`; only `VDDUSB` (PA11/PA12) and `VDDA` are 3.3 V. Matches the dev tool's 1.8 V RX. |
| `MODESEL0` and `MODESEL1` are tied together and pulled to GND by `R13` 100 kΩ | CONFIRMED, sheet 5 — pin mode selection can only ever choose mode 0; mode switching is by I2C (`TOP_CNTL3` bits [4:3]). |
| The power button `SW2` is the PMIC `ON` pin (`PWR_ON_L`), level-shifted by `U10` 74LVC1T45 to `PWR_ON_1V8_L` on PD15; `INTB` is `PWR_INT_L` on PG7 | CONFIRMED, sheets 5 and 2. **`SW2` is the button the vendor calls Select**: an image polling only PD4/PA5/PD8 does not see it, and a long hold reboots the watch through the PCA9420's `ON_GLT_LONG` = 16 s hard reset, after which the bootloader, still seeing the button, enters its USB mode. So **the bootloader is always reachable from any image: hold Select 16 s, keep holding**. The image also watches PD15: a 10 s hold resets into the bootloader, a short press lights the face. What the PCA9420 itself does with a short press of `ON` while the rails are up (an interrupt on `PWR_INT_L`, or nothing) is not known. |
| **PCA9420 register `0x0A` is `TOP_CNTL1` and contains no watchdog bit** | CONFIRMED (datasheet Table 18): bits [7:6] `ASYS_PREWARNING`, [5:4] `ASYS_INPUT_SEL`, bit 3 reserved (default 1), bit 2 `VIN_OVP_SEL`, **bits [1:0] `VIN_UVLO_SEL`** (00 = 2.9 V, 01 = 3.1 V, 10 = 3.3 V, 11 = 3.5 V). Reset value `0x89`; the kernel leaves it at `0x82` (VIN UVLO 3.3 V, reserved bit cleared). The kernel's `setI2cWatchdog` RMW of bits [1:0] therefore programs the VIN under-voltage lockout, whatever the vendor calls it. |
| **The real PCA9420 watchdog**: `WD_TIMER_x[1:0]` = bits [7:6] of `MODECFG_x_3` (`0x25`/`0x29`/`0x2D`/`0x31`), 00 disabled (reset default), 01 = 16 s, 10 = 32 s, 11 = 64 s (±15 %); fed by writing `001` to `WD_TIMER_CLR[2:0]` in `TOP_CNTL4` (`0x0D`, write-only) or by any mode change; on expiry `SYSRSTn` asserts and all rails revert to mode-0 settings, charging continuing (`TOP_CNTL0` bit 2 `nEN_CHG_IN_WATCHDOG` = 0) or suspended (= 1); `0x71` bit 1 `WD_RST_DONE` records it | CONFIRMED from the datasheet (§8.11, Tables 17, 21, 50, 76). Its shortest period is 16 s. The kernel leaves it disabled in every mode (Power-on state, below). |
| Power-source dependence inside the PMIC | What changes with VIN present: `ASYS` follows VIN instead of VBAT, the charger state machine runs, the ON-pin pull-up target changes, and `VIN_ILIM` (default 425 mA, datasheet Table 17; stock leaves 255 mA, "Power-on state") can clamp `VSYS`. None of these produce a periodic reset by themselves; a rail droop below 90 % under VIN current limiting would, but only under load. |
| `3V3_USB` exists only with VBUS (`U23` TPS7A0233, enabled by `5V0_USB`); it powers `U21`/`U22`, the NX20P0407 CC/SBU protection switches | CONFIRMED, sheet 6 |
| **`BACKLIGHT_ON` (PF3) is active low**: it drives the gate of `Q1`, a P-channel FET on the display board, through nothing; `R1` 10 kΩ pulls the gate to 3V3 so a released (open-drain high) pin is off, a driven-low pin lights the LED through `R2` 82 Ω | CONFIRMED (UNAview_LS012 sheet 2, and measured). An image must drive it open-drain and leave it released, or the light stays on and the idle floor with it. |
| MAX17262 fuel gauge (0x36, I2C1): `VCell` 0x09 at 78.125 µV/LSB, `RepSOC` 0x06 at 1/256 %, `Temp` 0x08 at 1/256 °C, `Current` 0x0A and `AvgCurrent` 0x0B signed at **156.25 µA/LSB** on its internal sense resistor, positive into the battery | CONFIRMED (scaling per Zephyr's `max17262` driver, matching the readings on a watch). 156 µA steps resolve activity, not a microamp idle floor; that needs a meter in series with the cell. `TTE` 0x11 is the gauge's time to empty at 5.625 s/LSB, `0xFFFF` when it has no estimate (datasheet) |
| MAX17262 hibernate, capacity and offset: `HibCfg` 0xBA reads the default `0x870C` (ADI UG6597: hibernate below about C/100, a reading every 5.6 s, about 5 µA); hibernating, it stayed so under a 12 mA load (`Status2` 0xB0 bit 1, `Hib`, `0x3002`), undercounted the drain, and at rest took noise in the end-of-charge band for a charge ending and climbed to 100 %. The image keeps it awake, `HibCfg` 0, at boot, at a reset, and with any full report's reading, one in six, that finds it otherwise, which stays after a return to stock until the gauge loses power; awake, the average current at rest stayed below +0.4 mA overnight. `CGain` 0x2E is stock's `0x0600` (1.5×): it reads the PCA9420's 100 mA charge as 99 to 100 mA, and the charger stops where it reads about 5 mA. Stock's `DesignCap` 0x18 is 200 mAh, and under it the learned `FullCapRep` 0x10 read 201 to 202 mAh, against the 280 mAh UNA announced. The current's zero offset is ±1 mA typical (datasheet `IOERR`), and there is no `QL`, only `QH` 0x4D at 0.5 mAh: it cannot measure this watch's draw. As the stock firmware leaves it (`power`, at boot): `Status` `0x8080` (`POR` clear; `Br`, set at power-up, and `dSOCi`, which stock never clears), `DesignCap` `0x0190` (200 mAh), `IChgTerm` `0x0059` (13.9 mA), `VEmpty` `0xAA63` (empty 3.40 V, recovery 3.96 V), `ModelCfg` `0x0400` (`VChg`: charged above 4.275 V). A gauge reset loses all of these and the learned values. Whenever a check, at boot or with a reading, finds `POR` set, and at boot when `DesignCap` or `VEmpty` differ from its own, the image writes the last four as its own: `DesignCap` `0x01B8` (220 mAh), `IChgTerm` `0x0020` (5.0 mA), `VEmpty` `0xA561` (empty 3.30 V, recovery 3.88 V, the chip's default), stock's `ModelCfg`; it clears `POR` and writes none of the learned values. Over stock's `DesignCap` and `VEmpty` and the image's `IChgTerm`, with no trip to stock since the gauge last learned (2026-11-13), `ModelCfg`'s `Refresh` kept `FullCapRep` (237 then 235 mAh) and `Cycles`, set `FullCapNom` to `DesignCap` and `RComp0` to `0x0700`, and `RepSOC` went from 96.7 % to 100 % (`VFSOC` 107 %) on USB after the charge. It writes that `IChgTerm` without a reset too. One UNA cell, full to 3.00 V under a 12 to 13 mA load (2026-11-11 to 13, the gauge's `AvgCurrent` summed each minute): 209 mAh to 3.40 V, 222 mAh to 3.30 V, 245 mAh to 3.00 V, and 240 mAh charged back. With stock's 3.40 V the gauge read 0 % with about a fifth of the cell left, and stepped from 6.5 % to 0.2 % in a minute at 3.48 V. Every rail stayed in power-good to 3.00 V; below about 3.24 V the draw rose about 5 mA, under load and at rest alike, with the MCU in Stop 2 throughout the rest | MEASURED for the registers; offset and register map from the datasheet. `power` counts the battery readings that find it in hibernate |
| MAX17262 end of charge and learning, in the full report: `MixSOC` 0x0D mixes the voltage gauge's `VFSOC` 0xFF (from its open-circuit estimate `VFOCV` 0xFB) with the coulomb counter, before empty compensation; `AvSOC` 0x0E is after it, unfiltered; `RepSOC` and `RepCap` 0x05 are what the application shows. `FullCapNom` 0x23; `Cycles` 0x17 at 1 % of a cycle. End of charge is detected when `VFSOC` > `FullSOCThr` 0x13 (default 95 %, `0x5F05`; 80 %, `0x5005`, advised for EZ) and both `Current` and `AvgCurrent` lie between 0.125 and 1.25 × `IChgTerm` 0x1E; `FullCapRep` then learns from `RepCap`, moving at most `MiscCfg` 0x2B `FUS` (bits 15:12, 2 to 32 % per 15 min). `FStat` 0x3D: `DNR` bit 0, `RelDt2` 6 (relaxed 48 to 96 min), `FQ` 7 (end of charge met), `EDet` 8, `RelDt` 9. `Status2` `FullDet` is bit 5. `LearnCfg` 0x28 (default `0x4486`) holds the learn stage in bits 6:4, 0 leaving the voltage gauge dominant, 7 after two full cycles; `MiscCfg` default `0x3870`, `MR` bits 9:5. `CGain` 0x2E (default `0x0400`) and `COff` 0x2F (default 0) trim the current, `RComp0` 0x38 and `TempCo` 0x39 are the cell model, `Config` 0x1D and `Config2` 0xBB default `0x2210` and `0x3658` | ADI UG6597 and the MAX17262 datasheet; read only |

## Power-on state

Read from the PCA9420 under the stock kernel, decoded with datasheet Rev 4.2:

| Register | Value | Meaning |
|---|---|---|
| `TOP_CNTL0` 0x09 | `0x21` | `VIN_ILIM_SEL` 001 = 255 mA (222 to 293 mA); `OPERATION_SEL_FROM_SHIPMODE` 0; `PWR_DN_EN` 0; **`nEN_CHG_IN_WATCHDOG` 0**; `PGood_EN` 1. This project's image never writes it, so it holds what the PMIC last held: `0x21` after a return from stock (2026-10-28), `0x41` after a PMIC reset (the 16 s Select hold): `VIN_ILIM_SEL` 010 = 425 mA (370 to 489 mA), the reset default, the other bits as above (datasheet §9.5.9, Table 17) |
| `TOP_CNTL1` 0x0A | `0x82` | `ASYS_PREWARNING` 3.5 V; `ASYS_INPUT_SEL` 00 (VIN or VBAT); reserved bit 3 cleared; `VIN_OVP_SEL` 5.5 V; **`VIN_UVLO_SEL` 3.3 V** |
| `TOP_CNTL2` 0x0B | `0xCC` | `ASYS_UVLO_SEL` 2.7 V; `THEM_SHDN` 110 °C; die-temp warning 75 °C |
| `TOP_CNTL3` 0x0C | `0x03` | mode 0 selected by I2C; `SW_RST` 0; **`ON_GLT_LONG` 11 = 16 s** power-button hard reset |
| `MODECFG_x_3` 0x25/0x29/0x2D/0x31 | `0x34` each | **`WD_TIMER_x` = 00, watchdog disabled in every mode**; LDO2 = 2.0 V + the 1.2 V offset = **3.2 V** (the datasheet's default is 3.3 V) |
| `MODECFG_0_0..2` 0x22–0x24 | `1C 0C 4F` | Mode 0, in force: SW1 **1.2 V**, SW2 1.8 V, LDO1 1.8 V, all four regulators on, pins ignored, not ship. Read again under this project's image, which never writes them, after the vendor bootloader |
| `MODECFG_1_*`, `MODECFG_3_*` | `1C 4C 4F 34` | As mode 0, with `ON_CFG` set (a press of `ON` keeps the mode) |
| `MODECFG_2_*` 0x2A–0x2D | `5C 4C 42 34` | Mode 2: **only LDO1 (`1V8_RTC`) on**, chosen by the `MODESEL` pins: a holding state with everything but the RTC rail off. Nothing here selects it |
| `REG_STATUS` 0x20 | `0xF0` | SW1, SW2, LDO1, LDO2 all power-good |

So under the vendor kernel no PCA9420 watchdog runs, and a standalone image inherits a
PMIC that will not reset it on its own. The same reading shows the kernel holding **PB15 as an
output driven high** with the dev tool attached (`GPIOB MODER 0x6816AAA5`, `ODR` bit 15
set, pin reads 1) and PC4 in alternate function 7.

## Power-source detection

Nothing tells the MCU about VBUS directly. The image reads two chips on I2C1: the PCA9420's
`CHG_STATUS_1` (0x19) bits 7:6, the charger's input state, and the STUSB4500's
`PORT_STATUS_1` (0x0E) bit 0, `ATTACH`. **MEASURED**: on battery the PMIC read
`00` and the PD read failed; after reconnection they read `C0` and `41`. So a failed PD read
alone means neither USB nor battery; `wrist_logic::power::external_power` decides from the PMIC's
status and treats an attached PD source as external power, and its missing-read combinations
are host-tested.

| Claim | Status |
|---|---|
| `PWR_INT_L` (PG7) is the PCA9420's `INTB` (D4) and the STUSB4500's `ALERT` (B2), both open-drain, with no pull-up fitted; the STUSB4500 is powered only from the cable | CONFIRMED, sheets 2, 5 and 6 |
| The PCA9420 latches `IN_PWR` (`SUB_INT0` bit 0) whenever input power turns valid or invalid, and pulls `INTB` low until it is cleared by writing 1; `SUB_INT0_MASK` bit 0 masks it, and masks it by default | CONFIRMED, PCA9420 datasheet Rev 4.2, Tables 10 to 12 |

So the image unmasks only `IN_PWR` at boot and pulls PG7 up itself; it samples the input at
boot, when the line falls, once a second while something holds it low, and once a minute.
**MEASURED**, sampling only then: over 79 minutes on battery, `input interrupts` rose by two, the
unplug and the plug, and `samples` by one a minute; but most unplugs were taken for external
power until the minute turned, with the line high and the PMIC reading `00` meanwhile.

The likely cause is that the sample on the interrupt comes too early: by the PCA9420
datasheet's Table 39 a falling input is first invalid at `01`, `VIN` still above `VIN_UVLO`, which the
image counts as external. What that sample read was not recorded; the STUSB4500 may still have read
attached, which also counts. So the image also samples 0.25, 0.5, 1 and 2 seconds after the sample
that clears an `IN_PWR` interrupt. **MEASURED**: all six unplugs of 7 to 9 s then parked USB before
the replug, where one of ten had, with five samples for each interrupt.

## Retained failure record

Six SRAM words keep the last panic or fault across a software reset
([`wrist_logic::crash`](crates/wrist-logic/src/crash.rs)). `0x2026FFF8` and `0x2026FFFC` hold a tagged panic line and file
hash, or a fault's `CFSR` and `PC`, above the loader's RCC mailbox (`MAILBOX_MAGIC`/`MAILBOX_BDCR` in
[`wrist_flash::vectors`](crates/wrist-flash/src/vectors.rs)).
`0x2026FFE0` to `0x2026FFEC` hold the build ID, the uptime in seconds, the count of records
since the last clear, and a check word: the 16 bytes above the stack's start that the
vendor bootloader's handoff reads and nothing writes. A record whose check fails is an
older image's, reported without them. **MEASURED**: all six words survive a panic's reset
through the vendor bootloader and the loader, and the count rises with a second panic. Neither flash nor the backup registers are written.
`power` reports the record, saying when another build wrote it, and `power sleep
clear-crash` clears it; nothing survives a complete power loss. [`tools/wrist-crash.py`](tools/wrist-crash.py)
resolves a panic's hash using the source paths in the failing image, and refuses an image
of another build. **MEASURED**: it found the DMA interrupt's bounds-check panic. The image clears `RCC_CSR`'s reset flags
(`RMVF`) after reporting them, so each boot's `reset flags` names only its own cause.

## Stop modes

LPTIM4 is the time driver, counting the 32768 Hz LSE in bypass, with the backup domain kept
as the bootloader configured it; it runs and wakes the core in Stop2 (MEASURED). A U5
compare write needs a fresh `CMPOK` acknowledgement, not a stale flag, and the counter
snapshot has to account for an overflow not yet serviced; without both, a timer can stall
for a whole 2 s period (both upstream now, [#7343](https://github.com/embassy-rs/embassy/pull/7343)
and [#7408](https://github.com/embassy-rs/embassy/pull/7408);
[`vendor/embassy-stm32/WRIST-PATCHES.md`](vendor/embassy-stm32/WRIST-PATCHES.md)). The acknowledgement takes
a few counter clocks, which the driver waits out with interrupts masked: through the /32
prescaler (1,024 Hz) each wait takes about 3 ms and stalls the executor for up to 22 ms
(MEASURED), so the counter runs undivided and its overflow wakes the core every 2 s.

The buttons are EXTI lines: PD4/EXTI4 Up, PA5/EXTI5 Down, PD8/EXTI8 Back and PD15/EXTI15
Select. On battery the image uses Stop2. With USB or an unknown input its own guard holds
the HAL's Sleep refcount, so the core enters no Stop mode and waits in Sleep, which keeps
the USB device answering (MEASURED: no Stop exit on USB, every wait a Sleep
under one such hold). The HAL's blanket idle clock-enable lock, which would keep the core
in Stop1 for good, is dropped on U5, whose peripheral registers are retained in Stop2 (ST
AN5371, AN5652); active transfers keep their guards, and raw debug-UART output holds the core
in Sleep until it drains. **MEASURED**: on battery the image wakes about 40 times a minute (the 2 s
overflow, the watchdog's feed, then every 8 s, the minute's redraw and the face's timers; 39.2
worn for 71 min with 17 presses), spends about 99.7 % of the time in Stop2, and restores its clocks
in 0.12 ms an exit. A lit face wakes the core only to turn its light off: sampling the
buttons every 50 ms while lit adds about 60 wakes a press. The alarms wake the core with RTC
alarm A ("RTC alarm A", below), at the minute of the next; it has no date, so one days away
wakes it once a day until then. A ring adds one more, a minute later, to stop it if no press has.
Alarm A wakes the core from Stop 2 (MEASURED, install 225).

The IWDG counts the LSI through /256 from 4095, so it resets about 32.8 s after a feed
at 32 kHz, and 31.2 to 34.5 s over the datasheet's LSI range (30.4 to 33.6 kHz). The button task feeds it every 16 s, and the image's longest hold, an update's
flash phase, feeds it as it goes. **MEASURED** on USB: with no press, the button task runs
3.7 times a minute, against 7.5 with an 8 s feed; the wakes this saves on battery are not
yet measured.

HSE and the PLLs stop in any Stop mode, and hardware brings MSIS back at 24 MHz when it ran
faster (RM0456, `MSISRANGE`), so every Stop exit turns on again what ran before the entry and
puts MSIS back at 48 MHz. The 0.12 ms above was measured when the HAL re-ran its whole clock
initialisation instead.

**MEASURED**: a write to `LPTIM4_DIER` takes effect only when `DIEROK` sets, about 70 to
200 us later, and entering Stop 2 with a `CCIE` enable still in flight loses compare
wakeups: the task runs when the counter next reaches the same value, one 2 s period late.
Upstream's driver, which does not wait, runs alarms up to 2000.4 ms late on battery (687
times over 5 ms in 23 min under the latency probe), and a short press's light comes on that
late. A second `DIER` write before `DIEROK`, which RM0456 58.7.7 forbids, is not what loses
them. ES0553 2.12.3 says changing a `DIER` enable clears its `ISR` flag. So the driver
skips unchanged writes, waits for `DIEROK` after each change (54 us a Stop 2 wake on
average), writes `CCIE` once per alarm, and handles at the overflow
an alarm found already due there: alarms run at most 4.0 ms late on battery, none over 5 ms
in 26 min.

The driver also enables `CCIE` for any alarm due before the next overflow, as upstream
embassy `fb82051b5` does. Enabling it only for alarms under `0xC000` counts (1.5 s) ahead
leaves one in the last quarter of the next period to run an overflow late, up to 500 ms
(MEASURED: 381 ms).

If the backup domain does not show the LSE running at boot, the image starts it in bypass,
the RTC, and `LSESYSEN`, then waits for `LSESYSRDY`, before the HAL copies the domain
(`rtc::prepare`); with no LSE ready and routed the LPTIM4 time driver and LPTIM1 run from the LSI.
LPTIM4 counts the LSE only with `LSESYSEN` set (RM0456 11.4.7). **MEASURED** after a PMIC
hard reset, with an image that started the LSE and RTC but not `LSESYSEN` (0.3.1 and the
0.4 candidate): `RCC_BDCR` `0x0800A107` after `embassy_stm32::init`, LPTIM4's counter
still at 0, no timer ever fired, the screen stayed black, and the watchdog reset the watch
about 32 s later. 0.3.0 panicked on LPTIM4's unacknowledged `DIER` write instead. With the
image that sets `LSESYSEN` (MEASURED 2026-11-02, the same hold): `0x00002000` at entry,
`0x0800A987` after `prepare` and after init, LPTIM4 counting, the timers firing, and no
watchdog reset.

## What the image turns off

At boot ([`apps/standalone-boot/src/park.rs`](apps/standalone-boot/src/park.rs), `disk.rs` for `EMMC_EN` and `main` for the GNSS lines); **MEASURED** in place by the report, the current it saves not yet:

- **The eMMC.** The bootloader hands over with it powered and SDMMC1 clocked (about 3 mA,
  above). SDMMC1 is powered off and its clock gated, its six lines set to analog so the
  card cannot be back-powered through its I/O, and `EMMC_EN` (PD10) driven low.
  The image turns the card on only for a use, and off a few seconds after the last.
- **Every module but the display.** Held low: `BLE_RST_L` (PA8; left to
  `ble.rs`, "The Bluetooth module"), `GNSS_EN` (PG5) and
  `WAKE_HOST_TO_GNSS` (PD1), `SENSORBODY_RST_L` (PF13) and the body slot's CS (PG12),
  `ALTIMETER_EN` (PG0), `HAPTIC_RST_N` (PF2), `BUZZER_EN1/2` (PB9, PD5). Each is a
  core-board enable or a slot's active-low reset, so low is safe whatever module is fitted.
  The image raises PF2 only while a pattern plays or the console's probe runs ("Haptics"),
  and the GNSS lines only while a workout records a route or its page waits to start one.
  The BMI270 and BMM350 sit on the GNSS module's own supply whatever `GNSS_EN` says. When
  the slot's EEPROM names the expected module, the BMM350 gets a soft reset (`CMD` 0x7E = 0xB6)
  into suspend and the BMI270 is left counting steps.
- **The unused lines.** The slots' buses and interrupts, `BUZZER_PWM`, the touch lines, and
  the gauge's and USB switch's open-drain alerts: with the eMMC's six, 35 pins set
  to analog, no pull. I2C4's pair follows when the GNSS slot holds another module; with that module,
  `IMU_INT` (PA1) is an input with its pull-down, since the IMU drives it only while a raise is routed to it.
- **The backup SRAM's clock** (`BKPSRAMEN`), on at handover; the image keeps nothing there.
- **RTC alarm A**, disarmed in case an earlier image armed it; the alarm's task arms it again
  once the executor runs.
- **SRAM the image does not use**, powered down in the Stop modes through `PWR_CR2` and
  `PWR_CR4`: SRAM1 above the pages `.data` and `.bss` fill, SRAM2, SRAM3, SRAM4, SRAM5
  below its top page, and the DCACHE1, DMA2D and PKA RAMs. The linker's RAM is SRAM1's
  first nine pages; the stack shares SRAM5's top page with the loader's mailbox and the failure
  record. An update as long as the slot is staged in SRAM3 and then SRAM1's last three pages,
  kept through Stop only while a transfer holds them.
  The image first selects the SMPS (`REGSEL`, which a system reset clears) and keeps every
  SRAM on if `REGS` does not follow: on the LDO, a watchdog, `NRST` or BOR reset in Stop 2
  with any SRAM down can hold the part at tens of mA until a power-on (ES0553 2.2.10).

On battery ([`apps/standalone-boot/src/power.rs`](apps/standalone-boot/src/power.rs) and [`console.rs`](apps/standalone-boot/src/console.rs)), also not yet measured:

- **USB**, with its supplies (`USBPWREN`, `USBBOOSTEN`, `USV`), the 16 MHz crystal and
  PLL1, which only the USB PHY uses. The PMIC's input interrupt on `PWR_INT_L` brings them
  back when a cable returns.
- **`DAM_DETECT` (PB15)**, driven low: the debug path it enables is powered from VBUS, so on
  battery its 460 kΩ pull-down would only draw current.
- **The UART's queued output**, dropped: nobody can hear it.

What stays on is what the face needs: the panel and its light, the buttons, I2C1 to the
PMIC, gauge and USB-PD controller, the RTC and LPTIM1, LPTIM3 and LPTIM4 on the LSE, the IWDG, and SWD.
Beside it, I2C4 to the BMI270, whose accelerometer runs at 50 Hz in the datasheet's low-power
mode for the step counter; what that costs is not measured.

## Random number generator

[`nonce.rs`](apps/standalone-boot/src/nonce.rs) draws one number ahead of each workout's start. From
RM0456 48 and DS13543, none of it measured on the watch yet:

- `RNGSEL` resets to HSI48, the 48 MHz clock ST validated the generator with. HSI48 starts in
  2.5 us, 6 us at most, and draws 350 uA; nothing else here uses it. The generator does not run in
  Stop 2.
- Table 464's configuration C is `NISTC` 0, `RNG_CONFIG1` 0x0F, `RNG_CONFIG2` 0, `RNG_CONFIG3` 0xD,
  no divider, and 0xAAC7 in `RNG_HTCR`, whose reset value is another. Each counts only if written
  with `CONDRST` set. `RNG_CONFIG2` 1 is for low power: the oscillators then stop with `RNGEN`.
- By RM0456 48.5 the first number comes about 85 us after a reset at these clocks.
- A failed noise test sets `SEIS` and `RNG_DR` may then read 0; a failed clock sets `CEIS`. A reset
  clears both, so each draw begins with one.
- `RNGEN` goes off two of the generator's clocks before its clock does (RM0456 48.3.8). Between draws
  `RNGEN` in `RCC_AHB2ENR1` (bit 18) and `HSI48ON` in `RCC_CR` (bit 12) read 0 in `report`.

## Concept2 PM5 rowing recording on USB

Installs 703–704 (2026-12-12), local `workout/concept2` on the experimental settings base:
703 build `29e00032ec46-dirty`, image CRC `903F4FCE`, 506,304 bytes; 704 build
`0d726081ea48-dirty`, CRC `D29AE3E1`, 507,184 bytes; both kept (`state boot`).

The log remains bank 2 pages 198–255, ring 58. Channels `0x0003` add rowing to the existing
heart-rate byte: distance in centimetres (u32), speed in mm/s (u16), power in watts (u16)
and strokes/min (u8), ten bytes per second, with each field's all-ones value missing.
The initial 11 cardio activities were still listed. Their complete raw dump and FIT files
were saved with valid CRCs, then activities 16–23 marked archived. Rowing headroom rose
from 93 s to 28,707 s; the screen showed `7 h 58 min left`.

On 704 the owner used real Select presses to start activity 26, mark a lap, then hold
Select and confirm Stop. The screen read back `INDOOR ROWING` and `PM5 connected`, with
the strap's missing status kept off the rowing page. Activity 26 stopped at 89 s, with
89 samples and one lap marker. Its 1,682-byte FIT file passed CRC checks and an independent
fitparser decode: sport rowing / sub-sport indoor rowing, 89 records, 97 m total distance,
two FIT laps (the marked lap and the final one), maximum power 125 W. Records include
missing data, idle zeros, and moving speed, cadence and power. The owner reported about
35 seconds of rowing, with a lap after 17 seconds; the watch timer includes setup and rest.
The last completed sample had 97 m. The PM5 had reported 98.3 m just before watch Stop
and subsequently 104.3 m: the recorder does not append later updates to a stopped activity.

The final readback listed 12 activities (15–26), 26 stopped and unarchived, and 28,614 s
remaining (`7 h 56 min left`); the PM5 remained connected. The raw dump ended with 29,336
quad-words, CRC `A2391B9D`, ring 58, no recording. No battery, interval-workout, reconnect
or PM5-history-import claim follows from this run.


## Cardio/rowing choice and PM5 picker (2026-12-12/13)

Rowing install 705 (`8A554CCC`) recorded Cardio 27 and indoor rowing 28 through injected
watch-button start/lap/stop events with the PM5 connected. Both kinds exported with the
correct FIT sports; Cardio had no fresh HR and rowing was an idle six-second test.

Installs 706–708 integrate the current settings implementation, rebased on fetched
`origin/main` `f4c656a2`. Install 708, source `4996ce36`, build `f41072b2063b`, CRC
`4A95F91C`, 509,568 bytes, was kept (`state boot`). The watch-button test opened CHOOSE PM5
from Indoor rowing and automatically started Bluetooth when off. Install 707 had scanned
without displaying the picker; 708 fixes that navigation route, with a host regression.
The original rowing activity 26 still read back all 89 samples. Real PM5 advertisements
named `PM5 431337826 Row` and listed discovery UUID CE060000 in a separate scan response.
The final picker connection/recording check was completed on install 710 below.
The earlier real moving-row metrics and physical start/lap/stop are evidenced by 704 above.

Cardio and rowing use the same generic recorder/log, bank 2 pages 198–255, ring 58 and
free-space pool. A mixed Cardio/Rowing/Cardio remount/export test verifies this. Rowing's
larger frames change the estimate in hours, without reserving a separate storage area.
The settings format and its pages 196–197 are unchanged from the merged settings build.


## PM5 connection feedback and complete watch verification (2026-12-13)

Install 709 reinstalled the current build on fetched `origin/main` `f4c656a2`. Physical
selection exposed a UI gap: the watch still offered to connect while it was already
trying, so another Select could open a scan and interrupt the attempt. The PM5 eventually
connected, but no new activity was recorded during that first attempt.

Install 710, source `41b0f62a`, build `46a88216092f`, CRC `1D3C23B0`, 510,184 bytes,
was kept (`state boot`). The page now distinguishes unselected, connecting, connected
with fresh status, and failed. During connection it shows `Connecting PM5`, `please wait`
and `Back: keep going`; Select does not start or rescan. After failure Select retries the
selected PM5; while idle, holding Back opens the PM5 picker.

The owner selected the PM5 using physical watch buttons, woke the monitor, and live
status/pace/stroke notifications arrived. Physical Select started rowing activity 29,
marked one lap at watch elapsed 49 s, then hold/release/Select stopped it at 101 s. The
owner reported PM5 17 s / 54 m at the first segment and 31 s / 100 m at the end; final
received PM5 totals were 31.31 s / 100.2 m. Its 1,826-byte FIT passed CRC and independent
FIT decoding: indoor rowing, 100.2 m, two laps, 99 record messages and maximum power
169 W, with missing data omitted and idle speed/cadence/power zero. The log holds 101
sample frames; two all-missing frames yield no FIT record. The 101 s FIT timer is manual
watch elapsed time including pauses, distinct from PM5 active rowing time.

With the PM5 still linked, the owner switched to Cardio, started activity 30, marked a
lap at 10 s and stopped at 19 s. Its 343-byte FIT independently decoded as training /
cardio training with two laps. No HR strap was present, so it has no HR record messages.
Both activities exported from one shared 58-page log. After Cardio, re-exported rowing
29 was byte-identical; original rowing 26 was also byte-identical with its 89 samples.
Final button-event checks reached both sport screens, opened the PM5 picker with held
Back, returned without losing the PM5 link, and left Cardio idle with recording stopped.
Full workspace tests, workspace Clippy and embedded Clippy with/without BLE passed.
All checks were on USB; battery operation, automatic reconnect after an established-link
loss, intervals and persisted PM5 selection are not established by this run.
