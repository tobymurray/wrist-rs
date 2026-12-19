//! embassy-boot over the layout's partitions, each its own flash as on the watch: a power cut at
//! every flash operation of a swap and of a revert, then a boot.
#![allow(clippy::pedantic, clippy::unwrap_used, clippy::indexing_slicing, clippy::panic, clippy::arithmetic_side_effects)]
use std::{cell::RefCell, rc::Rc};

use embassy_boot::{BootLoader, BootLoaderConfig, State};
use embedded_storage::nor_flash::*;
use wrist_flash::layout::{bank1, bank2};
use wrist_flash::plan::{PAGE_SIZE as PAGE, QUADWORD};

const A: usize = bank1::ACTIVE.len() as usize;
const DFU: usize = bank2::DFU.len() as usize;

#[derive(Debug)]
struct Cut;
impl NorFlashError for Cut { fn kind(&self) -> NorFlashErrorKind { NorFlashErrorKind::Other } }

struct Power { ops: usize, cut_at: Option<usize> }
#[derive(Clone)]
struct Part { mem: Rc<RefCell<Vec<u8>>>, power: Rc<RefCell<Power>> }
impl Part {
    fn new(pages: usize, power: &Rc<RefCell<Power>>) -> Self {
        Part { mem: Rc::new(RefCell::new(vec![0xFF; pages * PAGE])), power: power.clone() }
    }
    /// True when the supply fails during this operation.
    fn cut(&self) -> bool {
        let mut p = self.power.borrow_mut();
        p.ops += 1;
        p.cut_at == Some(p.ops)
    }
}
impl ErrorType for Part { type Error = Cut; }
impl ReadNorFlash for Part {
    const READ_SIZE: usize = 1;
    fn read(&mut self, o: u32, b: &mut [u8]) -> Result<(), Cut> { b.copy_from_slice(&self.mem.borrow()[o as usize..o as usize + b.len()]); Ok(()) }
    fn capacity(&self) -> usize { self.mem.borrow().len() }
}
impl NorFlash for Part {
    const WRITE_SIZE: usize = QUADWORD;
    const ERASE_SIZE: usize = PAGE;
    fn erase(&mut self, from: u32, to: u32) -> Result<(), Cut> {
        assert!((from as usize).is_multiple_of(PAGE) && (to as usize).is_multiple_of(PAGE));
        let cut = self.cut();
        let mut m = self.mem.borrow_mut();
        // A cut erase leaves the page neither old nor blank.
        let page = &mut m[from as usize..to as usize];
        if cut {
            for (i, b) in page.iter_mut().enumerate() { *b |= (i as u8).wrapping_mul(37) }
        } else {
            page.fill(0xFF);
        }
        if cut { Err(Cut) } else { Ok(()) }
    }
    fn write(&mut self, o: u32, d: &[u8]) -> Result<(), Cut> {
        assert!((o as usize).is_multiple_of(QUADWORD) && d.len().is_multiple_of(QUADWORD));
        let cut = self.cut();
        let mut m = self.mem.borrow_mut();
        let n = if cut { d.len() / 2 / QUADWORD * QUADWORD } else { d.len() };
        let cells = &mut m[o as usize..o as usize + n];
        assert!(*cells == [0xFF; PAGE][..n], "program over unerased flash at {o:#x}");
        cells.copy_from_slice(&d[..n]);
        if cut { Err(Cut) } else { Ok(()) }
    }
}

fn image(seed: u8) -> Vec<u8> { (0..A * PAGE).map(|i| (i as u32).wrapping_mul(2654435761).to_le_bytes()[3] ^ seed).collect() }

struct Watch { active: Part, dfu: Part, state: Part, power: Rc<RefCell<Power>> }
impl Watch {
    fn new() -> Self {
        let power = Rc::new(RefCell::new(Power { ops: 0, cut_at: None }));
        Watch { active: Part::new(A, &power), dfu: Part::new(DFU, &power), state: Part::new(1, &power), power }
    }
    /// One run of the loader; `Err` is a reset part-way.
    fn boot(&self, cut_at: Option<usize>) -> Result<State, ()> {
        *self.power.borrow_mut() = Power { ops: 0, cut_at };
        let mut buf = [0u8; 2048];
        let mut b = BootLoader::new(BootLoaderConfig { active: self.active.clone(), dfu: self.dfu.clone(), state: self.state.clone() });
        b.prepare_boot(&mut buf).map_err(|_| ())
    }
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
    for cut in 1..=ops {
        let w = fresh(&old, &new);
        assert!(w.boot(Some(cut)).is_err());
        assert_eq!(w.boot(None), Ok(State::Swap), "cut {cut}");
        assert!(*w.active.mem.borrow() == new, "cut {cut}: active is not the new image");
        assert!(w.dfu.mem.borrow()[PAGE..] == old[..], "cut {cut}: dfu does not hold the old image");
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
    for cut in 1..=ops {
        let w = fresh(&old, &new);
        assert_eq!(w.boot(None), Ok(State::Swap));
        assert!(w.boot(Some(cut)).is_err());
        w.boot(None).unwrap();
        assert!(*w.active.mem.borrow() == old, "cut {cut}: active is not the old image");
    }
}
