use wrist_logic::alarm_editor::{Change, Choice, Draft, Editor, Field, ListRow, Rows, Shown, View};
use wrist_logic::pages::LogicalButton::{self, Back, Down, Select, Up};
use wrist_logic::pages::Press;
use wrist_logic::time::alarms::{Alarm, Alarms, Days};

/// The editor over its alarms, `None` once a press left it.
struct Watch {
    alarms: Alarms,
    editor: Option<Editor>,
}

impl Watch {
    fn with(alarms: &[(u8, u8, Days)]) -> Self {
        let mut all = Alarms::new();
        for &(h, m, days) in alarms {
            all.set(Alarm::new(h, m, days).unwrap());
        }
        Self { editor: Some(Editor::open(&all)), alarms: all }
    }

    fn press(&mut self, button: LogicalButton, long: bool) {
        let (editor, change) = self.editor.unwrap().press(Press { button, long }, &self.alarms);
        self.editor = editor;
        if let Some(change) = change {
            change.apply(&mut self.alarms);
        }
    }

    fn short(&mut self, buttons: &[LogicalButton]) {
        for &b in buttons {
            self.press(b, false);
        }
    }

    fn draft(&self) -> Draft {
        match self.editor {
            Some(Editor::Setting(draft)) => draft,
            other => panic!("not setting: {other:?}"),
        }
    }

    fn list(&self) -> Vec<(u16, bool, Days)> {
        self.alarms.iter().map(|a| (a.at, a.on, a.days)).collect()
    }
}

#[test]
fn half_past_seven_once_is_nine_presses_from_no_alarms() {
    let mut w = Watch::with(&[]);
    w.short(&[Select, Up, Up, Up, Up, Up, Up, Select, Select]);
    assert_eq!(w.list(), [(450, true, Days::ONCE)]);
    assert_eq!(w.editor, Some(Editor::List(ListRow::At(450))), "back on the list, on the alarm set");
}

#[test]
fn up_and_down_change_the_field_and_wrap_within_it() {
    let mut w = Watch::with(&[]);
    assert_eq!(w.draft(), Draft { of: None, at: 420, days: Days::ONCE, field: Field::Hour });
    w.short(&[Down; 8]);
    assert_eq!(w.draft().at, 23 * 60);
    w.short(&[Up]);
    assert_eq!(w.draft().at, 0);
    w.press(Up, true);
    assert_eq!(w.draft().at, 0, "a long press leaves the hour");

    w.short(&[Select, Down]);
    assert_eq!(w.draft().at, 55, "the hour does not move with it");
    w.short(&[Up, Up]);
    w.press(Up, true);
    w.press(Up, true);
    assert_eq!(w.draft().at, 7);
    w.short(&[Up]);
    assert_eq!(w.draft().at, 10, "to the next five");
    w.press(Down, true);
    assert_eq!(w.draft().at, 9);
    w.short(&[Down]);
    assert_eq!(w.draft().at, 5);
    w.short(&[Down]);
    w.press(Down, true);
    assert_eq!(w.draft().at, 59);

    w.short(&[Select]);
    for days in [Days::EVERY_DAY, Days::WEEKDAYS, Days::WEEKENDS, Days::ONCE] {
        w.short(&[Down]);
        assert_eq!(w.draft().days, days);
    }
    w.short(&[Up]);
    assert_eq!(w.draft().days, Days::WEEKENDS);
}

#[test]
fn every_minute_is_a_few_presses_away() {
    for minute in 0..60 {
        let mut w = Watch::with(&[]);
        w.short(&[Select]);
        let up = minute <= 30;
        let mut presses = 0;
        while w.draft().at != 420 + minute {
            let away = if up { minute - w.draft().at % 60 } else { (w.draft().at + 60 - minute) % 60 };
            w.press(if up { Up } else { Down }, away < 5);
            presses += 1;
        }
        assert!(presses <= 9, "{minute}: {presses}");
    }
}

#[test]
fn back_goes_back_a_field_and_from_the_hour_keeps_nothing() {
    let mut w = Watch::with(&[(8, 0, Days::EVERY_DAY)]);
    w.short(&[Select, Up, Select, Up, Select, Down, Back, Back]);
    assert_eq!(w.draft(), Draft { of: None, at: 485, days: Days::EVERY_DAY, field: Field::Hour }, "what was set stays set");
    w.short(&[Back]);
    assert_eq!(w.editor, Some(Editor::List(ListRow::New)));
    w.short(&[Back]);
    assert_eq!(w.editor, None);
    assert_eq!(w.list(), [(480, true, Days::EVERY_DAY)]);

    let mut w = Watch::with(&[]);
    w.short(&[Back]);
    assert_eq!(w.editor, None, "with no alarms there is no list to go back to");
}

#[test]
fn the_cursor_visits_new_then_every_alarm_in_order_and_wraps() {
    let mut w = Watch::with(&[(9, 0, Days::ONCE), (6, 30, Days::ONCE), (22, 15, Days::ONCE)]);
    let order = [ListRow::At(390), ListRow::At(540), ListRow::At(1335), ListRow::New];
    for row in order {
        w.short(&[Down]);
        assert_eq!(w.editor, Some(Editor::List(row)));
    }
    for row in order.iter().rev().skip(1).chain([&ListRow::New]) {
        w.short(&[Up]);
        assert_eq!(w.editor, Some(Editor::List(*row)));
    }
}

#[test]
fn two_selects_turn_an_alarm_off_and_two_more_on() {
    let mut w = Watch::with(&[(6, 30, Days::WEEKDAYS)]);
    w.short(&[Down, Select, Select]);
    assert_eq!(w.list(), [(390, false, Days::WEEKDAYS)]);
    w.short(&[Select, Select]);
    assert_eq!(w.list(), [(390, true, Days::WEEKDAYS)]);
}

#[test]
fn an_edit_moves_the_alarm_turns_it_on_and_replaces_one_already_there() {
    let mut w = Watch::with(&[(6, 0, Days::WEEKDAYS), (7, 0, Days::ONCE), (8, 0, Days::EVERY_DAY)]);
    w.short(&[Down, Select, Select]);
    // 06:00, now off: edited to 07:00, where there is one.
    w.short(&[Select, Down, Select]);
    assert_eq!(w.draft(), Draft { of: Some(360), at: 360, days: Days::WEEKDAYS, field: Field::Hour });
    w.short(&[Up, Select, Select, Select]);
    assert_eq!(w.list(), [(420, true, Days::WEEKDAYS), (480, true, Days::EVERY_DAY)]);
    assert_eq!(w.editor, Some(Editor::List(ListRow::At(420))));

    w.short(&[Select, Down, Select, Up, Back]);
    assert_eq!(w.editor, Some(Editor::Chosen(420, Choice::Edit)), "left at the hour, the alarm is as it was");
    assert_eq!(w.list().len(), 2);
}

#[test]
fn a_delete_leaves_the_cursor_on_the_next_alarm() {
    let mut w = Watch::with(&[(6, 0, Days::ONCE), (7, 0, Days::ONCE), (8, 0, Days::ONCE)]);
    w.short(&[Down, Down]);
    for row in [ListRow::At(480), ListRow::At(360), ListRow::New] {
        w.short(&[Select, Up, Select]);
        assert_eq!(w.editor, Some(Editor::List(row)));
    }
    assert!(w.alarms.is_empty());
}

#[test]
fn once_the_console_deletes_its_alarm_the_editor_is_on_the_list_it_shows() {
    let w = Watch::with(&[(6, 0, Days::ONCE)]);
    for editor in [Editor::List(ListRow::At(400)), Editor::Chosen(400, Choice::Turn), Editor::Chosen(400, Choice::Delete)] {
        assert_eq!(editor.view(&w.alarms, |_| Some(1)), View::List(Rows::list(&w.alarms, ListRow::New), None));
        for (button, long) in LogicalButton::ALL.into_iter().flat_map(|b| [(b, false), (b, true)]) {
            let press = Press { button, long };
            assert_eq!(editor.press(press, &w.alarms), Editor::List(ListRow::New).press(press, &w.alarms), "{editor:?} {press:?}");
        }
    }
}

#[test]
fn the_page_shows_where_the_editor_is() {
    let w = Watch::with(&[(6, 0, Days::ONCE), (7, 0, Days::WEEKDAYS)]);
    let alarm = w.alarms.get(420).unwrap();
    let rings_in = |a: Alarm| (a == alarm).then_some(75);
    assert_eq!(Editor::List(ListRow::New).view(&w.alarms, rings_in), View::List(Rows::list(&w.alarms, ListRow::New), None));
    assert_eq!(Editor::List(ListRow::At(420)).view(&w.alarms, rings_in), View::List(Rows::list(&w.alarms, ListRow::At(420)), Some(75)));
    assert_eq!(Editor::Chosen(420, Choice::Edit).view(&w.alarms, rings_in), View::Chosen(alarm, Choice::Edit));
    let draft = Draft { of: None, at: 425, days: Days::ONCE, field: Field::Minute };
    assert_eq!(Editor::Setting(draft).view(&w.alarms, rings_in), View::Setting(draft));
}

#[test]
fn a_long_press_anywhere_but_the_minute_does_nothing() {
    let w = Watch::with(&[(6, 0, Days::ONCE)]);
    let draft = |field| Editor::Setting(Draft { of: None, at: 420, days: Days::ONCE, field });
    for editor in [Editor::List(ListRow::New), Editor::List(ListRow::At(360)), Editor::Chosen(360, Choice::Delete), draft(Field::Hour), draft(Field::Days)] {
        for button in LogicalButton::ALL {
            assert_eq!(editor.press(Press { button, long: true }, &w.alarms), (Some(editor), None));
        }
    }
    for button in [Select, Back] {
        assert_eq!(draft(Field::Minute).press(Press { button, long: true }, &w.alarms), (Some(draft(Field::Minute)), None));
    }
}

#[test]
fn the_lists_keep_the_marked_row_in_view() {
    let times = |r: Rows| r.rows.map(|r| r.map(|s| if let Shown::Alarm(a) = s { a.at } else { 9999 }));
    let mut alarms = Alarms::new();
    assert_eq!((times(Rows::list(&alarms, ListRow::New)), Rows::overview(&alarms, None)), ([Some(9999), None, None], Rows::default()));
    for h in 1..=5 {
        alarms.set(Alarm::new(h, 0, Days::ONCE).unwrap());
    }
    for (row, shown, marked) in [
        (ListRow::New, [9999, 60, 120], 0),
        (ListRow::At(60), [9999, 60, 120], 1),
        (ListRow::At(180), [120, 180, 240], 1),
        (ListRow::At(300), [180, 240, 300], 2),
    ] {
        let rows = Rows::list(&alarms, row);
        assert_eq!((times(rows), rows.marked), (shown.map(Some), Some(marked)), "{row:?}");
    }
    let rows = Rows::overview(&alarms, Some(240));
    assert_eq!((times(rows), rows.marked), ([Some(180), Some(240), Some(300)], Some(1)));
    assert_eq!(times(Rows::overview(&alarms, None)), [Some(60), Some(120), Some(180)]);
}

#[test]
fn turning_one_off_keeps_it_where_it_is() {
    let alarm = Alarm::new(6, 0, Days::ONCE).unwrap();
    let mut w = Watch::with(&[(6, 0, Days::ONCE)]);
    let (_, change) = Editor::Chosen(360, Choice::Turn).press(Press { button: Select, long: false }, &w.alarms);
    assert_eq!(change, Some(Change::Set(Alarm { on: false, ..alarm }, None)));
    change.unwrap().apply(&mut w.alarms);
    assert_eq!(w.alarms.len(), 1);
}
