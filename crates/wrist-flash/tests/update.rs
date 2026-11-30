use wrist_flash::update::{Line, Refused, Said, Transfer, OK, SEND};
use wrist_flash::vectors::Target;

#[test]
fn a_transfers_command_reads_back_as_written() {
    for (target, text) in [(Target::Application, "update 345624 FE7A7220"), (Target::Loader, "loader 345624 FE7A7220")] {
        let transfer = Transfer { target, len: 345_624, crc: 0xFE7A_7220 };
        assert_eq!(transfer.to_string(), text);
        assert_eq!(Transfer::read(text.as_bytes()), Some(transfer));
    }
    for bad in ["update", "update 5", "update now 1234", "update 5 0x1234", "update 4294967296 1234", "updates 5 1234"] {
        assert_eq!(Transfer::read(bad.as_bytes()), None, "{bad}");
    }
}

/// As captures hold them.
#[test]
fn a_transfers_lines_read_back_as_written() {
    let crc = 0x000A_7220;
    for (target, said, text) in [
        (Target::Application, Said::Send(345_624), "[update] send 345624 bytes"),
        (Target::Application, Said::Received(16_492), "[update] received 16492"),
        (Target::Application, Said::Abandoned, "[update] abandoned"),
        (Target::Application, Said::Mismatch { got: crc, declared: 1 }, "[update] crc mismatch in RAM: got 0x000A7220 declared 0x00000001"),
        (Target::Application, Said::Verified(crc), "[update] received and verified in RAM, crc 0x000A7220; console pauses while flash is written"),
        (Target::Application, Said::Ok { len: 345_624, crc }, "[update] ok 345624 bytes, crc 0x000A7220, swap marked; reset to apply"),
        (Target::Application, Said::Error("transfer incomplete"), "[update] error: transfer incomplete"),
        (Target::Loader, Said::Send(32_768), "[loader] send 32768 bytes"),
        (Target::Loader, Said::Ok { len: 32_768, crc }, "[loader] ok 32768 bytes, crc 0x000A7220, loader pages rewritten and read back; takes effect at the next reset"),
    ] {
        let line = Line { target, said };
        assert_eq!(line.to_string(), text);
        assert_eq!(Line::read(text), Some(line));
    }
    for (cut, start) in [("send 345624 byt", SEND), ("received 1649C23D4E5F607", ""), ("ok 345624 bytes, crc 0xA7220, swap marked; reset to apply", OK), ("revert: why", "")] {
        let line = Line { target: Target::Application, said: Said::Cut(start) };
        assert_eq!(Line::read(&format!("[update] {cut}")), Some(line));
        assert_eq!(Line::read(&line.to_string()), Some(line));
    }
    assert_eq!(Line::read("[usb] pong"), None);
}

/// As captures hold them.
#[test]
fn a_refusal_reads_back_as_written() {
    let texts: Vec<&str> = Refused::ALL.iter().map(|&r| r.into()).collect();
    assert_eq!(texts, [
        "length out of range for this target",
        "longer than the staging buffer",
        "a transfer is already in progress",
        "the staging buffer is in use",
        "an IMU recording holds the staging RAM; `imu record clear` frees it",
        "this image is not marked booted yet; wait for [boot] marked, then retry",
        "state partition unreadable",
        "the loader is of another flash layout; install the .ota",
    ]);
    for &why in Refused::ALL {
        assert_eq!(Refused::read(why.as_str()), Some(why));
    }
    assert_eq!(Refused::read("transfer incomplete"), None);
}
