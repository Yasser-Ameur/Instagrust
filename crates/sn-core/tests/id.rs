#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

use std::collections::HashSet;
use std::sync::Arc;

use proptest::prelude::*;
use sn_core::{EPOCH_UNIX_MS, Id, IdError, IdGen};

fn now_ms() -> i64 {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after 1970");
    i64::try_from(since.as_millis()).expect("milliseconds fit in i64")
}

#[test]
fn id_layout() {
    let generator = IdGen::new(5).expect("node 5 is valid");
    let first = generator.next_id_at(EPOCH_UNIX_MS + 1234).unwrap();
    let second = generator.next_id_at(EPOCH_UNIX_MS + 1234).unwrap();
    let third = generator.next_id_at(EPOCH_UNIX_MS + 1235).unwrap();

    // 1 sign bit (zero), 41 bits of milliseconds, 10 bits of node, 12 bits of sequence.
    assert_eq!(first.as_i64(), (1234 << 22) | (5 << 12));
    assert_eq!(second.as_i64(), (1234 << 22) | (5 << 12) | 1);
    assert_eq!(third.as_i64(), (1235 << 22) | (5 << 12));
    assert_eq!(first.unix_ms(), EPOCH_UNIX_MS + 1234);
    assert_eq!(Id::min_at(EPOCH_UNIX_MS + 1234).as_i64(), 1234 << 22);
    assert!(Id::min_at(EPOCH_UNIX_MS + 1234) <= first);
    assert!(Id::min_at(EPOCH_UNIX_MS + 1235) > second);
    assert_eq!(Id::from_i64(42).as_i64(), 42);

    assert_eq!(
        first.to_string(),
        ((1234_i64 << 22) | (5 << 12)).to_string()
    );
    assert_eq!(first.to_string().parse::<Id>(), Ok(first));
    assert!("12a".parse::<Id>().is_err());
    assert!("-1".parse::<Id>().is_err());
    assert!("".parse::<Id>().is_err());
    // One spelling per id: a leading zero is refused, so "0001" and "1" never both name id 1.
    assert_eq!("0".parse::<Id>(), Ok(Id::from_i64(0)));
    assert!("0001".parse::<Id>().is_err());
    assert!("01".parse::<Id>().is_err());
    assert!("+1".parse::<Id>().is_err());
    assert!(" 1".parse::<Id>().is_err());

    assert_eq!(IdGen::new(1023).err(), None);

    // A halted generator mints nothing more.
    let halted = IdGen::new(7).unwrap();
    assert!(halted.next_id().is_ok());
    halted.halt();
    assert_eq!(halted.next_id(), Err(IdError::Halted));
    assert_eq!(halted.next_id_at(now_ms()), Err(IdError::Halted));
    assert_eq!(IdGen::new(1024).err(), Some(IdError::NodeOutOfRange(1024)));
    assert_eq!(
        generator.next_id_at(EPOCH_UNIX_MS - 1),
        Err(IdError::BeforeEpoch)
    );

    // The highest node and a full sequence stay inside their fields.
    let high = IdGen::new(1023).unwrap();
    let mut last = high.next_id_at(EPOCH_UNIX_MS + 7).unwrap();
    assert_eq!(last.as_i64(), (7 << 22) | (1023 << 12));
    for _ in 1..4096 {
        last = high.next_id_at(EPOCH_UNIX_MS + 7).unwrap();
    }
    assert_eq!(last.as_i64(), (7 << 22) | (1023 << 12) | 4095);
    // The 4,097th id of one millisecond takes the next millisecond, so ids stay unique and ordered.
    let overflow = high.next_id_at(EPOCH_UNIX_MS + 7).unwrap();
    assert!(overflow > last);
    assert_eq!(overflow.unix_ms(), EPOCH_UNIX_MS + 8);
}

/// The last millisecond the 41 bit time field holds, counted from the epoch.
const LAST_MS: i64 = (1 << 41) - 1;

proptest! {
    #[test]
    fn id_monotonic_property(
        start in prop_oneof![0_i64..=LAST_MS, (LAST_MS - 4)..=LAST_MS],
        steps in proptest::collection::vec((0_i64..3, 1_usize..6000), 1..8),
    ) {
        let generator = IdGen::new(3).unwrap();
        let mut at = EPOCH_UNIX_MS + start;
        let mut previous = generator.next_id_at(at).unwrap();
        prop_assert_eq!(previous.unix_ms(), at);
        for (step, burst) in steps {
            at += step;
            // Bursts above 4,096 within one millisecond carry into the following ones.
            for _ in 0..burst {
                match generator.next_id_at(at) {
                    Ok(id) => {
                        prop_assert!(id > previous);
                        prop_assert!(id.as_i64() > 0);
                        prop_assert!(id.unix_ms() >= at);
                        previous = id;
                    }
                    Err(IdError::ClockBehind { by_ms }) => {
                        // A carry moved the generator ahead of the clock; the clock catches up,
                        // as next_id waits for it to.
                        prop_assert!(by_ms > 0);
                        prop_assert_eq!(previous.unix_ms() - at, by_ms);
                        at += by_ms;
                    }
                    Err(err) => {
                        // Only the end of the time field stops the generator.
                        prop_assert_eq!(err, IdError::TimeExhausted);
                        let last_used = previous.as_i64() >> 22 == LAST_MS && previous.as_i64() & 4095 == 4095;
                        prop_assert!(at - EPOCH_UNIX_MS > LAST_MS || last_used);
                    }
                }
            }
        }
    }
}

#[test]
fn id_time_range() {
    let generator = IdGen::new(1023).unwrap();
    assert_eq!(
        generator.next_id_at(EPOCH_UNIX_MS + LAST_MS + 1),
        Err(IdError::TimeExhausted)
    );
    assert_eq!(generator.next_id_at(i64::MAX), Err(IdError::TimeExhausted));

    // The last millisecond still gives its 4,096 ids, all positive and increasing.
    let mut previous = generator.next_id_at(EPOCH_UNIX_MS + LAST_MS).unwrap();
    assert_eq!(previous.as_i64(), (LAST_MS << 22) | (1023 << 12));
    for _ in 1..4096 {
        let id = generator.next_id_at(EPOCH_UNIX_MS + LAST_MS).unwrap();
        assert!(id > previous && id.as_i64() > 0);
        previous = id;
    }
    assert_eq!(previous.as_i64(), i64::MAX);
    // The sequence cannot carry past the last millisecond.
    assert_eq!(
        generator.next_id_at(EPOCH_UNIX_MS + LAST_MS),
        Err(IdError::TimeExhausted)
    );

    assert_eq!(Id::min_at(i64::MAX).as_i64(), LAST_MS << 22);
    assert_eq!(Id::min_at(i64::MIN).as_i64(), 0);
}

#[test]
fn id_unique_threads() {
    let generator = Arc::new(IdGen::new(1).unwrap());
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let generator = Arc::clone(&generator);
            std::thread::spawn(move || {
                let mut ids = Vec::with_capacity(100_000);
                for _ in 0..100_000 {
                    ids.push(generator.next_id().unwrap());
                }
                ids
            })
        })
        .collect();
    let mut all = HashSet::with_capacity(800_000);
    for handle in handles {
        let ids = handle.join().unwrap();
        assert!(
            ids.windows(2).all(|pair| pair[0] < pair[1]),
            "ids of one thread are increasing"
        );
        all.extend(ids);
    }
    assert_eq!(all.len(), 800_000);
}

#[test]
fn id_clock_behind() {
    let generator = IdGen::new(1).unwrap();
    generator.next_id_at(EPOCH_UNIX_MS + 10_000).unwrap();
    assert_eq!(
        generator.next_id_at(EPOCH_UNIX_MS + 9_995),
        Err(IdError::ClockBehind { by_ms: 5 })
    );
    // The generator still works once the clock catches up.
    assert!(generator.next_id_at(EPOCH_UNIX_MS + 10_000).is_ok());

    // next_id waits for a backward step of under one second.
    let waits = IdGen::new(1).unwrap();
    let ahead = waits.next_id_at(now_ms() + 300).unwrap();
    let after = waits.next_id().unwrap();
    assert!(after > ahead);

    // A step of more than one second fails instead of waiting.
    let fails = IdGen::new(1).unwrap();
    fails.next_id_at(now_ms() + 5_000).unwrap();
    match fails.next_id() {
        Err(IdError::ClockBehind { by_ms }) => assert!(by_ms > 1_000, "by_ms = {by_ms}"),
        other => panic!("expected ClockBehind, got {other:?}"),
    }
}

#[test]
fn id_json_is_string() {
    let id = Id::from_i64(1_234_567_890_123);
    assert_eq!(serde_json::to_string(&id).unwrap(), "\"1234567890123\"");
    assert_eq!(serde_json::from_str::<Id>("\"1234567890123\"").unwrap(), id);
    assert!(serde_json::from_str::<Id>("1234567890123").is_err());
    assert!(serde_json::from_str::<Id>("\"12x\"").is_err());
    assert!(serde_json::from_str::<Id>("null").is_err());
    assert!(serde_json::from_str::<Id>("\"007\"").is_err());

    // Above 2^53 a JavaScript number would lose digits; the string keeps them all.
    let big = Id::from_i64((1_i64 << 62) + 1);
    let json = serde_json::to_string(&big).unwrap();
    assert_eq!(json, format!("\"{}\"", (1_i64 << 62) + 1));
    assert_eq!(serde_json::from_str::<Id>(&json).unwrap(), big);
}
