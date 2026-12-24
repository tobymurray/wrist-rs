//! An image sent over the console: the command that starts it.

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
