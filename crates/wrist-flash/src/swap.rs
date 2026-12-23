//! What the loader does about flash with an uncorrectable ECC error, which would otherwise stop
//! every boot at the same read.

use embedded_storage::nor_flash::{
    ErrorType, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

use crate::layout::bank1;
use crate::plan::{PAGE_SIZE_U32, QUADWORD};

const QUAD: u32 = 16;
const _: () = assert!(QUAD as usize == QUADWORD);

/// embassy-boot's, private there.
const SWAP_MAGIC: u8 = 0xF0;
const REVERT_MAGIC: u8 = 0xC0;
const ERASED: u8 = 0xFF;

/// The HAL's kind for an ECC error.
fn unreadable(e: &impl NorFlashError) -> bool {
    e.kind() == NorFlashErrorKind::Other
}

/// embassy-boot's records: two a page for the swap, then as many for the revert.
const STEPS: u32 = bank1::ACTIVE.len() as u32 * 2;
const REVERTED: u32 = 2 * STEPS;

/// embassy-boot's state partition, whose unreadable words read as zeros: a step's record is written
/// only once the step is done, and without its magic a state asks for no copy.
pub struct StateWords<F> {
    flash: F,
    progress_valid: Option<bool>,
}

impl<F: NorFlash> StateWords<F> {
    pub const fn new(flash: F) -> Self {
        Self { flash, progress_valid: None }
    }

    fn done(&mut self, step: u32) -> Result<bool, F::Error> {
        let mut record = [0; QUADWORD];
        self.read((2 + step) * QUAD, &mut record)?;
        Ok(!record.contains(&ERASED))
    }

    /// The steps done when active holds a whole image, and `None` part-way through a copy.
    fn between_copies(&mut self) -> Result<Option<u32>, F::Error> {
        // Both, so a first record lost to a cut does not begin the swap again over later ones.
        Ok(if !self.done(0)? && !self.done(1)? {
            Some(0)
        } else if self.done(REVERTED - 1)? {
            Some(REVERTED)
        } else if self.done(STEPS - 1)? && !self.done(STEPS)? {
            Some(STEPS)
        } else {
            None
        })
    }

    /// Of a state with the swap's magic, and decided once a boot: a cut while the application
    /// invalidated the progress may leave a word that reads one way and then the other, and a copy
    /// once begun has to end.
    fn progress_valid(&mut self) -> Result<bool, F::Error> {
        if let Some(valid) = self.progress_valid {
            return Ok(valid);
        }
        let valid = self.between_copies()?.is_none() || {
            let mut progress = [0; QUADWORD];
            self.read_or_zeros(QUAD, &mut progress)?;
            progress == [ERASED; QUADWORD]
        };
        self.progress_valid = Some(valid);
        Ok(valid)
    }

    fn read_or_zeros(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), F::Error> {
        match self.flash.read(offset, bytes) {
            Err(e) if unreadable(&e) => {
                bytes.fill(0);
                // So a word that only just fails does not read otherwise later; it may not take
                // (RM0456 7.3.12).
                let _ = self.flash.write(offset, bytes);
                Ok(())
            }
            read => read,
        }
    }
}

impl<F: NorFlash> ErrorType for StateWords<F> {
    type Error = F::Error;
}

impl<F: NorFlash> ReadNorFlash for StateWords<F> {
    const READ_SIZE: usize = F::READ_SIZE;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), F::Error> {
        if offset == QUAD {
            bytes.fill(if self.progress_valid()? { ERASED } else { 0 });
            return Ok(());
        }
        self.read_or_zeros(offset, bytes)
    }

    fn capacity(&self) -> usize {
        self.flash.capacity()
    }
}

impl<F: NorFlash> NorFlash for StateWords<F> {
    const WRITE_SIZE: usize = F::WRITE_SIZE;
    const ERASE_SIZE: usize = F::ERASE_SIZE;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), F::Error> {
        self.flash.erase(from, to)
    }

    /// The magic and the progress are zeroed only ahead of an erase, so a failure is passed over: a
    /// revert interrupted at its end zeroes them again, a `PROGERR` (RM0456 7.3.9).
    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), F::Error> {
        let written = self.flash.write(offset, bytes);
        if offset <= QUAD && *bytes == [0; QUADWORD] { Ok(()) } else { written }
    }
}

/// The active slot, only ever read to move its image out of the way: an unreadable quad-word
/// reads as erased, which faults if it is run.
pub struct Outgoing<F>(pub F);

impl<F: NorFlash> ErrorType for Outgoing<F> {
    type Error = F::Error;
}

impl<F: NorFlash> ReadNorFlash for Outgoing<F> {
    const READ_SIZE: usize = F::READ_SIZE;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), F::Error> {
        match self.0.read(offset, bytes) {
            Err(e) if unreadable(&e) => {}
            read => return read,
        }
        for (at, quad) in (offset..).step_by(QUADWORD).zip(bytes.chunks_mut(QUADWORD)) {
            match self.0.read(at, quad) {
                Err(e) if unreadable(&e) => quad.fill(ERASED),
                read => read?,
            }
        }
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.0.capacity()
    }
}

impl<F: NorFlash> NorFlash for Outgoing<F> {
    const WRITE_SIZE: usize = F::WRITE_SIZE;
    const ERASE_SIZE: usize = F::ERASE_SIZE;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), F::Error> {
        self.0.erase(from, to)
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), F::Error> {
        self.0.write(offset, bytes)
    }
}

/// Readies the state for embassy-boot's `prepare_boot`, which is to run next: a swap or a revert not
/// yet begun is called off, keeping the active image, if dfu's cannot all be read, any other swap
/// not yet begun has its state rewritten, and a state the application could not read is erased.
///
/// # Errors
/// The flash's, but for an unreadable word of dfu.
pub fn call_off_unreadable<D: NorFlash, S: NorFlash>(
    dfu: &mut D,
    state: &mut StateWords<S>,
) -> Result<(), S::Error> {
    let mut magic = [0; QUADWORD];
    state.read(0, &mut magic)?;
    if magic != [SWAP_MAGIC; QUADWORD] {
        let readable = state.flash.read(0, &mut [0; 2 * QUADWORD]).is_ok();
        return if readable { Ok(()) } else { state.erase(0, PAGE_SIZE_U32) };
    }
    if !state.progress_valid()? {
        return Ok(());
    }
    let from = match state.between_copies()? {
        Some(0) => 0,
        Some(STEPS) => PAGE_SIZE_U32,
        _ => return Ok(()),
    };
    let mut buf = [0; 2048];
    let image = STEPS / 2 * PAGE_SIZE_U32;
    let readable = (from..from + image).step_by(buf.len()).all(|at| dfu.read(at, &mut buf).is_ok());
    if readable && from != 0 {
        return Ok(());
    }
    // In embassy-boot's order, so a reset at any point leaves nothing to copy.
    state.write(QUAD, &[0; QUADWORD])?;
    state.write(0, &[0; QUADWORD])?;
    state.erase(0, PAGE_SIZE_U32)?;
    match (from, readable) {
        // Written anew: a magic whose write was cut may read as the swap's now and not part-way.
        (0, true) => state.write(0, &[SWAP_MAGIC; QUADWORD]),
        // An update called off is reported as one that was reverted.
        (0, false) => state.write(0, &[REVERT_MAGIC; QUADWORD]),
        _ => Ok(()),
    }
}
