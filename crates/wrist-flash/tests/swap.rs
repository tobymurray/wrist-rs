//! embassy-boot over the layout's partitions as the loader runs it, each its own flash as on the
//! watch: a power cut at every flash operation of a swap and of a revert, then a boot, and words
//! with an ECC error.
#![allow(clippy::pedantic, clippy::unwrap_used, clippy::indexing_slicing, clippy::panic, clippy::arithmetic_side_effects)]
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use embassy_boot::{BootLoader, BootLoaderConfig, State};
use embedded_storage::nor_flash::*;
use wrist_flash::layout::{bank1, bank2};
use wrist_flash::plan::{PAGE_SIZE as PAGE, QUADWORD};
use wrist_flash::swap::{call_off_unreadable, Outgoing, StateWords};

const A: usize = bank1::ACTIVE.len() as usize;
const DFU: usize = bank2::DFU.len() as usize;

#[derive(Debug)]
struct Cut;
impl NorFlashError for Cut { fn kind(&self) -> NorFlashErrorKind { NorFlashErrorKind::Other } }

/// What a cut leaves of the quad-word being programmed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Torn {
    Untouched,
    /// Unreadable, until zeros are programmed over it.
    Unreadable,
    /// Unreadable, and it can no longer be programmed.
    Stuck,
    /// Reads as whatever it holds this many times more, then is unreadable.
    Fading(usize),
    /// Reads as whatever it holds this many times more, then as zeros every other time.
    Flickering(usize),
    /// Unreadable this many times, and then reads as whatever it holds.
    Recovering(usize),
}

struct Power { ops: usize, cut_at: Option<usize>, torn: Torn }
impl Power { fn off(&self) -> bool { self.cut_at.is_some_and(|at| self.ops >= at) } }
#[derive(Clone)]
struct Part { mem: Rc<RefCell<Vec<u8>>>, bad: Rc<RefCell<BTreeMap<usize, Torn>>>, power: Rc<RefCell<Power>> }
impl Part {
    fn new(pages: usize, power: &Rc<RefCell<Power>>) -> Self {
        Part { mem: Rc::new(RefCell::new(vec![0xFF; pages * PAGE])), bad: Rc::default(), power: power.clone() }
    }
    /// True when the supply fails during this operation.
    fn cut(&self) -> bool {
        let mut p = self.power.borrow_mut();
        p.ops += 1;
        p.cut_at == Some(p.ops)
    }
    /// Nothing works from the cut to the next boot, whatever the loader makes of the error.
    fn off(&self) -> bool { self.power.borrow().off() }
    fn spoil(&self, at: usize, torn: Torn) {
        self.bad.borrow_mut().insert(at / QUADWORD, torn);
    }
    fn readable(&self) -> bool { self.bad.borrow().is_empty() }
}
impl ErrorType for Part { type Error = Cut; }
impl ReadNorFlash for Part {
    const READ_SIZE: usize = 1;
    fn read(&mut self, o: u32, b: &mut [u8]) -> Result<(), Cut> {
        if self.off() { return Err(Cut); }
        let o = o as usize;
        let mut lost = false;
        for (_, torn) in self.bad.borrow_mut().range_mut(o / QUADWORD..(o + b.len()).div_ceil(QUADWORD)) {
            match torn {
                Torn::Fading(reads) if *reads > 0 => *reads -= 1,
                Torn::Flickering(reads) if *reads > 0 => *reads -= 1,
                Torn::Recovering(0) => {}
                Torn::Recovering(reads) => { *reads -= 1; lost = true; }
                Torn::Flickering(reads) => {
                    *reads = 1;
                    b.fill(0);
                    return Ok(());
                }
                _ => lost = true,
            }
        }
        if lost {
            b.fill(0x55);
            return Err(Cut);
        }
        b.copy_from_slice(&self.mem.borrow()[o..o + b.len()]);
        Ok(())
    }
    fn capacity(&self) -> usize { self.mem.borrow().len() }
}
impl NorFlash for Part {
    const WRITE_SIZE: usize = QUADWORD;
    const ERASE_SIZE: usize = PAGE;
    fn erase(&mut self, from: u32, to: u32) -> Result<(), Cut> {
        assert!((from as usize).is_multiple_of(PAGE) && (to as usize).is_multiple_of(PAGE));
        if self.off() { return Err(Cut); }
        let cut = self.cut();
        let mut m = self.mem.borrow_mut();
        // A cut erase leaves the page neither old nor blank.
        let page = &mut m[from as usize..to as usize];
        if cut {
            for (i, b) in page.iter_mut().enumerate() { *b |= (i as u8).wrapping_mul(37) }
        } else {
            page.fill(0xFF);
        }
        let mut bad = self.bad.borrow_mut();
        bad.retain(|q, _| !(from as usize..to as usize).contains(&(q * QUADWORD)));
        if cut && self.power.borrow().torn != Torn::Untouched {
            bad.extend((from as usize / QUADWORD..to as usize / QUADWORD).step_by(3).map(|q| (q, Torn::Unreadable)));
        }
        if cut { Err(Cut) } else { Ok(()) }
    }
    fn write(&mut self, o: u32, d: &[u8]) -> Result<(), Cut> {
        assert!((o as usize).is_multiple_of(QUADWORD) && d.len().is_multiple_of(QUADWORD));
        if self.off() { return Err(Cut); }
        let cut = self.cut();
        let mut m = self.mem.borrow_mut();
        let n = if cut { d.len() / 2 / QUADWORD * QUADWORD } else { d.len() };
        let mut bad = self.bad.borrow_mut();
        let quad = o as usize / QUADWORD;
        let torn = self.power.borrow().torn;
        if cut && torn != Torn::Untouched {
            bad.insert(quad + n / QUADWORD, torn);
        }
        let cells = &mut m[o as usize..o as usize + n];
        // RM0456 7.3.9: only zeros go over a programmed word, and not over zeros.
        if d.len() == QUADWORD && d.iter().all(|&b| b == 0) {
            if bad.get(&quad) == Some(&Torn::Stuck) || (n > 0 && cells.iter().all(|&b| b == 0)) {
                return Err(Cut);
            }
            if !cut {
                bad.remove(&quad);
            }
        } else {
            assert!(*cells == [0xFF; PAGE][..n], "program over unerased flash at {o:#x}");
        }
        cells.copy_from_slice(&d[..n]);
        if cut { Err(Cut) } else { Ok(()) }
    }
}

fn image(seed: u8) -> Vec<u8> { (0..A * PAGE).map(|i| (i as u32).wrapping_mul(2654435761).to_le_bytes()[3] ^ seed).collect() }

struct Watch { active: Part, dfu: Part, state: Part, power: Rc<RefCell<Power>> }
impl Watch {
    fn new() -> Self {
        let power = Rc::new(RefCell::new(Power { ops: 0, cut_at: None, torn: Torn::Untouched }));
        Watch { active: Part::new(A, &power), dfu: Part::new(DFU, &power), state: Part::new(1, &power), power }
    }
    /// One run of the loader; `Err` is a reset part-way.
    fn boot(&self, cut_at: Option<usize>) -> Result<State, ()> { self.boot_torn(cut_at, Torn::Untouched) }
    fn boot_torn(&self, cut_at: Option<usize>, torn: Torn) -> Result<State, ()> {
        *self.power.borrow_mut() = Power { ops: 0, cut_at, torn };
        let mut buf = [0u8; 2048];
        let (mut dfu, mut state) = (self.dfu.clone(), StateWords::new(self.state.clone()));
        call_off_unreadable(&mut dfu, &mut state).map_err(|_| ())?;
        let mut b = BootLoader::new(BootLoaderConfig { active: Outgoing(self.active.clone()), dfu, state });
        let state = b.prepare_boot(&mut buf).map_err(|_| ())?;
        if self.power.borrow().off() { Err(()) } else { Ok(state) }
    }
    fn holds(&self, image: &[u8]) -> bool { *self.active.mem.borrow() == image && self.active.readable() }
    /// The words the application reads, before it erases the rest.
    fn settled(&self) -> bool { self.state.clone().read(0, &mut [0; 2 * QUADWORD]).is_ok() }
    fn mark(&self, magic: u8) {
        let mut s = self.state.clone();
        s.erase(0, PAGE as u32).unwrap();
        s.write(0, &[magic; 16]).unwrap();
    }
}

fn fresh(old: &[u8], new: &[u8]) -> Watch {
    let w = Watch::new();
    w.active.mem.borrow_mut().copy_from_slice(old);
    w.dfu.mem.borrow_mut()[..A * PAGE].copy_from_slice(new);
    w.mark(0xF0);
    w
}

#[test]
fn a_power_cut_at_any_operation_of_a_swap_still_ends_in_the_new_image() {
    let (old, new) = (image(0x00), image(0xA5));
    let w = fresh(&old, &new);
    assert_eq!(w.boot(None), Ok(State::Swap));
    let ops = w.power.borrow().ops;
    assert!(*w.active.mem.borrow() == new && w.dfu.mem.borrow()[PAGE..] == old[..]);
    for torn in [Torn::Untouched, Torn::Unreadable, Torn::Stuck] {
        for cut in 1..=ops {
            let w = fresh(&old, &new);
            assert!(w.boot_torn(Some(cut), torn).is_err());
            // The state is written anew first, and without it there is no update.
            if cut <= 4 {
                w.boot(None).unwrap();
                assert!(w.holds(if (cut, torn) == (1, Torn::Untouched) { &new } else { &old }), "{torn:?} cut {cut}");
                continue;
            }
            assert_eq!(w.boot(None), Ok(State::Swap), "{torn:?} cut {cut}");
            // The last record, once begun, says the swap is done, and a second boot reverts it.
            if cut == ops && torn != Torn::Untouched {
                assert!(w.holds(&old), "{torn:?} cut {cut}: active is not the old image");
                continue;
            }
            assert!(w.holds(&new), "{torn:?} cut {cut}: active is not the new image");
            assert!(w.dfu.mem.borrow()[PAGE..] == old[..], "{torn:?} cut {cut}: dfu does not hold the old image");
        }
    }
}

#[test]
fn a_power_cut_at_any_operation_of_a_revert_still_ends_in_the_old_image() {
    let (old, new) = (image(0x00), image(0xA5));
    let w = fresh(&old, &new);
    assert_eq!(w.boot(None), Ok(State::Swap));
    assert_eq!(w.boot(None), Ok(State::Swap));
    let ops = w.power.borrow().ops;
    assert!(*w.active.mem.borrow() == old);
    assert_eq!(w.boot(None), Ok(State::Revert));
    for torn in [Torn::Untouched, Torn::Unreadable, Torn::Stuck] {
        for cut in 1..=ops {
            let w = fresh(&old, &new);
            assert_eq!(w.boot(None), Ok(State::Swap));
            assert!(w.boot_torn(Some(cut), torn).is_err());
            w.boot(None).unwrap();
            assert!(w.holds(&old), "{torn:?} cut {cut}: active is not the old image");
            assert_ne!(w.boot(None), Ok(State::Swap), "{torn:?} cut {cut}");
            assert!(w.holds(&old) && w.settled(), "{torn:?} cut {cut}: the next boot");
        }
    }
}

const TORN: [Torn; 2] = [Torn::Unreadable, Torn::Stuck];

/// Boots `w()` to `state`, and again cut at every operation: always `image`, with nothing left
/// to swap.
fn always_boots(w: impl Fn() -> Watch, image: &[u8], state: State) {
    let whole = w();
    assert_eq!(whole.boot(None), Ok(state));
    assert!(whole.holds(image));
    for torn in TORN {
        for cut in 1..=whole.power.borrow().ops {
            let w = w();
            assert!(w.boot_torn(Some(cut), torn).is_err());
            for _ in 0..2 { w.boot(None).unwrap(); }
            assert_ne!(w.boot(None), Ok(State::Swap), "{torn:?} cut {cut}");
            assert!(w.holds(image) && w.settled(), "{torn:?} cut {cut}");
        }
    }
}

#[test]
fn an_update_with_an_unreadable_word_is_not_swapped_in() {
    let (old, new) = (image(0x00), image(0xA5));
    for at in [0, A * PAGE / 2, A * PAGE - QUADWORD] {
        always_boots(|| { let w = fresh(&old, &new); w.dfu.spoil(at, Torn::Stuck); w }, &old, State::Revert);
    }
    let w = fresh(&old, &new);
    w.dfu.spoil(A * PAGE, Torn::Stuck);
    assert_eq!(w.boot(None), Ok(State::Swap));
    assert!(w.holds(&new), "the page past the update is not part of it");
}

#[test]
fn a_replaced_image_with_an_unreadable_word_is_not_reverted_to() {
    let (old, new) = (image(0x00), image(0xA5));
    let swapped = || { let w = fresh(&old, &new); assert_eq!(w.boot(None), Ok(State::Swap)); w };
    for at in [PAGE, DFU * PAGE - QUADWORD] {
        always_boots(|| { let w = swapped(); w.dfu.spoil(at, Torn::Stuck); w }, &new, State::Boot);
    }
    let w = swapped();
    w.dfu.spoil(0, Torn::Stuck);
    assert_eq!(w.boot(None), Ok(State::Swap));
    assert!(w.holds(&old), "the page below the replaced image is not part of it");
}

#[test]
fn an_unreadable_word_of_the_image_replaced_does_not_stop_the_update() {
    let (mut old, new) = (image(0x00), image(0xA5));
    let at = 5 * PAGE + 3 * QUADWORD;
    let w = fresh(&old, &new);
    w.active.spoil(at, Torn::Stuck);
    assert_eq!(w.boot(None), Ok(State::Swap));
    assert!(w.holds(&new));
    old[at..at + QUADWORD].fill(0xFF);
    assert!(w.dfu.mem.borrow()[PAGE..] == old[..]);
}

#[test]
fn an_interrupted_mark_leaves_the_running_image_and_a_readable_state() {
    let (old, new) = (image(0x00), image(0xA5));
    for torn in TORN {
        // Marking the update: its magic, or the erase before it.
        for words in [&[0][..], &[1], &[0, 1]] {
            let w = fresh(&old, &new);
            w.mark(0xD0);
            words.iter().for_each(|i| w.state.spoil(i * QUADWORD, torn));
            assert_eq!(w.boot(None), Ok(State::Boot), "{torn:?} {words:?}");
            assert!(w.holds(&old) && w.settled(), "{torn:?} {words:?}");
        }
        // Keeping it: its progress, then its magic.
        for word in [1, 0] {
            let w = fresh(&old, &new);
            assert_eq!(w.boot(None), Ok(State::Swap));
            w.state.clone().write(QUADWORD as u32, &[0; QUADWORD]).unwrap();
            w.state.spoil(word * QUADWORD, torn);
            w.boot(None).unwrap();
            assert!(w.holds(&new) && w.settled(), "{torn:?} {word}");
        }
    }
}

#[test]
fn a_state_word_that_reads_well_at_first_never_leaves_a_half_copied_image() {
    let (old, new) = (image(0x00), image(0xA5));
    let swapped = || { let w = fresh(&old, &new); w.boot(None).unwrap(); w };
    // The application's last write before the loader ran: the swap's magic, or the progress it was
    // invalidating to keep the update.
    let marks: [(usize, &dyn Fn() -> Watch); 2] = [(0, &|| fresh(&old, &new)), (QUADWORD, &swapped)];
    for (kind, (at, w)) in [Torn::Fading, Torn::Flickering].into_iter().flat_map(|k| marks.map(|m| (k, m))) {
        let whole = w();
        whole.boot(None).unwrap();
        let ops = whole.power.borrow().ops;
        for reads in [1, 2, 3, 4, 5, 100, 1000] {
            for cut in (1..=ops).step_by(37).map(Some).chain([None]) {
                let w = w();
                w.state.spoil(at, kind(reads));
                let _ = w.boot(cut);
                for left in [0, 1] {
                    if let Some(Torn::Fading(reads) | Torn::Flickering(reads)) = w.state.bad.borrow_mut().get_mut(&(at / QUADWORD)) {
                        *reads = left;
                    }
                    w.boot(None).unwrap();
                    assert!(w.holds(&old) || w.holds(&new), "word {at}, {:?}, cut {cut:?}: a half-copied image", kind(reads));
                }
            }
        }
    }
}

#[test]
fn a_record_that_reads_as_erased_later_does_not_repeat_its_step() {
    let (old, new) = (image(0x00), image(0xA5));
    for step in [1, 2, 3, 100, 101, 2 * A - 1] {
        for (cut, reads) in [9, 13, 40].into_iter().flat_map(|c| (step + 1..step + 9).map(move |r| (c, r))) {
            let w = fresh(&old, &new);
            // The state's four writes, then six operations a step, its record the last.
            assert!(w.boot_torn(Some(4 + 6 * (step + 1)), Torn::Recovering(reads)).is_err());
            let _ = w.boot(Some(cut));
            w.boot(None).unwrap();
            assert!(w.holds(&old) || w.holds(&new), "step {step}, cut {cut}, {reads} reads: a half-copied image");
        }
    }
}

#[test]
fn a_first_record_lost_does_not_begin_the_swap_again() {
    let (old, new) = (image(0x00), image(0xA5));
    for cut in (17..1500).step_by(23) {
        let w = fresh(&old, &new);
        assert!(w.boot(Some(cut)).is_err());
        w.state.mem.borrow_mut()[2 * QUADWORD..3 * QUADWORD].fill(0xFF);
        w.boot(None).unwrap();
        assert!(w.holds(&old) || w.holds(&new), "cut {cut}: a half-copied image");
    }
}

#[test]
fn only_an_ecc_error_is_forgiven() {
    assert!(StateWords::new(OutOfBounds).read(0, &mut [0; QUADWORD]).is_err());
    assert!(Outgoing(OutOfBounds).read(0, &mut [0; QUADWORD]).is_err());
}

struct OutOfBounds;
impl ErrorType for OutOfBounds { type Error = NorFlashErrorKind; }
impl ReadNorFlash for OutOfBounds {
    const READ_SIZE: usize = 1;
    fn read(&mut self, _: u32, _: &mut [u8]) -> Result<(), NorFlashErrorKind> { Err(NorFlashErrorKind::OutOfBounds) }
    fn capacity(&self) -> usize { 0 }
}
impl NorFlash for OutOfBounds {
    const WRITE_SIZE: usize = QUADWORD;
    const ERASE_SIZE: usize = PAGE;
    fn erase(&mut self, _: u32, _: u32) -> Result<(), NorFlashErrorKind> { Err(NorFlashErrorKind::OutOfBounds) }
    fn write(&mut self, _: u32, _: &[u8]) -> Result<(), NorFlashErrorKind> { Err(NorFlashErrorKind::OutOfBounds) }
}
