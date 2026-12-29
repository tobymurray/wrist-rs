use wrist_display::glass::pages::{compose_picker, ChosenPage, Label, Picker, PickerRow, PickerScan, EN_GB, FACES};
use wrist_display::glass::symbols::{symbol, Mark, Shape};
use wrist_display::glass::text::{Placed, Tint};

#[test]
fn pm5_picker_names_the_rower_without_a_heart_rate_symbol() {
    use wrist_display::glass::pages::{ATKINSON, POPPINS};
    let row = PickerRow::Sensor { label: Label::new("PM5 431337826 Row"), chosen: true };
    for faces in [&ATKINSON, &POPPINS] {
        let p = Picker { target: wrist_logic::pages::Target::Rower, ..Picker::window(&[row], 0, PickerScan::Done) };
        let (glass, short) = compose_picker(&p, &EN_GB, faces);
        assert_eq!(short, 0);
        let text: Vec<_> = glass.lines().map(Placed::text).collect();
        assert_eq!(text[0], "CHOOSE PM5");
        assert_eq!(text[1].trim_start_matches('>').trim_start(), "PM5 431337826 Row");
        assert_eq!(text[2], "Select chooses");
        let p = Picker { page: Some(ChosenPage { label: Label::new("PM5 431337826 Row"), try_again: true, selected: 0 }), ..p };
        let (glass, short) = compose_picker(&p, &EN_GB, faces);
        assert_eq!(short, 0);
        assert_eq!(glass.lines().next().unwrap().text(), "CHOOSE PM5");
    }
}

fn row(n: u8) -> PickerRow {
    PickerRow::Sensor { label: Label::new(&format!("strap {n}")), chosen: false }
}

/// The window keeps the cursor in view with a row before it where there is one, and fills itself
/// from the end of the list.
#[test]
fn the_window_keeps_the_cursor_in_view() {
    let all: Vec<_> = (0..6).map(row).collect();
    for (selected, first, at) in [(0, 0, 0), (1, 0, 1), (2, 1, 1), (4, 3, 1), (5, 3, 2)] {
        let p = Picker::window(&all, selected, PickerScan::Done);
        assert_eq!(p.rows, [Some(row(first)), Some(row(first + 1)), Some(row(first + 2))], "{selected}");
        assert_eq!(p.selected, at, "{selected}");
    }
    let p = Picker::window(&all[..2], 1, PickerScan::Done);
    assert_eq!((p.rows, p.selected), ([Some(row(0)), Some(row(1)), None], 1));
}

#[test]
fn a_label_is_printable_ascii_cut_to_its_bytes() {
    assert_eq!(Label::new("Polar H10 é").as_str(), "Polar H10 ??");
    assert_eq!(Label::new(&"a".repeat(30)).as_str().len(), wrist_display::glass::pages::LABEL_BYTES);
}

/// The row under the cursor is pointed at, large and black, the others grey; the chosen sensor
/// carries its symbol, and the last line says what Select does once the scan is over.
#[test]
fn the_cursor_row_is_pointed_at_and_the_chosen_carries_its_symbol() {
    let chosen = PickerRow::Sensor { label: Label::new("HR-SIM"), chosen: true };
    let p = Picker::window(&[chosen, row(1), row(2)], 1, PickerScan::Done);
    let (glass, short) = compose_picker(&p, &EN_GB, FACES);
    assert_eq!(short, 0);
    let lines: Vec<_> = glass.lines().map(|l: &Placed| (l.text().to_owned(), l.glyphs().all(|g| g.tint == Tint::Dim))).collect();
    assert_eq!(lines[0].0, "CHOOSE");
    assert!(lines[1].0.starts_with(heart()) && lines[1].0.ends_with(" HR-SIM") && lines[1].1, "{:?}", lines[1]);
    assert_eq!(lines[2], ("> strap 1".to_owned(), false));
    assert_eq!(lines[3], ("strap 2".to_owned(), true));
    assert_eq!(lines[4].0, "Select chooses");
    // The pointed row is in the larger face where all of it fits, else in the row's: the
    // pointer's width tells which.
    let pointer = |g: &wrist_display::glass::text::Glass, i: usize| g.lines().nth(i).and_then(|l: &Placed| l.glyphs().next()).map_or(0, |c| c.advance);
    let long = PickerRow::Sensor { label: Label::new("Polar H10 A1B2C3D4"), chosen: false };
    let (cut, short) = compose_picker(&Picker::window(&[row(1), long, row(2)], 1, PickerScan::Done), &EN_GB, FACES);
    assert_eq!((cut.lines().nth(2).map(Placed::text), short), (Some("> Polar H10 A1B2C3D4"), 0));
    assert!(pointer(&glass, 2) > pointer(&cut, 2), "{} vs {}", pointer(&glass, 2), pointer(&cut, 2));
    let looking = compose_picker(&Picker { scan: PickerScan::Looking, ..p }, &EN_GB, FACES).0;
    assert_eq!(looking.lines().last().map(Placed::text), Some("looking"));
    let off = compose_picker(&Picker { scan: PickerScan::Off, ..p }, &EN_GB, FACES).0;
    assert_eq!(off.lines().last().map(Placed::text), Some("Select looks again"));
    let refused = compose_picker(&Picker { scan: PickerScan::Refused, ..p }, &EN_GB, FACES).0;
    assert_eq!(refused.lines().last().map(Placed::text), Some("Select chooses"));
}

/// Select on the chosen opens its page: its whole name, then try again and forget it,
/// and Back to the list.
#[test]
fn the_chosen_sensors_page() {
    let page = ChosenPage { label: Label::new("Polar H10 720C3224"), try_again: true, selected: 1 };
    let p = Picker { page: Some(page), ..Picker::window(&[row(1)], 0, PickerScan::Done) };
    let (glass, short) = compose_picker(&p, &EN_GB, FACES);
    assert_eq!(short, 0);
    let lines: Vec<_> = glass.lines().map(|l: &Placed| (l.text().to_owned(), l.glyphs().all(|g| g.tint == Tint::Dim))).collect();
    assert_eq!(lines[0].0, "HEART RATE");
    assert_eq!(lines[1], ("Polar H10 720C3224".to_owned(), false));
    assert_eq!(lines[2], ("try again".to_owned(), true));
    assert_eq!(lines[3], ("> forget it".to_owned(), false));
    assert_eq!(lines[4].0, "Back: the list");
}

/// A chosen sensor not stopped has nothing to try again: its page offers only to forget it.
#[test]
fn the_chosen_sensors_page_not_stopped() {
    let page = ChosenPage { label: Label::new("Polar H10 720C3224"), try_again: false, selected: 0 };
    let p = Picker { page: Some(page), ..Picker::window(&[row(1)], 0, PickerScan::Done) };
    let (glass, _) = compose_picker(&p, &EN_GB, FACES);
    let lines: Vec<_> = glass.lines().map(|l: &Placed| l.text().to_owned()).collect();
    assert_eq!(lines, ["HEART RATE", "Polar H10 720C3224", "> forget it", "Back: the list"]);
}

/// A refused change is told in the hint's place, over the list and the chosen sensor's page,
/// whole in either typeface and clear of the rows.
#[test]
fn a_held_rower_says_so_in_the_hints_place() {
    use wrist_display::glass::pages::{ATKINSON, POPPINS};
    let page = ChosenPage { label: Label::new("PM5 431337826 Row"), try_again: true, selected: 1 };
    for faces in [&ATKINSON, &POPPINS] {
        for scan in [PickerScan::Looking, PickerScan::Done, PickerScan::Refused] {
            for page in [None, Some(page)] {
                let p = Picker { target: wrist_logic::pages::Target::Rower, page, held: true, ..Picker::window(&[row(1), row(2), row(3)], 2, scan) };
                let (glass, short) = compose_picker(&p, &EN_GB, faces);
                assert_eq!((glass.lines().last().map(Placed::text), short), (Some("not during a row"), 0));
                let ink: Vec<_> = glass.lines().map(Placed::ink_rows).collect();
                assert!(ink.windows(2).all(|w| w[0].end <= w[1].start), "{ink:?}");
            }
        }
    }
}

/// Every line of the picker, selected or not, stays clear of the next.
#[test]
fn the_rows_do_not_overlap() {
    let chosen = PickerRow::Sensor { label: Label::new("Polar H10 720C3224"), chosen: true };
    let all = [chosen, row(1), row(2)];
    for selected in 0..3 {
        let (glass, _) = compose_picker(&Picker::window(&all, selected, PickerScan::Done), &EN_GB, FACES);
        let ink: Vec<_> = glass.lines().map(Placed::ink_rows).collect();
        for w in ink.windows(2) {
            assert!(w[0].end <= w[1].start, "{selected}: {ink:?}");
        }
    }
}

fn heart() -> char {
    symbol(Shape::Heart, Mark::Solid)
}

/// A name too long for its row is cut, never the mark that says it is the one chosen.
#[test]
fn a_long_chosen_name_keeps_its_mark() {
    for name in ["Polar Sense B5A3F42C", "Polar OH1 00000000", "Garmin HRM-Pro:123456"] {
        let chosen = PickerRow::Sensor { label: Label::new(name), chosen: true };
        let (glass, _) = compose_picker(&Picker::window(&[chosen], 0, PickerScan::Done), &EN_GB, FACES);
        let row = glass.lines().nth(1).map_or_default(|l: &Placed| l.text().to_owned());
        assert!(row.trim_start_matches('>').trim_start().starts_with(heart()), "{name}: {row:?}");
    }
}

/// A row under the cursor cut anyway keeps its pointer: the pointer is dropped only to keep all of it.
#[test]
fn a_cut_row_under_the_cursor_keeps_its_pointer() {
    for name in ["Polar H10 A1B2C3D4", "Polar Sense B5A3F42C", "Garmin HRM-Pro:123456"] {
        let chosen = PickerRow::Sensor { label: Label::new(name), chosen: true };
        let (glass, short) = compose_picker(&Picker::window(&[chosen, row(1)], 0, PickerScan::Done), &EN_GB, FACES);
        let text = glass.lines().nth(1).map_or_default(|l: &Placed| l.text().to_owned());
        assert!(short != 0 && text.starts_with('>'), "{name}: {text:?} {short:#b}");
    }
}
