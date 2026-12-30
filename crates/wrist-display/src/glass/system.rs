//! How the watch is worn, what it runs, and a held button's restart.

use wrist_logic::wear::WearOrientation;

use crate::glass::icons::Icon;
use crate::glass::lists::{choose, worn, Choosing, AFTER, BEFORE};
use crate::glass::pages::{About, Restart, Short, ID_CHARS};
use crate::glass::scheme::Place;
use crate::glass::sheet::{Look, Sheet, HUGE, SMALL, NEAR, TITLE};
use crate::glass::text::{Across, Glass, Line, Overflow};
use crate::l10n::{Msg, Sink};
use crate::panel::Rotation;

/// How the watch is worn, which Select changes to the next.
#[must_use]
pub fn compose_system(wear: WearOrientation, look: Look) -> (Glass, Short) {
    let locale = look.locale;
    choose(&Choosing {
        place: Place::Utilities,
        does: Some(Icon::Next),
        count: None,
        around: (None, None),
        chosen: 0,
        head: &|l| locale.message(l, Msg::ListWear),
        name: &|l, _| locale.message(l, worn(wear)),
        value: &|_| Ok(false),
    }, look)
    .done()
}

/// The product, the version and the image's CRC, and the build's ID in upper case, what follows
/// its [`ID_CHARS`] on a line of its own.
#[must_use]
pub fn compose_about(a: &About<'_>, look: Look) -> (Glass, Short) {
    const STEP: i32 = 22;
    let locale = look.locale;
    let mut crc = *b"CRC 00000000";
    for (i, digit) in crc[4..].iter_mut().enumerate() {
        *digit = b"0123456789ABCDEF"[(a.crc.unwrap_or(0) >> (28 - 4 * i) & 0xF) as usize];
    }
    let crc = a.crc.and_then(|_| core::str::from_utf8(&crc).ok());
    let mut sheet = choose(&Choosing {
        place: Place::Utilities,
        does: None,
        count: None,
        around: (None, None),
        chosen: 0,
        head: &|l| locale.message(l, Msg::ListAbout),
        name: &|l, _| l.push_verbatim(a.version),
        value: &|l| crc.map_or(Ok(false), |crc| l.push_verbatim(crc).map(|()| true)),
    }, look);
    let split = a.build.char_indices().nth(ID_CHARS).map_or(a.build.len(), |(i, _)| i);
    let (id, rest) = a.build.split_at_checked(split).unwrap_or((a.build, ""));
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    let how = (sheet.edge(), sheet.base());
    if !look.large {
        sheet.line(NEAR, BEFORE, how, |l| locale.message(l, Msg::AboutProduct));
    }
    let first = if look.large { AFTER + 6 } else { AFTER - 4 };
    for (text, y) in [(id, first), (rest, first + STEP)] {
        if !text.is_empty() {
            sheet.line(SMALL, y, how, |l| push_upper(l, text));
        }
    }
    sheet.done()
}

fn push_upper(line: &mut Line, s: &str) -> Result<(), Overflow> {
    s.chars().try_for_each(|c| line.push_verbatim(c.to_ascii_uppercase().encode_utf8(&mut [0; 4])))
}

/// The whole screen as a held button counts down to its reset, and as the reset comes, the panel
/// turned by `rotation`.
#[must_use]
pub fn compose_restart(r: Restart, rotation: Rotation, look: Look) -> (Glass, Short) {
    const MIDDLE: i32 = 120;
    let paint = look.scheme.base;
    let mut sheet = Sheet::over(look, paint);
    let (locale, how) = (look.locale, (Across::Middle(MIDDLE), paint));
    match r {
        Restart::In(s) => {
            sheet.line(TITLE, 66, how, |l| locale.message(l, Msg::RestartingIn));
            sheet.centred(HUGE, MIDDLE, how, |l| l.number(s.into()));
            sheet.line(NEAR, 190, how, |l| locale.message(l, Msg::RestartingLetGo));
        }
        Restart::Now => {
            sheet.line(TITLE, 88, how, |l| locale.message(l, Msg::Restarting));
            sheet.line(SMALL, 134, how, |l| locale.message(l, Msg::RestartingForUsb));
            sheet.line(SMALL, 160, how, |l| {
                locale.message(l, match rotation {
                    Rotation::Upright => Msg::RestartingHoldTopRight,
                    Rotation::Half => Msg::RestartingHoldBottomLeft,
                })
            });
        }
    }
    sheet.done()
}
