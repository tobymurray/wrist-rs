//! Screens that work the drawing hard, chosen from the console, each a function of its step.

use inscribed_disc::Abgr2222;
use wrist_logic::power::ChargeNow;

use crate::l10n::Sink;

use crate::glass::face::compose_face;
use wrist_logic::tuning::Worn;
use crate::glass::pages::{compose_battery, About, Clock, Date, Short, Status, EN_GB};
use crate::glass::scheme::Paint;
use crate::glass::sheet::{Look, Side, CLOCK, FONTS, LARGE, MARGIN, SMALL, TITLE};
use crate::glass::system::compose_about;
use crate::glass::text::{Across, Font, Glass, Line, LINE_BYTES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stress {
    /// Every glyph of every face, a window of each at a time.
    Glyphs,
    /// Every digit of the face's lines turning at once.
    Churn,
    /// Lines cut where the disc is narrowest, top and bottom, and full width across the middle.
    Edge,
    /// Two screens with nothing in common, by turns.
    Full,
    /// The face, battery and about pages, by turns.
    Pages,
}

impl Stress {
    pub const ALL: [Self; 5] = [Self::Glyphs, Self::Churn, Self::Edge, Self::Full, Self::Pages];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Glyphs => "glyphs",
            Self::Churn => "churn",
            Self::Edge => "edge",
            Self::Full => "full",
            Self::Pages => "pages",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
}

const PAINT: Paint = Paint { ink: Abgr2222::WHITE, ground: Abgr2222::BLACK };

struct Lines {
    glass: Glass,
    short: Short,
    n: u8,
}

impl Lines {
    fn new() -> Self {
        Self { glass: Glass::plain(PAINT.ground), short: 0, n: 0 }
    }

    fn put(&mut self, font: Font, baseline: i32, f: impl FnOnce(&mut Line) -> Result<(), crate::glass::text::Overflow>) {
        let mut line = Line::new();
        let pushed = f(&mut line);
        if pushed.and(self.glass.place(font, baseline, (Across::Middle(120), PAINT), &line, (0..240, MARGIN))).is_err() {
            self.short |= 1 << self.n.min(7);
        }
        self.n += 1;
    }

    fn done(self) -> (Glass, Short) {
        (self.glass, self.short)
    }
}

/// As many of `font`'s characters as a line holds, from the `step`th window of them.
fn window(line: &mut Line, font: &Font, step: u32) -> Result<(), crate::glass::text::Overflow> {
    let nodes = font.face.nodes;
    let per = LINE_BYTES / 2;
    let from = usize::try_from(step).unwrap_or(0).wrapping_mul(per) % nodes.len().max(1);
    for k in 0..per.min(nodes.len()) {
        if let Some(c) = char::from_u32(u32::from(nodes[(from + k) % nodes.len()].cp)) {
            let mut buf = [0u8; 4];
            line.push_verbatim(c.encode_utf8(&mut buf))?;
        }
    }
    Ok(())
}

const ALPHABET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefghijklmnopqrstuvwxyz";

fn rotated(line: &mut Line, step: u32, take: usize) -> Result<(), crate::glass::text::Overflow> {
    let from = usize::try_from(step).unwrap_or(0) % ALPHABET.len();
    for c in ALPHABET.chars().cycle().skip(from).take(take) {
        let mut buf = [0u8; 4];
        line.push_verbatim(c.encode_utf8(&mut buf))?;
    }
    Ok(())
}

/// Step `step` of `kind`.
#[must_use]
pub fn compose_stress(kind: Stress, step: u32) -> (Glass, Short) {
    let mut l = Lines::new();
    match kind {
        Stress::Glyphs => {
            const BASELINES: [i32; FONTS.len()] = [78, 130, 34, 158, 108, 184, 206, 226];
            for (font, baseline) in FONTS.into_iter().zip(BASELINES) {
                l.put(font, baseline, |line| window(line, &font, step));
            }
            l.put(Font::new(TITLE.figures), 226, |line| window(line, &Font::new(TITLE.figures), step));
        }
        Stress::Churn => {
            let d = u8::try_from(step % 10).unwrap_or(0);
            l.put(TITLE, 84, |line| {
                line.number(u32::from(d) * 1111)?;
                line.text(" mV")
            });
            l.put(LARGE, 143, |line| {
                line.two_digits(d * 11)?;
                line.text(":")?;
                line.two_digits(d * 11)
            });
            l.put(TITLE, 175, |line| {
                line.number(u32::from(d) * 111)?;
                line.text(" %")
            });
        }
        Stress::Edge => {
            l.put(SMALL, 24, |line| rotated(line, step, 30));
            l.put(TITLE, 52, |line| rotated(line, step + 7, 30));
            l.put(TITLE, 128, |line| rotated(line, step + 13, 30));
            l.put(TITLE, 204, |line| rotated(line, step + 19, 30));
            l.put(SMALL, 228, |line| rotated(line, step + 23, 30));
        }
        Stress::Full if step.is_multiple_of(2) => {
            l.put(CLOCK, 100, |line| line.number(888_888));
            l.put(LARGE, 185, |line| line.number(8_888));
        }
        Stress::Full => {
            for (i, baseline) in [60, 90, 120, 150, 180, 205].into_iter().enumerate() {
                l.put(TITLE, baseline, |line| rotated(line, step + 5 * u32::try_from(i).unwrap_or(0), 18));
            }
        }
        Stress::Pages => {
            let look = Look::new(Side::Right, &EN_GB);
            return match step % 3 {
                0 => {
                    let clock = Some(Clock { h: 12, m: 34, s: 0 });
                    let date = Some(Date { year: 2026, month: 10, day: 27 });
                    compose_face(Worn::Rail, &Status { clock, date, soc_pct: Some(56), ..Status::default() }, look)
                }
                1 => compose_battery(ChargeNow::of(56), Some(false), Some((2, 3)), look),
                _ => compose_about(&About { version: "0.2.0", build: "5784ec72019b", crc: None }, look),
            };
        }
    }
    l.done()
}

#[cfg(test)]
mod tests {
    use super::{Lines, SMALL};

    #[test]
    fn each_line_cut_is_marked_and_those_past_the_eighth_together() {
        let mut lines = Lines::new();
        let cut = [2, 5, 8, 9].map(|cut| {
            for _ in lines.n..cut {
                lines.put(SMALL, 120, |l| l.push_verbatim("a"));
            }
            lines.put(SMALL, 120, |l| l.push_verbatim("WWWWWWWWWWWWWWWWWWWWWWWW"));
            lines.short
        });
        assert_eq!(cut, [1 << 2, 1 << 2 | 1 << 5, 1 << 2 | 1 << 5 | 1 << 7, 1 << 2 | 1 << 5 | 1 << 7]);
    }
}
