//! What the car did in a scenario, one line per event, to compare two versions of the code:
//!
//! ```text
//! RSTART_SIM_TRACE=before rstart_sim scenario all
//! RSTART_SIM_TRACE=after rstart_sim scenario all     (after the change)
//! diff -r before after
//! ```
//!
//! Two runs of the same code write the same lines. The relay takes real time to answer, so
//! what depends on the moment of an answer is left out.

use std::cell::RefCell;
use std::fmt::Arguments;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use rstart_core::clock::uptime_ms;
use rstart_core::{IgnitionState, OutputMask};
use rstart_proto::{AlertEvent, Packet};

thread_local! {
    /// Every scenario has a thread of its own.
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

struct Trace {
    file: File,
    outputs: OutputMask,
    state: String,
    /// What the car sends again until the relay acknowledges it.
    awaiting_ack: Vec<Packet>,
}

impl Trace {
    fn create(path: &Path) -> std::io::Result<Self> {
        Ok(Self {
            file: File::create(path)?,
            outputs: OutputMask::NONE,
            state: String::new(),
            awaiting_ack: Vec::new(),
        })
    }

    fn write(&mut self, now_ms: u64, event: Arguments) {
        writeln!(self.file, "{:>9} {event}", uptime_ms(now_ms)).expect("write the trace");
    }
}

/// Starts the file of this scenario when `RSTART_SIM_TRACE` names a folder.
pub(crate) fn start(scenario: u8, parked_rest: bool) {
    if let Some(dir) = std::env::var_os("RSTART_SIM_TRACE") {
        fs::create_dir_all(&dir).expect("create the trace folder");
        let rest = if parked_rest { "-rest" } else { "" };
        let path = Path::new(&dir).join(format!("{scenario:02}{rest}.txt"));
        TRACE.set(Some(Trace::create(&path).expect("create the trace")));
    }
}

fn with_trace(note: impl FnOnce(&mut Trace)) {
    TRACE.with_borrow_mut(|trace| trace.as_mut().map(note));
}

/// Notes the outputs when they have changed.
pub(crate) fn outputs(now_ms: u64, outputs: OutputMask) {
    with_trace(|trace| {
        if trace.outputs != outputs {
            trace.outputs = outputs;
            trace.write(now_ms, format_args!("outputs {:#05x}", outputs.bits()));
        }
    });
}

/// Notes the name of the supervisor's state when it has changed.
pub(crate) fn state(now_ms: u64, state: IgnitionState) {
    with_trace(|trace| {
        let mut name = format!("{state:?}");
        name.truncate(name.find(' ').unwrap_or(name.len()));
        if trace.state != name {
            trace.write(now_ms, format_args!("state {name}"));
            trace.state = name;
        }
    });
}

/// Notes an alert when it is raised.
pub(crate) fn alert(now_ms: u64, alert: AlertEvent) {
    with_trace(|trace| trace.write(now_ms, format_args!("alert {alert:?}")));
}

/// Notes a packet that went to the relay.
pub(crate) fn sent(now_ms: u64, packet: &Packet) {
    with_trace(|trace| {
        match packet {
            // What a chunk holds, and when an alert goes out, depends on the acknowledgement of
            // the one before.
            Packet::LogPush(_) | Packet::AlertPush { .. } => return,
            Packet::TripPush(_) | Packet::IdlePush(_) => {
                if trace.awaiting_ack.contains(packet) {
                    return;
                }
                trace.awaiting_ack.push(*packet);
            }
            _ => {}
        }
        trace.write(now_ms, format_args!("sent {packet:?}"));
    });
}

#[cfg(test)]
mod tests {
    use rstart_core::clock::BOOT_BASE_MS;
    use rstart_proto::{IdleOutcome, IdleRecord, LogChunk, TelemetrySnapshot};

    use super::*;

    #[test]
    fn a_change_and_a_packet_sent_again_are_noted_once() {
        let path = std::env::temp_dir().join(format!("rstart-trace-{}.txt", std::process::id()));
        TRACE.set(Some(Trace::create(&path).unwrap()));
        let run = Packet::IdlePush(IdleRecord {
            session_id: 1,
            start_unix: 0,
            duration_ms: 60_000,
            fuel_used_ml: None,
            coverage_pct: 0,
            fuel_start_pct_x2: None,
            start_fix: None,
            outcome: IdleOutcome::Expired,
        });
        for now_ms in [BOOT_BASE_MS, BOOT_BASE_MS + 5_000] {
            state(now_ms, IgnitionState::AwakeCheck { started_ms: now_ms });
            outputs(now_ms, OutputMask::M);
            sent(now_ms, &run);
            sent(now_ms, &Packet::LogPush(LogChunk::new(1, 0, 0)));
            sent(now_ms, &Packet::DistanceProbe);
        }
        let expired = AlertEvent::RemoteStartExpired;
        alert(BOOT_BASE_MS + 6_000, expired);
        let push = Packet::AlertPush {
            alert_seq: 1,
            boot_id: 1,
            age_s: 0,
            alert: expired,
            snapshot: TelemetrySnapshot::default(),
        };
        sent(BOOT_BASE_MS + 6_000, &push);

        let trace = fs::read_to_string(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let events: Vec<&str> = trace
            .lines()
            .map(|line| line.split('(').next().unwrap().trim_start())
            .collect();
        assert_eq!(
            events,
            [
                "0 state AwakeCheck",
                "0 outputs 0x001",
                "0 sent IdlePush",
                "0 sent DistanceProbe",
                "5000 sent DistanceProbe",
                "6000 alert RemoteStartExpired",
            ]
        );
    }
}
