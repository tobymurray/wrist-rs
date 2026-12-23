use wrist_logic::power::{external_power, InputSampling, LINE_LOW_RETRY_MS, SETTLE_MS};

/// The samples up to `end_ms` as the display task takes them: the PMIC pulls the line low at each
/// of `cables` until a sample clears it, and the minute turns every 60 s.
fn samples(cables: &[u64], end_ms: u64) -> Vec<u64> {
    let mut s = InputSampling::new();
    let (mut minute, mut seen) = (None, 0);
    let mut taken = Vec::new();
    let mut now = 0;
    while now <= end_ms {
        let raised = cables.iter().filter(|&&at| at <= now).count();
        let line_low = raised > seen;
        let new_minute = minute != Some(now / 60_000);
        minute = Some(now / 60_000);
        if s.due(now, line_low, new_minute) {
            s.sampled(now, line_low);
            seen = raised;
            taken.push(now);
        }
        let line_low = raised > seen;
        let mut wake = (now / 60_000 + 1) * 60_000;
        wake = s.next(line_low).map_or(wake, |at| wake.min(at));
        if let (false, Some(&edge)) = (line_low, cables.get(raised)) {
            wake = wake.min(edge);
        }
        assert!(wake > now, "no progress at {now} ms");
        now = wake;
    }
    taken
}

#[test]
fn without_a_cable_event_only_boot_and_each_new_minute_are_sampled() {
    assert_eq!(samples(&[], 180_000), [0, 60_000, 120_000, 180_000]);
}

#[test]
fn an_unplug_the_interrupt_came_too_early_for_is_seen_within_two_seconds() {
    let unplug = 10_000;
    for sag_ms in [1, 100, 700, 1900] {
        let seen = samples(&[unplug], 60_000).into_iter().filter(|&at| at >= unplug).find(|&at| {
            let status = if at < unplug + sag_ms { 0x40 } else { 0x00 };
            external_power(None, Some(status)) == Some(false)
        });
        assert!(seen.is_some_and(|at| at <= unplug + 2000), "{sag_ms} ms: {seen:?}");
    }
}

#[test]
fn a_cable_event_adds_a_few_samples_and_no_more() {
    let mut expected = vec![0, 10_000];
    expected.extend(SETTLE_MS.map(|ms| 10_000 + ms));
    expected.extend([60_000, 120_000]);
    assert_eq!(samples(&[10_000], 120_000), expected);
}

#[test]
fn a_bounce_is_sampled_until_it_settles_after_its_last_edge() {
    assert_eq!(
        samples(&[10_000, 10_100, 11_300], 59_999),
        [0, 10_000, 10_250, 10_500, 10_750, 11_250, 12_250, 12_500, 12_750, 13_250, 14_250]
    );
}

#[test]
fn a_late_sample_stands_for_the_ones_it_missed() {
    let mut s = InputSampling::new();
    s.sampled(10_000, true);
    s.sampled(10_700, false);
    assert_eq!(s.next(false), Some(11_000));
    s.sampled(60_000, false);
    assert_eq!(s.next(false), None);
}

#[test]
fn a_line_held_low_is_sampled_each_second() {
    let mut s = InputSampling::new();
    s.sampled(10_000, false);
    assert_eq!(s.next(false), None);
    for i in 1..100 {
        let at = 10_000 + i * LINE_LOW_RETRY_MS;
        assert_eq!(s.next(true), Some(at));
        assert!(!s.due(at - 1, true, false));
        assert!(s.due(at, true, false));
        s.sampled(at, false);
    }
}
