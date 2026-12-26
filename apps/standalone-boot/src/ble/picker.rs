//! The heart-rate or PM5 picker on the watch: its scan, what the scan hears, and what Select chooses.

use core::cell::RefCell;

use bluenrg2::Address;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use wrist_display::glass::pages::{ChosenPage, Label, Picker as View, PickerRow, PickerScan};
use wrist_logic::maybe::Maybe;
use wrist_logic::pages::{Page, Target};
use wrist_logic::picker::{Choice, ChosenRow, Name, Picker, Row, Scan, POOL};

use super::{Hr, Link, Request, REQUESTS};

const PICKER_SCAN_S: u8 = 10;

/// An address as the console writes it, without its type.
const BARE_ADDRESS: usize = "0A:1B:2C:3D:4E:5F".len();

/// The picker while it is open, and what it looks for.
type Open = Maybe<(Target, Picker<Address>)>;
static PICKER: Mutex<CriticalSectionRawMutex, RefCell<Open>> = Mutex::new(RefCell::new(Maybe::Empty));

/// Each target's sensor last chosen by name, in use or not, by [`Target::slot`], so the picker can
/// name it while linked and silent.
type Chosen = [Option<(Address, Name)>; 2];
static CHOSEN: Mutex<CriticalSectionRawMutex, RefCell<Chosen>> = Mutex::new(RefCell::new([None; 2]));

/// What the open picker looks for.
pub(super) fn target() -> Option<Target> {
    PICKER.lock(|p| p.borrow().as_ref().map(|&(target, _)| target))
}

fn with<R>(f: impl FnOnce(Target, &mut Picker<Address>) -> R) -> Option<R> {
    PICKER.lock(|p| p.borrow_mut().as_mut().map(|(target, picker)| f(*target, picker)))
}

/// `f` on the open picker, the page redrawn if what it shows changed.
fn changing(f: impl FnOnce(&mut Picker<Address>)) {
    let changed = with(|target, p| {
        let before = view_of(target, p);
        f(p);
        (view_of(target, p) != before).then_some(target)
    });
    if let Some(Some(target)) = changed {
        crate::redraw(Page::Picker(target));
    }
}

/// The picker open for `target`, from its page, and its scan asked for.
pub fn open(target: Target) {
    PICKER.lock(|p| *p.borrow_mut() = Maybe::Full((target, Picker::open())));
    if REQUESTS.try_send(Request::PickerScan).is_err() {
        ended(true);
    }
}

/// Up or Down on the picker.
pub fn step(by: i8) {
    changing(|p| p.step(isize::from(by)));
}

/// `target`'s sensor cannot be changed now.
fn held(target: Target) -> bool {
    target == Target::Rower && super::pm5::held()
}

/// Select on the picker: the target's page to leave for, once a row was taken.
pub fn pick() -> Option<Page> {
    let held = held(target()?);
    let (target, choice, rows) = with(|target, p| (target, p.pick_unless_held(held), p.rows()))?;
    let hr = match choice {
        Some(Choice::Sensor(a)) => {
            let name = rows.iter().flatten().find_map(|&Row::Sensor { address, name, .. }| (address == a).then_some(name));
            Hr::Want(a, name.unwrap_or_default())
        }
        Some(Choice::TryAgain) => Hr::Retry,
        Some(Choice::Forget) => Hr::Off,
        Some(Choice::ChosenPage) => {
            crate::redraw(Page::Picker(target));
            return None;
        }
        Some(Choice::LookAgain) => {
            open(target);
            crate::redraw(Page::Picker(target));
            return None;
        }
        None => return None,
    };
    let request = match target {
        Target::HeartRate => Request::Hr(hr),
        Target::Rower => Request::Pm5(hr),
    };
    if REQUESTS.try_send(request).is_err() {
        ended(true);
        return None;
    }
    close();
    Some(target.page())
}

/// The sensor at `address` was taken for `slot`: its name kept, if it came with one.
pub(super) fn chose(slot: usize, address: Address, name: Name) {
    if !name.is_empty() {
        CHOSEN.lock(|c| c.borrow_mut()[slot] = Some((address, name)));
    }
}

/// Back on the picker: true when it only left the chosen sensor's page for the list.
pub fn back() -> bool {
    let mut left = false;
    changing(|p| left = p.back());
    left
}

/// Back on the picker, or its page timed out: its scan stopped, nothing chosen.
pub fn close() {
    if PICKER.lock(|p| p.borrow_mut().take()).is_some() {
        let _ = REQUESTS.try_send(Request::PickerClosed);
    }
}

/// The picker's scan is over; `refused` if it never ran.
pub(super) fn ended(refused: bool) {
    changing(|p| p.ended(refused));
}

/// The radio went: whatever is listed is out of reach.
pub(super) fn radio_off() {
    changing(Picker::radio_off);
}

/// A report heard by the scan, its advertising `data`, if the picker is open.
pub(super) fn heard(address: Address, rssi: i8, data: &[u8]) {
    let Some(target) = target() else { return };
    let name = bluenrg2::ad_name(data);
    let wanted = target.advertised(name, bluenrg2::ad_uuid16s(data), bluenrg2::ad_uuid128s(data));
    changing(|p| p.heard(address, rssi, name, wanted));
}

pub(super) fn is_open() -> bool {
    target().is_some()
}

/// What the picker page shows; looking, before the BLE task has the picker's scan.
pub fn view() -> View {
    let view = with(|target, p| view_of(target, p)).unwrap_or(View::window(&[], 0, PickerScan::Looking));
    // The row may have ended since the refusal.
    View { held: view.held && held(view.target), ..view }
}

fn view_of(target: Target, p: &Picker<Address>) -> View {
    let label_of = |address: Address, name: Name| {
        let text = wrist_bluenrg2::console::address(address);
        Label::new(if name.is_empty() { text.as_str().get(..BARE_ADDRESS).unwrap_or("") } else { name.as_str() })
    };
    let mut rows = [PickerRow::Sensor { label: Label::default(), chosen: false }; POOL + 1];
    let mut n = 0;
    let mut chosen = None;
    for (dst, &Row::Sensor { address, name, chosen: c, .. }) in rows.iter_mut().zip(p.rows().iter().flatten()) {
        let label = label_of(address, name);
        if c {
            chosen = Some(label);
        }
        *dst = PickerRow::Sensor { label, chosen: c };
        n += 1;
    }
    let scan = match p.scan {
        Scan::Looking => PickerScan::Looking,
        Scan::Done => PickerScan::Done,
        Scan::Refused => PickerScan::Refused,
        Scan::Off => PickerScan::Off,
    };
    let page = p.chosen_page().zip(chosen).map(|(at, label)| ChosenPage {
        label,
        try_again: p.chosen_rows().contains(&ChosenRow::TryAgain),
        selected: p.chosen_rows().iter().position(|&r| r == at).unwrap_or(0),
    });
    View { target, page, held: p.refused(), ..View::window(&rows[..n], p.selected(), scan) }
}

impl Link<'_> {
    /// The open picker kept to the sensor chosen now for its target and whether `status` says it
    /// has stopped.
    pub(super) fn picker_follow(&self, status: &super::CoreStatus) {
        let Some(target) = target() else { return };
        let slot = target.slot();
        let chosen = self.shadow.goals().peripherals[slot].map(|w| {
            let a = Address { kind: w.peer.kind, addr: w.peer.addr };
            let name = CHOSEN.lock(|c| c.borrow()[slot].filter(|&(c, _)| c == a).map(|(_, n)| n)).unwrap_or_default();
            (a, name)
        });
        let stopped = status.peers[slot].is_some_and(|p| p.state.stopped());
        changing(|p| p.follow(chosen, stopped));
    }

    /// The picker's scan, the sensor chosen now for its target marked; a scan already running
    /// feeds it instead.
    pub(super) fn picker_scan(&mut self) {
        let Some(target) = target() else { return };
        PICKER.lock(|p| {
            if let Some((_, p)) = p.borrow_mut().as_mut() {
                *p = Picker::open();
            }
        });
        self.picker_follow(&self.shadow.status(super::now_ms()));
        crate::redraw(Page::Picker(target));
        if self.shadow.goals().scan.is_none() {
            self.scan_request(PICKER_SCAN_S, None);
            self.scanner.for_picker = self.shadow.goals().scan.is_some();
        }
        if self.shadow.goals().scan.is_none() {
            ended(true);
        }
    }
}
