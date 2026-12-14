//! ChaN's FatFs R0.15 on the host, over an in-memory disk image: the code the UNA watch's
//! stock firmware formats and mounts its exFAT volumes with, as a test oracle.
//!
//! FatFs keeps its state in statics, so one [`FatFs`] exists at a time: making one waits for
//! any other, in any test thread, to be dropped.

#![allow(
    clippy::missing_panics_doc,
    reason = "a test oracle: a bad slot or path is the test's bug"
)]

use std::ffi::{c_char, c_int, c_uint, c_void, CString};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// A FatFs result code other than `FR_OK`, or 100 for a write the volume had no room for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fr(pub i32);

/// `FA_READ`.
pub const READ: u8 = 0x01;
/// `FA_WRITE`.
pub const WRITE: u8 = 0x02;
/// `FA_CREATE_ALWAYS`.
pub const CREATE_ALWAYS: u8 = 0x08;
/// `FA_OPEN_APPEND`.
pub const OPEN_APPEND: u8 = 0x30;

extern "C" {
    fn oracle_format(partitioned: c_int, au: u32) -> c_int;
    fn oracle_partition(pt: c_int);
    fn oracle_mount() -> c_int;
    fn oracle_unmount() -> c_int;
    fn oracle_mkdir(path: *const c_char) -> c_int;
    fn oracle_unlink(path: *const c_char) -> c_int;
    fn oracle_rename(from: *const c_char, to: *const c_char) -> c_int;
    fn oracle_setlabel(label: *const c_char) -> c_int;
    fn oracle_open(slot: c_int, path: *const c_char, mode: u8) -> c_int;
    fn oracle_close(slot: c_int) -> c_int;
    fn oracle_expand(slot: c_int, len: u64) -> c_int;
    fn oracle_write(slot: c_int, data: *const c_void, len: c_uint) -> c_int;
    fn oracle_read(slot: c_int, data: *mut c_void, len: c_uint, done: *mut c_uint) -> c_int;
}

static ORACLE: Mutex<()> = Mutex::new(());
static DISK: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn disk() -> MutexGuard<'static, Vec<u8>> {
    DISK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fr(code: c_int) -> Result<(), Fr> {
    if code == 0 {
        Ok(())
    } else {
        Err(Fr(code))
    }
}

fn c(s: &str) -> CString {
    CString::new(s).expect("no NUL in a test path")
}

/// FatFs with a disk image of its own.
pub struct FatFs {
    _only: MutexGuard<'static, ()>,
}

impl FatFs {
    /// FatFs over a zeroed image of `sectors` 512-byte sectors.
    #[must_use]
    pub fn blank(sectors: usize) -> Self {
        Self::with_image(vec![0; sectors * 512])
    }

    /// FatFs over `image`.
    #[must_use]
    pub fn with_image(image: Vec<u8>) -> Self {
        let only = ORACLE.lock().unwrap_or_else(PoisonError::into_inner);
        *disk() = image;
        // SAFETY: no FatFs call is running: this thread holds the oracle.
        unsafe { oracle_partition(1) };
        FatFs { _only: only }
    }

    /// Formats the image: with `partitioned`, `f_fdisk` makes an MBR with one
    /// partition over the disk and `f_mkfs` formats it; without, the volume starts at sector 0.
    /// `au` is the cluster size in bytes.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn format(&mut self, partitioned: bool, au: u32) -> Result<(), Fr> {
        // SAFETY: as for every call here, this thread holds the oracle.
        fr(unsafe { oracle_format(c_int::from(partitioned), au) })
    }

    /// Which partition volume 0 is: 1 to 4, or 0 for a volume at sector 0 or the first
    /// partition found.
    pub fn partition(&mut self, pt: u8) {
        // SAFETY: as above.
        unsafe { oracle_partition(c_int::from(pt)) }
    }

    /// `f_mount`, at once.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn mount(&mut self) -> Result<(), Fr> {
        // SAFETY: as above.
        fr(unsafe { oracle_mount() })
    }

    /// `f_unmount`.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn unmount(&mut self) -> Result<(), Fr> {
        // SAFETY: as above.
        fr(unsafe { oracle_unmount() })
    }

    /// `f_mkdir`.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn mkdir(&mut self, path: &str) -> Result<(), Fr> {
        let p = c(path);
        // SAFETY: as above, and `p` outlives the call.
        fr(unsafe { oracle_mkdir(p.as_ptr()) })
    }

    /// `f_unlink`.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn unlink(&mut self, path: &str) -> Result<(), Fr> {
        let p = c(path);
        // SAFETY: as above.
        fr(unsafe { oracle_unlink(p.as_ptr()) })
    }

    /// `f_rename`: a new name, a new folder, or both.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), Fr> {
        let (f, t) = (c(from), c(to));
        // SAFETY: as above.
        fr(unsafe { oracle_rename(f.as_ptr(), t.as_ptr()) })
    }

    /// `f_setlabel`.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn set_label(&mut self, label: &str) -> Result<(), Fr> {
        let l = c(label);
        // SAFETY: as above.
        fr(unsafe { oracle_setlabel(l.as_ptr()) })
    }

    /// `f_open` into one of four slots.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn open(&mut self, slot: u8, path: &str, mode: u8) -> Result<(), Fr> {
        assert!(slot < 4);
        let p = c(path);
        // SAFETY: as above, and the slot is one of the four.
        fr(unsafe { oracle_open(c_int::from(slot), p.as_ptr(), mode) })
    }

    /// `f_write` to an open slot.
    ///
    /// # Errors
    ///
    /// FatFs's result, or `Fr(100)` if the volume filled.
    pub fn write(&mut self, slot: u8, data: &[u8]) -> Result<(), Fr> {
        assert!(slot < 4);
        let len = c_uint::try_from(data.len()).expect("a test write fits 32 bits");
        // SAFETY: as above; FatFs reads `len` bytes of `data`.
        fr(unsafe { oracle_write(c_int::from(slot), data.as_ptr().cast(), len) })
    }

    /// `f_read` from an open slot.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn read(&mut self, slot: u8, buf: &mut [u8]) -> Result<usize, Fr> {
        assert!(slot < 4);
        let len = c_uint::try_from(buf.len()).expect("a test read fits 32 bits");
        let mut done: c_uint = 0;
        // SAFETY: as above; FatFs writes at most `len` bytes into `buf`.
        fr(unsafe { oracle_read(c_int::from(slot), buf.as_mut_ptr().cast(), len, &raw mut done) })?;
        Ok(done as usize)
    }

    /// `f_expand` with `opt` 1: allocates `len` bytes as one run to an open, empty file.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn expand(&mut self, slot: u8, len: u64) -> Result<(), Fr> {
        assert!(slot < 4);
        // SAFETY: as above.
        fr(unsafe { oracle_expand(c_int::from(slot), len) })
    }

    /// `f_close`.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn close(&mut self, slot: u8) -> Result<(), Fr> {
        assert!(slot < 4);
        // SAFETY: as above.
        fr(unsafe { oracle_close(c_int::from(slot)) })
    }

    /// Writes a whole file as a PC would: create, write, close.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), Fr> {
        self.open(0, path, CREATE_ALWAYS | WRITE)?;
        self.write(0, data)?;
        self.close(0)
    }

    /// Reads a whole file of at most `max` bytes.
    ///
    /// # Errors
    ///
    /// FatFs's result.
    pub fn read_file(&mut self, path: &str, max: usize) -> Result<Vec<u8>, Fr> {
        self.open(0, path, READ)?;
        let mut buf = vec![0; max];
        let n = self.read(0, &mut buf)?;
        buf.truncate(n);
        self.close(0)?;
        Ok(buf)
    }

    /// A copy of the image as it stands.
    #[must_use]
    pub fn image(&self) -> Vec<u8> {
        disk().clone()
    }

    /// Replaces the image, as a card swapped under a mounted FatFs would be.
    pub fn set_image(&mut self, image: Vec<u8>) {
        *disk() = image;
    }
}

// FatFs's disk functions, over the image. Drive 0 only.

const RES_OK: c_int = 0;
const RES_ERROR: c_int = 1;
const RES_PARERR: c_int = 4;

#[unsafe(no_mangle)]
extern "C" fn disk_status(_pdrv: u8) -> u8 {
    0
}

#[unsafe(no_mangle)]
extern "C" fn disk_initialize(_pdrv: u8) -> u8 {
    0
}

fn range(sector: u32, count: c_uint, len: usize) -> Option<std::ops::Range<usize>> {
    let start = usize::try_from(sector).ok()?.checked_mul(512)?;
    let end = start.checked_add(usize::try_from(count).ok()?.checked_mul(512)?)?;
    (end <= len).then_some(start..end)
}

/// # Safety
///
/// FatFs passes a buffer of `count` sectors.
#[unsafe(no_mangle)]
unsafe extern "C" fn disk_read(_pdrv: u8, buff: *mut u8, sector: u32, count: c_uint) -> c_int {
    let d = disk();
    let Some(r) = range(sector, count, d.len()) else { return RES_ERROR };
    // SAFETY: FatFs's buffer holds `count` sectors, the length of `r`.
    unsafe { std::ptr::copy_nonoverlapping(d[r.clone()].as_ptr(), buff, r.len()) };
    RES_OK
}

/// # Safety
///
/// FatFs passes a buffer of `count` sectors.
#[unsafe(no_mangle)]
unsafe extern "C" fn disk_write(_pdrv: u8, buff: *const u8, sector: u32, count: c_uint) -> c_int {
    let mut d = disk();
    let Some(r) = range(sector, count, d.len()) else { return RES_ERROR };
    // SAFETY: as for the read.
    unsafe { std::ptr::copy_nonoverlapping(buff, d[r.clone()].as_mut_ptr(), r.len()) };
    RES_OK
}

/// # Safety
///
/// FatFs passes a buffer suited to `cmd`.
#[unsafe(no_mangle)]
unsafe extern "C" fn disk_ioctl(_pdrv: u8, cmd: u8, buff: *mut c_void) -> c_int {
    match cmd {
        // CTRL_SYNC
        0 => RES_OK,
        // GET_SECTOR_COUNT, an LBA_t: 32 bits here
        1 => {
            let n = u32::try_from(disk().len() / 512).unwrap_or(u32::MAX);
            // SAFETY: FatFs passes an LBA_t.
            unsafe { buff.cast::<u32>().write_unaligned(n) };
            RES_OK
        }
        // GET_BLOCK_SIZE, in sectors
        3 => {
            // SAFETY: FatFs passes a DWORD.
            unsafe { buff.cast::<u32>().write_unaligned(1) };
            RES_OK
        }
        _ => RES_PARERR,
    }
}
