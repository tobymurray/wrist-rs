use std::cell::Cell;
use std::future::{pending, ready, Future};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use wrist_logic::drive::{Failures, Link, Shown, Shows, SAY_EVERY_MS};

/// What a drive holds until it is dropped, as the archive.
struct Holds<'a>(&'a Cell<bool>);

impl<'a> Holds<'a> {
    fn new(held: &'a Cell<bool>) -> Self {
        held.set(true);
        Self(held)
    }
}

impl Drop for Holds<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

async fn serve(held: &Cell<bool>, until: impl Future<Output = ()>) {
    let _holds = Holds::new(held);
    until.await;
}

/// Polls `f` once and drops it, as the link does when its cable goes or it is stuck.
fn once<T>(f: impl Future<Output = T>) -> Poll<T> {
    pin!(f).poll(&mut Context::from_waker(Waker::noop()))
}

#[test]
fn a_pulled_cable_ends_the_drive_and_lets_go_what_it_holds() {
    let (shows, held) = (Shows::nothing(), Cell::new(false));
    let mut link = Link::new(&shows);
    assert_eq!(link.next(Some(Shown::Archive)), Shown::Archive);
    let mut run = Box::pin(link.run(pending(), serve(&held, pending())));
    assert_eq!(run.as_mut().poll(&mut Context::from_waker(Waker::noop())), Poll::Pending);
    assert!(held.get());
    drop(run);
    link.unplugged();
    assert!(!held.get());
    assert_eq!(shows.get(), Shown::Nothing);
    assert_eq!(link.next(None), Shown::Nothing, "the next cable, to any computer, shows none");
}

#[test]
fn a_rebuild_for_another_reason_keeps_the_drive() {
    let (shows, held) = (Shows::nothing(), Cell::new(false));
    let mut link = Link::new(&shows);
    link.next(Some(Shown::Usr));
    assert_eq!(once(link.run(pending(), serve(&held, pending()))), Poll::Pending);
    assert!(!held.get());
    assert_eq!((shows.get(), link.next(None)), (Shown::Usr, Shown::Usr));
}

#[test]
fn what_is_asked_for_ends_the_drive_and_lets_go_what_it_holds() {
    for what in [Shown::Nothing, Shown::Usr] {
        let (shows, held) = (Shows::nothing(), Cell::new(false));
        let mut link = Link::new(&shows);
        link.next(Some(Shown::Archive));
        assert_eq!(once(link.run(ready(what), serve(&held, pending()))), Poll::Ready(what));
        assert!(!held.get());
        assert_eq!((shows.get(), link.next(None)), (what, what));
    }
}

#[test]
fn an_eject_ends_the_drive() {
    let (shows, held) = (Shows::nothing(), Cell::new(false));
    let mut link = Link::new(&shows);
    link.next(Some(Shown::Archive));
    assert_eq!(once(link.run(pending(), serve(&held, ready(())))), Poll::Ready(Shown::Nothing));
    assert!(!held.get());
    assert_eq!((shows.get(), link.next(None)), (Shown::Nothing, Shown::Nothing));
}

#[test]
fn the_last_asked_for_on_battery_is_what_the_next_cable_shows() {
    let shows = Shows::nothing();
    let mut link = Link::new(&shows);
    link.unplugged();
    assert_eq!(link.next(Some(Shown::Archive)), Shown::Archive);
    link.unplugged();
    assert_eq!(link.next(Some(Shown::Nothing)), Shown::Nothing);
}

#[test]
fn a_host_that_asks_again_and_again_is_not_said_each_time() {
    let mut f = Failures::default();
    assert_eq!(f.failed(5), Some(0));
    assert_eq!(f.failed(6), None);
    assert_eq!(f.failed(SAY_EVERY_MS + 4), None);
    assert_eq!(f.failed(SAY_EVERY_MS + 5), Some(2));
    assert_eq!(f.failed(SAY_EVERY_MS + 6), None);
    assert_eq!(f.failed(9 * SAY_EVERY_MS), Some(1));
}
