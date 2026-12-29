//! The bytes in PROTOCOL.md's worked download are the ones this crate sends.

use std::convert::Infallible;

use wrist_sync_proto::link::{Phone, Request, Serves, Watch};
use wrist_sync_proto::{
    AckFile, Archive, FileAcked, FileChunk, FileInfo, FileKind, FileList, FileState, Hello,
    ListFiles, ReadFile, ToWatch_, PROTOCOL,
};

const PAGE: &str = include_str!("../PROTOCOL.md");
const FILE: &[u8] = b"123456789";
const START: u32 = 1_766_000_000;
const ID: u64 = (START as u64) << 32 | 0x0A1B_2C3D;
const RECORD: u32 = 7;
const CRC32: u32 = 0xCBF4_3926;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |hex, b| hex + &format!("{b:02x}"))
}

/// The page's lines of the worked download, each `>` or `<` and one write's or notification's bytes.
fn on_the_page() -> Vec<String> {
    let lines = PAGE.lines().filter(|l| l.starts_with("> ") || l.starts_with("< "));
    lines.map(|l| l.split_whitespace().take(2).collect::<Vec<_>>().join(" ")).collect()
}

struct Talk {
    phone: Phone,
    watch: Watch,
    lines: Vec<String>,
}

impl Talk {
    fn asked(&mut self) {
        let (watch, lines) = (&mut self.watch, &mut self.lines);
        let mut send = |frame: &[u8]| {
            lines.push(format!("> {}", hex(frame)));
            watch.receive(0, frame, |d| panic!("{d:?}"));
            Ok::<(), Infallible>(())
        };
        while self.phone.transmit(&mut [0; 20], &mut send).unwrap() {}
    }

    fn answered(&mut self) {
        let (phone, lines) = (&mut self.phone, &mut self.lines);
        let mut send = |frame: &[u8]| {
            lines.push(format!("< {}", hex(frame)));
            phone.receive(frame, |d| panic!("{d:?}"));
            Ok::<(), Infallible>(())
        };
        while self.watch.transmit(&mut [0; 217], &mut send).unwrap() {}
        assert!(phone.next_incoming().is_some());
    }

    fn ask(&mut self, request: ToWatch_::Request) -> Request {
        self.phone.request(request).unwrap();
        self.asked();
        self.watch.next_request().unwrap()
    }
}

#[test]
fn the_worked_download_is_what_the_crate_sends() {
    let size = u32::try_from(FILE.len()).unwrap();
    let hello = Hello {
        client: "wrist-sync.py".try_into().unwrap(),
        client_version: "2".try_into().unwrap(),
        protocol_min: PROTOCOL,
        protocol_max: PROTOCOL,
    };
    let mut talk = Talk {
        phone: Phone::new(hello, 0x2A07, 500),
        watch: Watch::new("0.8.0".try_into().unwrap(), Serves { files: true }),
        lines: Vec::new(),
    };
    talk.asked();
    talk.answered();

    let asked = talk.ask(ToWatch_::Request::ListFiles(ListFiles::default()));
    let Request::ListFiles(to, _) = asked else { panic!() };
    let file = FileInfo {
        id: ID,
        kind: FileKind::Activity,
        state: FileState::Ready,
        start: START,
        size,
        crc32: CRC32,
        record: RECORD,
        sport: 64,
        sub_sport: 94,
        synced: false,
    };
    let page = FileList {
        files: [file].into_iter().collect(),
        cursor: [0xC0, 0xFF, 0xEE, 0x01].into_iter().collect(),
        archive: Archive::Ready,
        ..FileList::default()
    };
    talk.watch.reply(to, Ok(page)).unwrap();
    talk.answered();

    let read = ReadFile { id: ID, record: RECORD, offset: 0 };
    let asked = talk.ask(ToWatch_::Request::ReadFile(read));
    let Request::ReadFile(to, _) = asked else { panic!() };
    let chunk = FileChunk { data: FILE.try_into().unwrap(), ..FileChunk::default() };
    talk.watch.reply(to, Ok(chunk)).unwrap();
    talk.answered();

    let ack = AckFile { id: ID, record: RECORD, size, crc32: CRC32 };
    let asked = talk.ask(ToWatch_::Request::AckFile(ack));
    let Request::AckFile(to, _) = asked else { panic!() };
    talk.watch.reply(to, Ok(FileAcked {})).unwrap();
    talk.answered();

    assert_eq!(on_the_page(), talk.lines, "\n{}\n", talk.lines.join("\n"));
}
