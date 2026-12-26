//! The archive's workouts served to phones through the sync service, one request at a time.

use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer};
use wrist_archive::phone::{list, Phone};
use wrist_bluenrg2::wake::ble::sync::{Answered, FileRequest};

use crate::archive::Watch;

/// How long a phone that stopped reading keeps its workout in the archive.
const KEEP_FOR: Duration = Duration::from_secs(20);

/// A file request taken from a sync session.
pub static ASKED: Channel<CriticalSectionRawMutex, FileRequest, 1> = Channel::new();

/// Its answer, for the session.
pub static ANSWERED: Channel<CriticalSectionRawMutex, Answered, 1> = Channel::new();

#[embassy_executor::task]
pub async fn serve() -> ! {
    let mut phone = Phone::new();
    let mut until = Instant::now();
    loop {
        let request = if phone.keeps() {
            match select(ASKED.receive(), Timer::at(until)).await {
                Either::First(request) => request,
                Either::Second(()) => {
                    phone.let_go();
                    continue;
                }
            }
        } else {
            ASKED.receive().await
        };
        let answer = match request {
            FileRequest::List(to, r) => to.answer(list(&Watch, r).await),
            FileRequest::Read(to, r) => {
                let chunk = phone.read(&Watch, r).await;
                until = Instant::now() + KEEP_FOR;
                to.answer(chunk)
            }
            FileRequest::Ack(to, r) => to.answer(phone.ack(&Watch, r).await),
        };
        ANSWERED.send(answer).await;
        super::wake();
    }
}
