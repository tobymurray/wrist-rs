mod common;

use common::*;
use wrist_ble::{Activities, Admitted, Change, ConnHandle, ConnParams, Duration, Exclusion, FailureKind, Instant, Micros, Millis, PairingStep, SchedKind, Schedule, Reason};
use wrist_ble::policy::chip::{self, Chip, ChipMachine, FaultCause, StartId};
use wrist_ble::policy::goals::Power;
use wrist_ble::policy::peripheral::{self as per, Event, Peripheral, Stage, StopReason, Then, GIVE_UP};
use wrist_ble::policy::phone::{self, Action, Ask, Phones, PhoneLink, Security, Step};
use wrist_ble::policy::plan::{fingerprint, Conflict, Refused, REFUSED_CAPACITY, REFUSED_FOR};
use wrist_ble::policy::status::PeerState;

const NONE: Vec<Action> = Vec::new();

fn discoverable() -> Phones {
    Phones::OFF.step(t(0), phone::Event::RadioOn).0
}

fn up(at: u64) -> Phones {
    discoverable().step(t(at), phone::Event::LinkUp(phone(), peer())).0
}

fn actions(p: Phones, at: u64, e: phone::Event) -> (Phones, Vec<Action>) {
    let (p, a) = p.step(t(at), e);
    (p, a.iter().collect())
}

#[test]
fn phone_asks_an_unencrypted_link_to_pair_once() {
    let p = up(0);
    assert_eq!(p.deadline(), Some(t(5_000)));
    let (p, a) = actions(p, 1_500, phone::Event::Tick);
    assert_eq!(a, NONE);
    let (p, a) = actions(p, 5_000, phone::Event::Tick);
    assert_eq!(a, [Action::RequestSecurity(phone())]);
    assert_eq!(p.deadline(), Some(t(5_000) + phone::SECURITY_REQUEST_OUTCOME), "its outcome");
    assert_eq!(actions(p, 9_000, phone::Event::Tick).1, NONE);
    assert_eq!(actions(p, 60_000, phone::Event::Tick).1, NONE);
}

/// No parameter ask before encryption, however long the link has been up unencrypted.
#[test]
fn phone_parameters_wait_for_encryption() {
    let p = up(0);
    assert!(!p.first().is_some_and(PhoneLink::may_ask_params));
    let (p, _) = actions(p, 5_000, phone::Event::Tick);
    assert!(!p.first().is_some_and(PhoneLink::may_ask_params));
    let (p, _) = actions(p, 60_000, phone::Event::Encryption(phone(), true));
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
}

#[test]
fn phone_encrypted_in_time_is_never_asked() {
    let (p, _) = actions(up(0), 800, phone::Event::Encryption(phone(), true));
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
    assert_eq!(actions(p, 6_000, phone::Event::Tick).1, NONE);
}

#[test]
fn phone_parameters_wait_out_a_pairing() {
    let (p, _) = actions(up(0), 500, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(1))));
    assert!(!p.first().is_some_and(PhoneLink::may_ask_params));
    let (p, _) = actions(p, 3_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
}

#[test]
fn phone_numeric_comparison_is_left_to_the_chips_timeout() {
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    let deadline = 1_000 + u64::from(phone::NUMERIC_DEADLINE.0);
    assert_eq!(p.deadline(), Some(t(deadline)));
    let (p, a) = actions(p, deadline, phone::Event::Tick);
    assert_eq!(a, NONE);
    assert!(matches!(p.first(), Some(l) if matches!(l.security, Security::Pairing { .. })));
    assert_eq!((p.ask(), p.deadline()), (None, Some(t(deadline) + phone::NUMERIC_BACKSTOP)));
    let (p, a) = actions(p, deadline + 2, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, NONE);
    assert!(matches!(p.first(), Some(l) if l.security == Security::Unsecured));
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
}

#[test]
fn phone_numeric_comparison_the_chip_never_ends_is_refused_at_the_backstop() {
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    let backstop = 1_000 + u64::from(phone::NUMERIC_DEADLINE.0 + phone::NUMERIC_BACKSTOP.0);
    let (p, a) = actions(p, backstop - 1, phone::Event::Tick);
    assert_eq!(a, NONE);
    let (p, a) = actions(p, backstop, phone::Event::Tick);
    assert_eq!(a, [Action::ConfirmNumeric(phone(), false)]);
    assert!(matches!(p.first(), Some(l) if l.security == Security::Unsecured));
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
    assert_eq!(p.deadline(), None);
    assert_eq!(actions(p, backstop + 500, phone::Event::Answer(wrist_ble::SixDigits::from_low_digits(42), true)).1, NONE);
    // The chip's refusal, late, changes nothing.
    let (q, a) = actions(p, backstop + 600, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!((q, a), (p, NONE));
}

#[test]
fn phone_numeric_backstop_after_a_lost_bond_tells_it() {
    let (p, _) = actions(up(0), 500, phone::Event::BondLost(phone()));
    let (p, _) = actions(p, 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    let backstop = 1_000 + u64::from(phone::NUMERIC_DEADLINE.0 + phone::NUMERIC_BACKSTOP.0);
    assert_eq!(actions(p, backstop, phone::Event::Tick).1, [Action::ConfirmNumeric(phone(), false), Action::TellBondLost(phone())]);
}

#[test]
fn phone_answer_past_the_chips_timeout_is_not_passed_on() {
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    let deadline = 1_000 + u64::from(phone::NUMERIC_DEADLINE.0);
    let (p, a) = actions(p, deadline, phone::Event::Answer(wrist_ble::SixDigits::from_low_digits(42), true));
    assert_eq!(a, NONE);
    assert_eq!((p.ask(), p.deadline()), (None, Some(t(deadline) + phone::NUMERIC_BACKSTOP)));
}

/// An answer to other digits, such as a press queued behind a new comparison, is not passed on.
#[test]
fn phone_answer_to_other_digits_is_not_passed_on() {
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    assert_eq!(actions(p, 2_000, phone::Event::Answer(wrist_ble::SixDigits::from_low_digits(41), true)), (p, NONE));
}

/// Refused by the driver: a comparison is answered no, a passkey never given.
#[test]
fn phone_pairing_refused_asks_nothing() {
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    let (p, a) = actions(p, 1_100, phone::Event::Refuse(phone()));
    assert_eq!(a, [Action::ConfirmNumeric(phone(), false)]);
    assert_eq!((p.ask(), p.deadline()), (None, Some(t(1_100) + phone::PAIRING_OUTCOME)));
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::PasskeyWanted));
    let (p, a) = actions(p, 1_100, phone::Event::Refuse(phone()));
    assert_eq!(a, NONE);
    assert!(p.wants_passkey().is_none());
    assert_eq!(actions(p, 1_200, phone::Event::Passkey(phone(), wrist_ble::SixDigits::from_low_digits(42))), (p, NONE));
    let backstop = t(1_000) + phone::NUMERIC_DEADLINE + phone::NUMERIC_BACKSTOP;
    assert_eq!(p.deadline(), Some(backstop));
    let (p, a) = actions(p, backstop.0, phone::Event::Tick);
    assert_eq!(a, NONE);
    assert!(matches!(p.first(), Some(l) if l.security == Security::Unsecured));
}

#[test]
fn phone_answer_is_passed_on_once() {
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    let (p, a) = actions(p, 2_000, phone::Event::Answer(wrist_ble::SixDigits::from_low_digits(42), true));
    assert_eq!(a, [Action::ConfirmNumeric(phone(), true)]);
    let (p, a) = actions(p, 2_100, phone::Event::Answer(wrist_ble::SixDigits::from_low_digits(42), true));
    assert_eq!(a, NONE);
    let (p, _) = actions(p, 2_500, phone::Event::Encryption(phone(), true));
    assert!(matches!(p.first(), Some(l) if l.security == Security::Secure));
}

#[test]
fn phone_pairing_with_no_outcome_fails_after_the_security_managers_timeout() {
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    let (p, _) = actions(p, 2_000, phone::Event::Answer(wrist_ble::SixDigits::from_low_digits(42), true));
    assert_eq!(p.deadline(), Some(t(2_000) + phone::PAIRING_OUTCOME));
    let (p, _) = actions(p, 31_999, phone::Event::Tick);
    assert!(matches!(p.first(), Some(l) if matches!(l.security, Security::Pairing { .. })));
    let (p, a) = actions(p, 32_000, phone::Event::Tick);
    assert_eq!(a, NONE);
    assert!(matches!(p.first(), Some(l) if l.security == Security::Unsecured));
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
}

#[test]
fn phone_pairing_with_no_outcome_after_a_lost_bond_tells_it() {
    let (p, _) = actions(up(0), 500, phone::Event::BondLost(phone()));
    let (p, _) = actions(p, 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    let (p, _) = actions(p, 2_000, phone::Event::Answer(wrist_ble::SixDigits::from_low_digits(42), true));
    let (_, a) = actions(p, 32_000, phone::Event::Tick);
    assert_eq!(a, [Action::TellBondLost(phone())]);
}

/// The phone offered a key this device lost: told once, and the link is a failed pairing.
#[test]
fn phone_offering_a_key_this_device_lost_is_told_to_forget_it() {
    let (p, a) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::LocalKeyMissing));
    assert_eq!(a, [Action::TellOldKey(phone())]);
    assert!(matches!(p.first(), Some(l) if l.security == Security::Unsecured));
    assert!(p.first().is_some_and(PhoneLink::may_ask_params), "as any failed pairing");
}

/// The phone lost this device's key: its bond is lost, told at once, with no rebond to allow
/// until the chip reports one.
#[test]
fn phone_missing_its_key_has_lost_its_bond() {
    let (p, a) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::PeerKeyMissing));
    assert_eq!(a, [Action::TellBondLost(phone())]);
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
    let (_, a) = actions(p, 2_000, phone::Event::BondLost(phone()));
    assert_eq!(a, [Action::AllowRebond(phone())], "told once");
}

#[test]
fn phone_bond_lost_is_told_in_either_order() {
    let (p, a) = actions(up(0), 100, phone::Event::BondLost(phone()));
    assert_eq!(a, [Action::AllowRebond(phone())]);
    let (_, a) = actions(p, 30_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, [Action::TellBondLost(phone())]);

    let (p, a) = actions(up(0), 100, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, NONE);
    let (p, a) = actions(p, 30_000, phone::Event::BondLost(phone()));
    assert_eq!(a, [Action::AllowRebond(phone()), Action::TellBondLost(phone())]);
    let (_, a) = actions(p, 31_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, NONE);
}

/// The driver's passkey goes to the chip once, and only for the pairing that wants one.
#[test]
fn phone_passkey_is_given_once_to_the_pairing_that_wants_it() {
    let key = wrist_ble::SixDigits::from_low_digits(42);
    let (p, a) = actions(up(0), 1_000, phone::Event::Passkey(phone(), key));
    assert_eq!((p, a), (up(0), NONE), "no pairing wants one");
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::PasskeyWanted));
    let (p, a) = actions(p, 1_200, phone::Event::Passkey(phone(), key));
    assert_eq!(a, [Action::Passkey(phone(), key)]);
    assert!(matches!(p.first(), Some(l) if l.security == Security::Pairing { step: Step::Asking(Ask::Passkey(key)), deadline: t(1_000) + phone::NUMERIC_DEADLINE }), "{p:?}");
    assert_eq!(actions(p, 1_300, phone::Event::Passkey(phone(), wrist_ble::SixDigits::from_low_digits(7))), (p, NONE));
    assert_eq!(actions(p, 1_300, phone::Event::Answer(key, true)), (p, NONE), "a passkey is no comparison");
    let (compare, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(key)));
    assert_eq!(actions(compare, 1_200, phone::Event::Passkey(phone(), key)), (compare, NONE));
}

/// A passkey pairing whose outcome is lost fails at the comparison's backstop, with nothing to
/// answer.
#[test]
fn phone_passkey_pairing_with_no_outcome_fails_at_the_backstop() {
    for given in [false, true] {
        let (mut p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::PasskeyWanted));
        if given {
            p = actions(p, 1_200, phone::Event::Passkey(phone(), wrist_ble::SixDigits::from_low_digits(42))).0;
        }
        let backstop = 1_000 + u64::from(phone::NUMERIC_DEADLINE.0 + phone::NUMERIC_BACKSTOP.0);
        assert_eq!(p.deadline(), Some(t(1_000) + phone::NUMERIC_DEADLINE));
        let (p, a) = actions(p, backstop - 1, phone::Event::Tick);
        assert!(a.is_empty() && matches!(p.first(), Some(l) if matches!(l.security, Security::Pairing { .. })));
        let (p, a) = actions(p, backstop, phone::Event::Tick);
        assert_eq!(a, NONE);
        assert!(matches!(p.first(), Some(l) if l.security == Security::Unsecured));
    }
}

#[test]
fn phone_comparison_outlasts_a_resync_that_cannot_tell() {
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    let (p, _) = actions(p, 2_000, phone::Event::Resynced(phone(), None));
    assert_eq!(actions(p, 5_000, phone::Event::Answer(wrist_ble::SixDigits::from_low_digits(42), true)).1, [Action::ConfirmNumeric(phone(), true)]);
}

/// A pairing that encrypted its link is under way until it completes, whatever a resync finds, or
/// until its completion is taken as lost.
#[test]
fn phone_pairing_outlasts_its_encryption() {
    let pairing = |p: &Phones| p.first().is_some_and(PhoneLink::is_pairing);
    let (p, _) = actions(up(0), 1_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(42))));
    let (p, _) = actions(p, 2_000, phone::Event::Encryption(phone(), true));
    for found in [Some(true), None] {
        let (p, _) = actions(p, 2_100, phone::Event::Resynced(phone(), found));
        assert!(pairing(&p), "{found:?}");
        assert!(!pairing(&actions(p, 2_200, phone::Event::Pairing(phone(), PairingStep::Complete)).0), "{found:?}");
        let lost = t(2_000) + phone::PAIRING_OUTCOME;
        assert_eq!(p.deadline(), Some(lost), "{found:?}");
        let (p, a) = actions(p, lost.0, phone::Event::Tick);
        assert_eq!((pairing(&p), a), (false, vec![Action::Paired(phone())]), "{found:?}");
    }
}

#[test]
fn a_security_request_lapsing_on_a_link_of_unknown_security_is_no_pairing() {
    let asked = u64::from(phone::ASK_TO_PAIR_AFTER.0);
    let (p, a) = actions(up(0), asked, phone::Event::Tick);
    assert_eq!(a, [Action::RequestSecurity(phone())]);
    let (p, _) = actions(p, 10_000, phone::Event::Resynced(phone(), None));
    assert_eq!(actions(p, asked + u64::from(phone::SECURITY_REQUEST_OUTCOME.0), phone::Event::Tick).1, NONE);
}

#[test]
fn phone_link_found_unencrypted_after_encryption_starts_afresh() {
    let (p, _) = actions(up(0), 100, phone::Event::BondLost(phone()));
    let (p, a) = actions(p, 200, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, [Action::TellBondLost(phone())]);
    let (p, _) = actions(p, 300, phone::Event::Encryption(phone(), true));
    let (p, _) = actions(p, 100_000, phone::Event::Resynced(phone(), Some(false)));
    assert!(matches!(p.first(), Some(l) if l.since == t(100_000) && l.security == Security::Unsecured), "{p:?}");
    assert!(!p.first().is_some_and(PhoneLink::may_ask_params));
    assert_eq!((p.deadline(), p.first().map(PhoneLink::settled_at)), (Some(t(105_000)), Some(t(103_000))));
    let (p, a) = actions(p, 101_000, phone::Event::BondLost(phone()));
    assert_eq!(a, [Action::AllowRebond(phone())]);
    assert_eq!(actions(p, 102_000, phone::Event::Pairing(phone(), PairingStep::Failed(None))).1, [Action::TellBondLost(phone())]);
}

/// A resync that finds a link unencrypted after its pairing failed can't say it is the same link,
/// so holds it as a new one, without telling its lost bond twice.
#[test]
fn phone_link_whose_pairing_failed_found_unencrypted_is_held_again() {
    let (p, _) = actions(up(0), 100, phone::Event::BondLost(phone()));
    let (p, a) = actions(p, 30_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, [Action::TellBondLost(phone())]);
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
    let (p, _) = actions(p, 40_000, phone::Event::Resynced(phone(), Some(false)));
    assert!(!p.first().is_some_and(PhoneLink::may_ask_params));
    assert_eq!(p.deadline(), Some(t(45_000)));
    let (p, a) = actions(p, 45_000, phone::Event::Tick);
    assert_eq!(a, [Action::RequestSecurity(phone())]);
    // A central the chip has keys for answers the request by pairing, and the chip says so again.
    let (p, a) = actions(p, 46_000, phone::Event::BondLost(phone()));
    assert_eq!(a, [Action::AllowRebond(phone())]);
    let (p, a) = actions(p, 75_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, NONE, "told once");
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
}

/// A remade link's security request may go unanswered with no outcome from the chip, after an
/// earlier pairing on the link timed out (Core 6.0 Vol 3 Part H §3.4), so it fails at a deadline.
#[test]
fn phone_link_remade_after_a_failed_pairing_is_not_held_for_life() {
    let (p, _) = actions(up(0), 100, phone::Event::BondLost(phone()));
    let (p, _) = actions(p, 30_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    let (p, _) = actions(p, 40_000, phone::Event::Resynced(phone(), Some(false)));
    let (p, a) = actions(p, 45_000, phone::Event::Tick);
    assert_eq!(a, [Action::RequestSecurity(phone())]);
    let outcome = t(45_000) + phone::SECURITY_REQUEST_OUTCOME;
    assert_eq!(p.deadline(), Some(outcome));
    let (p, a) = actions(p, outcome.0 - 1, phone::Event::Tick);
    assert_eq!(a, NONE);
    assert!(!p.first().is_some_and(PhoneLink::may_ask_params));
    let (p, a) = actions(p, outcome.0, phone::Event::Tick);
    assert_eq!(a, NONE, "its lost bond told once");
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
    assert_eq!(p.deadline(), None);
}

/// A request the chip refuses for good fails the pairing at once; one not outstanding is left be.
#[test]
fn phone_security_request_refused_for_good_fails_the_pairing_at_once() {
    let (p, _) = actions(up(0), 500, phone::Event::BondLost(phone()));
    let (p, a) = actions(p, 5_000, phone::Event::Tick);
    assert_eq!(a, [Action::RequestSecurity(phone())]);
    let (p, a) = actions(p, 5_010, phone::Event::SecurityRefused(phone()));
    assert_eq!(a, [Action::TellBondLost(phone())]);
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
    assert_eq!(p.deadline(), None);
    let p = up(0);
    assert_eq!(actions(p, 1_000, phone::Event::SecurityRefused(phone())), (p, NONE), "nothing asked yet");
    let (p, _) = actions(p, 5_000, phone::Event::Tick);
    let (p, _) = actions(p, 5_500, phone::Event::Encryption(phone(), true));
    assert_eq!(actions(p, 5_600, phone::Event::SecurityRefused(phone())), (p, NONE), "already secure");
}

/// An outcome the chip reports before the core's deadline is the one that counts.
#[test]
fn phone_security_request_outcome_is_the_chips_when_it_comes() {
    let (p, a) = actions(up(0), 5_000, phone::Event::Tick);
    assert_eq!(a, [Action::RequestSecurity(phone())]);
    assert!(phone::SECURITY_REQUEST_OUTCOME > Millis::secs(30));
    let (p, a) = actions(p, 35_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, NONE);
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
    assert_eq!(p.deadline(), None);
    let (p, _) = actions(up(0), 5_000, phone::Event::Tick);
    let (p, _) = actions(p, 6_000, phone::Event::Encryption(phone(), true));
    assert_eq!(p.deadline(), None);
    let (p, _) = actions(up(0), 5_000, phone::Event::Tick);
    let (p, _) = actions(p, 6_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(7))));
    assert_eq!(p.deadline(), Some(t(6_000) + phone::NUMERIC_DEADLINE));
}

/// A failure event lost leaves a link unsecured, its ask spent: its deadline ends the wait, and a
/// resync that finds it unencrypted holds it as a new link, which is asked to pair again.
#[test]
fn phone_link_whose_failure_was_lost_is_not_held_for_life() {
    let (p, _) = actions(up(0), 5_000, phone::Event::Tick);
    let outcome = t(5_000) + phone::SECURITY_REQUEST_OUTCOME;
    let (q, a) = actions(p, outcome.0, phone::Event::Tick);
    assert_eq!(a, NONE);
    assert!(q.first().is_some_and(PhoneLink::may_ask_params));
    let (p, _) = actions(p, 7_000, phone::Event::Pairing(phone(), PairingStep::Complete));
    let (p, a) = actions(p, 20_000, phone::Event::Resynced(phone(), Some(false)));
    assert_eq!(a, NONE);
    assert!(matches!(p.first(), Some(l) if l.since == t(20_000) && l.security == Security::Unsecured), "{p:?}");
    assert!(!p.first().is_some_and(PhoneLink::may_ask_params));
    let (p, a) = actions(p, 25_000, phone::Event::Tick);
    assert_eq!(a, [Action::RequestSecurity(phone())]);
    let (p, _) = actions(p, 25_000 + u64::from(phone::SECURITY_REQUEST_OUTCOME.0), phone::Event::Tick);
    assert!(p.first().is_some_and(PhoneLink::may_ask_params));
}

/// An unencrypted link still waiting on its pairing is the link it was, so a resync changes nothing.
#[test]
fn phone_link_waiting_to_pair_found_unencrypted_is_unchanged() {
    let p = up(0);
    let (q, a) = actions(p, 2_000, phone::Event::Resynced(phone(), Some(false)));
    assert_eq!((q, a), (p, NONE));
    let (p, _) = actions(p, 3_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(7))));
    let (q, a) = actions(p, 4_000, phone::Event::Resynced(phone(), Some(false)));
    assert_eq!((q, a), (p, NONE));
    // A pairing started again after one failed is left to finish.
    let (p, _) = actions(p, 34_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    let (p, _) = actions(p, 35_000, phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(8))));
    let (q, a) = actions(p, 36_000, phone::Event::Resynced(phone(), Some(false)));
    assert_eq!((q, a), (p, NONE));
}

#[test]
fn phone_settles_after_connecting_and_each_update() {
    let p = up(0);
    assert_eq!(p.first().map(PhoneLink::settled_at), Some(t(3_000)));
    let (p, _) = actions(p, 1_900, phone::Event::ParamsChanged(phone()));
    assert_eq!(p.first().map(PhoneLink::settled_at), Some(t(4_900)));
}

#[test]
fn phone_ignores_another_link() {
    let p = up(0);
    let (q, _) = actions(p, 100, phone::Event::LinkDown(sensor()));
    assert_eq!(p, q);
    let (q, _) = actions(p, 100, phone::Event::Encryption(sensor(), true));
    assert_eq!(p, q);
    assert_eq!(p.step(t(200), phone::Event::LinkDown(phone())).0, discoverable());
}

/// The `n`th start since the radio went on, each named by the next id.
fn start(n: u64) -> chip::Action {
    chip::Action::Start(StartId(u32::try_from(n).unwrap()))
}

#[test]
fn chip_resets_within_its_budget_then_faults_and_starts_once_an_hour() {
    let mut c = ChipMachine::OFF.step(CAPS, t(0), chip::Event::RadioOn).0;
    for i in 0..chip::RESETS_PER_HOUR {
        let (next, a) = c.step(CAPS, t(i as u64), chip::Event::StartFailed);
        assert_eq!(a, Some(start(i as u64 + 2)));
        c = next;
    }
    let (c, a) = c.step(CAPS, t(10), chip::Event::StartFailed);
    assert_eq!(a, Some(chip::Action::Hold));
    assert_eq!(c.state, Chip::Fault { cause: FaultCause::StartFailed, retry_at: t(10) + chip::FAULT_RETRY });
    assert_eq!(c.step(CAPS, t(20), chip::Event::Tick).1, None);
    let retry = t(10) + chip::FAULT_RETRY;
    let (c, a) = c.step(CAPS, retry, chip::Event::Tick);
    assert_eq!(a, Some(start(5)));
    let (failed, a) = c.step(CAPS, retry + Millis(1), chip::Event::StartFailed);
    assert_eq!(a, Some(chip::Action::Hold));
    assert_eq!(failed.state, Chip::Fault { cause: FaultCause::StartFailed, retry_at: retry + Millis(1) + chip::FAULT_RETRY });
    let (timed_out, a) = c.step(CAPS, retry + CAPS.start_within, chip::Event::Tick);
    assert_eq!(a, Some(chip::Action::Hold));
    assert!(matches!(timed_out.state, Chip::Fault { cause: FaultCause::StartFailed, .. }));
    let c = c.step(CAPS, t(3_700_000), chip::Event::Ready(INFO)).0;
    assert_eq!(c.state, Chip::Ready(INFO));
    let (refused, a) = c.step(CAPS, t(3_750_000), chip::Event::BaselineRefused);
    assert_eq!(a, Some(chip::Action::Hold));
    assert!(matches!(refused.state, Chip::Fault { cause: FaultCause::BaselineRefused, .. }));
    let reset = chip::Event::Reset(wrist_ble::ResetCause::Watchdog);
    assert_eq!(c.step(CAPS, retry + chip::RETRY_PROVEN - Millis(1), reset).1, Some(chip::Action::Hold));
    assert_eq!(c.step(CAPS, retry + chip::RETRY_PROVEN, reset).1, Some(start(6)));
}

#[test]
fn chip_reset_by_itself_is_started_again() {
    let c = ready_chip(t(0));
    let (c, a) = c.step(CAPS, t(5), chip::Event::Reset(wrist_ble::ResetCause::Watchdog));
    assert_eq!((c.state, a), (Chip::Starting { since: t(5) }, Some(start(2))));
}

#[test]
fn the_boot_of_a_start_the_core_asked_for_spends_no_budget() {
    let mut c = ChipMachine::OFF.step(CAPS, t(0), chip::Event::RadioOn).0;
    for i in 1..=chip::RESETS_PER_HOUR as u64 + 1 {
        let (next, a) = c.step(CAPS, t(i), chip::Event::Reset(wrist_ble::ResetCause::PowerOn));
        assert_eq!((next.state, a), (Chip::Starting { since: t(0) }, None));
        c = next;
    }
    c = c.step(CAPS, t(10), chip::Event::Ready(INFO)).0;
    for i in 1..=chip::RESETS_PER_HOUR as u64 {
        let (next, a) = c.step(CAPS, secs(i * 60), chip::Event::Reset(wrist_ble::ResetCause::PowerOn));
        assert_eq!(a, Some(start(i + 1)));
        c = next.step(CAPS, secs(i * 60 + 1), chip::Event::Ready(INFO)).0;
    }
    assert_eq!(c.step(CAPS, secs(600), chip::Event::Reset(wrist_ble::ResetCause::PowerOn)).1, Some(chip::Action::Hold));
}

#[test]
fn a_chip_that_never_comes_up_is_started_again() {
    let c = ChipMachine::OFF.step(CAPS, t(0), chip::Event::RadioOn).0;
    assert_eq!(c.deadline(CAPS), Some(t(0) + CAPS.start_within));
    assert_eq!(c.step(CAPS, t(0) + CAPS.start_within - Millis(1), chip::Event::Tick).1, None);
    let (c, a) = c.step(CAPS, t(0) + CAPS.start_within, chip::Event::Tick);
    assert_eq!((c.state, a), (Chip::Starting { since: t(0) + CAPS.start_within }, Some(start(2))));
}

#[test]
fn a_chip_that_keeps_resetting_itself_faults() {
    let mut c = ready_chip(t(0));
    for i in 1..=chip::RESETS_PER_HOUR as u64 {
        let (next, a) = c.step(CAPS, secs(i * 60), chip::Event::Reset(wrist_ble::ResetCause::Watchdog));
        assert_eq!(a, Some(start(i + 1)));
        c = next.step(CAPS, secs(i * 60 + 1), chip::Event::Ready(INFO)).0;
    }
    let (c, a) = c.step(CAPS, secs(600), chip::Event::Reset(wrist_ble::ResetCause::Lockup));
    assert_eq!(a, Some(chip::Action::Hold));
    assert_eq!(c.state, Chip::Fault { cause: FaultCause::KeptResetting, retry_at: secs(600) + chip::FAULT_RETRY });
    let state = wrist_ble::policy::State { chip: c, ..wrist_ble::policy::State::OFF };
    assert!(line(&state, secs(601)).contains("phone=fault(kept-resetting)"), "{}", line(&state, secs(601)));
}

/// The radio turned off and on again within the hour: the chip's resets before it are not counted.
#[test]
fn the_radio_turned_on_starts_the_budget_afresh() {
    let mut c = ready_chip(t(0));
    for i in 1..=chip::RESETS_PER_HOUR as u64 {
        let (next, a) = c.step(CAPS, secs(i * 60), chip::Event::Reset(wrist_ble::ResetCause::Watchdog));
        assert_eq!(a, Some(start(i + 1)));
        c = next.step(CAPS, secs(i * 60 + 1), chip::Event::Ready(INFO)).0;
    }
    c = c.step(CAPS, secs(400), chip::Event::RadioOff).0;
    c = c.step(CAPS, secs(500), chip::Event::RadioOn).0;
    c = c.step(CAPS, secs(501), chip::Event::Ready(INFO)).0;
    let (_, a) = c.step(CAPS, secs(600), chip::Event::Reset(wrist_ble::ResetCause::Watchdog));
    assert!(matches!(a, Some(chip::Action::Start(_))), "{a:?}");
}

#[test]
fn quick_retries_after_a_failed_establishment() {
    let c = ctx(&HR);
    let mut p = Peripheral::default().step(&c, t(0), Event::Want);
    for n in 1..=per::QUICK_RETRIES {
        p = p.step(&c, t(100), Event::ConnectFailed(FailureKind::NotEstablished));
        assert_eq!(p.stage, Stage::Seeking { since: t(100), quick: n });
    }
    p = p.step(&c, t(200), Event::ConnectFailed(FailureKind::NotEstablished));
    assert!(matches!(p.stage, Stage::Backoff { .. }));
}

#[test]
fn a_link_that_drops_as_it_is_set_up_earns_no_give_up_credit() {
    let c = ctx(&HR);
    let p = Peripheral::default()
        .step(&c, t(0), Event::Want)
        .step(&c, t(100), Event::LinkUp(sensor()))
        .step(&c, t(150), Event::LinkDown(sensor(), Reason::CONN_FAILED_SYNCHRONIZATION_TIMEOUT));
    assert_eq!(p.stage, Stage::Seeking { since: t(150), quick: 1 });
    let end = t(u64::from(GIVE_UP.0) + 1_000);
    assert_eq!(run(p, &c, t(150), end).stage, Stage::Stopped(StopReason::NotFound));
}

#[test]
fn backoff_climbs_and_is_capped_on_battery() {
    let c = ctx(&HR);
    let mut p = Peripheral::default().step(&c, t(0), Event::Want);
    let mut now = 0;
    let mut waits = Vec::new();
    for _ in 0..9 {
        p = p.step(&c, t(now), Event::ConnectFailed(FailureKind::Timeout));
        let Stage::Backoff { until } = p.stage else { panic!("{p:?}") };
        waits.push(until.since(t(now)));
        now = until.0;
        p = p.step(&c, t(now), Event::Tick);
    }
    for (w, base) in waits.iter().zip(per::BACKOFF) {
        assert!(*w >= base && w.0 <= base.0 + base.0 / 4, "{w:?} for {base:?}");
    }
    assert!(waits[6..].iter().all(|&w| w == per::BATTERY_BACKOFF_CAP));
}

#[test]
fn backoff_repeats_its_last_step_on_a_cable() {
    let c = wrist_ble::policy::peripheral::Ctx { power: Power::Cable, ..ctx(&HR) };
    let mut p = Peripheral::default().step(&c, t(0), Event::Want);
    let last = per::BACKOFF[per::BACKOFF.len() - 1];
    let mut now = t(0);
    for i in 0..9 {
        p = p.step(&c, now, Event::ConnectFailed(FailureKind::Timeout));
        let Stage::Backoff { until } = p.stage else { panic!("{p:?}") };
        let wait = until.since(now);
        assert!(i < 6 || (wait >= last && wait.0 <= last.0 * 5 / 4), "{wait:?}");
        now = until;
        p = p.step(&c, now, Event::Tick);
    }
}

#[test]
fn a_flapping_strap_delivering_most_readings_is_never_stopped() {
    let c = ctx(&HR);
    let mut p = live(&c, t(0));
    let mut now = 0u64;
    let mut unstable = false;
    while now < 15 * 60_000 {
        now += 1_000;
        let second = now / 1_000;
        if second.is_multiple_of(40) {
            p = p.step(&c, t(now), Event::LinkDown(sensor(), Reason::CONN_TIMEOUT));
            for e in [Event::LinkUp(sensor()), Event::Discovered(true), Event::Subscribed(true)] {
                p = p.step(&c, t(now + 7_000), e);
            }
            now += 7_000;
        } else if !second.is_multiple_of(4) {
            p = run(p, &c, t(now - 1_000), t(now));
            p = p.step(&c, t(now), bpm(70));
        }
        assert!(!matches!(p.stage, Stage::Stopped(_)), "stopped at {now}");
        unstable |= matches!(peer_state(&with_peer(ready(t(0)), &HR, p), t(now)), PeerState::Unstable { .. });
    }
    assert!(unstable);
}

#[test]
fn coverage_below_ninety_percent_is_unstable() {
    let c = ctx(&HR);
    let mut p = live(&c, t(0));
    for s in 1..=60u64 {
        if s % 10 >= 2 {
            p = p.step(&c, secs(s), bpm(70));
        }
    }
    assert!(matches!(peer_state(&with_peer(ready(t(0)), &HR, p), t(60_200)), PeerState::Unstable { current: true, .. }));
    let mut p = live(&c, t(0));
    for s in 1..=60u64 {
        p = p.step(&c, secs(s), bpm(70));
    }
    assert!(matches!(peer_state(&with_peer(ready(t(0)), &HR, p), t(60_200)), PeerState::Live { current: true, .. }));
}

#[test]
fn a_service_that_appears_late_goes_live() {
    let c = ctx(&HR);
    let mut p = Peripheral::default().step(&c, t(0), Event::Want);
    p = p.step(&c, t(100), Event::LinkUp(sensor())).step(&c, t(200), Event::Discovered(false));
    assert_eq!(p.stage, Stage::Dropping { link: sensor(), then: Then::Rediscover });
    p = p.step(&c, t(300), Event::LinkDown(sensor(), Reason::CONN_TERMINATED_BY_LOCAL_HOST));
    assert_eq!(p.stage, Stage::Waiting { until: t(300) + per::REDISCOVER_AFTER });
    p = run(p, &c, t(300), t(10_300));
    assert!(matches!(p.stage, Stage::Seeking { .. }));
    for e in [Event::LinkUp(sensor()), Event::Discovered(true), Event::Subscribed(true)] {
        p = p.step(&c, t(11_000), e);
    }
    assert!(matches!(p.stage, Stage::Live { .. }));
}

#[test]
fn a_silent_strap_is_dropped_and_looked_for_again() {
    let c = ctx(&HR);
    let p = live(&c, t(0)).step(&c, t(1_000), bpm(72));
    let p = run(p, &c, t(1_000), t(31_000));
    assert_eq!(p.stage, Stage::Dropping { link: sensor(), then: Then::Reconnect });
    let p = p.step(&c, t(31_100), Event::LinkDown(sensor(), Reason::CONN_TERMINATED_BY_LOCAL_HOST));
    assert!(matches!(p.stage, Stage::Seeking { .. }));
    assert_eq!(p.lost_since, Some(t(31_000)));
}

#[test]
fn a_drop_that_ends_past_the_give_up_stops_instead_of_seeking() {
    let c = ctx(&HR);
    let before = t(u64::from(GIVE_UP.0) - 1_000);
    let p = Peripheral::default().step(&c, t(0), Event::Want).step(&c, before, Event::LinkUp(sensor()));
    let p = p.step(&c, before + Millis(500), Event::ProcedureFailed);
    assert_eq!(p.stage, Stage::Dropping { link: sensor(), then: Then::Reconnect });
    let p = p.step(&c, t(u64::from(GIVE_UP.0) + 1_000), Event::LinkDown(sensor(), Reason::CONN_TERMINATED_BY_LOCAL_HOST));
    assert_eq!(p.stage, Stage::Stopped(StopReason::KeptDropping));
}

#[test]
fn an_idle_sensor_is_kept_while_subscribed() {
    let c = ctx(&CSC);
    let p = live(&c, t(0)).step(&c, t(1_000), bpm(80));
    let p = run(p, &c, t(1_000), t(30 * 60_000));
    assert!(matches!(p.stage, Stage::Live { .. }));
}

/// Subscribed but never read, as a crank that has not turned: losing the link after a long
/// rest restarts the give-up, and it ends as not found rather than as dropping.
#[test]
fn an_idle_sensor_never_read_and_lost_is_not_found_after_a_fresh_give_up() {
    let c = ctx(&CSC);
    let p = run(live(&c, t(0)), &c, t(0), t(30 * 60_000));
    let lost = t(30 * 60_000);
    let p = p.step(&c, lost, Event::LinkDown(sensor(), Reason::CONN_TIMEOUT));
    assert!(matches!(p.stage, Stage::Seeking { .. }), "{:?}", p.stage);
    assert_eq!(p.deadline(&c, lost).map(|d| d > lost), Some(true));
    let p = run(p, &c, lost, lost + GIVE_UP - Millis(1));
    assert!(!matches!(p.stage, Stage::Stopped(_)), "{:?}", p.stage);
    let p = run(p, &c, lost + GIVE_UP - Millis(1), lost + GIVE_UP + Millis::secs(30));
    assert_eq!(p.stage, Stage::Stopped(StopReason::NotFound));
}

#[test]
fn pairing_failure_stops_with_its_reason() {
    let c = wrist_ble::policy::peripheral::Ctx { profile: &ENCRYPTED, ..ctx(&HR) };
    let p = Peripheral::default().step(&c, t(0), Event::Want).step(&c, t(100), Event::LinkUp(sensor()));
    assert!(matches!(p.stage, Stage::Linked { phase: per::Phase::Securing, .. }));
    let p = p.step(&c, t(200), Event::Secured(false));
    assert_eq!(p.stage, Stage::Dropping { link: sensor(), then: Then::Stop(StopReason::PairingFailed) });
    let p = p.step(&c, t(300), Event::LinkDown(sensor(), Reason::CONN_TERMINATED_BY_LOCAL_HOST));
    assert_eq!(p.stage, Stage::Stopped(StopReason::PairingFailed));
    assert!(matches!(p.step(&c, t(400), Event::Retry).stage, Stage::Seeking { .. }));
}

/// A strap whose pairing the chip refuses is kept, the heart rate needing no encryption, whether
/// the refusal comes while its service is looked for or once it is live.
#[test]
fn a_strap_that_asks_to_pair_and_is_refused_is_kept() {
    let c = ctx(&HR);
    let p = Peripheral::default().step(&c, t(0), Event::Want).step(&c, t(100), Event::LinkUp(sensor()));
    let p = p.step(&c, t(200), Event::Secured(false));
    assert!(matches!(p.stage, Stage::Linked { phase: per::Phase::Discovering, .. }));
    let p = p.step(&c, t(300), Event::Discovered(true)).step(&c, t(400), Event::Subscribed(true));
    let p = p.step(&c, t(500), Event::Secured(false));
    assert!(matches!(p.stage, Stage::Live { .. }));
}

static ENCRYPTED: wrist_ble::policy::profile::Profile =
    wrist_ble::policy::profile::Profile { security: wrist_ble::policy::profile::SecurityNeed::Encrypted, ..HR };

#[test]
fn radio_busy_resumes_when_the_conflict_ends() {
    let c = ctx(&HR);
    let p = live(&c, t(0)).step(&c, t(100), Event::Busy(Conflict::Transfer));
    assert_eq!(p.stage, Stage::Dropping { link: sensor(), then: Then::Busy(Conflict::Transfer) });
    assert_eq!((p.stage.stopped(), p.step(&c, t(150), Event::Retry)), (None, p));
    let p = p.step(&c, t(200), Event::LinkDown(sensor(), Reason::CONN_TERMINATED_BY_LOCAL_HOST));
    let p = run(p, &c, t(200), t(20 * 60_000));
    assert_eq!(p.stage, Stage::Busy(Conflict::Transfer));
    assert_eq!((p.stage.stopped(), p.step(&c, t(20 * 60_000), Event::Retry)), (None, p));
    let p = p.step(&c, t(20 * 60_000), Event::Free);
    assert_eq!(p.stage, Stage::Seeking { since: t(20 * 60_000), quick: 0 });
    assert_eq!(p.heard_at, t(20 * 60_000));
}

#[test]
fn unwanted_drops_its_link_first() {
    let c = ctx(&HR);
    let p = live(&c, t(0)).step(&c, t(100), Event::Unwant);
    assert_eq!(p.stage, Stage::Dropping { link: sensor(), then: Then::Off });
    assert_eq!(p.step(&c, t(200), Event::LinkDown(sensor(), Reason::CONN_TERMINATED_BY_LOCAL_HOST)).stage, Stage::Off);
    let p = Peripheral::default().step(&c, t(0), Event::Want).step(&c, t(10), Event::Unwant);
    assert_eq!(p.stage, Stage::Off);
}

#[test]
fn a_retry_changes_nothing_when_off_or_dropping_to_anything_but_a_stop() {
    let c = ctx(&HR);
    let linked = Peripheral::default().step(&c, t(0), Event::Want).step(&c, t(100), Event::LinkUp(sensor()));
    let dropping = [(Event::Unwant, Then::Off), (Event::ProcedureFailed, Then::Reconnect), (Event::Discovered(false), Then::Rediscover)];
    for (e, then) in dropping {
        let p = linked.step(&c, t(200), e);
        assert_eq!(p.stage, Stage::Dropping { link: sensor(), then });
        assert_eq!(p.step(&c, t(300), Event::Retry), p);
    }
    let off = Peripheral::default();
    assert_eq!(off.step(&c, t(300), Event::Retry), off);
}

#[test]
fn slow_search_ends_with_the_workout() {
    let c = wrist_ble::policy::peripheral::Ctx { workout: true, ..ctx(&HR) };
    let p = Peripheral::default().step(&c, t(0), Event::Want);
    let at = t(u64::from(GIVE_UP.0) + 60_000);
    let p = run(p, &c, t(0), at);
    assert!(p.slow_until.is_some());
    let done = wrist_ble::policy::peripheral::Ctx { workout: false, ..c };
    assert_eq!(p.step(&done, at, Event::Tick).stage, Stage::Stopped(StopReason::NotFound));
    let end = p.slow_until.unwrap();
    assert_eq!(run(p, &c, at, end).stage, Stage::Stopped(StopReason::NotFound));
}

/// Refuses advertising while initiating, and nothing else.
struct NoAdvertiseWhileInitiating;

impl Schedule for NoAdvertiseWhileInitiating {
    fn admit(&self, current: &Activities, change: &Change) -> Result<Admitted, SchedKind> {
        match change {
            Change::Advertise(Some(_)) if current.initiating.is_some() => Err(SchedKind::Excluded(Exclusion::NoAdvertiseWhileInitiating)),
            Change::Connected => Ok(Admitted { slot: Some(SLOT), base: None }),
            Change::Retime { params, .. } => Ok(Admitted { slot: Some(wrist_ble::CentralSlot { interval: params.interval_max(), ..SLOT }), base: None }),
            _ => Ok(Admitted::AS_ASKED),
        }
    }
}

struct Careless;

impl Schedule for Careless {
    fn admit(&self, _: &Activities, _: &Change) -> Result<Admitted, SchedKind> {
        Ok(Admitted::AS_ASKED)
    }
}

const SLOT: wrist_ble::CentralSlot = wrist_ble::CentralSlot { interval: Duration::from_u16(40), ce_len: Duration::from_u16(2), offset: Micros(0) };

const CONNECT: ConnParams = ConnParams::new(40, 40, 0, 400, 2).unwrap();

#[test]
fn a_transition_is_checked_at_every_step() {
    let start = Activities { advertising: Some(ADV_995), ..Activities::IDLE };
    let s = &NoAdvertiseWhileInitiating;
    let good = [Change::Advertise(None), Change::Initiate(Some(CONNECT))];
    assert!(start.walk(s, &good).is_ok());
    let bad = [Change::Advertise(None), Change::Initiate(Some(CONNECT)), Change::Advertise(Some(ADV_995))];
    assert_eq!(start.walk(s, &bad), Err((2, SchedKind::Excluded(Exclusion::NoAdvertiseWhileInitiating))));
}

#[test]
fn a_link_admitted_without_a_slot_is_refused_not_dropped() {
    let connect = [Change::Initiate(Some(CONNECT)), Change::Connected];
    assert_eq!(Activities::IDLE.walk(&Careless, &connect), Err((1, SchedKind::NoSlot)));
    let one = Activities::IDLE.walk(&NoAdvertiseWhileInitiating, &connect).unwrap();
    assert_eq!(one.centrals(), 1);
    assert_eq!(one.walk(&Careless, &[Change::Retime { slot: 0, params: CONNECT }]), Err((0, SchedKind::NoSlot)));
    assert_eq!(one.walk(&NoAdvertiseWhileInitiating, &[Change::Retime { slot: 1, params: CONNECT }]), Err((0, SchedKind::NoSlot)));
}

#[test]
fn a_ninth_link_is_refused_not_dropped() {
    let full = Activities { central: [Some(SLOT); wrist_ble::MAX_LINKS], ..Activities::IDLE };
    let connect = [Change::Initiate(Some(CONNECT)), Change::Connected];
    assert_eq!(full.walk(&NoAdvertiseWhileInitiating, &connect), Err((1, SchedKind::NoSlot)));
    let seven = Activities { central: [Some(SLOT), Some(SLOT), Some(SLOT), None, Some(SLOT), Some(SLOT), Some(SLOT), Some(SLOT)], ..Activities::IDLE };
    assert_eq!(seven.walk(&NoAdvertiseWhileInitiating, &connect).unwrap().central[3], Some(SLOT));
}

#[test]
fn a_connection_takes_its_admitted_slot() {
    let a = Activities::IDLE.with(&Change::Initiate(Some(CONNECT)), &Admitted::AS_ASKED).unwrap();
    let a = a.with(&Change::Connected, &Admitted { slot: Some(SLOT), base: None }).unwrap();
    assert_eq!((a.initiating, a.central[0]), (None, Some(SLOT)));
}

/// The time base lasts from the change that set it until nothing runs in it.
#[test]
fn a_time_base_outlives_what_set_it() {
    let set = |us| Admitted { base: Some(Micros(us)), ..Admitted::AS_ASKED };
    let a = Activities::IDLE.with(&Change::Scan(Some(SCAN)), &set(50_000)).unwrap();
    let a = a.with(&Change::Advertise(Some(ADV_995)), &Admitted::AS_ASKED).unwrap();
    let a = a.with(&Change::Scan(None), &Admitted::AS_ASKED).unwrap();
    assert_eq!(a.time_base(), Some(Micros(50_000)));
    let ended = a.with(&Change::PeripheralUp, &Admitted::AS_ASKED).unwrap();
    assert_eq!((ended.time_base(), ended.base), (None, None));
    let cleared = Activities { advertising: None, ..a };
    assert_eq!(cleared.time_base(), None);
    let again = cleared.with(&Change::Advertise(Some(ADV_995)), &Admitted::AS_ASKED).unwrap();
    assert_eq!(again.time_base(), None);
}

const SCAN: wrist_ble::ScanParams = wrist_ble::ScanParams { duty: wrist_ble::ScanDuty::new(80, 40).unwrap(), active: false, duration: Millis::secs(5) };

#[test]
fn closing_a_link_that_is_not_there_is_refused() {
    let one = Activities { central: [Some(SLOT), None, None, None, None, None, None, None], peripheral: 1, ..Activities::IDLE };
    let s = &NoAdvertiseWhileInitiating;
    for slot in [1, 8] {
        assert_eq!(one.walk(s, &[Change::Close { slot }]), Err((0, SchedKind::NoSlot)));
    }
    assert_eq!(one.walk(s, &[Change::Close { slot: 0 }, Change::PeripheralDown, Change::PeripheralDown]), Err((2, SchedKind::NoSlot)));
    assert_eq!(one.walk(s, &[Change::Close { slot: 0 }, Change::PeripheralDown]), Ok(Activities::IDLE));
}

#[test]
fn a_refused_configuration_is_remembered_longer_each_time_until_taken_or_cleared() {
    let start = Activities::IDLE;
    let a = fingerprint(&start, &Change::Advertise(Some(ADV_995)));
    let b = fingerprint(&start, &Change::Advertise(None));
    assert_ne!(a, b);
    let mut r = Refused::EMPTY;
    let mut now = t(0);
    let mut waits = Vec::new();
    for _ in 0..8 {
        assert!(r.insert(a, now));
        let until = r.next(now).expect("it stands");
        assert!(r.contains(a, until - Millis(1)) && !r.contains(a, until) && !r.contains(b, now));
        waits.push(until.since(now).0 / REFUSED_FOR.0);
        now = until;
    }
    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 64, 64]);
    r.remove(a);
    for i in 0..REFUSED_CAPACITY {
        assert!(r.insert(wrist_ble::policy::plan::Fingerprint(i as u64), now));
    }
    assert!(!r.insert(a, now), "every refusal kept still stands");
    let later = r.next(now).expect("they stand");
    assert!(r.insert(a, later), "in the place of one that no longer does");
    assert_eq!(r.next(later), Some(later + REFUSED_FOR), "taken since, it starts again");
    r.clear();
    assert!(!r.contains(a, later));
}

#[test]
fn a_peripheral_link_ends_advertising() {
    let a = Activities { advertising: Some(ADV_995), ..Activities::IDLE };
    let a = a.walk(&Careless, &[Change::PeripheralUp]).unwrap();
    assert_eq!((a.advertising, a.peripheral), (None, 1));
}

fn ask(min: u16, max: u16, latency: u16, timeout: u16) -> Option<ConnParams> {
    ConnParams::new(min, max, latency, timeout, 4)
}

#[test]
fn conn_params_rejects_2_5ms_and_8s() {
    assert!(ask(2, 2, 0, 400).is_none(), "2.5 ms");
    assert!(ask(6_400, 6_400, 0, 3_200).is_none(), "8 s");
    assert!(ask(6, 6, 0, 10).is_some());
    assert!(ask(5, 6, 0, 10).is_none(), "under 7.5 ms");
    assert!(ask(7, 6, 0, 500).is_none(), "the least above the most");
    assert!(ask(3_200, 3_200, 0, 3_200).is_some());
    assert!(ask(3_200, 3_201, 0, 3_200).is_none(), "over 4 s");
    assert!(ask(6, 6, 499, 3_200).is_some());
    assert!(ask(6, 6, 500, 3_200).is_none(), "latency 500");
    assert!(ask(6, 6, 0, 9).is_none(), "under 100 ms");
    assert!(ask(6, 6, 0, 3_201).is_none(), "over 32 s");
    // 8 s against (1 + 0) × 4 s × 2: the timeout must be longer.
    assert!(ask(3_200, 3_200, 0, 800).is_none());
    assert!(ask(3_200, 3_200, 0, 801).is_some());
    // 6 s against (1 + 4) × 600 ms × 2.
    assert!(ask(80, 480, 4, 600).is_none());
    assert!(ask(80, 479, 4, 600).is_some());
    assert!(ConnParams::new(6, 6, 0, 10, 0).is_none(), "no event length");
    assert_eq!(ConnParams::new(6, 6, 0, 10, 1).map(|p| p.ce_len().as_u16()), Some(1));
}

/// A scan's window fits its interval, and both are 2.5 ms to 10.24 s (Core 6.0 Vol 4 Part E
/// §7.8.10).
#[test]
fn scan_duty_takes_only_a_window_its_interval_holds() {
    use wrist_ble::ScanDuty;
    assert!(ScanDuty::new(16, 32).is_none(), "the window past its interval");
    assert!(ScanDuty::new(16, 17).is_none());
    assert_eq!(ScanDuty::new(16, 16).map(|d| (d.interval().as_u16(), d.window().as_u16())), Some((16, 16)));
    assert!(ScanDuty::new(4, 4).is_some());
    assert!(ScanDuty::new(4, 3).is_none(), "under 2.5 ms");
    assert!(ScanDuty::new(0x4000, 0x4000).is_some());
    assert!(ScanDuty::new(0x4001, 4).is_none(), "over 10.24 s");
}

/// Advertising's least interval is no more than its most, and both are 20 ms to 10.24 s (Core 6.0
/// Vol 4 Part E §7.8.5).
#[test]
fn adv_interval_takes_only_a_range_bluetooth_allows() {
    use wrist_ble::AdvInterval;
    assert!(AdvInterval::new(161, 160).is_none(), "the least above the most");
    assert_eq!(AdvInterval::new(160, 161).map(|a| (a.min().as_u16(), a.max().as_u16())), Some((160, 161)));
    assert!(AdvInterval::new(0x20, 0x20).is_some());
    assert!(AdvInterval::new(0x1F, 0x20).is_none(), "under 20 ms");
    assert!(AdvInterval::new(0x4000, 0x4000).is_some());
    assert!(AdvInterval::new(0x20, 0x4001).is_none(), "over 10.24 s");
}

/// A lost bond the chip reported mid-pairing is still told when the pairing fails, though events
/// were lost and a resync found the link unencrypted while its request was outstanding.
#[test]
fn phone_link_remade_mid_pairing_keeps_its_lost_bond() {
    let (p, a) = actions(up(0), 5_000, phone::Event::Tick);
    assert_eq!(a, [Action::RequestSecurity(phone())]);
    let (p, a) = actions(p, 6_000, phone::Event::BondLost(phone()));
    assert_eq!(a, [Action::AllowRebond(phone())]);
    let (p, _) = actions(p, 8_000, phone::Event::Resynced(phone(), Some(false)));
    let (_, a) = actions(p, 20_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, [Action::TellBondLost(phone())]);
}

/// A link a resync could not tell about, then found unencrypted, is remade still knowing its lost
/// bond, which its failed pairing tells.
#[test]
fn phone_link_remade_from_unknown_keeps_its_lost_bond() {
    let (p, _) = actions(up(0), 5_000, phone::Event::Tick);
    let (p, _) = actions(p, 6_000, phone::Event::BondLost(phone()));
    let (p, _) = actions(p, 7_000, phone::Event::Resynced(phone(), None));
    let (p, _) = actions(p, 8_000, phone::Event::Resynced(phone(), Some(false)));
    let (p, a) = actions(p, 13_000, phone::Event::Tick);
    assert_eq!(a, [Action::RequestSecurity(phone())]);
    let (_, a) = actions(p, 14_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, [Action::TellBondLost(phone())]);
}

/// A lost bond the chip reports after a remade link's earlier failure waits on the new attempt.
#[test]
fn phone_link_remade_after_a_failed_pairing_tells_a_later_lost_bond_only_if_it_fails_again() {
    let (p, _) = actions(up(0), 5_000, phone::Event::Tick);
    let (p, _) = actions(p, 6_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    let (p, _) = actions(p, 8_000, phone::Event::Resynced(phone(), Some(false)));
    let (p, a) = actions(p, 9_000, phone::Event::BondLost(phone()));
    assert_eq!(a, [Action::AllowRebond(phone())]);
    let (failed, _) = actions(p, 13_000, phone::Event::Tick);
    let (_, a) = actions(failed, 20_000, phone::Event::Pairing(phone(), PairingStep::Failed(None)));
    assert_eq!(a, [Action::TellBondLost(phone())]);
    let (_, a) = actions(failed, 20_000, phone::Event::Encryption(phone(), true));
    assert!(!a.contains(&Action::TellBondLost(phone())), "re-bonded: {a:?}");
}

/// A stopped peripheral keeps its own reason when the radio turns busy, and a link being dropped
/// is still dropped.
#[test]
fn a_stop_or_a_drop_outlasts_a_busy_radio() {
    let c = ctx(&HR);
    let stopped = run(Peripheral::default().step(&c, t(0), Event::Want), &c, t(0), t(20 * 60_000));
    assert_eq!(stopped.stage, Stage::Stopped(StopReason::NotFound));
    for e in [Event::Busy(Conflict::Transfer), Event::Free, Event::Tick] {
        assert_eq!(stopped.step(&c, t(20 * 60_000), e), stopped, "{e:?}");
    }
    let dropping = live(&c, t(0)).step(&c, t(50), Event::Unwant);
    assert_eq!(dropping.step(&c, t(100), Event::Busy(Conflict::Transfer)), dropping);
}

#[test]
fn another_links_loss_is_not_this_peripherals() {
    let c = ctx(&HR);
    let other = ConnHandle::new(2);
    let linked = Peripheral::default().step(&c, t(0), Event::Want).step(&c, t(100), Event::LinkUp(sensor()));
    let dropping = live(&c, t(0)).step(&c, t(50), Event::Unwant);
    for p in [linked, live(&c, t(0)), dropping] {
        for reason in [Reason::CONN_FAILED_SYNCHRONIZATION_TIMEOUT, Reason::CONN_TIMEOUT] {
            assert_eq!(p.step(&c, t(200), Event::LinkDown(other, reason)), p, "{:?}", p.stage);
        }
    }
}

/// A link that drops as it is set up gets the quick retries, then the backoff, like a connection
/// that fails to be established.
#[test]
fn a_link_that_keeps_dropping_as_it_is_set_up_backs_off_after_its_quick_retries() {
    let c = ctx(&HR);
    let mut p = Peripheral::default().step(&c, t(0), Event::Want);
    for n in 1..=per::QUICK_RETRIES {
        p = p.step(&c, t(100), Event::LinkUp(sensor())).step(&c, t(100), Event::LinkDown(sensor(), Reason::CONN_FAILED_SYNCHRONIZATION_TIMEOUT));
        assert_eq!(p.stage, Stage::Seeking { since: t(100), quick: n });
    }
    p = p.step(&c, t(200), Event::LinkUp(sensor())).step(&c, t(200), Event::LinkDown(sensor(), Reason::CONN_FAILED_SYNCHRONIZATION_TIMEOUT));
    assert!(matches!(p.stage, Stage::Backoff { .. }), "{p:?}");
}

/// A reading that comes as the strap turns quiet ends no quiet spell: the status still showed it
/// live.
#[test]
fn a_gap_of_just_the_quiet_time_is_not_a_quiet_spell() {
    let c = ctx(&HR);
    let quiet = HR.quiet.0;
    for (gap, unstable) in [(quiet, false), (quiet + 1, true)] {
        let mut p = live(&c, t(0)).step(&c, t(1_000), bpm(70));
        let mut now = 1_000;
        for _ in 0..per::UNSTABLE_EVENTS {
            now += u64::from(gap);
            p = p.step(&c, t(now), bpm(70));
        }
        assert_eq!(p.unstable(&HR, t(now), false), unstable, "gaps of {gap} ms");
    }
}

#[test]
fn the_deadline_of_an_attempt_is_the_end_of_its_window() {
    for power in [Power::Battery, Power::Cable] {
        let c = per::Ctx { power, ..ctx(&HR) };
        let p = Peripheral::default().step(&c, t(1_000), Event::Want);
        // Only the give-up until the chip takes the attempt.
        assert_eq!(p.deadline(&c, t(1_000)), Some(t(1_000) + GIVE_UP));
        let p = p.step(&c, t(1_500), Event::Attempting);
        assert_eq!(p.deadline(&c, t(1_500)), Some(t(1_500) + per::attempt_window(power)));
    }
}

/// Ticks before an attempt's window or a wait ends change nothing.
#[test]
fn an_early_tick_leaves_an_attempt_or_a_wait_alone() {
    let c = ctx(&HR);
    let seeking = Peripheral::default().step(&c, t(10_000), Event::Want).step(&c, t(10_000), Event::Attempting);
    let end = t(10_000) + per::attempt_window(Power::Battery);
    assert_eq!(seeking.step(&c, end - Millis(1), Event::Tick), seeking);
    let backoff = seeking.step(&c, end, Event::Tick);
    let Stage::Backoff { until } = backoff.stage else { panic!("{backoff:?}") };
    assert_eq!(backoff.step(&c, until - Millis(1), Event::Tick), backoff);
    assert!(matches!(backoff.step(&c, until, Event::Tick).stage, Stage::Seeking { .. }));
}

/// A drop counts towards unstable for the window and no longer, and the deadline names the
/// moment it ages out.
#[test]
fn a_drop_ages_out_of_the_window_when_the_deadline_says() {
    let c = ctx(&HR);
    let relink = |p: Peripheral, at: Instant| {
        [Event::LinkDown(sensor(), Reason::CONN_TIMEOUT), Event::LinkUp(sensor()), Event::Discovered(true), Event::Subscribed(true)]
            .into_iter()
            .fold(p, |p, e| p.step(&c, at, e))
    };
    let mut p = live(&c, t(0));
    let first = t(10_500);
    let mut now = 0;
    while now < 200_000 {
        now += 1_000;
        if now == 11_000 {
            p = relink(p, first);
        }
        if now == 21_000 {
            p = relink(p, t(20_500));
        }
        p = p.step(&c, t(now), bpm(70));
        if t(now) + Millis(1_000) > first + per::UNSTABLE_WINDOW {
            break;
        }
    }
    let aged = first + per::UNSTABLE_WINDOW;
    assert!(p.unstable(&HR, aged - Millis(1), false));
    assert!(!p.unstable(&HR, aged, false));
    assert_eq!(p.deadline(&c, t(now)), Some(aged));
}

/// A drop at the clock's first instant counts like any other.
#[test]
fn a_drop_at_the_first_instant_counts() {
    let c = ctx(&HR);
    let p = [Event::LinkDown(sensor(), Reason::CONN_TIMEOUT), Event::LinkUp(sensor()), Event::Discovered(true), Event::Subscribed(true)]
        .into_iter()
        .fold(live(&c, t(0)), |p, e| p.step(&c, t(0), e));
    let p = p.step(&c, t(1_000), Event::LinkDown(sensor(), Reason::CONN_TIMEOUT));
    assert!(p.unstable(&HR, t(1_000), false));
}

/// A peripheral retried long after it was chosen gets the whole give-up time again.
#[test]
fn a_retry_restarts_the_give_up_clock() {
    let c = ctx(&HR);
    let p = run(Peripheral::default().step(&c, t(0), Event::Want), &c, t(0), t(20 * 60_000));
    assert_eq!(p.stage, Stage::Stopped(StopReason::NotFound));
    let retried = t(20 * 60_000);
    let p = p.step(&c, retried, Event::Retry);
    assert_eq!(p.heard_at, retried);
    let p = run(p, &c, retried, retried + GIVE_UP - Millis(1));
    assert!(!matches!(p.stage, Stage::Stopped(_)), "{p:?}");
    assert_eq!(run(p, &c, retried, retried + GIVE_UP).stage, Stage::Stopped(StopReason::NotFound));
}

/// In a workout, a window every [`per::SLOW_EVERY`].
#[test]
fn the_slow_search_looks_once_a_minute() {
    let c = per::Ctx { workout: true, ..ctx(&HR) };
    let p = run(Peripheral::default().step(&c, t(0), Event::Want), &c, t(0), t(u64::from(GIVE_UP.0) + 30_000));
    assert!(p.slow_until.is_some());
    let mut starts = Vec::new();
    let mut p = p;
    let mut now = t(u64::from(GIVE_UP.0) + 30_000);
    for _ in 0..100 {
        if starts.len() == 3 {
            break;
        }
        let due = p.deadline(&c, now).unwrap();
        p = attempt(p.step(&c, due, Event::Tick), &c, due);
        now = due;
        if let Stage::Seeking { since, .. } = p.stage {
            if since == now {
                starts.push(since);
            }
        }
    }
    assert_eq!(starts.len(), 3, "{starts:?}");
    assert_eq!(starts[1].since(starts[0]), per::SLOW_EVERY);
    assert_eq!(starts[2].since(starts[1]), per::SLOW_EVERY);
}

/// The backoff's jitter, a quarter of the step at most, differs from peer to peer and from step to
/// step.
#[test]
fn the_backoff_jitter_spreads_peers_and_steps() {
    let base = per::BACKOFF[0];
    let jitter = |addr: [u8; 6], steps: usize| {
        let c = per::Ctx { peer: wrist_ble::PeerAddr { addr: wrist_ble::BdAddr::new(addr), ..peer() }, ..ctx(&HR) };
        let mut p = Peripheral::default().step(&c, t(0), Event::Want);
        let mut now = t(0);
        for _ in 0..steps {
            p = p.step(&c, now, Event::ConnectFailed(FailureKind::Timeout));
            let Stage::Backoff { until } = p.stage else { panic!("{p:?}") };
            now = until;
            p = p.step(&c, now, Event::Tick);
        }
        p = p.step(&c, now, Event::ConnectFailed(FailureKind::Timeout));
        let Stage::Backoff { until } = p.stage else { panic!("{p:?}") };
        Millis(until.since(now).0 - per::BACKOFF[steps].0)
    };
    let mut seen = std::collections::BTreeSet::new();
    for byte in 0..6 {
        for v in [0x10u8, 0x11, 0x80, 0xFE] {
            let mut addr = [1, 2, 3, 4, 5, 6];
            addr[byte] = v;
            let j = jitter(addr, 0);
            assert!(j.0 <= base.0 / 4, "{j:?}");
            seen.insert(j);
        }
    }
    assert!(seen.len() >= 20, "{} distinct of 24: {seen:?}", seen.len());
    let steps: std::collections::BTreeSet<_> = (0..4).map(|s| jitter([1, 2, 3, 4, 5, 6], s).0 * 1_000 / per::BACKOFF[s].0).collect();
    assert!(steps.len() >= 3, "{steps:?}");
}

#[test]
fn phone_ignores_another_links_events() {
    let p = up(0);
    for e in [
        phone::Event::Resynced(sensor(), None),
        phone::Event::Resynced(sensor(), Some(true)),
        phone::Event::Pairing(sensor(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(1))),
        phone::Event::Pairing(sensor(), PairingStep::Failed(None)),
        phone::Event::BondLost(sensor()),
        phone::Event::ParamsChanged(sensor()),
    ] {
        assert_eq!(actions(p, 100, e), (p, NONE), "{e:?}");
    }
}

/// A link whose security a resync could not tell, then found unencrypted, is held and asked to
/// pair once the time a bonded central takes to encrypt is up.
#[test]
fn phone_link_of_unknown_security_found_unencrypted_is_asked_to_pair_in_time() {
    let (p, _) = actions(up(0), 20_000, phone::Event::Resynced(phone(), None));
    assert_eq!(p.deadline(), None);
    let (p, _) = actions(p, 30_000, phone::Event::Encryption(phone(), false));
    assert!(!p.first().is_some_and(PhoneLink::may_ask_params));
    assert_eq!(p.deadline(), Some(t(30_000) + phone::ASK_TO_PAIR_AFTER));
    assert_eq!(actions(p, 34_999, phone::Event::Tick).1, NONE);
}

/// A pairing nothing asked about completes on an unencrypted link only by kept keys, whose
/// encryption has a deadline; once encrypted, or asked about, it is new, as it is taken to be where
/// the security is unknown.
#[test]
fn phone_pairing_completed_is_new_unless_the_link_is_unsecured() {
    let after = |before: Option<phone::Event>| {
        let p = before.map_or(up(0), |e| actions(up(0), 500, e).0);
        let (p, a) = actions(p, 1_000, phone::Event::Pairing(phone(), PairingStep::Complete));
        (p.deadline(), a)
    };
    let numeric = PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(1));
    let paired = vec![Action::Paired(phone())];
    assert_eq!(after(None), (Some(t(1_000) + phone::SECURITY_REQUEST_OUTCOME), vec![Action::KeptKeys(phone())]));
    assert_eq!(after(Some(phone::Event::Encryption(phone(), true))), (None, paired.clone()));
    assert_eq!(after(Some(phone::Event::Pairing(phone(), numeric))), (Some(t(500) + phone::NUMERIC_DEADLINE), paired.clone()));
    assert_eq!(after(Some(phone::Event::Resynced(phone(), None))), (None, paired));
}

#[test]
fn chip_in_fault_starts_when_the_user_asks() {
    let mut c = ready_chip(t(0));
    let mut now = 0;
    for _ in 0..=chip::RESETS_PER_HOUR {
        now += 1_000;
        c = c.step(CAPS, t(now), chip::Event::Reset(wrist_ble::ResetCause::Watchdog)).0;
        c = c.step(CAPS, t(now), chip::Event::Ready(INFO)).0;
    }
    assert!(matches!(c.state, Chip::Fault { .. }), "{c:?}");
    let (c, a) = c.step(CAPS, t(now + 1_000), chip::Event::Retry);
    assert!(matches!(a, Some(chip::Action::Start(_))), "{a:?}");
    assert_eq!(c.state, Chip::Starting { since: t(now + 1_000) });
}

/// What a scan replaces is left out of its fingerprint, as an advertising change's is.
#[test]
fn a_refused_scan_is_the_same_from_any_scan() {
    let scan = |ms: u16| wrist_ble::ScanParams { duty: wrist_ble::ScanDuty::new(ms, ms).unwrap(), active: false, duration: Millis::secs(5) };
    let change = Change::Scan(Some(scan(160)));
    let from = |s| fingerprint(&Activities { scanning: s, ..Activities::IDLE }, &change);
    assert_eq!(from(None), from(Some(scan(80))));
    assert_ne!(from(None), fingerprint(&Activities::IDLE, &Change::Scan(Some(scan(80)))));
}

/// Advertising one interval step apart is two configurations, refused or not apart.
#[test]
fn neighbouring_intervals_have_their_own_fingerprints() {
    let at = |units: u16| {
        let p = wrist_ble::AdvParams { interval: wrist_ble::AdvInterval::new(units, units).unwrap(), admits: Some(wrist_ble::Admits::Anyone) };
        fingerprint(&Activities::IDLE, &Change::Advertise(Some(p)))
    };
    let all: std::collections::BTreeSet<_> = (1_584..1_600).map(|u| at(u).0).collect();
    assert_eq!(all.len(), 16);
}

static BESIDE: [wrist_ble::policy::plan::Choice<wrist_ble::AdvInterval>; 2] = [
    wrist_ble::policy::plan::Choice { params: ADV_995.interval, when: wrist_ble::policy::plan::When { power: None, beside_central: Some(false), idle: None }, cost_ua: 10 },
    wrist_ble::policy::plan::Choice {
        params: wrist_ble::AdvInterval::new(3_992, 3_992).unwrap(),
        when: wrist_ble::policy::plan::When { power: None, beside_central: None, idle: None },
        cost_ua: 5,
    },
];

static ADVERTISING: wrist_ble::policy::plan::Menu = wrist_ble::policy::plan::Menu { advertising: &BESIDE, connecting: &[], live: &[], phone: &[] };

fn plan(state: &wrist_ble::policy::State, goals: &wrist_ble::policy::goals::Goals) -> wrist_ble::policy::plan::Target {
    use wrist_ble::policy::plan::{PlanInput, Planner, TransitionPlanner};
    TransitionPlanner.plan(&PlanInput { goals, state, caps: CAPS, schedule: &Careless, menu: &ADVERTISING, refused: &Refused::EMPTY, alone: None, now: t(0), scan: None })
}

/// Beside a central link the planner leaves out the options for advertising alone.
#[test]
fn the_planner_advertises_beside_a_central_with_the_options_for_it() {
    let goals = wrist_ble::policy::goals::Goals { radio_on: true, ..wrist_ble::policy::goals::Goals::OFF };
    let state = ready(t(0));
    assert_eq!(plan(&state, &goals).activities.advertising, Some(ADV_995));
    // A live strap's link: its slot is the strap's, not one to close.
    let link = ConnHandle::new(0x0801);
    let mut live = Peripheral::default();
    live.stage = Stage::Live { link, since: t(0) };
    let mut state = with_peer(state, &wrist_ble::policy::profile::HEART_RATE, live);
    let params = ConnParams::new(SLOT.interval.as_u16(), SLOT.interval.as_u16(), 1, 400, SLOT.ce_len.as_u16()).unwrap();
    state.radio.central[0] = Some(SLOT);
    state.centrals.links[0] = Some(wrist_ble::policy::CentralLink { link, peer: peer(), slot: 0, params, granted: None, asks: wrist_ble::policy::Asks::OPEN });
    let goals = wrist_ble::policy::goals::Goals { peripherals: [state.peers[0].map(|p| p.want), None, None], ..goals };
    assert_eq!(plan(&state, &goals).activities.advertising, Some(BESIDE[1].params.admitting(wrist_ble::Admits::Anyone)));
}

/// A central link no peripheral holds is closed before advertising starts, so advertising need
/// not fit beside it.
#[test]
fn the_planner_closes_a_link_no_peripheral_holds() {
    let goals = wrist_ble::policy::goals::Goals { radio_on: true, ..wrist_ble::policy::goals::Goals::OFF };
    let mut state = ready(t(0));
    state.radio.central[0] = Some(SLOT);
    let target = plan(&state, &goals);
    assert!(target.path.iter().any(|c| c == Change::Close { slot: 0 }), "{:?}", target.path);
    assert_eq!((target.activities.centrals(), target.activities.advertising), (0, Some(ADV_995)));
}

/// An option whose start would leave the watch unreachable longer than I1 allows is not planned.
#[test]
fn the_planner_holds_its_starts_to_the_reachable_gap() {
    use wrist_ble::policy::plan::{Conflict, PlanInput, Planner, TransitionPlanner, Verdict};
    fn slow(k: wrist_ble::OpKind) -> Millis {
        Millis(wrist_ble::policy::invariants::REACHABLE_GAP.0 + 1).max((CAPS.op_deadline)(k))
    }
    let caps = wrist_ble::Capabilities { op_deadline: slow, ..*CAPS };
    let goals = wrist_ble::policy::goals::Goals { radio_on: true, ..wrist_ble::policy::goals::Goals::OFF };
    let state = ready(t(0));
    let target = TransitionPlanner.plan(&PlanInput { goals: &goals, state: &state, caps: &caps, schedule: &Careless, menu: &ADVERTISING, refused: &Refused::EMPTY, alone: None, now: t(0), scan: None });
    assert_eq!((target.phone, target.activities.advertising), (Verdict::Busy(Conflict::Refused), None));
    assert_eq!(plan(&state, &goals).phone, Verdict::Fits);
    let hidden = wrist_ble::policy::goals::Goals { phone: wrist_ble::policy::goals::PhoneGoal { discoverable: false, ..goals.phone }, ..goals };
    let mut quiet = state;
    quiet.radio.advertising = Some(wrist_ble::AdvParams { admits: None, ..ADV_995 });
    let target = TransitionPlanner.plan(&PlanInput { goals: &hidden, state: &quiet, caps: &caps, schedule: &Careless, menu: &ADVERTISING, refused: &Refused::EMPTY, alone: None, now: t(0), scan: None });
    assert_eq!(target.path.first(), Some(wrist_ble::Change::Advertise(None)), "a stop is never held to it");
}

/// Until the chip is up the plan is what runs, so nothing drifts from it.
#[test]
fn the_planner_plans_nothing_until_the_chip_is_up() {
    use wrist_ble::policy::plan::Verdict;
    let goals = wrist_ble::policy::goals::Goals { radio_on: true, ..wrist_ble::policy::goals::Goals::OFF };
    let state = wrist_ble::policy::State { chip: ChipMachine::OFF.step(CAPS, t(0), chip::Event::RadioOn).0, ..ready(t(0)) };
    let target = plan(&state, &goals);
    assert_eq!((target.activities, target.phone), (state.radio, Verdict::NotWanted));
}

/// Coverage is judged on the whole blocks of the last [`per::UNSTABLE_WINDOW`], each counted once
/// and none counted twice: a strap delivering 95% of its readings is never thin, one delivering
/// 85% always is.
#[test]
fn coverage_counts_every_block_of_the_window_once() {
    let c = ctx(&HR);
    for (missed, thin) in [(&[0][..], false), (&[0, 7, 13][..], true)] {
        let mut p = live(&c, t(0));
        for s in 1..=400u64 {
            if !missed.contains(&(s % 20)) {
                p = p.step(&c, secs(s), bpm(70));
            }
            for ms in [0, 500] {
                if s >= 40 {
                    assert_eq!(p.unstable(&HR, t(s * 1_000 + ms), false), thin, "missing {missed:?}, at {s}.{ms} s");
                }
            }
        }
    }
}

/// Exactly [`per::COVERAGE_PERCENT`] is enough; the judging starts at three whole blocks.
#[test]
fn coverage_is_judged_from_three_blocks_at_ninety_percent() {
    let c = ctx(&HR);
    let delivering = |every_block: u64| {
        let mut p = live(&c, t(0));
        for s in 1..40u64 {
            if s % 10 != 0 && s % 10 <= every_block {
                p = p.step(&c, secs(s), bpm(70));
            }
        }
        p
    };
    // Nine of ten each block: exactly 90%.
    assert!(!delivering(9).unstable(&HR, t(30_500), false));
    // Eight of ten: thin from the third whole block, not before.
    let thin = delivering(8);
    assert!(!thin.unstable(&HR, t(29_500), false));
    assert!(thin.unstable(&HR, t(30_500), false));
}

/// The block under way never stands in for the oldest block of the window.
#[test]
fn coverage_never_counts_the_block_under_way() {
    let c = ctx(&HR);
    let mut p = live(&c, t(0));
    // Nothing in the first block, nine of ten in each after: 85% of the window by its last block.
    for s in 11..190u64 {
        if s % 10 != 0 {
            p = p.step(&c, secs(s), bpm(70));
        }
    }
    assert!(p.unstable(&HR, t(189_500), false));
}

/// A strap that turns thin after a good spell is judged on its recent blocks.
#[test]
fn coverage_follows_the_window_past_a_good_spell() {
    let c = ctx(&HR);
    let mut p = live(&c, t(0));
    for s in 1..=600u64 {
        if s < 400 || s % 2 == 0 {
            p = p.step(&c, secs(s), bpm(70));
        }
        if s == 399 {
            assert!(!p.unstable(&HR, secs(s), false));
        }
    }
    assert!(p.unstable(&HR, t(600_500), false));
}

/// The backoff starts again when the chip comes up.
#[test]
fn the_backoff_starts_again_with_the_radio() {
    let c = ctx(&HR);
    let mut p = Peripheral::default().step(&c, t(0), Event::Want);
    for _ in 0..4 {
        p = p.step(&c, t(0), Event::ConnectFailed(FailureKind::Timeout)).step(&c, t(0), Event::RadioUp);
    }
    p = p.step(&c, t(0), Event::ConnectFailed(FailureKind::Timeout));
    let Stage::Backoff { until } = p.stage else { panic!("{:?}", p.stage) };
    assert!(until <= t(0) + per::BACKOFF[0] + Millis(per::BACKOFF[0].0 / 4), "{until:?}");
}

/// A workout's slow search ends at its deadline: the chip coming up that instant starts a fresh give-up.
#[test]
fn a_slow_search_ends_at_its_deadline() {
    let c = per::Ctx { workout: true, ..ctx(&HR) };
    let mut p = Peripheral::default().step(&c, t(0), Event::Want).step(&c, t(0), Event::Attempting);
    p.slow_until = Some(t(90_000));
    let up = p.step(&c, t(90_000), Event::RadioUp);
    assert_eq!((up.slow_until, up.heard_at), (None, t(90_000)));
    let early = p.step(&c, t(89_999), Event::RadioUp);
    assert_eq!(early.slow_until, Some(t(90_000)));
}

/// The chip coming up looks for the peripheral at once, from any wait, with a fresh window.
#[test]
fn the_radio_coming_up_looks_at_once() {
    let c = ctx(&HR);
    let sought = Peripheral::default().step(&c, t(0), Event::Want).step(&c, t(0), Event::Attempting);
    let up = sought.step(&c, t(60_000), Event::RadioUp).step(&c, t(61_000), Event::Tick);
    assert!(matches!(up.stage, Stage::Seeking { .. }), "{:?}", up.stage);
    assert_eq!(up.attempts, sought.attempts);
    for stage in [Stage::Backoff { until: t(90_000) }, Stage::SlowWait { until: t(90_000) }, Stage::Waiting { until: t(90_000) }] {
        let mut p = sought;
        p.stage = stage;
        let p = p.step(&c, t(60_000), Event::RadioUp);
        assert_eq!((p.stage, p.attempts), (Stage::Seeking { since: t(60_000), quick: 0 }, sought.attempts + 1), "{stage:?}");
    }
}

/// Every phone link a walk through its events reaches reads back as it was from its record, and
/// no two share one.
#[test]
fn a_phone_link_reads_back_from_its_record() {
    let link = ConnHandle::new(0x0801);
    let events = [
        phone::Event::Tick,
        phone::Event::Pairing(link, PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(123_456))),
        phone::Event::Pairing(link, PairingStep::Failed(None)), phone::Event::Pairing(link, PairingStep::Complete),
        phone::Event::Pairing(link, PairingStep::PasskeyWanted),
        phone::Event::Answer(wrist_ble::SixDigits::from_low_digits(123_456), true),
        phone::Event::Passkey(link, wrist_ble::SixDigits::from_low_digits(654_321)),
        phone::Event::Refuse(link),
        phone::Event::Encryption(link, true),
        phone::Event::Encryption(link, false),
        phone::Event::BondLost(link),
        phone::Event::ParamsChanged(link),
        phone::Event::Resynced(link, None),
        phone::Event::SecurityRefused(link),
    ];
    let mut links = std::collections::HashMap::new();
    let mut flags = 0u8;
    let mut kinds = 0u8;
    let mut times = [false; 4];
    let mut seed = 1u32;
    for walk in 0..200u64 {
        let mut at = 1_000 + walk * 7_000_000;
        let mut p = discoverable().step(t(at), phone::Event::LinkUp(link, peer())).0;
        for _ in 0..12 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            at += u64::from(seed >> 16) % 40_000;
            p = p.step(t(at), events[(seed >> 8) as usize % events.len()]).0;
            let Some(&l) = p.first() else { break };
            let bytes = l.encode();
            assert_eq!(PhoneLink::decode(&bytes, l.peer), Some(l));
            assert_eq!(*links.entry(bytes).or_insert(l), l);
            flags |= bytes[1];
            kinds |= 1 << bytes[0];
            for (seen, t) in times.iter_mut().zip(bytes[16..].chunks(4)) {
                *seen |= t != [0; 4];
            }
        }
    }
    assert_eq!((flags, kinds, times), (0x7F, 0x7F, [true; 4]));
    assert_eq!(PhoneLink::decode(&[7; 32], peer()), None);
}

#[test]
fn a_reset_budget_holds_an_hours_resets_and_no_more() {
    let hour = Millis::mins(60);
    let mut b = chip::ResetBudget::WHOLE;
    let start = Instant(5_000);
    for i in 0..u32::try_from(chip::RESETS_PER_HOUR).unwrap() {
        assert!(b.spend(start + Millis(i)), "reset {i} fits");
    }
    assert!(!b.spend(start + Millis(10)), "one more in the hour does not");
    assert!(b.spend(start + hour), "an hour on there is room again");
    let mut spent = chip::ResetBudget::spent(start);
    assert!(!spent.spend(start + Millis(1)));
    assert!(spent.spend(start + hour));
}
