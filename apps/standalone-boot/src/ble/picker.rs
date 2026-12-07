//! The strap picker on the watch: its scan, what the scan hears, and what Select chooses.

use core::cell::RefCell;

use bluenrg2::Address;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use wrist_display::glass::pages::{ChosenPage, ChosenRow as ViewChosenRow, Label, Picker as View, PickerRow, PickerScan};
use wrist_logic::pages::Page;
use wrist_logic::picker::{Choice, ChosenRow, Name, Picker, Row, Scan, CHOSEN_ROWS, POOL};

use super::{Hr, Link, Request, REQUESTS};

const PICKER_SCAN_S: u8 = 10;

/// An address as the console writes it, without its type.
const BARE_ADDRESS: usize = "0A:1B:2C:3D:4E:5F".len();

/// The picker while it is open.
static PICKER: Mutex<CriticalSectionRawMutex, RefCell<Option<Picker<Address>>>> = Mutex::new(RefCell::new(None));

/// The strap last chosen here and the name it was chosen by, so the picker can name it while it
/// is linked and silent.
static CHOSEN: Mutex<CriticalSectionRawMutex, RefCell<Option<(Address, Name)>>> = Mutex::new(RefCell::new(None));

fn with<R>(f: impl FnOnce(&mut Picker<Address>) -> R) -> Option<R> {
    PICKER.lock(|p| p.borrow_mut().as_mut().map(f))
}

/// `f` on the open picker, the page redrawn if what it shows changed.
fn changing(f: impl FnOnce(&mut Picker<Address>)) {
    let changed = with(|p| {
        let before = view_of(p);
        f(p);
        view_of(p) != before
    });
    if changed == Some(true) {
        crate::redraw(Page::Picker);
    }
}

/// The sensor page's Select: the picker open and its scan asked for.
pub fn open() {
    PICKER.lock(|p| *p.borrow_mut() = Some(Picker::open(None)));
    if REQUESTS.try_send(Request::PickerScan).is_err() {
        ended(true);
    }
}

/// Up or Down on the picker.
pub fn step(by: i8) {
    changing(|p| p.step(isize::from(by)));
}

/// Select on the picker: true when a row was taken and the picker left for the sensor page.
pub fn pick() -> bool {
    let Some((choice, rows)) = with(|p| (p.pick(), p.rows())) else {
        return true;
    };
    let hr = match choice {
        Some(Choice::Sensor(a)) => {
            let name = rows.iter().flatten().find_map(|&Row::Sensor { address, name, .. }| (address == a).then_some(name));
            CHOSEN.lock(|c| *c.borrow_mut() = Some((a, name.unwrap_or_default())));
            Hr::Want(a)
        }
        Some(Choice::TryAgain) => Hr::Retry,
        Some(Choice::Forget) => {
            CHOSEN.lock(|c| *c.borrow_mut() = None);
            Hr::Off
        }
        Some(Choice::ChosenPage) => {
            crate::redraw(Page::Picker);
            return false;
        }
        Some(Choice::LookAgain) => {
            open();
            crate::redraw(Page::Picker);
            return false;
        }
        None => return false,
    };
    close();
    let _ = REQUESTS.try_send(Request::Hr(hr));
    true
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

/// A report heard by the scan, if the picker is open.
pub(super) fn heard(address: Address, rssi: i8, name: Option<&[u8]>, heart_rate: bool) {
    changing(|p| p.heard(address, rssi, name, heart_rate));
}

pub(super) fn is_open() -> bool {
    PICKER.lock(|p| p.borrow().is_some())
}

/// What the picker page shows; looking, before the BLE task has the picker's scan.
pub fn view() -> View {
    with(|p| view_of(p)).unwrap_or(View::window(&[], 0, PickerScan::Looking))
}

fn view_of(p: &Picker<Address>) -> View {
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
        rows: CHOSEN_ROWS.map(|r| match r {
            ChosenRow::TryAgain => ViewChosenRow::TryAgain,
            ChosenRow::Forget => ViewChosenRow::Forget,
        }),
        selected: CHOSEN_ROWS.iter().position(|&r| r == at).unwrap_or(0),
    });
    View { page, ..View::window(&rows[..n], p.selected(), scan) }
}

impl Link<'_> {
    /// The picker's scan, the strap chosen now marked; a scan already running feeds it instead.
    pub(super) fn picker_scan(&mut self) {
        let chosen = self.shadow.goals().peripherals[0].map(|w| {
            let a = Address { kind: w.peer.kind, addr: w.peer.addr };
            // The name it was chosen by here; none if `hr` on the console chose it.
            let name = CHOSEN.lock(|c| c.borrow().filter(|&(c, _)| c == a).map(|(_, n)| n)).unwrap_or_default();
            (a, name)
        });
        PICKER.lock(|p| {
            if let Some(p) = p.borrow_mut().as_mut() {
                *p = Picker::open(chosen);
            }
        });
        crate::redraw(Page::Picker);
        if self.shadow.goals().scan.is_none() {
            self.scan_request(PICKER_SCAN_S, None);
            self.scanner.for_picker = self.shadow.goals().scan.is_some();
        }
        if self.shadow.goals().scan.is_none() {
            ended(true);
        }
    }
}
