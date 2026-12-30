//! Test builds for the dry stop runs, the first cranks and the crash test (docs/checks.md). **They never ship.**
//!
//! Each is a cargo feature; the release image has none of them. A test build prints a
//! banner at boot and in the `sense` report, and does not compile with `prod-secure`.
//!
//! | Feature | Behaviour |
//! |---|---|
//! | `test-kill-1s` | KILL is driven low 1.0 s after the START output turns on |
//! | `test-hb-starve` | The heartbeat stops when the START output turns on |
//! | `test-single-path` | Dry check: START is held until the stop under test acts; with `test-hb-starve`, the KILL pin stays an input |
//! | `test-crank-cap-3s` | KILL 3 s after START-on if the engine does not run by then; `out start on` ends then too |
//! | `test-run-cap-30s` | The session ends 30 s after START is released |
//! | `test-crash` | The console has `crash panic`, `crash load` and `crash stack` ([`crate::crash_test`]). Not with another test feature or `wifi-dev`: no build for the car can crash on command |
//!
//! `test-kill-1s` and `test-hb-starve` score the stop ([`rstart_core::stop_test`]): PASS if
//! the START wire dies within 1 s of KILL, or within 3.5 s of the last heartbeat. A wire
//! still live 5 s after START-on is a FAIL, and the other path is used. They need
//! `test-single-path` for that: without it the supervisor releases START after its 0.5 s
//! pulse, before the stop acts, and there is no verdict. The START wire says nothing about M
//! and RUN: those need the meter.
//!
//! `test-kill-1s` with `test-hb-starve` is the build for a real crank ([`BOTH_STOPS`]): KILL as
//! above, and the heartbeat stops at START-on for [`HEARTBEAT_OFF_MS`], whatever the rest of the
//! firmware decides meanwhile (it also stops when a session ends just before START). It scores
//! nothing, since either stop may have ended START. The console's `out start on` is no session:
//! only its own time limit ends it.
//!
//! Every test build logs the commanded outputs, the sense inputs, the battery voltage, RPM
//! and the engine-bus frames five times a second, from the start until 3 s after the stop.

#![allow(dead_code)]

use rstart_core::stop_test::StopPath;
use rstart_core::IgnitionConfig;

#[cfg(all(
    feature = "prod-secure",
    any(
        feature = "test-kill-1s",
        feature = "test-hb-starve",
        feature = "test-single-path",
        feature = "test-crank-cap-3s",
        feature = "test-run-cap-30s",
        feature = "test-crash"
    )
))]
compile_error!("a test build must never be built with prod-secure");

#[cfg(all(
    feature = "test-crash",
    any(
        feature = "test-kill-1s",
        feature = "test-hb-starve",
        feature = "test-single-path",
        feature = "test-crank-cap-3s",
        feature = "test-run-cap-30s",
        feature = "wifi-dev"
    )
))]
compile_error!("test-crash is a build of its own: only `bench` and the board go with it");

#[cfg(all(
    feature = "test-single-path",
    feature = "test-kill-1s",
    feature = "test-hb-starve"
))]
compile_error!("test-single-path tests one stop alone: pick test-kill-1s or test-hb-starve");

#[cfg(all(
    feature = "test-single-path",
    not(any(feature = "test-kill-1s", feature = "test-hb-starve"))
))]
compile_error!("test-single-path changes test-kill-1s or test-hb-starve: add one of them");

/// `true` in any test build.
pub const ACTIVE: bool = cfg!(any(
    feature = "test-kill-1s",
    feature = "test-hb-starve",
    feature = "test-single-path",
    feature = "test-crank-cap-3s",
    feature = "test-run-cap-30s",
    feature = "test-crash"
));

/// Both stops act on every START of a session, each without the other.
pub const BOTH_STOPS: bool = cfg!(all(feature = "test-kill-1s", feature = "test-hb-starve"));

/// The stop path that this build scores, if any.
pub const STOP_PATH: Option<StopPath> = if cfg!(feature = "test-kill-1s") {
    Some(StopPath::Kill)
} else if cfg!(feature = "test-hb-starve") {
    Some(StopPath::Heartbeat)
} else {
    None
};
/// A heartbeat stopped beside KILL stays stopped this long: longer than the slowest decay that
/// the session self-test accepts.
pub const HEARTBEAT_OFF_MS: u64 = crate::mcp23017::SELF_TEST_HEARTBEAT_STOP_MAX_MS + 500;
/// Session length after START is released, if this build limits it.
pub const RUN_CAP_AFTER_START_MS: Option<u64> = if cfg!(feature = "test-run-cap-30s") {
    Some(30_000)
} else {
    None
};
/// Period of the session log line.
pub const LOG_PERIOD_MS: u64 = 200;

/// The test features compiled in, for the banner.
pub const NAMES: &[&str] = &[
    #[cfg(feature = "test-kill-1s")]
    "kill-1s",
    #[cfg(feature = "test-hb-starve")]
    "hb-starve",
    #[cfg(feature = "test-single-path")]
    "single-path",
    #[cfg(feature = "test-crank-cap-3s")]
    "crank-cap-3s",
    #[cfg(feature = "test-run-cap-30s")]
    "run-cap-30s",
    #[cfg(feature = "test-crash")]
    "crash",
];

/// The ignition configuration: the release values, changed only by test features.
pub fn ignition_config() -> IgnitionConfig {
    #[allow(unused_mut)]
    let mut cfg = IgnitionConfig::default_config();
    #[cfg(feature = "test-single-path")]
    {
        cfg.start_mode = rstart_core::StartMode::HoldUntilRunning;
    }
    #[cfg(feature = "test-crank-cap-3s")]
    {
        cfg.crank_cap_ms = cfg.crank_cap_ms.min(3_000);
    }
    cfg
}
