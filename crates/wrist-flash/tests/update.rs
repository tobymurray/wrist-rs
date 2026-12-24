use wrist_flash::update::Transfer;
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
