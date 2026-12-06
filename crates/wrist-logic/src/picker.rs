//! Choosing a sensor on the buttons: what a scan heard advertising the service wanted, nearest
//! first, a cursor the wearer moves, and a row to forget the sensor chosen.

/// Advertisers one scan tells apart: the wanted ones, and others whose name came first in a
/// scan response.
pub const POOL: usize = 16;
/// The bytes of a name kept, as printable ASCII.
pub const NAME_BYTES: usize = 20;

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
    /// Choose none.
    Forget,
}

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
    Forget,
    /// The scan heard none and is over: look again.
    LookAgain,
}

/// The list's rows, as [`Picker::rows`] orders them.
pub type Rows<A> = [Option<Row<A>>; POOL + 2];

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
    pub scan: Scan,
}

impl<A: Copy + PartialEq> Picker<A> {
    /// Opened with a scan starting, `chosen` the sensor wanted now and the name it was chosen by.
    #[must_use]
    pub fn open(chosen: Option<(A, Name)>) -> Self {
        Self {
            heard: [None; POOL],
            heard_n: 0,
            chosen: chosen.map(|(a, _)| a),
            chosen_name: chosen.map(|(_, n)| n).unwrap_or_default(),
            cursor: None,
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
        let new = Heard { address, rssi, name: name.map(Name::of).unwrap_or_default(), wanted, order: self.heard_n };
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

    /// The sensor wanted when the picker opened.
    #[must_use]
    pub const fn chosen(&self) -> Option<A> {
        self.chosen
    }

    /// The radio went, whatever the scan did.
    pub fn radio_off(&mut self) {
        self.scan = Scan::Off;
    }

    /// The scan is over: ended, stopped, or never started (`refused`).
    pub fn ended(&mut self, refused: bool) {
        if self.scan == Scan::Looking {
            self.scan = if refused { Scan::Refused } else { Scan::Done };
        }
    }

    /// The sensor chosen, first by the name it was chosen by while the scan has not heard it, then
    /// the wanted advertisers strongest first, then [`Row::Forget`] if a sensor is chosen.
    #[must_use]
    pub fn rows(&self) -> Rows<A> {
        let mut rows = [None; POOL + 2];
        let mut wanted: [Option<Heard<A>>; POOL] = [None; POOL];
        let mut n = 0;
        for h in self.heard.iter().flatten().filter(|h| h.wanted) {
            // Insertion, strongest first, the earlier heard first among equals.
            let mut at = n;
            while at > 0 && wanted[at - 1].is_some_and(|w: Heard<A>| (w.rssi, core::cmp::Reverse(w.order)) < (h.rssi, core::cmp::Reverse(h.order))) {
                wanted[at] = wanted[at - 1];
                at -= 1;
            }
            wanted[at] = Some(*h);
            n += 1;
        }
        let mut at = 0;
        if let Some(address) = self.chosen.filter(|&c| !wanted.iter().flatten().any(|h| h.address == c)) {
            rows[0] = Some(Row::Sensor { address, name: self.chosen_name, rssi: i8::MIN, chosen: true });
            at = 1;
        }
        for (row, h) in rows[at..].iter_mut().zip(wanted.iter().flatten()) {
            let chosen = self.chosen == Some(h.address);
            let name = if chosen && h.name.is_empty() { self.chosen_name } else { h.name };
            *row = Some(Row::Sensor { address: h.address, name, rssi: h.rssi, chosen });
        }
        if self.chosen.is_some() {
            rows[at + n] = Some(Row::Forget);
        }
        rows
    }

    /// The index of the row under the cursor; 0 when the list is empty.
    #[must_use]
    pub fn selected(&self) -> usize {
        let rows = self.rows();
        self.cursor.and_then(|c| rows.iter().flatten().position(|r| same(*r, c))).unwrap_or(0)
    }

    /// The cursor `by` rows on, held at either end.
    pub fn step(&mut self, by: isize) {
        let rows = self.rows();
        let n = rows.iter().flatten().count();
        if n == 0 {
            return;
        }
        let at = self.selected().saturating_add_signed(by).min(n - 1);
        self.cursor = rows[at];
    }

    /// What Select does now: `None` while the scan has found nothing yet.
    #[must_use]
    pub fn pick(&self) -> Option<Choice<A>> {
        if self.scan == Scan::Off {
            return Some(Choice::LookAgain);
        }
        match self.rows()[self.selected()] {
            Some(Row::Sensor { address, .. }) => Some(Choice::Sensor(address)),
            Some(Row::Forget) => Some(Choice::Forget),
            None if self.scan == Scan::Looking => None,
            None => Some(Choice::LookAgain),
        }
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
        (Row::Forget, Row::Forget) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addresses(p: &Picker<u8>) -> Vec<Option<u8>> {
        p.rows()
            .iter()
            .flatten()
            .map(|r| match r {
                Row::Sensor { address, .. } => Some(*address),
                Row::Forget => None,
            })
            .collect()
    }

    #[test]
    fn only_the_wanted_are_listed_nearest_first() {
        let mut p = Picker::open(None);
        p.heard(1, -70, Some(b"far"), true);
        p.heard(2, -40, Some(b"phone"), false);
        p.heard(3, -50, None, true);
        p.heard(4, -50, None, true);
        assert_eq!(addresses(&p), [Some(3), Some(4), Some(1)]);
        // A stronger report moves it up; a weaker one does not move it down.
        p.heard(1, -45, None, true);
        p.heard(3, -90, None, true);
        assert_eq!(addresses(&p), [Some(1), Some(3), Some(4)]);
    }

    #[test]
    fn a_name_from_a_scan_response_before_the_service_is_kept() {
        let mut p = Picker::open(None);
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
    fn forget_comes_last_once_a_sensor_is_chosen_and_the_chosen_is_marked() {
        let mut p = Picker::open(Some((2, Name::of(b"mine"))));
        assert_eq!((p.chosen(), Picker::<u8>::open(None).chosen()), (Some(2), None));
        // Linked, it does not advertise: listed first, by the name it was chosen by.
        assert_eq!(addresses(&p), [Some(2), None]);
        let Some(Row::Sensor { name, chosen: true, .. }) = p.rows()[0] else { panic!() };
        assert_eq!(name.as_str(), "mine");
        p.heard(1, -50, None, true);
        p.heard(2, -60, None, true);
        assert_eq!(addresses(&p), [Some(1), Some(2), None]);
        let chosen: Vec<bool> = p.rows().iter().flatten().filter_map(|r| match r {
            Row::Sensor { chosen, .. } => Some(*chosen),
            Row::Forget => None,
        }).collect();
        assert_eq!(chosen, [false, true]);
        // Heard without a name, it keeps the one it was chosen by.
        let Some(Row::Sensor { name, .. }) = p.rows()[1] else { panic!() };
        assert_eq!(name.as_str(), "mine");
        assert_eq!(Picker::<u8>::open(None).rows(), [None; POOL + 2]);
    }

    #[test]
    fn the_cursor_stays_on_its_sensor_when_a_nearer_one_is_heard() {
        let mut p = Picker::open(Some((9, Name::default())));
        // Unmoved, the cursor is on the first row, whichever that is: the chosen one, unheard.
        assert_eq!(p.pick(), Some(Choice::Sensor(9)));
        p.heard(9, -70, None, true);
        p.heard(1, -60, None, true);
        assert_eq!(p.pick(), Some(Choice::Sensor(1)));
        p.heard(2, -50, None, true);
        assert_eq!(p.pick(), Some(Choice::Sensor(2)));
        p.step(1);
        assert_eq!(p.pick(), Some(Choice::Sensor(1)));
        p.heard(3, -40, None, true);
        assert_eq!((p.selected(), p.pick()), (2, Some(Choice::Sensor(1))));
        // Held at either end.
        p.step(5);
        assert_eq!(p.pick(), Some(Choice::Forget));
        p.step(-9);
        assert_eq!(p.pick(), Some(Choice::Sensor(3)));
        assert_eq!(addresses(&p), [Some(3), Some(2), Some(1), Some(9), None]);
    }

    #[test]
    fn select_on_an_empty_list_waits_for_the_scan_then_looks_again() {
        let mut p = Picker::<u8>::open(None);
        p.step(1);
        assert_eq!(p.pick(), None);
        p.ended(false);
        assert_eq!((p.scan, p.pick()), (Scan::Done, Some(Choice::LookAgain)));
        let mut r = Picker::<u8>::open(None);
        r.ended(true);
        assert_eq!((r.scan, r.pick()), (Scan::Refused, Some(Choice::LookAgain)));
        // Ending twice keeps the first ending.
        r.ended(false);
        assert_eq!(r.scan, Scan::Refused);
    }

    #[test]
    fn with_the_radio_gone_select_only_looks_again() {
        let mut p = Picker::open(Some((9, Name::of(b"mine"))));
        p.heard(1, -50, None, true);
        p.ended(false);
        p.radio_off();
        for _ in 0..3 {
            assert_eq!(p.pick(), Some(Choice::LookAgain));
            p.step(1);
        }
        // Refused with the radio up, the chosen sensor can still be forgotten.
        let mut r = Picker::open(Some((9, Name::of(b"mine"))));
        r.ended(true);
        r.step(1);
        assert_eq!(r.pick(), Some(Choice::Forget));
    }

    #[test]
    fn nothing_is_heard_once_the_scan_is_over() {
        let mut p = Picker::open(None);
        p.ended(false);
        p.heard(1, -50, None, true);
        assert_eq!(addresses(&p), []);
    }

    #[test]
    fn a_full_pool_makes_room_for_the_wanted_never_for_the_cursor() {
        let mut p = Picker::open(None);
        let full = u8::try_from(POOL).unwrap();
        for a in 0..full {
            p.heard(a, -50 - i8::try_from(a).unwrap(), None, a < 2);
        }
        // An unwanted one gives way, the weakest first.
        p.heard(100, -99, None, true);
        assert!(addresses(&p).contains(&Some(100)));
        assert!(!p.heard.iter().flatten().any(|h| h.address == full - 1));
        // With every unwanted gone, a stronger wanted one takes the weakest wanted's place...
        for a in 200..200 + full {
            p.heard(a, -30, None, true);
        }
        assert_eq!(p.heard.iter().flatten().filter(|h| h.wanted).count(), POOL);
        assert!(!addresses(&p).contains(&Some(100)));
        // ...but a weaker one, or one no stronger, is not kept,
        p.heard(250, -98, None, true);
        p.heard(253, -30, None, true);
        assert!(!addresses(&p).contains(&Some(250)) && !addresses(&p).contains(&Some(253)));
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
