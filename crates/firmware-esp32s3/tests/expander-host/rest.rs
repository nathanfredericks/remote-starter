//! The words of the console's sleep tests, and what they make of their results.

use rstart_core::RawInputs;

use crate::bench::{self, BenchCommand};
use crate::bench_rest::{print_hang, Plan, RestCommand, Results};
use crate::woken::Woken;
use crate::PRINTED;

const PINS: RawInputs = RawInputs {
    start_mv: 570,
    brake_mv: 2,
    vbat_mv: 1_233,
};

#[test]
fn the_rest_commands_are_known_and_nothing_near_them_is() {
    let known = [
        ("rest", RestCommand::Report),
        ("rest on", RestCommand::Allow(true)),
        ("rest off", RestCommand::Allow(false)),
        ("rest count", RestCommand::Count),
        ("rest hang", RestCommand::Hang),
        (
            "rest probe 5",
            RestCommand::Probe {
                secs: 5,
                modem_off: false,
            },
        ),
        (
            "rest probe 1 off",
            RestCommand::Probe {
                secs: 1,
                modem_off: true,
            },
        ),
    ];
    for (line, command) in known {
        assert_eq!(bench::parse(line), BenchCommand::Rest(command), "{line}");
    }
    for line in [
        "rest probe",
        "rest probe 0",
        "rest probe 6",
        "rest probe 5 on",
        "rest probe 5 off now",
        "rest hang on",
        "rest of",
    ] {
        assert_eq!(bench::parse(line), BenchCommand::Unknown, "{line}");
    }
}

#[test]
fn a_sleep_ended_by_what_the_chip_names_if_there_was_one() {
    assert_eq!(Woken::after(5_000, false, false), Woken::Timer);
    assert_eq!(Woken::after(1, true, true), Woken::Modem);
    assert_eq!(Woken::after(1, false, true), Woken::Console);
    // The names are those of the sleep before.
    assert_eq!(Woken::after(0, true, true), Woken::NoSleep);
}

/// A probe with everything as it should be, except for `change`.
fn printed(plan: Plan, change: impl FnOnce(&mut Results)) -> String {
    let mut results = Results::new(plan);
    for _ in 1..plan.sleeps {
        results.note_sleep(Woken::Timer, plan.sleep_ms);
    }
    results.note_readings(PINS, PINS);
    results.note_clock(1_049_000, 1_000_000);
    change(&mut results);
    if results.done() < plan.sleeps {
        results.note_sleep(Woken::Timer, plan.sleep_ms);
    }
    PRINTED.take();
    results.print();
    PRINTED.take()
}

#[test]
fn a_probe_fails_for_each_thing_that_is_wrong_and_for_nothing_else() {
    let fails = |change: fn(&mut Results)| {
        printed(Plan::probe(5, true), change)
            .matches("FAIL")
            .count()
    };
    assert_eq!(fails(|_| {}), 0);
    assert_eq!(fails(|r| r.note_sleep(Woken::NoSleep, 0)), 1);
    assert_eq!(fails(|r| r.note_sleep(Woken::Modem, 1)), 1);
    assert_eq!(fails(|r| r.note_sleep(Woken::Timer, 2_499)), 1);
    assert_eq!(fails(|r| r.note_sleep(Woken::Timer, 4_999)), 0);
    assert_eq!(fails(|r| r.note_clock(950_000, 1_000_000)), 1);
    assert_eq!(fails(|r| r.note_answers(10, 9)), 1);
    assert_eq!(fails(|r| r.note_answers(10, 10)), 0);
    let pins: [(fn(&mut RawInputs) -> &mut u16, u16); 3] = [
        (|pins| &mut pins.start_mv, 5),
        (|pins| &mut pins.brake_mv, 5),
        (|pins| &mut pins.vbat_mv, 3),
    ];
    for (pin, limit_mv) in pins {
        for (off_mv, failed) in [(limit_mv, 0), (limit_mv + 1, 1)] {
            let text = printed(Plan::probe(5, true), |results| {
                let mut after = PINS;
                *pin(&mut after) += off_mv;
                results.note_readings(PINS, after);
                results.note_readings(PINS, PINS);
            });
            assert_eq!(text.matches("FAIL").count(), failed, "{text}");
        }
    }
}

#[test]
fn a_modem_that_is_on_may_wake_the_module_and_an_answer_that_was_never_asked_for_is_no_pass() {
    let text = printed(Plan::probe(5, false), |r| r.note_sleep(Woken::Modem, 1));
    assert_eq!(text.matches("FAIL").count(), 0, "{text}");
    let text = printed(Plan::probe(5, false), |r| r.note_answers(0, 0));
    assert!(text.contains("not tested: a wake by the modem"));
}

#[test]
fn a_test_passes_nothing_that_it_did_not_try() {
    let plan = Plan::probe(5, true);
    let printed = |sleeps, end| {
        let mut results = Results::new(plan);
        for _ in 0..sleeps {
            results.note_sleep(end, 1);
        }
        PRINTED.take();
        results.print();
        PRINTED.take()
    };
    assert!(!printed(0, Woken::Timer).contains("PASS"));
    let refused = printed(plan.sleeps, Woken::NoSleep);
    assert!(refused.contains("FAIL: every sleep began"));
    assert!(!refused.contains("PASS"), "{refused}");
    // Each one ended at once by a line that never rests.
    assert!(printed(plan.sleeps, Woken::Console).contains("FAIL: every sleep began"));
}

#[test]
fn a_test_that_stopped_early_says_so_and_does_not_pass_its_sleeps() {
    let mut results = Results::new(Plan::COUNT);
    assert_eq!(Plan::COUNT.sleeps, 120_000);
    results.note_sleep(Woken::Timer, 20);
    PRINTED.take();
    results.print();
    let text = PRINTED.take();
    assert!(text.contains("NOT COMPLETE"));
    assert!(!text.contains("PASS: every sleep"));
}

#[test]
fn a_hang_passes_only_if_the_right_watchdog_ended_it_in_time() {
    let fails = |after_ms, by_watchdog, word_kept| {
        PRINTED.take();
        print_hang(after_ms, by_watchdog, word_kept);
        PRINTED.take().matches("FAIL").count()
    };
    assert_eq!(fails(15_600, true, true), 0);
    assert_eq!(fails(20_000, true, true), 1);
    assert_eq!(fails(15_600, true, false), 1);
    assert_eq!(fails(15_600, false, true), 2);
}
