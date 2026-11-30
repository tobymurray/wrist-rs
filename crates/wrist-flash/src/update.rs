//! An image sent over the console: the command that starts it, and what the watch says of it.

use core::fmt;

use crate::vectors::Target;

/// `update <len> <crc>` or `loader <len> <crc>`: an image of `len` bytes is sent next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transfer {
    pub target: Target,
    pub len: u32,
    pub crc: u32,
}

impl Transfer {
    #[must_use]
    pub fn read(cmd: &[u8]) -> Option<Self> {
        let (target, rest) = match cmd.strip_prefix(b"update ") {
            Some(rest) => (Target::Application, rest),
            None => (Target::Loader, cmd.strip_prefix(b"loader ")?),
        };
        let mut parts = core::str::from_utf8(rest).ok()?.split_whitespace();
        let len = parts.next()?.parse().ok()?;
        let crc = u32::from_str_radix(parts.next()?, 16).ok()?;
        Some(Self { target, len, crc })
    }
}

impl fmt::Display for Transfer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let command = match self.target {
            Target::Application => "update",
            Target::Loader => "loader",
        };
        write!(f, "{command} {} {:X}", self.len, self.crc)
    }
}

macro_rules! refused {
    ($($name:ident = $text:literal,)*) => {
        /// Why an image is refused before its [`Said::Send`].
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Refused {
            $($name,)*
        }

        impl Refused {
            pub const ALL: &[Self] = &[$(Self::$name),*];

            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$name => $text,)*
                }
            }
        }
    };
}

refused! {
    Length = "length out of range for this target",
    // Read from older images; this one never says the next two.
    LongerThanStaging = "longer than the staging buffer",
    TransferUnderWay = "a transfer is already in progress",
    Busy = "the staging buffer is in use",
    Recording = "an IMU recording holds the staging RAM; `imu record clear` frees it",
    NotBooted = "this image is not marked booted yet; wait for [boot] marked, then retry",
    StateUnreadable = "state partition unreadable",
    OtherLayout = "the loader is of another flash layout; install the .ota",
}

impl Refused {
    #[must_use]
    pub fn read(why: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|r| r.as_str() == why)
    }
}

impl From<Refused> for &'static str {
    fn from(why: Refused) -> Self {
        why.as_str()
    }
}

/// A line about the image coming into `target`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line<'a> {
    pub target: Target,
    pub said: Said<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said<'a> {
    /// The image's bytes are waited for, this many.
    Send(u32),
    /// Bytes in so far.
    Received(u32),
    Abandoned,
    Mismatch { got: u32, declared: u32 },
    /// All in, with this CRC.
    Verified(u32),
    /// Written to flash.
    Ok { len: u32, crc: u32 },
    Error(&'a str),
    /// One cut or garbled, of which only [`SEND`], [`OK`] or nothing reads.
    Cut(&'static str),
}

pub const SEND: &str = "send ";
pub const OK: &str = "ok ";
const VERIFIED: &str = "; console pauses while flash is written";

/// How each line about `target`'s image starts.
const fn tag(target: Target) -> &'static str {
    match target {
        Target::Application => "[update] ",
        Target::Loader => "[loader] ",
    }
}

const fn written(target: Target) -> &'static str {
    match target {
        Target::Application => ", swap marked; reset to apply",
        Target::Loader => ", loader pages rewritten and read back; takes effect at the next reset",
    }
}

fn hex32(text: &str) -> Option<u32> {
    u32::from_str_radix(text.strip_prefix("0x").filter(|h| h.len() == 8)?, 16).ok()
}

impl<'a> Line<'a> {
    /// The line `text` is; `None` if it is not about an image.
    #[must_use]
    pub fn read(text: &'a str) -> Option<Self> {
        let (target, rest) = [Target::Application, Target::Loader].into_iter().find_map(|t| Some((t, text.strip_prefix(tag(t))?)))?;
        let said = Said::whole(target, rest).or_else(|| [SEND, OK, ""].into_iter().find(|s| rest.starts_with(s)).map(Said::Cut))?;
        Some(Self { target, said })
    }
}

impl<'a> Said<'a> {
    fn whole(target: Target, rest: &'a str) -> Option<Self> {
        Some(if rest == "abandoned" {
            Self::Abandoned
        } else if let Some(why) = rest.strip_prefix("error: ") {
            Self::Error(why)
        } else if let Some(n) = rest.strip_prefix(SEND) {
            Self::Send(n.strip_suffix(" bytes")?.parse().ok()?)
        } else if let Some(crc) = rest.strip_prefix("received and verified in RAM, crc ") {
            Self::Verified(hex32(crc.strip_suffix(VERIFIED)?)?)
        } else if let Some(n) = rest.strip_prefix("received ") {
            Self::Received(n.parse().ok()?)
        } else if let Some(crcs) = rest.strip_prefix("crc mismatch in RAM: got ") {
            let (got, declared) = crcs.split_once(" declared ")?;
            Self::Mismatch { got: hex32(got)?, declared: hex32(declared)? }
        } else {
            let (len, crc) = rest.strip_prefix(OK)?.strip_suffix(written(target))?.split_once(" bytes, crc ")?;
            Self::Ok { len: len.parse().ok()?, crc: hex32(crc)? }
        })
    }
}

impl fmt::Display for Line<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(tag(self.target))?;
        match self.said {
            Said::Send(len) => write!(f, "{SEND}{len} bytes"),
            Said::Received(n) => write!(f, "received {n}"),
            Said::Abandoned => f.write_str("abandoned"),
            Said::Mismatch { got, declared } => write!(f, "crc mismatch in RAM: got 0x{got:08X} declared 0x{declared:08X}"),
            Said::Verified(crc) => write!(f, "received and verified in RAM, crc 0x{crc:08X}{VERIFIED}"),
            Said::Ok { len, crc } => write!(f, "{OK}{len} bytes, crc 0x{crc:08X}{}", written(self.target)),
            Said::Error(why) => write!(f, "error: {why}"),
            Said::Cut(start) => write!(f, "{start}?"),
        }
    }
}
