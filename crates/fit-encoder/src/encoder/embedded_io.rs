//! `embedded-io` and `embedded-io-async` writers as sinks.

/// An `embedded-io` writer as a sink: a [`Sink`](crate::Sink) for `embedded_io::Write`, and
/// with `Seek` a [`PatchSink`](crate::PatchSink); with `embedded-io-async`, likewise an
/// `AsyncSink` and `AsyncPatchSink`.
#[derive(Debug)]
pub struct EmbeddedIo<W>(pub W);

/// Why an [`EmbeddedIo`] failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmbeddedIoError<E> {
    /// The writer's error.
    Io(E),
    /// A patch longer than how far back it starts, which would run past the end.
    PastTheEnd,
}

impl<E> From<E> for EmbeddedIoError<E> {
    fn from(e: E) -> Self {
        Self::Io(e)
    }
}

/// How far to seek back for a patch, and then forward past it.
fn patch_seeks<E>(back: u32, bytes: &[u8]) -> Result<(i64, i64), EmbeddedIoError<E>> {
    let len = u32::try_from(bytes.len()).ok().filter(|&n| n <= back);
    let len = len.ok_or(EmbeddedIoError::PastTheEnd)?;
    Ok((0i64.saturating_sub(i64::from(back)), i64::from(back.saturating_sub(len))))
}

#[cfg(feature = "embedded-io")]
mod blocking {
    use embedded_io::{Seek, SeekFrom, Write};

    use super::{patch_seeks, EmbeddedIo, EmbeddedIoError};
    use crate::{PatchSink, Sink};

    impl<W: Write> Sink for EmbeddedIo<W> {
        type Error = EmbeddedIoError<W::Error>;

        fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
            Ok(self.0.write_all(bytes)?)
        }
    }

    impl<W: Write + Seek> PatchSink for EmbeddedIo<W> {
        fn patch(&mut self, back: u32, bytes: &[u8]) -> Result<(), Self::Error> {
            let (to, past) = patch_seeks(back, bytes)?;
            self.0.seek(SeekFrom::Current(to))?;
            self.0.write_all(bytes)?;
            self.0.seek(SeekFrom::Current(past))?;
            Ok(())
        }
    }
}

#[cfg(feature = "embedded-io-async")]
mod asynch {
    use embedded_io_async::{Seek, SeekFrom, Write};

    use super::{patch_seeks, EmbeddedIo, EmbeddedIoError};
    use crate::{AsyncPatchSink, AsyncSink};

    impl<W: Write> AsyncSink for EmbeddedIo<W> {
        type Error = EmbeddedIoError<W::Error>;

        async fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
            Ok(self.0.write_all(bytes).await?)
        }
    }

    impl<W: Write + Seek> AsyncPatchSink for EmbeddedIo<W> {
        async fn patch(&mut self, back: u32, bytes: &[u8]) -> Result<(), Self::Error> {
            let (to, past) = patch_seeks(back, bytes)?;
            self.0.seek(SeekFrom::Current(to)).await?;
            self.0.write_all(bytes).await?;
            self.0.seek(SeekFrom::Current(past)).await?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;
