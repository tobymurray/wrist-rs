//! The watch's workouts served to phones through the sync service, one request at a time.

use core::cell::RefCell;
use core::pin::pin;
use core::sync::atomic::AtomicBool;

use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{with_deadline, Duration, Instant, Timer};
use wrist_archive::on_demand::{self, Making, OnDemand};
use wrist_archive::phone::{list, Phones};
use wrist_ble::policy::phone::MAX_PHONES;
use wrist_bluenrg2::wake::ble::sync::{Answered, FileRequest, Owed};
use wrist_sync_proto::ErrorCode;

use crate::archive::WORKOUTS;
use crate::bank2::WORKOUT_LOG;
use crate::workout::{fit_options, Stored};

/// How long a workout no phone reads stays kept in the archive.
const KEEP_FOR: Duration = Duration::from_secs(20);

/// A file request taken from a sync session.
pub static ASKED: Channel<CriticalSectionRawMutex, FileRequest, 1> = Channel::new();

/// Its answer, for the session.
pub static ANSWERED: Channel<CriticalSectionRawMutex, Answered, 1> = Channel::new();

/// Workouts were archived, and the sessions are to say so.
pub static CHANGED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "emmc-write")]
pub fn changed() {
    CHANGED.store(true, core::sync::atomic::Ordering::Relaxed);
    super::wake();
}

type Sessions = Phones<MAX_PHONES>;

async fn expire(phones: &mut Sessions) {
    let Some(oldest) = phones.oldest() else { return core::future::pending().await };
    Timer::at(Instant::from_ticks(oldest) + KEEP_FOR).await;
    phones.let_go_before(oldest + 1);
}

/// There is room: the next request comes only after the answer.
fn tell(answer: Answered) {
    let _ = ANSWERED.try_send(answer);
    super::wake();
}

#[embassy_executor::task]
pub async fn serve() -> ! {
    let mut phones = Sessions::new();
    let (making, options) = ([(); MAX_PHONES].map(|()| RefCell::new(Making::new())), fit_options());
    let make = |making, id| on_demand::make(making, &Stored, WORKOUT_LOG, &options, id);
    let first = pin!(None);
    let second = pin!(None);
    let [of_first, of_second] = &making;
    let mut readers: [_; MAX_PHONES] = [OnDemand::new(of_first, first, make), OnDemand::new(of_second, second, make)];
    loop {
        let request = match select(ASKED.receive(), expire(&mut phones)).await {
            Either::First(request) => request,
            Either::Second(()) => continue,
        };
        let (who, now) = (request.slot().index(), Instant::now());
        let waited = now.saturating_duration_since(Instant::from_ticks(request.at()));
        let Some(left) = request.left(waited.as_millis()) else {
            tell(request.refuse(ErrorCode::Busy));
            continue;
        };
        let by = |ms| now + Duration::from_millis(ms);
        let (late, limit) = (Timer::at(by(left.look)), by(left.limit));
        match request {
            FileRequest::List(to, r) => {
                let to = Owed::new(to, tell);
                to.give(list(&Stored, &WORKOUTS, &r, late).await);
            }
            FileRequest::Read(to, r) if r.record == on_demand::RECORD => {
                let to = Owed::new(to, tell);
                to.give(readers[who].read(&r, late).await);
            }
            FileRequest::Read(to, r) => {
                let to = Owed::new(to, tell);
                let read = phones.read(&WORKOUTS, who, &r, now.as_ticks(), late);
                to.give(with_deadline(limit, read).await.unwrap_or(Err(ErrorCode::Busy)));
            }
            FileRequest::Ack(to, r) if r.record == on_demand::RECORD => {
                let to = Owed::new(to, tell);
                let acked = with_deadline(limit, readers[who].ack(&Stored, &r, late)).await;
                to.give(acked.unwrap_or(Err(ErrorCode::Busy)));
                #[cfg(feature = "emmc-write")]
                crate::keep::marked().await;
            }
            FileRequest::Ack(to, r) => {
                let to = Owed::new(to, tell);
                // While the mark is still being written, for this one and those that come.
                let over = async {
                    to.give(Err(ErrorCode::Busy));
                    loop {
                        tell(ASKED.receive().await.refuse(ErrorCode::Busy));
                    }
                };
                let acked = phones.ack(&WORKOUTS, who, &r, late, Timer::at(limit), over).await;
                if let Some(acked) = acked {
                    to.give(acked);
                }
            }
        }
    }
}
