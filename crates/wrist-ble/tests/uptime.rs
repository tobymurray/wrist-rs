use wrist_ble::Uptime;

#[test]
fn an_uptime_is_seconds_and_three_digits() {
    for (ms, text) in [(0, "0.000"), (7, "0.007"), (1_050, "1.050"), (61_005, "61.005"), (u64::MAX, "18446744073709551.615")] {
        assert_eq!(Uptime(ms).to_string(), text);
        assert_eq!(Uptime::read(text), Some(Uptime(ms)));
    }
    for bad in ["", "1", "1.05", "1.0500", ".005", "1.x05", "1.+05", "+1.050", "18446744073709551.616"] {
        assert_eq!(Uptime::read(bad), None, "{bad}");
    }
}
