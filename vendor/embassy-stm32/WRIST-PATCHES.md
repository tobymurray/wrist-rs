# Local patches to embassy-stm32

Upstream: https://github.com/embassy-rs/embassy/tree/5d6862bcc2b428c63ebfbea0dd0fc40eff5cf64f/embassy-stm32
License: MIT OR Apache-2.0 (included).

Sibling path dependencies are removed; the app and the loader pin Embassy's other crates to the same
revision. Remove this copy once upstream has all of these, or equivalents:

- **MSIS range after Stop (U5).** RM0456 (`MSISRANGE`): a Stop exit lowers an MSIS above
  24 MHz to 24 MHz. Upstream's `StopRestore` does not write the range back, so a 48 MHz core
  would run at 24 MHz after its first Stop while `rcc::clocks` still said 48. It is saved and
  written back here, once the voltage range that allows it is.
- **LPTIM4 time driver (U5).** Upstream's `time-driver-lptim4` does not build on U5, whose
  LPTIM4 has the basic register block, which `SealedInstance::regs` does not cover; the
  driver uses `pac::LPTIM4` directly, and enables LPTIM4 in Stop (`SRDAMR`, `APB3SMENR`).
- **LSI time base.** The LSI's 32 kHz is counted as 32768 Hz (2.3 % slow), for when the LSE is
  not running; upstream panics on it at this tick rate.
- **LPTIM compare (U5).** As upstream, `CMPOK` is cleared before `CCR` is written; here the
  wait for the write's own `CMPOK` is also bounded, and a `CCR` that already holds the value
  is not written again, since no write is left unacknowledged.
- **LPTIM `DIER` writes (U5, WBA, U3).** As upstream
  ([#7417](https://github.com/embassy-rs/embassy/pull/7417)), each change waits for
  `DIEROK` and an unchanged value is not written; here the wait is bounded in time rather
  than in polls, and counted. Entering Stop 2 with a `CCIE` enable unacknowledged loses the
  compare wakeup, and the alarm runs one 2 s period late, so `set_alarm` writes `CCIE` once,
  to its final value, where upstream clears it and sets it again on a retry. A `DIEROK` or
  `CMPOK` not seen within 2 ms, against at most 215 us measured, does not stop the driver:
  the write is made once more and, if still unacknowledged, left to the overflow, whose
  `next_period` (upstream) handles an alarm already due, including one whose flag enabling
  `CCIE` cleared (ES0553 2.12.3).
- **Time driver counters.** `low_power::time_driver_stats::snapshot()` returns the `DIER`
  and compare waits, the compare writes skipped, Stop entries with a write unacknowledged,
  the waits that timed out, with the registers at the last, and the last late alarms.
- **Stop 2 on U5.** Upstream holds the chip to Stop 1 while I2C1, SPI1, the USARTs, GPDMA1 and
  others are merely enabled. Here only a peripheral that needs Sleep holds it, since U5
  retains peripheral registers in Stop 2
  ([AN5371](https://www.st.com/resource/en/application_note/an5371-migration-from-stm32l5-series-to-stm32u5-series-microcontrollers-stmicroelectronics.pdf),
  [AN5652](https://www.st.com/resource/en/application_note/an5652-how-to-optimize-power-consumption-on-stm32u5-mcus-stmicroelectronics.pdf)).
  Operation and DMA guards are unchanged, so a driver whose operation spans an await
  must hold its guard.
- **Stop observer.** `low_power::set_stop_observer(fn(StopEvent))` reports each Stop entry
  and each exit `PWR.SR.STOPF` confirms, with `PWR.CR1.LPMS`; the clocks' restore after it;
  and each wait in Sleep when no Stop mode is allowed, with the Stop refcounts, and its end.
- **`rcc::reconfigure(config, &mut rcc)`** applies `config`, and every Stop exit restores it,
  without `rcc::reinit`'s reset of the time driver.
  **`rcc::leave_hse_and_plls_off_after_stop(&mut rcc)`** drops the HSE and the PLLs from what a
  Stop exit restores.
- **Erase read-back (flash v4).** `start_erase` reads `CR` back and panics unless it holds
  the page and bank asked for, before it sets `STRT`, so a lost bank select cannot erase
  the same page of the other bank.
- **OTG_HS HCLK stays on in suspend.** Upstream gates it (`PCGCCTL.GATEHCLK`) once the bus goes
  quiet, as it does at an unplug, but an endpoint can still be written then, and on U5 that
  access never completes: the core hangs until the watchdog (measured). The PHY clock is still
  stopped, which is harmless.
- **ECC NMI.** Upstream defines `NonMaskableInt` for its flash driver's double ECC errors. The
  app has its own, for its own reads and its crash record, so the HAL has
  `flash::nmi_handled()` for it and the loader's to call instead.

## Merged upstream

Local patches that upstream now has, in the revision above:

- **Interrupt flags cleared as read**
  ([#7409](https://github.com/embassy-rs/embassy/pull/7409)): an overflow arriving during
  the handler is no longer cleared unseen.
- **LPTIM counter snapshot** ([#7408](https://github.com/embassy-rs/embassy/pull/7408)):
  `now()` samples the pending overflow on both sides of the counter read and retries if it
  changed, so an overflow between the reads no longer puts the time a period ahead.
- **`DIEROK` between `DIER` writes**
  ([#7417](https://github.com/embassy-rs/embassy/pull/7417)), refined above.
- **`embassy-usb-synopsys-otg` reinitialization**
  ([#7381](https://github.com/embassy-rs/embassy/pull/7381)): `Driver::new` clears the
  endpoint allocations, enabled flags and pending setup a previous driver left in the shared
  `State`, so that crate is no longer vendored. Upstream clears the OUT receive state on each
  bus reset, and a dropped read clears its transfer.
- **Backup SRAM clock** ([#7503](https://github.com/embassy-rs/embassy/pull/7503)):
  `BKPSRAMEN` is set by `BackupMemory::new`, not by every clock initialisation.
- **Bounded `CMPOK` wait** ([#7532](https://github.com/embassy-rs/embassy/pull/7532)), refined above.
