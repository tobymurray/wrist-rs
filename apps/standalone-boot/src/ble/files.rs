//! The archive's workouts served to phones through the sync service, one request at a time.

use core::pin::pin;

use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer};
use wrist_archive::phone::{list, Phone};
use wrist_bluenrg2::wake::ble::sync::{Answered, FileRequest};

use crate::archive::Watch;

/// How long a workout no phone reads stays kept in the archive.
const KEEP_FOR: Duration = Duration::from_secs(20);

/// A file request taken from a sync session.
pub static ASKED: Channel<CriticalSectionRawMutex, FileRequest, 1> = Channel::new();

/// Its answer, for the session.
pub static ANSWERED: Channel<CriticalSectionRawMutex, Answered, 1> = Channel::new();

/// Lets go what has been kept too long, once something has.
async fn expire(phone: &mut Phone) {
    let Some(oldest) = phone.oldest() else { return core::future::pending().await };
    Timer::at(Instant::from_ticks(oldest) + KEEP_FOR).await;
    phone.let_go_before(oldest + 1);
}

#[embassy_executor::task]
pub async fn serve() -> ! {
    let mut phone = Phone::new();
    loop {
        let request = match select(ASKED.receive(), expire(&mut phone)).await {
            Either::First(request) => request,
            Either::Second(()) => continue,
        };
        let now = Instant::now().as_ticks();
        let answer = match request {
            FileRequest::List(to, r) => to.answer(list(&Watch, r).await),
            FileRequest::Read(to, r) => to.answer(phone.read(&Watch, r, now).await),
            FileRequest::Ack(to, r) => to.answer(phone.ack(&Watch, r, now).await),
        };
        let mut sent = pin!(ANSWERED.send(answer));
        while let Either::Second(()) = select(&mut sent, expire(&mut phone)).await {}
        super::wake();
    }
}
