//! The archive's workouts served to phones through the sync service, one request at a time.

use core::pin::pin;

use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer};
use wrist_archive::phone::{list, Phone};
use wrist_ble::policy::phone::MAX_PHONES;
use wrist_bluenrg2::wake::ble::sync::{Answered, FileRequest};

use crate::archive::Watch;

/// How long a phone that stopped reading keeps its workout in the archive.
const KEEP_FOR: Duration = Duration::from_secs(20);

/// A file request taken from a sync session.
pub static ASKED: Channel<CriticalSectionRawMutex, FileRequest, 1> = Channel::new();

/// Its answer, for the session.
pub static ANSWERED: Channel<CriticalSectionRawMutex, Answered, 1> = Channel::new();

/// Each phone's place's reading, and when it goes if no read comes first.
struct Phones([(Phone, Instant); MAX_PHONES]);

impl Phones {
    /// Lets go what has been kept too long, once something has.
    async fn expire(&mut self) {
        let Some(at) = self.0.iter().filter(|(p, _)| p.keeps()).map(|&(_, at)| at).min() else {
            return core::future::pending().await;
        };
        Timer::at(at).await;
        for (p, until) in &mut self.0 {
            if *until <= at {
                p.let_go();
            }
        }
    }
}

#[embassy_executor::task]
pub async fn serve() -> ! {
    let mut phones = Phones([const { (Phone::new(), Instant::MIN) }; MAX_PHONES]);
    loop {
        let request = match select(ASKED.receive(), phones.expire()).await {
            Either::First(request) => request,
            Either::Second(()) => continue,
        };
        let answer = match request {
            FileRequest::List(to, r) => to.answer(list(&Watch, r).await),
            FileRequest::Read(to, r) => {
                let (phone, until) = &mut phones.0[to.slot().index()];
                let chunk = phone.read(&Watch, r).await;
                *until = Instant::now() + KEEP_FOR;
                to.answer(chunk)
            }
            FileRequest::Ack(to, r) => {
                let acked = phones.0[to.slot().index()].0.ack(&Watch, r).await;
                to.answer(acked)
            }
        };
        let mut sent = pin!(ANSWERED.send(answer));
        while let Either::Second(()) = select(&mut sent, phones.expire()).await {}
        super::wake();
    }
}
