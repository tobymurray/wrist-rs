//! The sync service's end on the watch: one [`Watch`] per phone connection, its frames carried
//! as notifications of events.

use heapless::String;
use wrist_ble::{Cccd, ConnHandle, RadioEvent};
use wrist_sync_proto::link::{Discarded, Request, TransmitError, Watch};
use wrist_sync_proto::Pong;

use super::server::{CONTROL, EVENTS};
use crate::gatt::NOTIFY_MAX_VALUE;

struct Session {
    link: ConnHandle,
    watch: Watch,
    subscribed: bool,
    /// The frame handed out and not yet known sent, its length in `out`.
    held: Option<usize>,
    out: [u8; NOTIFY_MAX_VALUE],
}

/// The phone's sync session, if it has used the service on this connection.
#[derive(Default)]
pub struct Sync {
    session: Option<Session>,
}

/// A frame for the chip to notify on `link`.
pub struct Frame<'a> {
    pub link: ConnHandle,
    pub value: &'a [u8],
}

impl Sync {
    /// Takes `event`; `phone` says whether its link is the phone's, `firmware` is what a new
    /// session reports, and `discarded` hears what the session threw away.
    pub fn saw(&mut self, event: &RadioEvent, phone: bool, firmware: &str, mut discarded: impl FnMut(&Discarded)) {
        match *event {
            RadioEvent::LinkDown { link, .. } if self.on(link) => self.session = None,
            RadioEvent::ServerWrite { link, attr: CONTROL, offset: 0, more: false, ref data } if phone => {
                self.session(link, firmware).watch.receive(data.as_slice(), |d| discarded(&d));
            }
            RadioEvent::ServerSubscribe { link, attr: EVENTS, cccd } if phone => {
                self.session(link, firmware).subscribed = cccd == Cccd::Notify;
            }
            _ => {}
        }
    }

    fn on(&self, link: ConnHandle) -> bool {
        self.session.as_ref().is_some_and(|s| s.link == link)
    }

    /// The session on `link`, a new one if the last was on another.
    fn session(&mut self, link: ConnHandle, firmware: &str) -> &mut Session {
        if !self.on(link) {
            let mut version = String::new();
            let _ = version.push_str(&firmware[..firmware.len().min(version.capacity())]);
            self.session = Some(Session { link, watch: Watch::new(version), subscribed: false, held: None, out: [0; NOTIFY_MAX_VALUE] });
        }
        let Some(s) = self.session.as_mut() else { unreachable!() };
        s
    }

    /// The link of the session.
    #[must_use]
    pub fn link(&self) -> Option<ConnHandle> {
        self.session.as_ref().map(|s| s.link)
    }

    /// Answers the requests the session holds.
    pub fn answer(&mut self) {
        let Some(s) = self.session.as_mut() else { return };
        while let Some(request) = s.watch.next_request() {
            match request {
                Request::Ping(to) => {
                    // A full queue gives the answer back; the phone asks again after its timeout.
                    let _ = s.watch.reply(to, Ok(Pong {}));
                }
            }
        }
    }

    /// The next frame, at most `room` bytes, to notify to a subscribed phone; the same one until
    /// [`Sync::sent`] says it went. A repeat is safe: the phone drops a frame it already has.
    pub fn frame(&mut self, room: usize) -> Option<Frame<'_>> {
        let s = self.session.as_mut().filter(|s| s.subscribed)?;
        if s.held.is_none() {
            let room = room.min(NOTIFY_MAX_VALUE);
            let mut len = 0;
            // Refused here, the frame stays the session's until `sent` hands it over.
            match s.watch.transmit(&mut s.out[..room], |f| {
                len = f.len();
                Err(())
            }) {
                Err(TransmitError::Refused(())) => s.held = Some(len),
                Ok(_) | Err(TransmitError::RoomTooSmall) => return None,
            }
        }
        let len = s.held?;
        Some(Frame { link: s.link, value: &s.out[..len] })
    }

    /// Whether a frame from [`Sync::frame`] waits to go again.
    #[must_use]
    pub fn held(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.held.is_some())
    }

    /// The chip took the frame from [`Sync::frame`] (`went`), or it goes again.
    pub fn sent(&mut self, went: bool) {
        let Some(s) = self.session.as_mut() else { return };
        let Some(len) = s.held.filter(|_| went) else { return };
        s.held = None;
        let _ = s.watch.transmit(&mut s.out[..len], |_| Ok::<(), ()>(()));
    }
}
