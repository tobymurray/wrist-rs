//! The PMIC and the fuel gauge (`HARDWARE.md`, "Power and reset domain").

use core::cell::Cell;

use embassy_stm32::i2c::{Error, I2c, Master};
use embassy_stm32::mode::Async;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::mutex::Mutex as AsyncMutex;

use wrist_logic::maybe::Maybe;
use wrist_logic::power::max17262::{self, HIB_CFG};
use wrist_logic::power::{pca9420, Unit, GAUGE_RESTORE, GAUGE_SETTLE};

use crate::uart::Lines;

/// Blocking calls only before the first async transfer (`HARDWARE.md`, "Debug and boot").
pub type AsyncBus = I2c<'static, Async, Master>;

/// I2C1 once the executor runs, shared by its async users.
pub static BUS: AsyncMutex<CriticalSectionRawMutex, Maybe<AsyncBus>> = AsyncMutex::new(Maybe::Empty);

/// Before the executor starts, so nothing else holds the lock.
pub fn share(bus: AsyncBus) {
    if let Ok(mut shared) = BUS.try_lock() {
        *shared = Maybe::Full(bus);
    }
}

const PCA9420: u8 = wrist_board::i2c::PCA9420_PMIC;
const MAX17262: u8 = wrist_board::i2c::MAX17262_GAUGE;

/// `None` is a read that failed, or one a reading that isn't `full` skips.
#[derive(Clone, Copy, Default)]
pub struct Snapshot {
    pub dev_info: Option<u8>,
    pub top_cntl0: Option<u8>,
    pub top_cntl1: Option<u8>,
    pub top_cntl2: Option<u8>,
    pub top_cntl3: Option<u8>,
    pub chg_status0: Option<u8>,
    pub chg_status1: Option<u8>,
    pub chg_status2: Option<u8>,
    pub reg_status: Option<u8>,
    pub reset_monitor: Option<u8>,
    pub vcell_raw: Option<u16>,
    pub soc_raw: Option<u16>,
    pub temp_raw: Option<u16>,
    pub current_raw: Option<u16>,
    pub avg_current_raw: Option<u16>,
    pub tte_raw: Option<u16>,
    pub status2: Option<u16>,
    pub hib_cfg: Option<u16>,
    /// In 0.5 mAh.
    pub full_cap_raw: Option<u16>,
    pub design_cap_raw: Option<u16>,
    pub gauge_status: Option<u16>,
    /// [`DIAG`]'s, in its order.
    pub diag: [Option<u16>; DIAG.len()],
    /// Every register read, not only the reading's.
    pub full: bool,
}

/// The gauge's registers that say why its charge is what it is, read only for the full report.
const DIAG: [(&str, u8, Option<Unit>); 19] = [
    ("VFSOC", max17262::VFSOC, Some(Unit::Percent)),
    ("AvSOC", max17262::AV_SOC, Some(Unit::Percent)),
    ("MixSOC", max17262::MIX_SOC, Some(Unit::Percent)),
    ("FullSOCThr", max17262::FULL_SOC_THR, Some(Unit::Percent)),
    ("VFOCV", max17262::VFOCV, Some(Unit::Voltage)),
    ("RepCap", max17262::REP_CAP, Some(Unit::Capacity)),
    ("FullCapNom", max17262::FULL_CAP_NOM, Some(Unit::Capacity)),
    ("IChgTerm", max17262::ICHG_TERM, Some(Unit::Current)),
    ("COff", max17262::COFF, Some(Unit::Current)),
    ("Cycles", max17262::CYCLES, Some(Unit::Cycles)),
    ("FStat", max17262::FSTAT, None),
    ("LearnCfg", max17262::LEARN_CFG, None),
    ("MiscCfg", max17262::MISC_CFG, None),
    ("RComp0", max17262::RCOMP0, None),
    ("TempCo", max17262::TEMP_CO, None),
    ("CGain", max17262::CGAIN, None),
    ("ModelCfg", max17262::MODEL_CFG, None),
    ("Config", max17262::CONFIG, None),
    ("Config2", max17262::CONFIG2, None),
];

/// (chip, register, two bytes wide, read with every reading), in [`Snapshot`]'s order; the rest
/// only with the full report.
const READS: [(u8, u8, bool, bool); 21] = [
    (PCA9420, pca9420::DEV_INFO, false, false),
    (PCA9420, pca9420::TOP_CNTL0, false, false),
    (PCA9420, pca9420::TOP_CNTL1, false, false),
    (PCA9420, pca9420::TOP_CNTL2, false, false),
    (PCA9420, pca9420::TOP_CNTL3, false, false),
    (PCA9420, pca9420::CHG_STATUS_0, false, true),
    (PCA9420, pca9420::CHG_STATUS_1, false, true),
    (PCA9420, pca9420::REG_STATUS, false, true),
    (PCA9420, pca9420::RESET_MONITOR, false, false),
    (MAX17262, max17262::VCELL, true, true),
    (MAX17262, max17262::REP_SOC, true, true),
    (MAX17262, max17262::TEMP, true, true),
    (MAX17262, max17262::CURRENT, true, true),
    (MAX17262, max17262::AVG_CURRENT, true, true),
    (MAX17262, max17262::TTE, true, true),
    (MAX17262, max17262::STATUS2, true, true),
    (MAX17262, max17262::HIB_CFG, true, false),
    (MAX17262, max17262::FULL_CAP_REP, true, false),
    (MAX17262, max17262::DESIGN_CAP, true, false),
    (MAX17262, max17262::STATUS, true, true),
    (PCA9420, pca9420::CHG_STATUS_2, false, true),
];

impl Snapshot {
    /// A [`DIAG`] register, if this full reading read it.
    pub fn gauge(&self, reg: u8) -> Option<u16> {
        DIAG.iter().zip(self.diag).find(|((_, r, _), _)| *r == reg).and_then(|(_, v)| v)
    }
}

fn assemble(v: &[Option<u16>; READS.len()], diag: [Option<u16>; DIAG.len()], full: bool) -> Snapshot {
    let b = |i: usize| v[i].and_then(|x| u8::try_from(x).ok());
    Snapshot {
        dev_info: b(0),
        top_cntl0: b(1),
        top_cntl1: b(2),
        top_cntl2: b(3),
        top_cntl3: b(4),
        chg_status0: b(5),
        chg_status1: b(6),
        reg_status: b(7),
        reset_monitor: b(8),
        vcell_raw: v[9],
        soc_raw: v[10],
        temp_raw: v[11],
        current_raw: v[12],
        avg_current_raw: v[13],
        tte_raw: v[14],
        status2: v[15],
        hib_cfg: v[16],
        full_cap_raw: v[17],
        design_cap_raw: v[18],
        gauge_status: v[19],
        chg_status2: b(20),
        diag,
        full,
    }
}

fn value(b: [u8; 2], wide: bool) -> u16 {
    if wide {
        u16::from_le_bytes(b)
    } else {
        u16::from(b[0])
    }
}

pub fn snapshot_blocking(bus: &mut AsyncBus) -> Snapshot {
    let mut v = [None; READS.len()];
    for (slot, &(addr, reg, wide, _)) in v.iter_mut().zip(READS.iter()) {
        let mut b = [0u8; 2];
        let n = if wide { 2 } else { 1 };
        *slot = bus.blocking_write_read(addr, &[reg], &mut b[..n]).ok().map(|()| value(b, wide));
    }
    let mut diag = [None; DIAG.len()];
    for (slot, &(_, reg, _)) in diag.iter_mut().zip(DIAG.iter()) {
        let mut b = [0u8; 2];
        *slot = bus.blocking_write_read(MAX17262, &[reg], &mut b).ok().map(|()| u16::from_le_bytes(b));
    }
    assemble(&v, diag, true)
}

pub async fn snapshot(bus: &mut AsyncBus, full: bool) -> Snapshot {
    let mut v = [None; READS.len()];
    for (slot, &(addr, reg, wide, every)) in v.iter_mut().zip(READS.iter()) {
        if !full && !every {
            continue;
        }
        let mut b = [0u8; 2];
        let n = if wide { 2 } else { 1 };
        let r: Result<(), Error> = bus.write_read(addr, &[reg], &mut b[..n]).await;
        *slot = r.ok().map(|()| value(b, wide));
    }
    let mut diag = [None; DIAG.len()];
    if full {
        for (slot, &(_, reg, _)) in diag.iter_mut().zip(DIAG.iter()) {
            let mut b = [0u8; 2];
            *slot = bus.write_read(MAX17262, &[reg], &mut b).await.ok().map(|()| u16::from_le_bytes(b));
        }
    }
    let s = assemble(&v, diag, full);
    if full {
        let now = embassy_time::Instant::now().as_secs();
        LAST_FULL.lock(|l| l.set(Maybe::Full((now, s))));
    }
    s
}

/// The last full reading, and the uptime in seconds it was taken at.
static LAST_FULL: Mutex<CriticalSectionRawMutex, Cell<Maybe<(u64, Snapshot)>>> = Mutex::new(Cell::new(Maybe::Empty));

fn hex_or_dashes(uart: &mut Lines, v: Option<u8>) {
    match v {
        Some(b) => uart.write_hex8(b),
        None => uart.write_str("--"),
    }
}

fn write_hex16(uart: &mut Lines, v: Option<u16>) {
    match v {
        Some(c) => {
            let [hi, lo] = c.to_be_bytes();
            uart.write_hex8(hi);
            uart.write_hex8(lo);
        }
        None => uart.write_str("--"),
    }
}

/// Tenths of a percent, at most 1000.
#[must_use]
pub fn soc_tenths(raw: u16) -> u32 {
    (u32::from(raw) * 10 / 256).min(1000)
}

#[must_use]
pub fn soc_percent(raw: u16) -> u8 {
    u8::try_from(u32::from(raw) / 256).unwrap_or(100).min(100)
}

pub fn vcell_mv(raw: u16) -> u32 {
    u32::from(raw) * 625 / 8000
}

/// Positive into the battery.
pub fn current_ua(raw: u16) -> i32 {
    i32::from(raw.cast_signed()) * 625 / 4
}

fn write_ua(uart: &mut Lines, raw: Option<u16>) {
    match raw {
        Some(r) => {
            let ua = current_ua(r);
            if ua < 0 {
                uart.write_str("-");
            }
            uart.write_u32(ua.unsigned_abs());
            uart.write_str(" uA");
        }
        None => uart.write_str("--"),
    }
}

pub fn write_summary(uart: &mut Lines, s: &Snapshot) {
    uart.write_str("[pwr] ");
    match s.vcell_raw {
        Some(raw) => {
            uart.write_u32(vcell_mv(raw));
            uart.write_str(" mV");
        }
        None => uart.write_str("gauge --"),
    }
    if let Some(raw) = s.soc_raw {
        let tenths = soc_tenths(raw);
        uart.write_str("  soc ");
        uart.write_u32(tenths / 10);
        uart.write_str(".");
        uart.write_u32(tenths % 10);
        uart.write_str("%");
    }
    if let Some(raw) = s.temp_raw {
        let t = i32::from(raw.cast_signed());
        uart.write_str("  ");
        if t < 0 {
            uart.write_str("-");
        }
        uart.write_u32(t.unsigned_abs() / 256);
        uart.write_str(" C");
    }
    uart.write_str("  now ");
    write_ua(uart, s.current_raw);
    uart.write_str("  avg ");
    write_ua(uart, s.avg_current_raw);
    uart.write_str("  rails ");
    match s.reg_status {
        Some(r) => uart.write_str(if r & 0xF0 == 0xF0 {
            "all good"
        } else {
            "NOT ALL GOOD"
        }),
        None => uart.write_str("--"),
    }
    uart.write_str("  CHG_STATUS ");
    hex_or_dashes(uart, s.chg_status0);
    uart.write_str(" ");
    hex_or_dashes(uart, s.chg_status1);
    uart.write_str(" ");
    hex_or_dashes(uart, s.chg_status2);
    uart.write_str("  gauge ");
    uart.write_str(match s.status2 {
        Some(st) if wrist_logic::power::hibernating(st) => "hibernating",
        Some(_) => "active",
        None => "--",
    });
    uart.write_str(", Status2 ");
    write_hex16(uart, s.status2);
    if !s.full {
        return uart.write_line("");
    }
    uart.write_str(", HibCfg ");
    write_hex16(uart, s.hib_cfg);
    for (label, raw) in [(", full ", s.full_cap_raw), (" of ", s.design_cap_raw)] {
        uart.write_str(label);
        match raw {
            Some(r) => uart.write_u32(u32::from(r) / 2),
            None => uart.write_str("--"),
        }
    }
    uart.write_line(" mAh");
}

pub fn write_report(uart: &mut Lines, s: &Snapshot) {
    uart.write_line("-- power chips on I2C1 --");
    uart.write_str("PCA9420 DEV_INFO ");
    hex_or_dashes(uart, s.dev_info);
    uart.write_str("  TOP_CNTL0..3 ");
    for v in [s.top_cntl0, s.top_cntl1, s.top_cntl2, s.top_cntl3] {
        hex_or_dashes(uart, v);
        uart.write_str(" ");
    }
    uart.write_line("");
    if let Some(c0) = s.top_cntl0 {
        uart.write_str("  watchdog on expiry: ");
        uart.write_line(if c0 & (1 << 2) != 0 {
            "SYSRSTn + charging suspended"
        } else {
            "SYSRSTn, charging continues"
        });
    }
    if let Some(c1) = s.top_cntl1 {
        uart.write_str("  VIN UVLO ");
        uart.write_str(["2.9", "3.1", "3.3", "3.5"][usize::from(c1 & 3)]);
        uart.write_line(" V");
    }
    if let Some(c3) = s.top_cntl3 {
        uart.write_str("  ON long press ");
        uart.write_u32(4 * (1 + u32::from(c3 & 3)));
        uart.write_str(" s, mode ");
        uart.write_u32(u32::from(wrist_logic::power::i2c_mode(c3)));
        uart.write_line("");
    }
    if let Some(r) = s.reg_status {
        uart.write_str("  REG_STATUS ");
        uart.write_hex8(r);
        uart.write_str("  SW1 ");
        uart.write_str(if r & 0x80 != 0 { "ok" } else { "BAD" });
        uart.write_str("  SW2 ");
        uart.write_str(if r & 0x40 != 0 { "ok" } else { "BAD" });
        uart.write_str("  LDO1 ");
        uart.write_str(if r & 0x20 != 0 { "ok" } else { "BAD" });
        uart.write_str("  LDO2 ");
        uart.write_line(if r & 0x10 != 0 { "ok" } else { "BAD" });
    }
    if let Some(m) = s.reset_monitor {
        uart.write_str("  reset monitor 0x71 ");
        uart.write_hex8(m);
        uart.write_str(":");
        for (bit, name) in [
            (7, " ON-pin-high"),
            (4, " THM_SHDN_DONE"),
            (3, " SHIP_EXIT_DONE"),
            (2, " SW_RST_DONE"),
            (1, " WD_RST_DONE"),
            (0, " LONG_ON_DONE"),
        ] {
            if m & (1 << bit) != 0 {
                uart.write_str(name);
            }
        }
        uart.write_line("");
    }
}

fn write_hundredths(uart: &mut Lines, v: i32) {
    if v < 0 {
        uart.write_str("-");
    }
    let v = v.unsigned_abs();
    uart.write_u32(v / 100);
    uart.write_str(if v % 100 < 10 { ".0" } else { "." });
    uart.write_u32(v % 100);
}

fn yes_no(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "yes",
        Some(false) => "no",
        None => "--",
    }
}

/// [`DIAG`] from a full reading, raw and scaled, and what they decode to.
pub fn write_gauge(uart: &mut Lines, s: &Snapshot) {
    let reg = |r: u8| s.gauge(r);
    for (row, values) in DIAG.chunks(5).zip(s.diag.chunks(5)) {
        uart.write_str("[gauge]");
        for (&(label, _, unit), &v) in row.iter().zip(values) {
            uart.write_str("  ");
            uart.write_str(label);
            uart.write_str(" ");
            write_hex16(uart, v);
            if let (Some(unit), Some(v)) = (unit, v) {
                uart.write_str(" ");
                write_hundredths(uart, unit.hundredths(v));
                uart.write_str(" ");
                uart.write_str(unit.name());
            }
        }
        uart.write_line("");
    }
    uart.write_str("[gauge]  FStat:");
    match reg(max17262::FSTAT) {
        Some(f) => {
            let mut none = true;
            for name in wrist_logic::power::fstat_flags(f) {
                uart.write_str(" ");
                uart.write_str(name);
                none = false;
            }
            if none {
                uart.write_str(" none");
            }
        }
        None => uart.write_str(" --"),
    }
    uart.write_str("  Status2 FullDet ");
    uart.write_str(yes_no(s.status2.map(wrist_logic::power::full_detected)));
    uart.write_str(" Hib ");
    uart.write_str(yes_no(s.status2.map(wrist_logic::power::hibernating)));
    if let Some(l) = reg(max17262::LEARN_CFG) {
        uart.write_str("  learn stage ");
        uart.write_u32(u32::from(wrist_logic::power::learn_stage(l)));
    }
    if let Some(m) = reg(max17262::MISC_CFG) {
        uart.write_str("  FUS ");
        uart.write_u32(u32::from(wrist_logic::power::full_update_slope(m)));
        uart.write_str(" MR ");
        uart.write_u32(u32::from(wrist_logic::power::mixing_rate(m)));
    }
    uart.write_line("");
    uart.write_str("[gauge]  end of charge: VFSOC > FullSOCThr, Current and AvgCurrent in the IChgTerm band: ");
    match (reg(max17262::VFSOC), reg(max17262::FULL_SOC_THR), reg(max17262::ICHG_TERM), s.current_raw, s.avg_current_raw) {
        (Some(vf), Some(thr), Some(term), Some(i), Some(avg)) => {
            for (sep, met) in ["", ", ", ", "].into_iter().zip(wrist_logic::power::end_of_charge(vf, thr, term, i, avg)) {
                uart.write_str(sep);
                uart.write_str(yes_no(Some(met)));
            }
            uart.write_line("");
        }
        _ => uart.write_line("--"),
    }
}

/// The gauge's registers from the last full reading.
pub async fn write_last_gauge(uart: &mut Lines) {
    let Some((at, s)) = LAST_FULL.lock(|c| c.get()).get() else {
        return uart.write_line("[gauge] no full reading yet");
    };
    uart.write_str("[gauge] from the full reading ");
    uart.write_u32(u32::try_from(embassy_time::Instant::now().as_secs().saturating_sub(at)).unwrap_or(u32::MAX));
    uart.write_line(" s ago:");
    write_summary(uart, &s);
    uart.pace().await;
    write_gauge(uart, &s);
}

/// The gauge's `Status`, whose `POR` marks a reset, and the `DesignCap`, `IChgTerm`, `VEmpty`
/// and `ModelCfg` a reset loses (ADI UG6597, "EZ configuration").
const GAUGE_CONFIG: [u8; 5] = [max17262::STATUS, max17262::DESIGN_CAP, max17262::ICHG_TERM, max17262::V_EMPTY, max17262::MODEL_CFG];

/// Read once at boot, before [`restore_gauge_blocking`].
static GAUGE_AT_BOOT: Mutex<CriticalSectionRawMutex, Cell<[Option<u16>; 5]>> =
    Mutex::new(Cell::new([None; 5]));

pub fn read_gauge_config_blocking(bus: &mut AsyncBus) {
    let mut v = [None; 5];
    for (slot, reg) in v.iter_mut().zip(GAUGE_CONFIG) {
        let mut b = [0u8; 2];
        *slot = bus.blocking_write_read(MAX17262, &[reg], &mut b).ok().map(|()| u16::from_le_bytes(b));
    }
    GAUGE_AT_BOOT.lock(|g| g.set(v));
}

pub fn write_gauge_config(uart: &mut Lines) {
    uart.write_str("[gauge] at boot:");
    let labels = ["Status", "DesignCap", "IChgTerm", "VEmpty", "ModelCfg"];
    for (label, raw) in labels.iter().zip(GAUGE_AT_BOOT.lock(|c| c.get())) {
        uart.write_str(" ");
        uart.write_str(label);
        uart.write_str(" ");
        match raw {
            Some(c) => {
                let [hi, lo] = c.to_be_bytes();
                uart.write_hex8(hi);
                uart.write_hex8(lo);
            }
            None => uart.write_str("--"),
        }
    }
    uart.write_line("");
    uart.write_str("[gauge] reset or stale configuration: ");
    uart.write_line(match GAUGE_RESTORED.lock(|c| c.get()) {
        None => "not checked",
        Some(Ok(false)) => "none outstanding",
        Some(Ok(true)) => RESTORED,
        Some(Err(why)) => why,
    });
}

/// The last check: `None` before boot's, `Some(Ok(false))` with no reset to undo.
static GAUGE_RESTORED: Mutex<CriticalSectionRawMutex, Cell<Option<Result<bool, &'static str>>>> =
    Mutex::new(Cell::new(None));

struct BlockingGauge<'a>(&'a mut AsyncBus);

/// Blocking: only before the first awaited transfer.
impl wrist_logic::power::GaugeBus for BlockingGauge<'_> {
    fn read(&mut self, reg: u8) -> impl core::future::Future<Output = Option<u16>> {
        let mut b = [0u8; 2];
        core::future::ready(self.0.blocking_write_read(MAX17262, &[reg], &mut b).ok().map(|()| u16::from_le_bytes(b)))
    }
    fn write(&mut self, reg: u8, value: u16) -> impl core::future::Future<Output = bool> {
        let [lo, hi] = value.to_le_bytes();
        core::future::ready(self.0.blocking_write(MAX17262, &[reg, lo, hi]).is_ok())
    }
    fn wait_ms(&mut self, ms: u32) -> impl core::future::Future<Output = ()> {
        embassy_time::block_for(embassy_time::Duration::from_millis(u64::from(ms)));
        core::future::ready(())
    }
}

struct Gauge<'a>(&'a mut AsyncBus);

impl wrist_logic::power::GaugeBus for Gauge<'_> {
    async fn read(&mut self, reg: u8) -> Option<u16> {
        let mut b = [0u8; 2];
        self.0.write_read(MAX17262, &[reg], &mut b).await.ok().map(|()| u16::from_le_bytes(b))
    }
    async fn write(&mut self, reg: u8, value: u16) -> bool {
        let [lo, hi] = value.to_le_bytes();
        self.0.write(MAX17262, &[reg, lo, hi]).await.is_ok()
    }
    async fn wait_ms(&mut self, ms: u32) {
        embassy_time::Timer::after_millis(u64::from(ms)).await;
    }
}

/// At boot, after [`read_gauge_config_blocking`]: the gauge configured again if it has been
/// reset, or else [`wrist_logic::power::GAUGE_SETTLE`] if it needs it.
pub fn restore_gauge_blocking(bus: &mut AsyncBus) -> Result<bool, &'static str> {
    let outcome = match GAUGE_AT_BOOT.lock(|c| c.get()) {
        [None, ..] => Err("Status unread"),
        [Some(status), design_cap, _, v_empty, _]
            if wrist_logic::power::gauge_reset(status)
                || matches!((design_cap, v_empty), (Some(d), Some(v)) if wrist_logic::power::gauge_model_differs(d, v)) =>
        {
            embassy_futures::block_on(wrist_logic::power::configure_gauge(&mut BlockingGauge(bus), &GAUGE_RESTORE)).map(|()| true)
        }
        [_, _, ichg_term, ..] => {
            let mut b = [0u8; 2];
            let hib_cfg = bus.blocking_write_read(MAX17262, &[HIB_CFG], &mut b).ok().map(|()| u16::from_le_bytes(b));
            match (hib_cfg, ichg_term) {
                (Some(h), Some(t)) if !wrist_logic::power::gauge_unsettled(h, t) => Ok(false),
                _ => embassy_futures::block_on(wrist_logic::power::configure_gauge(&mut BlockingGauge(bus), &GAUGE_SETTLE))
                    .map(|()| false),
            }
        }
    };
    GAUGE_RESTORED.lock(|r| r.set(Some(outcome)));
    outcome
}

/// With each reading: a gauge reset while the MCU ran on USB, or one boot could not read.
pub async fn restore_gauge(bus: &mut AsyncBus, status: Option<u16>) {
    let Some(status) = status else { return };
    let outcome = if wrist_logic::power::gauge_reset(status) {
        wrist_logic::power::configure_gauge(&mut Gauge(bus), &GAUGE_RESTORE).await.map(|()| true)
    } else if matches!(GAUGE_RESTORED.lock(|c| c.get()), Some(Err(_))) {
        Ok(false)
    } else {
        return;
    };
    GAUGE_RESTORED.lock(|r| r.set(Some(outcome)));
}

/// With a full reading: [`wrist_logic::power::GAUGE_SETTLE`] again if something, the stock
/// firmware or an older image, set `HibCfg` or `IChgTerm` otherwise.
pub async fn keep_gauge_settled(uart: &mut Lines, bus: &mut AsyncBus, s: &Snapshot) {
    let (Some(hib_cfg), Some(ichg_term)) = (s.hib_cfg, s.gauge(max17262::ICHG_TERM)) else { return };
    if !wrist_logic::power::gauge_unsettled(hib_cfg, ichg_term) {
        return;
    }
    let ok = wrist_logic::power::configure_gauge(&mut Gauge(bus), &GAUGE_SETTLE).await.is_ok();
    for (label, v) in [("[gauge] HibCfg ", hib_cfg), (" IChgTerm ", ichg_term)] {
        uart.write_str(label);
        let [hi, lo] = v.to_be_bytes();
        uart.write_hex8(hi);
        uart.write_hex8(lo);
    }
    uart.write_line(if ok { " found; awake and 5.0 mA written" } else { " found; not written" });
}

pub const RESTORED: &str = "awake, 220 mAh, 5.0 mA end of charge and 3.30 V empty written";

/// The PCA9420's four mode settings, `MODECFG_0_0` to `MODECFG_3_3`, in one read.
pub type Modes = [u8; 16];

/// Read once at boot: nothing writes them while the image runs.
static MODES: Mutex<CriticalSectionRawMutex, Cell<Option<Modes>>> = Mutex::new(Cell::new(None));

pub fn read_modes_blocking(bus: &mut AsyncBus) {
    let mut regs = [0u8; 16];
    let read = bus.blocking_write_read(PCA9420, &[wrist_logic::power::MODECFG_BASE], &mut regs).ok().map(|()| regs);
    MODES.lock(|m| m.set(read));
}

/// Each mode's rails as read at boot, marking the one in force when `TOP_CNTL3` chooses it.
pub fn write_rails(uart: &mut Lines, top_cntl3: Option<u8>) {
    let Some(regs) = MODES.lock(|c| c.get()) else {
        return uart.write_line("  MODECFG: no answer at boot");
    };
    for (mode, r) in regs.as_chunks::<4>().0.iter().enumerate() {
        let rails = wrist_logic::power::Rails::decode(*r);
        let mode = u8::try_from(mode).unwrap_or(0);
        uart.write_str("  mode ");
        uart.write_u32(u32::from(mode));
        uart.write_str(if top_cntl3.map(wrist_logic::power::i2c_mode) == Some(mode) { "*" } else { " " });
        for b in r {
            uart.write_str(" ");
            uart.write_hex8(*b);
        }
        for (name, mv, on) in [
            (" SW1 ", rails.sw1_mv, rails.enabled[0]),
            (" SW2 ", rails.sw2_mv, rails.enabled[1]),
            (" LDO1 ", rails.ldo1_mv, rails.enabled[2]),
            (" LDO2 ", rails.ldo2_mv, rails.enabled[3]),
        ] {
            uart.write_str(name);
            uart.write_u32(u32::from(mv));
            uart.write_str(if on { "mV" } else { "mV(off)" });
        }
        if rails.by_pin {
            uart.write_str(" by-pin");
        }
        if rails.ship {
            uart.write_str(" SHIP");
        }
        if let Some(s) = rails.watchdog_s {
            uart.write_str(" wd ");
            uart.write_u32(u32::from(s));
            uart.write_str("s");
        }
        uart.write_line("");
    }
}
