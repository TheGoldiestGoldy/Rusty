// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

const MS: i64 = 1_000_000;
/// No clock in these tests starts near zero.
const EPOCH: i64 = 10_000 * MS;

/// Feed buffers of `length_ns`, each given as when its sound was complete and
/// when it arrived. Returns the largest error in placing one, in nanoseconds.
fn worst_place(length_ns: i64, buffers: impl IntoIterator<Item = (i64, i64)>) -> i64 {
    let arrival = SoundArrival::default();
    let mut worst = 0;
    for (complete, arrives) in buffers {
        let delivery = arrival.note((EPOCH + arrives) as u64, length_ns as u64);
        worst = worst.max((delivery.placed_ns as i64 - EPOCH - complete).abs());
    }
    worst
}

#[test]
fn a_second_hold_up_before_the_first_is_read_out_misplaces_nothing() {
    // 10 ms buffers. The reader wakes for ten of them, stops again, and
    // reads the rest 100 ms later.
    let buffers = (-200..100_i64).map(|at| {
        let arrives = match at {
            -60..=-50 => -100 * MS + (at + 60) * 50_000,
            -49..=-1 => (at + 49) * 50_000,
            _ => at * 10 * MS + if at == 0 { 3 * MS } else { 0 },
        };
        (at * 10 * MS, arrives)
    });
    let worst = worst_place(10 * MS, buffers);
    assert!(worst < 12 * MS, "{} ms off", worst / MS);
}

#[test]
fn a_hold_up_after_uneven_deliveries_misplaces_nothing() {
    // The first hold-up is read out, but the next buffers come 1 ms late, so
    // lateness never returns to nothing before the second one.
    let buffers = (-200..100_i64).map(|at| {
        let arrives = match at {
            -60..=-41 => -400 * MS + (at + 60) * 50_000,
            -40..=-11 => at * 10 * MS + MS,
            -10..=9 => 100 * MS + (at + 10) * 50_000,
            at if at < -60 => at * 10 * MS,
            _ => at * 10 * MS + MS,
        };
        (at * 10 * MS, arrives)
    });
    let worst = worst_place(10 * MS, buffers);
    assert!(worst < 12 * MS, "{} ms off", worst / MS);
}

#[test]
fn a_starved_reader_misplaces_nothing() {
    // Stopped for 20 to 200 ms, running for 1 to 40 ms, for a minute each.
    for (seed, length_ns) in [
        (1_u64, 833_333),
        (2, 833_333),
        (3, 10_666_667),
        (4, 10_666_667),
    ] {
        let mut state = seed;
        let mut pick = |low: i64, high: i64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            low + (state >> 33) as i64 % (high - low)
        };
        let (mut stops_at, mut last) = (2_000 * MS, 0);
        let mut buffers = Vec::new();
        for at in 1..60_000 * MS / length_ns {
            let mut arrives = (at * length_ns).max(last + 30_000);
            while arrives >= stops_at {
                let wakes = stops_at + pick(20 * MS, 200 * MS);
                arrives = arrives.max(wakes);
                stops_at = wakes + pick(MS, 40 * MS);
            }
            last = arrives;
            buffers.push((at * length_ns, arrives));
        }
        let worst = worst_place(length_ns, buffers);
        assert!(worst < 12 * MS, "seed {seed}: {} ms off", worst / MS);
    }
}

#[test]
fn sound_after_a_real_device_pause_is_placed_later_again() {
    let arrival = SoundArrival::default();
    let mut placed = 0;
    for at in 0..200_i64 {
        let complete = EPOCH + at * 10 * MS + if at >= 100 { 500 * MS } else { 0 };
        placed = arrival.note(complete as u64, 10 * MS as u64).placed_ns as i64 - complete;
    }
    assert_eq!(placed, 0);
}

/// Ten minutes of 10 ms buffers from a source that loses time, then a 300 ms
/// hold-up. `slip_ns` is how much later than on time buffer `at` is recorded.
/// Returns the greatest lateness before the hold-up, and the largest error in
/// placing a buffer before it and from it on.
fn slow_source(slip_ns: impl Fn(i64) -> i64) -> (i64, i64, i64) {
    const HELD: i64 = 60_000;
    let arrival = SoundArrival::default();
    let (mut late, mut before, mut after) = (0, 0, 0);
    let complete = |at: i64| EPOCH + at * 10 * MS + slip_ns(at);
    for at in 0..HELD + 60 {
        let arrives = if (HELD..HELD + 30).contains(&at) {
            complete(HELD + 30) + (at - HELD) * 50_000
        } else {
            complete(at) + if at == HELD + 30 { 2 * MS } else { 0 }
        };
        let delivery = arrival.note(arrives as u64, 10 * MS as u64);
        let error = (delivery.placed_ns as i64 - complete(at)).abs();
        if at < HELD {
            late = late.max(delivery.late_ns as i64);
            before = before.max(error);
        } else {
            after = after.max(error);
        }
    }
    (late, before, after)
}

#[test]
fn small_delays_do_not_add_up() {
    for (what, (late, before, after)) in [
        ("5 ms every 2 s", slow_source(|at| at / 200 * 5 * MS)),
        ("0.2% slow", slow_source(|at| at * 20_000)),
    ] {
        assert!(late < 25 * MS, "{what}: {} ms late", late / MS);
        assert!(before < 17 * MS, "{what}: {} ms off", before / MS);
        assert!(after < 17 * MS, "{what}: {} ms off after", after / MS);
    }
}

#[test]
fn a_reader_that_is_late_now_and_then_misplaces_nothing() {
    // Every buffer up to 8 ms late, one in fifty 30 ms late, for ten minutes.
    let mut last = 0;
    let buffers: Vec<_> = (1..60_000_i64)
        .map(|at| {
            let uneven = at * 7_919 % 9 * MS + if at % 50 == 0 { 30 * MS } else { 0 };
            last = (at * 10 * MS + uneven).max(last + 30_000);
            (at * 10 * MS, last)
        })
        .collect();
    let worst = worst_place(10 * MS, buffers);
    assert!(worst < 12 * MS, "{} ms off", worst / MS);
}
