use wrist_logic::radio::{Switch, Way};

const LENT: Switch = Switch::at_boot(false, Some(Way::Air));

#[test]
fn an_update_over_the_air_brings_up_a_radio_saved_off() {
    assert_eq!(LENT, Switch::Lent);
    assert!(LENT.on());
}

#[test]
fn nothing_else_changes_the_saved_choice() {
    for unkept in [None, Some(Way::Cable)] {
        assert_eq!(Switch::at_boot(false, unkept), Switch::Off);
    }
    for unkept in [None, Some(Way::Cable), Some(Way::Air)] {
        assert_eq!(Switch::at_boot(true, unkept), Switch::On);
    }
    assert!(Switch::On.on() && !Switch::Off.on());
}

#[test]
fn a_lent_radio_goes_back_once_kept_and_the_link_has_ended() {
    for (kept, in_use, back, when) in [
        (false, false, false, "waiting for a central"),
        (false, true, false, "linked, not kept yet"),
        (true, true, false, "kept, and the link still reading it"),
        (true, false, true, "the link dropped"),
    ] {
        assert_eq!(LENT.due_back(kept, in_use), back, "{when}");
    }
}

#[test]
fn a_link_that_drops_before_the_update_is_kept_leaves_the_radio_on() {
    assert!(!LENT.due_back(false, true));
    assert!(!LENT.due_back(false, false));
}

#[test]
fn kept_over_the_cable_with_no_link_gives_the_radio_back() {
    assert!(LENT.due_back(true, false));
}

#[test]
fn a_choice_replaces_the_loan() {
    assert_eq!(Switch::chosen(false), Switch::Off, "an explicit off before it is kept");
    assert_eq!(Switch::chosen(true), Switch::On);
    for s in [Switch::Off, Switch::On] {
        for (kept, in_use) in [(false, false), (false, true), (true, true), (true, false)] {
            assert!(!s.due_back(kept, in_use), "{s:?} is not a loan");
        }
    }
}
