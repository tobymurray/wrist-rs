use wrist_display::glass::pages::{compose_picker, Label, Picker, PickerRow, PickerScan, EN_GB, FACES};
use wrist_display::glass::symbols::{symbol, Mark, Shape};
use wrist_display::glass::text::{Placed, Tint};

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

/// The row under the cursor is black, the others grey; the chosen sensor carries its symbol, and
/// the last line says what Select does once the scan is over.
#[test]
fn the_cursor_row_is_black_and_the_chosen_carries_its_symbol() {
    let chosen = PickerRow::Sensor { label: Label::new("HR-SIM"), chosen: true };
    let p = Picker::window(&[row(1), chosen, PickerRow::Forget], 1, PickerScan::Done);
    let (glass, short) = compose_picker(&p, &EN_GB, FACES);
    assert_eq!(short, 0);
    let lines: Vec<_> = glass.lines().map(|l: &Placed| (l.text().to_owned(), l.glyphs().all(|g| g.tint == Tint::Dim))).collect();
    assert_eq!(lines[0].0, "CHOOSE");
    assert_eq!(lines[1], ("strap 1".to_owned(), true));
    assert!(lines[2].0.starts_with(heart()) && lines[2].0.ends_with(" HR-SIM") && !lines[2].1, "{:?}", lines[2]);
    assert_eq!(lines[3], ("forget it".to_owned(), true));
    assert_eq!(lines[4].0, "Select chooses");
    let looking = compose_picker(&Picker { scan: PickerScan::Looking, ..p }, &EN_GB, FACES).0;
    assert_eq!(looking.lines().last().map(Placed::text), Some("looking"));
    let off = compose_picker(&Picker { scan: PickerScan::Off, ..p }, &EN_GB, FACES).0;
    assert_eq!(off.lines().last().map(Placed::text), Some("Select looks again"));
    let refused = compose_picker(&Picker { scan: PickerScan::Refused, ..p }, &EN_GB, FACES).0;
    assert_eq!(refused.lines().last().map(Placed::text), Some("Select chooses"));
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
        let row = glass.lines().nth(1).map(|l: &Placed| l.text().to_owned()).unwrap_or_default();
        assert!(row.starts_with(heart()), "{name}: {row:?}");
    }
}
