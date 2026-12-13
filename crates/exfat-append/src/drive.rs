//! The crate's one place of I/O. Every operation is a core: a state machine that does no I/O,
//! names what it needs next as a [`Step`], and is fed it. The two drivers here carry the steps
//! out over the device, the caller's source and guard, awaiting each, and the yield policy is
//! here too: every other module is pure.
//!
//! A core is made by the public call that drives it and lives in that call's future; the
//! volume's one-sector cache is the sector every read is fed from, and a write core's own
//! buffer is the sector every write goes out from.

use core::convert::Infallible;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};

use crate::crc::crc32;
use crate::open::Opened;
use crate::plan;
use crate::write::{Guard, SectorWrite, Source, WriteError, WriteKind};
use crate::{BlockDevice, BlockDeviceWrite, Error, Lba, Refusal, Volume, SECTOR_SIZE};

/// A sector's bytes.
pub(crate) type Sector = [u8; SECTOR_SIZE];

/// What a core needs next. `W` is what it may ask of the write side: nothing, for a core that
/// only reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step<W = Infallible> {
    /// The device sector at this address, through the volume's one-sector cache.
    Read(Lba),
    /// The device sector at this address as the medium holds it now, not the cache's copy.
    Fresh(Lba),
    /// A request of the write side.
    Put(W),
    /// The core has finished, and holds what it found.
    Done,
}

/// What a write core asks of the write side, filling or writing its buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Put {
    /// The source's `n` bytes from `offset` into the buffer, zeros after them. The source is
    /// not asked for none.
    Source { offset: u32, n: usize },
    /// The buffer to the device sector `lba`: the plan's write `index`, which the core's
    /// verifier has admitted. For a bitmap or directory write, the cache holds the sector as
    /// read just before.
    Sector { index: u32, lba: Lba, kind: WriteKind },
}

/// An operation without I/O. `F` is the error of the call that drives it. What it finds it
/// keeps, for that call to take once it is done: the driver only steps it, so one driver serves
/// every core whose call has the same error.
pub(crate) trait Core<F> {
    /// What it may ask of the write side.
    type W;

    /// What it needs first.
    fn start(&mut self, v: &Opened) -> Result<Step<Self::W>, F>;

    /// Takes what the last step asked for, and says what it needs next. After a read, `sector`
    /// is the sector read; after a request of the write side, it is to be ignored.
    fn feed(&mut self, v: &Opened, sector: &Sector) -> Result<Step<Self::W>, F>;
}

/// A core that writes: the sector it fills and writes out.
pub(crate) trait WriteCore<F>: Core<F, W = Put> {
    fn buf(&mut self) -> &mut Sector;
}

/// The error of a call that a core's refusal or a device error ends.
pub(crate) trait Fail<E>: From<Refusal> {
    fn device(e: E) -> Self;
}

impl<E> Fail<E> for Error<E> {
    fn device(e: E) -> Self {
        Error::Device(e)
    }
}

impl<E, S> Fail<E> for WriteError<E, S> {
    fn device(e: E) -> Self {
        WriteError::Device(e)
    }
}

/// How many steps a driver takes between yields of its own.
///
/// The yield policy, the one place it is decided. Each step's work is bounded: at most one
/// sector's checks (a checksum, a CRC, a verifier's comparison, one directory entry or a FAT
/// lookup). A driver awaits every device read and write and every source fill, but a device or
/// source may finish without yielding, and a read the cache serves awaits nothing at all, so a
/// driver also yields to the executor itself after every `STEPS_PER_YIELD` steps, whatever
/// they were. The work between two yields is then at most this many steps, plus what the
/// device and source do without yielding themselves.
pub(crate) const STEPS_PER_YIELD: u8 = 8;

/// Counts a driver's steps, and yields after every [`STEPS_PER_YIELD`].
struct Pace(u8);

impl Pace {
    fn step(&mut self) -> YieldNow {
        self.0 = self.0.wrapping_add(1);
        let due = self.0 >= STEPS_PER_YIELD;
        if due {
            self.0 = 0;
        }
        YieldNow(!due)
    }
}

/// Ready at its second poll, having woken its task at the first; ready at once if it holds
/// `true`.
struct YieldNow(bool);

impl Future for YieldNow {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

/// Fills `buf` with a sector of an append's run: the source's `n` bytes from `offset`, zeros
/// after them. The source is not asked for none.
async fn fill<S: Source>(
    source: &mut S,
    buf: &mut Sector,
    offset: u32,
    n: usize,
) -> Result<(), S::Error> {
    let (head, tail) = buf.split_at_mut(n.min(SECTOR_SIZE));
    tail.fill(0);
    if !head.is_empty() {
        source.read(offset.into(), head).await?;
    }
    Ok(())
}

impl<D: BlockDevice> Volume<D> {
    /// Drives a core that only reads.
    pub(crate) async fn run<F: Fail<D::Error>>(
        &mut self,
        core: &mut dyn Core<F, W = Infallible>,
    ) -> Result<(), F> {
        let mut pace = Pace(0);
        let mut started = false;
        loop {
            let step = if started { core.feed(&self.v, &self.sector) } else { core.start(&self.v) };
            started = true;
            // What the step asks for, taken out of it: no step lives across an await.
            let (lba, fresh) = match step? {
                Step::Read(lba) => (lba, false),
                Step::Fresh(lba) => (lba, true),
                Step::Put(never) => match never {},
                Step::Done => return Ok(()),
            };
            pace.step().await;
            self.load(lba, fresh).await.map_err(F::device)?;
        }
    }

    /// The CRC-32 of the run's first sector as an append writes it: the first of the file's
    /// `len` bytes from `source`, zeros after them. The cache is the buffer, and forgets what it
    /// held.
    pub(crate) async fn first_sector_crc<S: Source>(
        &mut self,
        source: &mut S,
        len: u32,
    ) -> Result<u32, S::Error> {
        self.sector_lba = None;
        let (offset, n) = plan::source(len, 0);
        fill(source, &mut self.sector, offset, n).await?;
        Ok(crc32(&self.sector))
    }

    /// Reads `lba` into the cache, unless it holds it already and `fresh` is not asked for.
    async fn load(&mut self, lba: Lba, fresh: bool) -> Result<(), D::Error> {
        if fresh || self.sector_lba != Some(lba) {
            self.sector_lba = None;
            self.device.read(lba.into(), &mut self.sector).await?;
            self.sector_lba = Some(lba);
        }
        Ok(())
    }
}

impl<D: BlockDeviceWrite> Volume<D> {
    /// Drives a core that writes. Each write is shown to `guard` just before it goes out, after
    /// the core's verifier has admitted it.
    pub(crate) async fn run_writes<S: Source, G: Guard>(
        &mut self,
        core: &mut dyn WriteCore<WriteError<D::Error, S::Error>>,
        source: &mut S,
        guard: &mut G,
    ) -> Result<(), WriteError<D::Error, S::Error>> {
        let mut pace = Pace(0);
        let mut started = false;
        loop {
            let step = if started { core.feed(&self.v, &self.sector) } else { core.start(&self.v) };
            started = true;
            // What the step asks for, taken out of it: no step lives across an await.
            let put = match step? {
                Step::Read(lba) => Err((lba, false)),
                Step::Fresh(lba) => Err((lba, true)),
                Step::Put(put) => Ok(put),
                Step::Done => return Ok(()),
            };
            pace.step().await;
            match put {
                Err((lba, fresh)) => self.load(lba, fresh).await.map_err(WriteError::Device)?,
                Ok(Put::Source { offset, n }) => {
                    fill(source, core.buf(), offset, n).await.map_err(WriteError::Source)?;
                }
                Ok(Put::Sector { index, lba, kind }) => {
                    let after = core.buf();
                    let before = match kind {
                        WriteKind::Data => None,
                        _ => (self.sector_lba == Some(lba)).then_some(&self.sector),
                    };
                    if !guard.admit(&SectorWrite { index, lba, kind, before, after }) {
                        return Err(WriteError::Guard { index, lba });
                    }
                    // The cache forgets what it held: the next read goes to the device.
                    self.sector_lba = None;
                    self.device.write(lba.into(), after).await.map_err(WriteError::Device)?;
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::vec::Vec;

    /// Polls `f` with a waker that does nothing until it is ready, counting the times it was
    /// pending. A call yields every few steps, and none of the tests' takes more than a second,
    /// so one still pending after a minute is looping, and fails the test.
    pub(crate) fn pending_polls<F: core::future::Future>(f: F) -> (F::Output, usize) {
        let start = std::time::Instant::now();
        let mut f = core::pin::pin!(f);
        let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
        let mut pending = 0;
        loop {
            if let core::task::Poll::Ready(r) = f.as_mut().poll(&mut cx) {
                return (r, pending);
            }
            pending += 1;
            assert!(start.elapsed().as_secs() < 60, "still pending after a minute");
        }
    }

    /// Runs `f` to its end, as [`pending_polls`] does.
    pub(crate) fn block_on<F: core::future::Future>(f: F) -> F::Output {
        pending_polls(f).0
    }

    /// A core that only reads, driven without an executor: read, feed, until done or refused.
    /// Returns the result and the sectors read. A core still reading after a million sectors
    /// is looping, and fails the test.
    pub(crate) fn blocking<F>(
        core: &mut dyn Core<F, W = Infallible>,
        v: &Opened,
        read: impl Fn(Lba) -> Sector,
    ) -> (Result<(), F>, Vec<Lba>) {
        let mut lbas = Vec::new();
        let mut step = core.start(v);
        loop {
            match step {
                Ok(Step::Read(lba) | Step::Fresh(lba)) => {
                    assert!(lbas.len() < 1 << 20, "still reading after {} sectors", lbas.len());
                    lbas.push(lba);
                    step = core.feed(v, &read(lba));
                }
                Ok(Step::Put(never)) => match never {},
                Ok(Step::Done) => return (Ok(()), lbas),
                Err(r) => return (Err(r), lbas),
            }
        }
    }

    /// A writable device over a fixture's sectors.
    struct Sectors(std::collections::BTreeMap<Lba, Sector>);

    impl crate::BlockDevice for Sectors {
        type Error = ();
        #[allow(clippy::unused_async_trait_impl, reason = "a sync device, awaited")]
        async fn read(&mut self, lba: u64, s: &mut Sector) -> Result<(), ()> {
            *s = self.0.get(&Lba::try_from(lba).unwrap()).copied().unwrap_or([0; SECTOR_SIZE]);
            Ok(())
        }
    }

    impl BlockDeviceWrite for Sectors {
        #[allow(clippy::unused_async_trait_impl, reason = "a sync device, awaited")]
        async fn write(&mut self, lba: u64, s: &Sector) -> Result<(), ()> {
            self.0.insert(Lba::try_from(lba).unwrap(), *s);
            Ok(())
        }
    }

    /// Reads a sector, then writes it as `kind`.
    struct ReadThenWrite {
        lba: Lba,
        kind: WriteKind,
        turn: u8,
        buf: Sector,
    }

    impl<F> Core<F> for ReadThenWrite {
        type W = Put;
        fn start(&mut self, _: &Opened) -> Result<Step<Put>, F> {
            Ok(Step::Read(self.lba))
        }
        fn feed(&mut self, _: &Opened, _: &Sector) -> Result<Step<Put>, F> {
            self.turn += 1;
            Ok(match self.turn {
                1 => Step::Put(Put::Sector { index: 0, lba: self.lba, kind: self.kind }),
                _ => Step::Done,
            })
        }
    }

    impl<F> WriteCore<F> for ReadThenWrite {
        fn buf(&mut self) -> &mut Sector {
            &mut self.buf
        }
    }

    #[test]
    fn the_guard_is_shown_a_before_image_for_metadata_only_even_when_the_cache_holds_it() {
        let map = crate::open::tests::sectors("mkexfatfs-4k.sparse");
        let mut v = block_on(Volume::open(Sectors(map), 0)).unwrap();
        let lba = v.v.geometry.cluster_lba(5);
        for (kind, shown) in [(WriteKind::Data, false), (WriteKind::Directory, true)] {
            let mut core = ReadThenWrite { lba, kind, turn: 0, buf: [7; SECTOR_SIZE] };
            let mut seen = Vec::new();
            let mut guard = |w: &SectorWrite<'_>| {
                seen.push(w.before.is_some());
                true
            };
            block_on(v.run_writes(&mut core, &mut &[][..], &mut guard)).unwrap();
            assert_eq!(seen, [shown], "{kind:?}");
        }
    }
}
