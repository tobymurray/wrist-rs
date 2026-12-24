//! What a release's module offers the page, which works with every release's: this may gain exports
//! and JSON keys but not change them.

use std::fmt::Write;

pub const WIDTH: usize = 240;
pub const HEIGHT: usize = 240;

pub struct Control {
    /// Its name in the page's address.
    pub id: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub kind: Kind,
}

impl Control {
    #[must_use]
    pub const fn new(id: &'static str, group: &'static str, label: &'static str, kind: Kind) -> Self {
        Self { id, group, label, kind }
    }
}

pub enum Kind {
    Toggle,
    Range { min: i32, max: i32, unit: &'static str },
    /// The value is an index.
    Choice(&'static [&'static str]),
    /// Minutes of the day.
    Time,
}

pub struct View {
    pub page: &'static str,
    /// The text drawn, for those who cannot see it.
    pub lines: Vec<String>,
    /// What each button means, in the order of [`Watch::sample`]'s bits.
    pub buttons: [&'static str; 4],
    /// Each control's value now.
    pub values: Vec<i32>,
    pub light: bool,
    pub note: &'static str,
}

pub trait Watch {
    /// The pages [`Watch::show`] takes, by index.
    const PAGES: &'static [&'static str];
    const CONTROLS: &'static [Control];
    /// For the page's readers: what is the release's code and what is the simulator's.
    const REAL: &'static str;
    /// How often [`Watch::sample`] comes while a button is down.
    const SAMPLE_MS: u64 = Hold::SAMPLE_MS;

    fn boot() -> Self;
    /// `down` has bit 0 for the button at the picture's top left, then bottom left, bottom right
    /// and top right.
    fn sample(&mut self, now_ms: u64, down: u32);
    fn set(&mut self, now_ms: u64, control: usize, value: i32);
    fn show(&mut self, now_ms: u64, page: usize);
    /// The clock moved from `_before_s`, as [`Watch::tick`] counts it, by the console's `time set`.
    fn clock_set(&mut self, _before_s: Option<i64>, _local_s: Option<i64>) {}
    /// `local_s` counts seconds of local time since 1970; `None` with the clock not set.
    fn tick(&mut self, now_ms: u64, local_s: Option<i64>);
    /// The frame, a byte a pixel, `0bAABBGGRR`.
    fn draw(&self, frame: &mut [u8]);
    fn view(&self) -> View;
}

pub struct Runner<W> {
    watch: W,
    now_ms: u64,
    local_s: Option<i64>,
    /// `local_s` less `now_ms`.
    offset_s: Option<i64>,
    down: u32,
    sample_at: Option<u64>,
    frame: Vec<u8>,
    json: String,
}

impl<W: Watch> Default for Runner<W> {
    fn default() -> Self {
        Self { watch: W::boot(), now_ms: 0, local_s: None, offset_s: None, down: 0, sample_at: None, frame: vec![0; WIDTH * HEIGHT], json: String::new() }
    }
}

impl<W: Watch> Runner<W> {
    pub fn tick(&mut self, now_ms: u64, local_s: Option<i64>) {
        (self.now_ms, self.local_s) = (now_ms.max(self.now_ms), local_s);
        while let Some(at) = self.sample_at.filter(|&at| at <= self.now_ms) {
            self.watch.sample(at, self.down);
            self.sample_at = (self.down != 0).then_some(at + W::SAMPLE_MS);
        }
        let up_s = i64::try_from(self.now_ms / 1000).unwrap_or(0);
        let before = self.offset_s.map(|offset| offset + up_s);
        if local_s.zip(before).is_none_or(|(a, b)| (a - b).abs() > 2) {
            self.watch.clock_set(before, local_s);
        }
        self.offset_s = local_s.map(|s| s - up_s);
        self.settle();
    }

    pub fn button(&mut self, at: u32, down: bool) {
        let bit = 1 << (at & 3);
        self.down = if down { self.down | bit } else { self.down & !bit };
        if down && self.sample_at.is_none() {
            self.watch.sample(self.now_ms, self.down);
            self.sample_at = Some(self.now_ms + W::SAMPLE_MS);
        }
        self.settle();
    }

    pub fn set(&mut self, control: usize, value: i32) {
        let value = match W::CONTROLS.get(control).map(|c| &c.kind) {
            None => return,
            Some(Kind::Toggle) => value.clamp(0, 1),
            Some(&Kind::Range { min, max, .. }) => value.clamp(min, max),
            Some(Kind::Choice(names)) => value.clamp(0, i32::try_from(names.len()).unwrap_or(1) - 1),
            Some(Kind::Time) => value.clamp(0, 1439),
        };
        self.watch.set(self.now_ms, control, value);
        self.settle();
    }

    pub fn show(&mut self, page: usize) {
        if page < W::PAGES.len() {
            self.watch.show(self.now_ms, page);
            self.settle();
        }
    }

    fn settle(&mut self) {
        self.watch.tick(self.now_ms, self.local_s);
        self.watch.draw(&mut self.frame);
    }

    #[must_use]
    pub fn frame(&self) -> &[u8] {
        &self.frame
    }

    /// JSON of the pages, the controls and [`Watch::REAL`].
    pub fn describe(&mut self) -> &str {
        let out = &mut self.json;
        out.clear();
        out.push_str("{\"real\":");
        string(out, W::REAL);
        out.push_str(",\"pages\":");
        list(out, W::PAGES, |out, p| string(out, p));
        out.push_str(",\"controls\":");
        list(out, W::CONTROLS, |out, c| {
            for (key, value) in [("{\"id\":", c.id), (",\"group\":", c.group), (",\"label\":", c.label)] {
                out.push_str(key);
                string(out, value);
            }
            match c.kind {
                Kind::Toggle => out.push_str(",\"kind\":\"toggle\"}"),
                Kind::Time => out.push_str(",\"kind\":\"time\"}"),
                Kind::Range { min, max, unit } => {
                    let _ = write!(out, ",\"kind\":\"range\",\"min\":{min},\"max\":{max},\"unit\":");
                    string(out, unit);
                    out.push('}');
                }
                Kind::Choice(names) => {
                    out.push_str(",\"kind\":\"choice\",\"names\":");
                    list(out, names, |out, n| string(out, n));
                    out.push('}');
                }
            }
        });
        out.push('}');
        out
    }

    /// JSON of [`Watch::view`].
    pub fn state(&mut self) -> &str {
        let view = self.watch.view();
        let out = &mut self.json;
        out.clear();
        out.push_str("{\"page\":");
        string(out, view.page);
        out.push_str(",\"note\":");
        string(out, view.note);
        let _ = write!(out, ",\"light\":{},\"lines\":", view.light);
        list(out, &view.lines, |out, l| string(out, l));
        out.push_str(",\"buttons\":");
        list(out, &view.buttons, |out, b| string(out, b));
        out.push_str(",\"values\":");
        list(out, &view.values, |out, v| {
            let _ = write!(out, "{v}");
        });
        out.push('}');
        out
    }

    /// Runs commands from standard input, one a line as the exports take them, writing the frame
    /// and the length and bytes of the state after each.
    ///
    /// # Panics
    ///
    /// On a command it does not know.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn replay() {
        use std::io::Write;
        let mut runner = Self::default();
        let mut out = std::io::stdout().lock();
        for line in std::io::stdin().lines() {
            let line = line.expect("a line");
            let mut words = line.split(' ');
            let name = words.next().unwrap_or("");
            let args: Vec<i64> = words.map(|w| w.parse().expect("a number")).collect();
            match (name, args.as_slice()) {
                ("tick", &[now]) => runner.tick(now as u64, None),
                ("tick", &[now, local]) => runner.tick(now as u64, Some(local)),
                ("button", &[at, down]) => runner.button(at as u32, down != 0),
                ("set", &[control, value]) => runner.set(control as usize, value as i32),
                ("show", &[page]) => runner.show(page as usize),
                _ => panic!("{line}"),
            }
            out.write_all(runner.frame()).expect("a frame");
            let state = runner.state();
            out.write_all(&(state.len() as u32).to_le_bytes()).expect("a length");
            out.write_all(state.as_bytes()).expect("a state");
        }
    }
}

fn list<T>(out: &mut String, items: &[T], mut item: impl FnMut(&mut String, &T)) {
    out.push('[');
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        item(out, it);
    }
    out.push(']');
}

fn string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The page's exports for `$watch`: times are in milliseconds since the start, a clock that is not
/// set is not a number, and `length` counts the bytes `describe` or `state` last returned.
#[macro_export]
macro_rules! export {
    ($watch:ty) => {
        thread_local! {
            static RUNNER: std::cell::RefCell<$crate::Runner<$watch>> = std::cell::RefCell::default();
            static LENGTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }

        fn text(s: &str) -> *const u8 {
            LENGTH.set(s.len());
            s.as_ptr()
        }

        #[no_mangle]
        pub extern "C" fn length() -> usize {
            LENGTH.get()
        }

        #[no_mangle]
        pub extern "C" fn describe() -> *const u8 {
            RUNNER.with_borrow_mut(|r| text(r.describe()))
        }

        #[no_mangle]
        pub extern "C" fn state() -> *const u8 {
            RUNNER.with_borrow_mut(|r| text(r.state()))
        }

        #[no_mangle]
        pub extern "C" fn frame() -> *const u8 {
            RUNNER.with_borrow(|r| r.frame().as_ptr())
        }

        #[no_mangle]
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        pub extern "C" fn tick(now_ms: f64, local_s: f64) {
            RUNNER.with_borrow_mut(|r| r.tick(now_ms as u64, (!local_s.is_nan()).then_some(local_s as i64)));
        }

        #[no_mangle]
        pub extern "C" fn button(at: u32, down: u32) {
            RUNNER.with_borrow_mut(|r| r.button(at, down != 0));
        }

        #[no_mangle]
        pub extern "C" fn set(control: usize, value: i32) {
            RUNNER.with_borrow_mut(|r| r.set(control, value));
        }

        #[no_mangle]
        pub extern "C" fn show(page: usize) {
            RUNNER.with_borrow_mut(|r| r.show(page));
        }
    };
}

pub struct Image {
    pub version: &'static str,
    pub build: &'static str,
    pub crc: Option<u32>,
}

/// The [`Image`] of `SIM_VERSION`, `SIM_BUILD` and `SIM_CRC`.
#[macro_export]
macro_rules! image {
    () => {
        $crate::Image {
            version: option_env!("SIM_VERSION").unwrap_or("dev"),
            build: option_env!("SIM_BUILD").unwrap_or("-"),
            crc: option_env!("SIM_CRC").and_then(|c| u32::from_str_radix(c, 16).ok()),
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Nothing,
    /// The button at this bit let go.
    Press { button: usize, long: bool },
    Reset,
}

/// The button task of the releases whose own is in the app.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hold {
    /// Down since before the last reset, and ignored until let go.
    stuck: u32,
    was_down: u32,
    samples: u32,
}

impl Hold {
    pub const SAMPLE_MS: u64 = 50;
    pub const RESET_NOTE: &'static str = "Held for 3 s, a button resets the watch into its bootloader. Here it starts again.";
    const LONG_SAMPLES: u32 = 20;
    const RESET_SAMPLES: u32 = 60;

    pub fn sample(&mut self, down: u32) -> Held {
        self.stuck &= down;
        let down = down & !self.stuck;
        let released = self.was_down & !down;
        let long = self.samples >= Self::LONG_SAMPLES;
        self.was_down = down;
        self.samples = if down == 0 { 0 } else { self.samples + 1 };
        if self.samples >= Self::RESET_SAMPLES {
            *self = Self { stuck: down, was_down: 0, samples: 0 };
            return Held::Reset;
        }
        if released == 0 {
            return Held::Nothing;
        }
        Held::Press { button: released.trailing_zeros() as usize, long }
    }
}
