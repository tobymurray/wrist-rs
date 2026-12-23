//! What the loader does about flash with an uncorrectable ECC error, which would otherwise stop
//! every boot at the same read.

use embedded_storage::nor_flash::{
    ErrorType, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

use crate::plan::{PAGE_SIZE, PAGE_SIZE_U32, QUADWORD};

const QUAD: u32 = 16;
const _: () = assert!(QUAD as usize == QUADWORD);

/// embassy-boot's, private there.
const SWAP_MAGIC: u8 = 0xF0;
const REVERT_MAGIC: u8 = 0xC0;
const ERASED: u8 = 0xFF;

/// The HAL's kind for an ECC error, the only other one a read has.
fn unreadable(e: &impl NorFlashError) -> bool {
    e.kind() == NorFlashErrorKind::Other
}

/// embassy-boot's state partition. An unreadable word is one a reset interrupted, and reads as
/// zeros: a step's record is written only once the step is done, and without its magic or its
/// progress the state asks for no copy.
pub struct StateWords<F>(pub F);

impl<F: NorFlash> ErrorType for StateWords<F> {
    type Error = F::Error;
}

impl<F: NorFlash> ReadNorFlash for StateWords<F> {
    const READ_SIZE: usize = F::READ_SIZE;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), F::Error> {
        match self.0.read(offset, bytes) {
            Err(e) if unreadable(&e) => {
                bytes.fill(0);
                // So a word that only just fails does not read otherwise later. It may not take
                // (RM0456 7.3.12).
                let _ = self.0.write(offset, bytes);
                Ok(())
            }
            read => read,
        }
    }

    fn capacity(&self) -> usize {
        self.0.capacity()
    }
}

impl<F: NorFlash> NorFlash for StateWords<F> {
    const WRITE_SIZE: usize = F::WRITE_SIZE;
    const ERASE_SIZE: usize = F::ERASE_SIZE;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), F::Error> {
        self.0.erase(from, to)
    }

    /// Skips a word that already holds `bytes`: programming zeros over zeros is a `PROGERR`
    /// (RM0456 7.3.9), and a revert interrupted at its end repeats its writes.
    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), F::Error> {
        let mut held = [0; QUADWORD];
        if bytes.len() == QUADWORD {
            self.read(offset, &mut held)?;
            if held == bytes {
                return Ok(());
            }
        }
        self.0.write(offset, bytes)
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

/// Calls off a swap or a revert that has not begun if dfu's image cannot all be read, which keeps
/// the active image, and erases a state the application could not read. To run before
/// embassy-boot's `prepare_boot`.
///
/// # Errors
/// The flash's, but for an unreadable word of dfu.
pub fn call_off_unreadable<D: NorFlash, S: NorFlash>(
    dfu: &mut D,
    state: &mut StateWords<S>,
) -> Result<(), S::Error> {
    let mut word = |index: u32| {
        let mut word = [0; QUADWORD];
        state.read(index * QUAD, &mut word).map(|()| word)
    };
    let (magic, validity) = (word(0)?, word(1)?);
    if magic != [SWAP_MAGIC; QUADWORD] {
        let readable = state.0.read(0, &mut [0; 2 * QUADWORD]).is_ok();
        return if readable { Ok(()) } else { state.erase(0, PAGE_SIZE_U32) };
    }
    if validity != [ERASED; QUADWORD] {
        return Ok(());
    }
    // embassy-boot's records: two a page for the swap, then as many for the revert.
    let mut done = |step: u32| word(2 + step).map(|w| !w.contains(&ERASED));
    #[allow(clippy::cast_possible_truncation)]
    let image = (dfu.capacity() - PAGE_SIZE) as u32;
    let steps = image / PAGE_SIZE_U32 * 2;
    let from = if !done(0)? {
        0
    } else if done(steps - 1)? && !done(steps)? {
        PAGE_SIZE_U32
    } else {
        return Ok(());
    };
    let mut buf = [0; 2048];
    if (from..from + image).step_by(buf.len()).all(|at| dfu.read(at, &mut buf).is_ok()) {
        return Ok(());
    }
    // In embassy-boot's order, so a reset at any point leaves nothing to copy.
    state.write(QUAD, &[0; QUADWORD])?;
    state.write(0, &[0; QUADWORD])?;
    state.erase(0, PAGE_SIZE_U32)?;
    // An update called off is reported as one that was reverted.
    if from == 0 {
        state.write(0, &[REVERT_MAGIC; QUADWORD])
    } else {
        Ok(())
    }
}
