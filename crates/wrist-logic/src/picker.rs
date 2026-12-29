//! Choosing a sensor on the buttons: what a scan heard advertising the service wanted, nearest
//! first, a cursor the wearer moves, and behind the sensor chosen a page to try it again or forget it.

/// Advertisers one scan tells apart: the wanted ones, and others whose name came first in a
/// scan response.
pub const POOL: usize = 16;
/// The bytes of a name kept, as printable ASCII.
pub const NAME_BYTES: usize = 20;

/// Rows a list on the glass shows at once.
pub const ROWS: usize = 3;

/// The first row shown of a list of `len`: the [`ROWS`] from it keep `marked` in view, with one
/// before it where there is one.
#[must_use]
pub const fn window_start(len: usize, marked: usize) -> usize {
    let (before, last) = (marked.saturating_sub(1), len.saturating_sub(ROWS));
    if before < last { before } else { last }
}

/// An advertiser's name: printable ASCII, anything else as `?`, cut at [`NAME_BYTES`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Name {
    buf: [u8; NAME_BYTES],
    len: u8,
}

impl Name {
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        let mut name = Self::default();
        for (dst, &b) in name.buf.iter_mut().zip(bytes) {
            *dst = if (0x20..0x7F).contains(&b) { b } else { b'?' };
            name.len += 1;
        }
        name
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..usize::from(self.len)]).unwrap_or("")
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// One advertiser a scan heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Heard<A> {
    address: A,
    /// The strongest report, dBm: steadier than the latest for ordering.
    rssi: i8,
    name: Name,
    /// It advertised the service wanted.
    wanted: bool,
    /// When it was first heard, among this scan's: ties keep their order.
    order: u8,
}

/// A row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row<A> {
    Sensor {
        address: A,
        /// Empty when none was heard.
        name: Name,
        rssi: i8,
        /// The sensor chosen now.
        chosen: bool,
    },
}

/// A row of the chosen sensor's page, in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChosenRow {
    TryAgain,
    Forget,
}

/// The chosen sensor's page's rows: trying it again only once it has stopped, the only time a retry
/// acts.
const STOPPED_ROWS: [ChosenRow; 2] = [ChosenRow::TryAgain, ChosenRow::Forget];
const SOUGHT_ROWS: [ChosenRow; 1] = [ChosenRow::Forget];

/// Where the scan is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scan {
    Looking,
    Done,
    /// It could not run.
    Refused,
    /// The radio went: nothing listed can be reached.
    Off,
}

/// What Select does on the picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice<A> {
    Sensor(A),
    /// The chosen sensor's page opened.
    ChosenPage,
    TryAgain,
    Forget,
    /// The scan heard none and is over: look again.
    LookAgain,
}

/// The list's rows, as [`Picker::rows`] orders them.
pub type Rows<A> = [Option<Row<A>>; POOL + 1];

/// The picker while it is open: one scan's advertisers and the wearer's cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picker<A> {
    heard: [Option<Heard<A>>; POOL],
    heard_n: u8,
    chosen: Option<A>,
    /// The name the chosen sensor was chosen by, if known.
    chosen_name: Name,
    /// The row under the cursor, held by what it is so a nearer sensor heard later does not move
    /// it; `None`, the first row, until the wearer moves it.
    cursor: Option<Row<A>>,
    /// On the chosen sensor's page, the row under its cursor, held by what it is so a row offered
    /// or withdrawn beside it does not move it.
    page: Option<ChosenRow>,
    /// The chosen sensor has stopped.
    stopped: bool,
    /// The last Select would have changed the sensor while it was held.
    refused: bool,
    pub scan: Scan,
}

impl<A: Copy + PartialEq> Picker<A> {
    /// Opened with a scan starting, nothing chosen until [`Self::follow`] says.
    #[must_use]
    pub fn open() -> Self {
        Self {
            heard: [None; POOL],
            heard_n: 0,
            chosen: None,
            chosen_name: Name::default(),
            cursor: None,
            page: None,
            stopped: false,
            refused: false,
            scan: Scan::Looking,
        }
    }

    /// A report from `address`, kept in place of the weakest it outranks once the pool is full,
    /// never of the row under the cursor.
    pub fn heard(&mut self, address: A, rssi: i8, name: Option<&[u8]>, wanted: bool) {
        if self.scan != Scan::Looking {
            return;
        }
        if let Some(h) = self.heard.iter_mut().flatten().find(|h| h.address == address) {
            h.rssi = h.rssi.max(rssi);
            h.wanted |= wanted;
            if let Some(n) = name.filter(|n| !n.is_empty()) {
                h.name = Name::of(n);
            }
            return;
        }
        let new = Heard { address, rssi, name: name.map_or_default(Name::of), wanted, order: self.heard_n };
        let slot = if let Some(free) = self.heard.iter().position(Option::is_none) {
            free
        } else {
            let held = self.cursor_address();
            let weakest = |want: bool| {
                self.heard
                    .iter()
                    .enumerate()
                    .filter_map(|(i, h)| h.map(|h| (i, h)))
                    .filter(|(_, h)| h.wanted == want && Some(h.address) != held)
                    .min_by_key(|(_, h)| h.rssi)
            };
            match (weakest(false), wanted.then(|| weakest(true)).flatten()) {
                (Some((i, _)), _) => i,
                (None, Some((i, h))) if h.rssi < rssi => i,
                _ => return,
            }
        };
        self.heard[slot] = Some(new);
        self.heard_n = self.heard_n.saturating_add(1);
    }

    /// The sensor wanted now.
    #[must_use]
    pub const fn chosen(&self) -> Option<A> {
        self.chosen
    }

    /// The sensor wanted now, the name it was chosen by, and whether it has stopped; its page closes
    /// to the list when another is chosen, or when `try again` is withdrawn from under the cursor.
    pub fn follow(&mut self, chosen: Option<(A, Name)>, stopped: bool) {
        if chosen.map(|(a, _)| a) != self.chosen {
            self.page = None;
        }
        self.chosen = chosen.map(|(a, _)| a);
        self.chosen_name = chosen.map_or_default(|(_, n)| n);
        self.stopped = stopped;
        if self.page.is_some_and(|r| !self.chosen_rows().contains(&r)) {
            self.page = None;
        }
    }

    /// The radio went, whatever the scan did.
    pub fn radio_off(&mut self) {
        self.scan = Scan::Off;
        self.refused = false;
    }

    /// The scan is over: ended, stopped, or never started (`refused`).
    pub fn ended(&mut self, refused: bool) {
        if self.scan == Scan::Looking {
            self.scan = if refused { Scan::Refused } else { Scan::Done };
        }
    }

    /// The sensor chosen first, then the other wanted advertisers strongest first.
    #[must_use]
    pub fn rows(&self) -> Rows<A> {
        let mut rows = [None; POOL + 1];
        let mut wanted: [Option<Heard<A>>; POOL] = [None; POOL];
        for (n, h) in self.heard.iter().flatten().filter(|h| h.wanted && Some(h.address) != self.chosen).enumerate() {
            // Insertion, strongest first, the earlier heard first among equals.
            let mut at = n;
            while at > 0 && wanted[at - 1].is_some_and(|w: Heard<A>| (w.rssi, core::cmp::Reverse(w.order)) < (h.rssi, core::cmp::Reverse(h.order))) {
                wanted[at] = wanted[at - 1];
                at -= 1;
            }
            wanted[at] = Some(*h);
        }
        let mut at = 0;
        if let Some(address) = self.chosen {
            let heard = self.heard.iter().flatten().find(|h| h.address == address && h.wanted);
            let name = heard.map(|h| h.name).filter(|n| !n.is_empty()).unwrap_or(self.chosen_name);
            rows[0] = Some(Row::Sensor { address, name, rssi: heard.map_or(i8::MIN, |h| h.rssi), chosen: true });
            at = 1;
        }
        for (row, h) in rows[at..].iter_mut().zip(wanted.iter().flatten()) {
            *row = Some(Row::Sensor { address: h.address, name: h.name, rssi: h.rssi, chosen: false });
        }
        rows
    }

    /// On the chosen sensor's page, the row under its cursor; `None` on the list.
    #[must_use]
    pub fn chosen_page(&self) -> Option<ChosenRow> {
        self.page
    }

    /// The chosen sensor's page's rows, in order.
    #[must_use]
    pub const fn chosen_rows(&self) -> &'static [ChosenRow] {
        if self.stopped {
            &STOPPED_ROWS
        } else {
            &SOUGHT_ROWS
        }
    }

    /// Back from the chosen sensor's page to the list: whether it was open.
    pub fn back(&mut self) -> bool {
        self.refused = false;
        self.page.take().is_some()
    }

    /// The index of the row under the cursor; 0 when the list is empty.
    #[must_use]
    pub fn selected(&self) -> usize {
        let rows = self.rows();
        self.cursor.and_then(|c| rows.iter().flatten().position(|r| same(*r, c))).unwrap_or(0)
    }

    /// The cursor `by` rows on, held at either end.
    pub fn step(&mut self, by: isize) {
        self.refused = false;
        if let Some(row) = self.page {
            let rows = self.chosen_rows();
            let at = rows.iter().position(|&r| r == row).unwrap_or(0);
            self.page = Some(rows[at.saturating_add_signed(by).min(rows.len() - 1)]);
            return;
        }
        let rows = self.rows();
        let n = rows.iter().flatten().count();
        if n == 0 {
            return;
        }
        let at = self.selected().saturating_add_signed(by).min(n - 1);
        self.cursor = rows[at];
    }

    /// What Select does now, opening the chosen sensor's page when it is under the cursor: `None`
    /// while the scan has found nothing yet.
    pub fn pick(&mut self) -> Option<Choice<A>> {
        // With the radio gone a choice could not reach it, forgetting included.
        if self.scan == Scan::Off {
            return Some(Choice::LookAgain);
        }
        match self.chosen_page() {
            Some(ChosenRow::Forget) => return Some(Choice::Forget),
            Some(ChosenRow::TryAgain) => return Some(Choice::TryAgain),
            None => {}
        }
        match self.rows()[self.selected()] {
            Some(Row::Sensor { chosen: true, .. }) => {
                self.page = Some(self.chosen_rows()[0]);
                Some(Choice::ChosenPage)
            }
            Some(Row::Sensor { address, .. }) => Some(Choice::Sensor(address)),
            None if self.scan == Scan::Looking => None,
            None => Some(Choice::LookAgain),
        }
    }

    /// [`Self::pick`], refusing to choose or forget a sensor while the one chosen is `held`.
    pub fn pick_unless_held(&mut self, held: bool) -> Option<Choice<A>> {
        let choice = self.pick();
        self.refused = held && matches!(choice, Some(Choice::Sensor(_) | Choice::Forget));
        choice.filter(|_| !self.refused)
    }

    /// [`Self::pick_unless_held`] refused the last Select, the cursor has not moved since, and the
    /// sensor is still `held`.
    #[must_use]
    pub const fn refused(&self, held: bool) -> bool {
        self.refused && held
    }

    fn cursor_address(&self) -> Option<A> {
        match self.cursor {
            Some(Row::Sensor { address, .. }) => Some(address),
            _ => None,
        }
    }
}

/// The same row, whatever its signal or name now.
fn same<A: PartialEq>(a: Row<A>, b: Row<A>) -> bool {
    match (a, b) {
        (Row::Sensor { address: x, .. }, Row::Sensor { address: y, .. }) => x == y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Open, `a` chosen by `name` and `stopped` or not.
    fn chosen(a: u8, name: Name, stopped: bool) -> Picker<u8> {
        let mut p = Picker::open();
        p.follow(Some((a, name)), stopped);
        p
    }

    fn addresses(p: &Picker<u8>) -> Vec<u8> {
        p.rows().iter().flatten().map(|Row::Sensor { address, .. }| *address).collect()
    }

    #[test]
    fn only_the_wanted_are_listed_nearest_first() {
        let mut p = Picker::open();
        p.heard(1, -70, Some(b"far"), true);
        p.heard(2, -40, Some(b"phone"), false);
        p.heard(3, -50, None, true);
        p.heard(4, -50, None, true);
        assert_eq!(addresses(&p), [3, 4, 1]);
        // A stronger report moves it up; a weaker one does not move it down.
        p.heard(1, -45, None, true);
        p.heard(3, -90, None, true);
        assert_eq!(addresses(&p), [1, 3, 4]);
    }

    #[test]
    fn a_name_from_a_scan_response_before_the_service_is_kept() {
        let mut p = Picker::open();
        p.heard(7, -60, Some(b"HR-SIM"), false);
        assert_eq!(addresses(&p), []);
        p.heard(7, -60, None, true);
        let Some(Row::Sensor { name, .. }) = p.rows()[0] else { panic!() };
        assert_eq!(name.as_str(), "HR-SIM");
        // An empty name leaves the one heard.
        p.heard(7, -60, Some(b""), true);
        let Some(Row::Sensor { name, .. }) = p.rows()[0] else { panic!() };
        assert_eq!(name.as_str(), "HR-SIM");
    }

    #[test]
    fn a_name_is_printable_ascii_cut_to_its_bytes() {
        assert_eq!(Name::of(b"Polar H10 \xC3\xA9\x01").as_str(), "Polar H10 ???");
        assert_eq!(Name::of(&[b'a'; 30]).as_str().len(), NAME_BYTES);
        assert!(Name::of(b"").is_empty());
        assert!(!Name::of(b"x").is_empty());
    }

    #[test]
    fn the_chosen_leads_the_list() {
        let mut p = chosen(2, Name::of(b"mine"), false);
        assert_eq!((p.chosen(), Picker::<u8>::open().chosen()), (Some(2), None));
        // Linked, it does not advertise: listed first, by the name it was chosen by.
        assert_eq!(addresses(&p), [2]);
        let Some(Row::Sensor { name, chosen: true, .. }) = p.rows()[0] else { panic!() };
        assert_eq!(name.as_str(), "mine");
        // A nearer one heard goes below it.
        p.heard(1, -50, None, true);
        p.heard(2, -60, None, true);
        assert_eq!(addresses(&p), [2, 1]);
        let chosen: Vec<bool> = p.rows().iter().flatten().map(|Row::Sensor { chosen, .. }| *chosen).collect();
        assert_eq!(chosen, [true, false]);
        // Heard without a name, it keeps the one it was chosen by; with one, it shows it.
        let Some(Row::Sensor { name, rssi: -60, .. }) = p.rows()[0] else { panic!() };
        assert_eq!(name.as_str(), "mine");
        p.heard(2, -60, Some(b"Polar H10"), true);
        let Some(Row::Sensor { name, .. }) = p.rows()[0] else { panic!() };
        assert_eq!(name.as_str(), "Polar H10");
        assert_eq!(Picker::<u8>::open().rows(), [None; POOL + 1]);
    }

    #[test]
    fn a_chosen_sensor_not_stopped_can_only_be_forgotten() {
        let mut p = chosen(9, Name::default(), false);
        assert_eq!(p.pick(), Some(Choice::ChosenPage));
        assert_eq!(p.chosen_rows(), [ChosenRow::Forget]);
        p.step(1);
        assert_eq!(p.chosen_page(), Some(ChosenRow::Forget));
        assert_eq!(p.pick(), Some(Choice::Forget));
    }

    /// A sensor that stops while the picker is open is offered `try again` from then, the cursor
    /// held on the row it was on.
    #[test]
    fn a_stop_after_the_picker_opened_offers_try_again() {
        let mut p = chosen(9, Name::default(), false);
        assert_eq!(p.pick(), Some(Choice::ChosenPage));
        assert_eq!(p.chosen_rows(), [ChosenRow::Forget]);
        p.follow(Some((9, Name::default())), true);
        assert_eq!(p.chosen_rows(), [ChosenRow::TryAgain, ChosenRow::Forget]);
        assert_eq!(p.chosen_page(), Some(ChosenRow::Forget));
        p.step(-1);
        assert_eq!(p.pick(), Some(Choice::TryAgain));
    }

    /// `try again` withdrawn from under the cursor, the page closes to the list rather than leave
    /// Select on forget.
    #[test]
    fn try_again_withdrawn_under_the_cursor_leaves_the_page() {
        let mut p = chosen(9, Name::default(), true);
        assert_eq!(p.pick(), Some(Choice::ChosenPage));
        assert_eq!(p.chosen_page(), Some(ChosenRow::TryAgain));
        p.follow(Some((9, Name::default())), false);
        assert_eq!(p.chosen_page(), None);
        assert_eq!(p.pick(), Some(Choice::ChosenPage));
        assert_eq!(p.chosen_page(), Some(ChosenRow::Forget));
        // Withdrawn from beside the cursor, the page stays where it was.
        p.follow(Some((9, Name::default())), true);
        assert_eq!(p.chosen_page(), Some(ChosenRow::Forget));
        p.follow(Some((9, Name::default())), false);
        assert_eq!(p.chosen_page(), Some(ChosenRow::Forget));
    }

    /// Another sensor chosen while the picker is open, from the console, is the one it shows, its
    /// page closed so neither row acts under the old one's name.
    #[test]
    fn a_sensor_chosen_elsewhere_while_open_is_the_one_shown() {
        let mut p = chosen(9, Name::of(b"old"), false);
        p.heard(7, -50, Some(b"new"), true);
        assert_eq!(p.pick(), Some(Choice::ChosenPage));
        p.follow(Some((7, Name::of(b"new"))), true);
        assert_eq!(p.chosen_page(), None);
        assert_eq!(addresses(&p), [7]);
        assert_eq!(p.pick(), Some(Choice::ChosenPage));
        assert_eq!(p.chosen_page(), Some(ChosenRow::TryAgain));
        p.follow(None, false);
        assert_eq!((p.chosen(), p.chosen_page()), (None, None));
    }

    #[test]
    fn select_on_the_chosen_opens_its_page_to_try_again_or_forget() {
        let mut p = chosen(9, Name::default(), true);
        p.heard(1, -40, None, true);
        assert_eq!(p.chosen_page(), None);
        // A stray Select only opens the page; another only tries it again.
        assert_eq!(p.pick(), Some(Choice::ChosenPage));
        assert_eq!(p.chosen_page(), Some(ChosenRow::TryAgain));
        assert_eq!(p.pick(), Some(Choice::TryAgain));
        p.step(1);
        assert_eq!(p.pick(), Some(Choice::Forget));
        // Held at either end of the page.
        p.step(5);
        assert_eq!(p.chosen_page(), Some(ChosenRow::Forget));
        p.step(-5);
        assert_eq!(p.chosen_page(), Some(ChosenRow::TryAgain));
        // Back returns to the list where it was; Back again leaves.
        assert!(p.back());
        assert_eq!((p.chosen_page(), p.selected()), (None, 0));
        assert!(!p.back());
        p.step(1);
        assert_eq!(p.pick(), Some(Choice::Sensor(1)));
    }

    /// A held sensor can be tried again but neither replaced nor forgotten, and the refusal is
    /// told only until the next press.
    #[test]
    fn a_held_sensor_refuses_a_change_until_the_next_press() {
        let mut p = chosen(9, Name::of(b"mine"), true);
        p.heard(1, -40, None, true);
        p.step(1);
        assert_eq!((p.pick_unless_held(true), p.refused(true)), (None, true));
        // Neither the scan nor the core's status is a press.
        p.heard(2, -50, None, true);
        p.ended(false);
        p.follow(Some((9, Name::of(b"mine"))), true);
        assert_eq!((p.refused(true), p.selected()), (true, 1));
        p.step(-1);
        assert!(!p.refused(true));
        assert_eq!((p.pick_unless_held(true), p.refused(true)), (Some(Choice::ChosenPage), false));
        assert_eq!((p.pick_unless_held(true), p.refused(true)), (Some(Choice::TryAgain), false));
        p.step(1);
        assert_eq!((p.pick_unless_held(true), p.refused(true)), (None, true));
        assert_eq!(p.chosen_page(), Some(ChosenRow::Forget));
        assert!(p.back() && !p.refused(true));
        p.step(1);
        assert_eq!((p.pick_unless_held(true), p.refused(true)), (None, true));
        assert!(!p.refused(false));
        // Let go, the same Select is taken.
        assert_eq!((p.pick_unless_held(false), p.refused(true)), (Some(Choice::Sensor(1)), false));
    }

    /// With the radio gone Select looks again, held or not.
    #[test]
    fn a_refusal_ends_with_the_radio() {
        let mut p = chosen(9, Name::of(b"mine"), false);
        p.pick();
        assert_eq!((p.pick_unless_held(true), p.refused(true)), (None, true));
        p.radio_off();
        assert!(!p.refused(true));
        assert_eq!(p.pick_unless_held(true), Some(Choice::LookAgain));
    }

    #[test]
    fn a_held_sensor_still_lets_the_scan_run_again() {
        let mut p = Picker::<u8>::open();
        assert!(!p.refused(true));
        assert_eq!((p.pick_unless_held(true), p.refused(true)), (None, false));
        p.ended(false);
        assert_eq!((p.pick_unless_held(true), p.refused(true)), (Some(Choice::LookAgain), false));
    }

    #[test]
    fn the_cursor_stays_on_its_sensor_when_a_nearer_one_is_heard() {
        let mut p = Picker::open();
        p.heard(1, -60, None, true);
        assert_eq!(p.pick(), Some(Choice::Sensor(1)));
        // Unmoved, the cursor is on the first row, whichever that is.
        p.heard(2, -50, None, true);
        assert_eq!(p.pick(), Some(Choice::Sensor(2)));
        p.step(1);
        assert_eq!(p.pick(), Some(Choice::Sensor(1)));
        p.heard(3, -40, None, true);
        assert_eq!((p.selected(), p.pick()), (2, Some(Choice::Sensor(1))));
        // Held at either end.
        p.step(5);
        assert_eq!(p.pick(), Some(Choice::Sensor(1)));
        p.step(-9);
        assert_eq!(p.pick(), Some(Choice::Sensor(3)));
        assert_eq!(addresses(&p), [3, 2, 1]);
    }

    #[test]
    fn select_on_an_empty_list_waits_for_the_scan_then_looks_again() {
        let mut p = Picker::<u8>::open();
        p.step(1);
        assert_eq!(p.pick(), None);
        p.ended(false);
        assert_eq!((p.scan, p.pick()), (Scan::Done, Some(Choice::LookAgain)));
        let mut r = Picker::<u8>::open();
        r.ended(true);
        assert_eq!((r.scan, r.pick()), (Scan::Refused, Some(Choice::LookAgain)));
        // Ending twice keeps the first ending.
        r.ended(false);
        assert_eq!(r.scan, Scan::Refused);
    }

    #[test]
    fn with_the_radio_gone_select_only_looks_again() {
        let mut p = chosen(9, Name::of(b"mine"), true);
        p.heard(1, -50, None, true);
        p.ended(false);
        // The chosen sensor's page open when the radio goes: neither row reaches it.
        assert_eq!(p.pick(), Some(Choice::ChosenPage));
        p.radio_off();
        assert_eq!(p.pick(), Some(Choice::LookAgain));
        p.step(1);
        assert_eq!(p.pick(), Some(Choice::LookAgain));
        assert!(p.back());
        for _ in 0..2 {
            assert_eq!(p.pick(), Some(Choice::LookAgain));
            p.step(1);
        }
    }

    #[test]
    fn nothing_is_heard_once_the_scan_is_over() {
        let mut p = Picker::open();
        p.ended(false);
        p.heard(1, -50, None, true);
        assert_eq!(addresses(&p), []);
    }

    #[test]
    fn a_full_pool_makes_room_for_the_wanted_never_for_the_cursor() {
        let mut p = Picker::open();
        let full = u8::try_from(POOL).unwrap();
        for a in 0..full {
            p.heard(a, -50 - i8::try_from(a).unwrap(), None, a < 2);
        }
        // An unwanted one gives way, the weakest first.
        p.heard(100, -99, None, true);
        assert!(addresses(&p).contains(&100));
        assert!(!p.heard.iter().flatten().any(|h| h.address == full - 1));
        // With every unwanted gone, a stronger wanted one takes the weakest wanted's place...
        for a in 200..200 + full {
            p.heard(a, -30, None, true);
        }
        assert_eq!(p.heard.iter().flatten().filter(|h| h.wanted).count(), POOL);
        assert!(!addresses(&p).contains(&100));
        // ...but a weaker one, or one no stronger, is not kept,
        p.heard(250, -98, None, true);
        p.heard(253, -30, None, true);
        assert!(!addresses(&p).contains(&250) && !addresses(&p).contains(&253));
        // and an unwanted one has no room.
        p.heard(251, -10, Some(b"x"), false);
        assert!(!p.heard.iter().flatten().any(|h| h.address == 251));
        // The row under the cursor stays though weakest.
        p.step(isize::try_from(POOL).unwrap());
        let Some(Choice::Sensor(held)) = p.pick() else { panic!() };
        p.heard(252, -1, None, true);
        assert_eq!(p.pick(), Some(Choice::Sensor(held)));
    }
}
