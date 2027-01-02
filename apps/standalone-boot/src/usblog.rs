//! `usblog`: `embassy-usb`'s own log in a `usb-log` build, and this image's notes about the link,
//! in a RAM ring.

use core::cell::RefCell;
#[cfg(feature = "usb-log")]
use core::fmt::Write;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_time::Instant;

use crate::uart::Uart;

const SIZE: usize = 8192;

struct Ring {
    buf: [u8; SIZE],
    head: usize,
    wrapped: bool,
    /// The last note, how many times it has come again since, and when it last did.
    last: Option<(&'static str, u32)>,
    again: u32,
    again_ms: u64,
}

impl Ring {
    const fn new() -> Self {
        Self {
            buf: [0; SIZE],
            head: 0,
            wrapped: false,
            last: None,
            again: 0,
            again_ms: 0,
        }
    }
    fn push_note(&mut self, ms: u64, what: &str, value: u32) {
        self.push_decimal(ms);
        self.push_str("ms NOTE: ");
        self.push_str(what);
        self.push(b' ');
        self.push_decimal(u64::from(value));
        self.push(b'\n');
    }
    /// Writes down the notes only counted so far.
    fn settle(&mut self) {
        if self.again > 0 {
            self.push_note(self.again_ms, "the last note again, times", self.again);
            self.again = 0;
        }
    }
    fn push(&mut self, b: u8) {
        self.buf[self.head] = b;
        self.head += 1;
        if self.head == SIZE {
            self.head = 0;
            self.wrapped = true;
        }
    }
    fn push_str(&mut self, s: &str) {
        for &b in s.as_bytes() {
            self.push(b);
        }
    }
    fn push_decimal(&mut self, mut n: u64) {
        let mut digits = [0u8; 20];
        let mut i = digits.len();
        loop {
            i -= 1;
            #[allow(clippy::cast_possible_truncation)]
            let d = (n % 10) as u8;
            digits[i] = b'0' + d;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        for &b in &digits[i..] {
            self.push(b);
        }
    }
}

#[cfg(feature = "usb-log")]
impl Write for Ring {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            self.push(b);
        }
        Ok(())
    }
}

static RING: Mutex<CriticalSectionRawMutex, RefCell<Ring>> = Mutex::new(RefCell::new(Ring::new()));

#[cfg(feature = "usb-log")]
struct Line {
    buf: [u8; 192],
    len: usize,
}

#[cfg(feature = "usb-log")]
impl Line {
    const fn new() -> Self {
        Self {
            buf: [0; 192],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

#[cfg(feature = "usb-log")]
impl Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let room = self.buf.len() - self.len;
        let mut take = s.len().min(room);
        while !s.is_char_boundary(take) {
            take -= 1;
        }
        self.buf[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}

#[cfg(feature = "usb-log")]
struct Sink;

#[cfg(feature = "usb-log")]
impl log::Log for Sink {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        let t = metadata.target();
        t.starts_with("embassy_usb") && !t.contains("class")
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // Class requests flood the ring, so they are dropped.
        let mut line = Line::new();
        let _ = write!(line, "{}: {}", record.level(), record.args());
        if line.as_str().contains("request_type: Class") {
            return;
        }
        let ms = Instant::now().as_millis();
        RING.lock(|ring| {
            let mut ring = ring.borrow_mut();
            let _ = writeln!(ring, "{ms}ms {}", line.as_str());
        });
    }

    fn flush(&self) {}
}

#[cfg(feature = "usb-log")]
static SINK: Sink = Sink;

/// A note the same as the last is counted and not written again, so one that recurs for hours leaves
/// the rest of the ring alone.
pub fn note(what: &'static str, value: u32) {
    let ms = Instant::now().as_millis();
    RING.lock(|ring| {
        let mut ring = ring.borrow_mut();
        if ring.last == Some((what, value)) {
            ring.again += 1;
            ring.again_ms = ms;
            return;
        }
        ring.settle();
        ring.last = Some((what, value));
        ring.push_note(ms, what, value);
    });
}

/// Call once, after the time driver starts and before the USB device is built.
pub fn install() {
    #[cfg(feature = "usb-log")]
    {
        let _ = log::set_logger(&SINK);
        log::set_max_level(log::LevelFilter::Trace);
    }
}

pub async fn dump(uart: Uart) {
    const PIECE: usize = 256;
    if cfg!(feature = "usb-log") {
        uart.write_line("[usblog] embassy-usb's own account and this image's notes, oldest first:");
    } else {
        uart.write_line("[usblog] this image's notes only (embassy-usb's own lines need a `usb-log` build), oldest first:");
    }
    let (start, len) = RING.lock(|ring| {
        let mut ring = ring.borrow_mut();
        ring.settle();
        if ring.wrapped {
            (ring.head, SIZE)
        } else {
            (0, ring.head)
        }
    });
    let mut done = 0;
    while done < len {
        let n = (len - done).min(PIECE);
        let mut piece = [0u8; PIECE];
        RING.lock(|ring| {
            let ring = ring.borrow();
            for (i, b) in piece[..n].iter_mut().enumerate() {
                *b = ring.buf[(start + done + i) % SIZE];
            }
        });
        let n = if done + n < len { wrist_logic::console::whole_lines(&piece[..n]) } else { n };
        uart.write_bytes(&piece[..n]);
        done += n;
        crate::console::make_room().await;
    }
    uart.write_line("[usblog] end");
}
