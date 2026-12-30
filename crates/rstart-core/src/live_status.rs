//! Tells the relay the car's state while it matters. Records of the [`crate::OfflineLog`] are
//! read from flash, so they stay in the car until every output is off: a whole remote run, up
//! to 30 min.

use core::mem::discriminant;

use rstart_proto::{
    LockState, Packet, TelemetryBatch, TelemetrySnapshot, ValidityFlags2, VehicleState,
};

/// During a remote run a snapshot goes at least this often (ms). It makes up for a lost one,
/// also for the answer to an `ExtendRun`.
pub const RUN_STATUS_INTERVAL_MS: u64 = 60_000;

/// Decides when a snapshot is sent as a [`Packet::TelemetryPush`].
pub struct LiveStatus {
    batch_seq: u32,
    /// State, locks and doors in the last snapshot sent.
    state: VehicleState,
    lock_state: LockState,
    lock_from_press: bool,
    doors_ajar_mask: u8,
    sent_ms: u64,
}

impl LiveStatus {
    /// `boot_id` keeps the batch numbers of two boots apart: the relay ignores a repeated one. The
    /// relay may believe from before the boot that the car hibernates, so the first snapshot goes.
    pub const fn new(boot_id: u16) -> Self {
        Self {
            batch_seq: (boot_id as u32) << 16,
            state: VehicleState::Hibernating,
            lock_state: LockState::Unknown,
            lock_from_press: false,
            doors_ajar_mask: 0,
            sent_ms: 0,
        }
    }

    /// The relay may believe that the car hibernates. The app then offers no start.
    pub fn told_of_sleep(&self) -> bool {
        self.state == VehicleState::Hibernating
    }

    /// The packet to send now, if any: when the vehicle state, the locks or the doors have
    /// changed, and every [`RUN_STATUS_INTERVAL_MS`] of a remote run. It counts as sent. Call it
    /// only while the link is up, and while the data budget allows telemetry or after
    /// [`Self::told_of_sleep`].
    pub fn next(&mut self, now_ms: u64, snapshot: TelemetrySnapshot) -> Option<Packet> {
        let state = snapshot.vehicle_state;
        let changed = discriminant(&state) != discriminant(&self.state)
            || snapshot.lock_state != self.lock_state
            || is_from_press(&snapshot) != self.lock_from_press
            || snapshot.doors_ajar_mask != self.doors_ajar_mask;
        let running = matches!(state, VehicleState::RemoteRunning { .. });
        if !changed && !(running && now_ms.saturating_sub(self.sent_ms) >= RUN_STATUS_INTERVAL_MS) {
            return None;
        }
        Some(self.now(now_ms, snapshot))
    }

    /// The packet with `snapshot`, whether anything has changed or not. It counts as sent.
    pub fn now(&mut self, now_ms: u64, snapshot: TelemetrySnapshot) -> Packet {
        self.state = snapshot.vehicle_state;
        self.lock_state = snapshot.lock_state;
        self.lock_from_press = is_from_press(&snapshot);
        self.doors_ajar_mask = snapshot.doors_ajar_mask;
        self.sent_ms = now_ms;
        self.batch_seq = self.batch_seq.wrapping_add(1);
        let mut batch = TelemetryBatch::new(self.batch_seq);
        batch.push(snapshot);
        Packet::TelemetryPush(batch)
    }
}

fn is_from_press(snapshot: &TelemetrySnapshot) -> bool {
    snapshot.flags2 & ValidityFlags2::LOCK_FROM_PRESS != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstart_proto::DoorMask;

    /// Batch number and state of what is sent at `now_ms` with the car in `state`.
    fn sent(l: &mut LiveStatus, now_ms: u64, state: VehicleState) -> Option<(u32, VehicleState)> {
        let snapshot = TelemetrySnapshot {
            vehicle_state: state,
            ..Default::default()
        };
        match l.next(now_ms, snapshot)? {
            Packet::TelemetryPush(b) => Some((b.batch_seq, b.as_slice()[0].vehicle_state)),
            other => panic!("expected TelemetryPush, got {other:?}"),
        }
    }

    #[test]
    fn a_snapshot_goes_on_every_change_and_every_minute_of_a_run() {
        const HOUR: u64 = 3_600_000;
        let running = |remaining_s| VehicleState::RemoteRunning { remaining_s };
        let cranking = VehicleState::Cranking { attempt: 1 };
        let mut l = LiveStatus::new(3);
        let first = 3 << 16 | 2;
        assert_eq!(
            sent(&mut l, 0, VehicleState::Parked),
            Some((3 << 16 | 1, VehicleState::Parked))
        );
        assert_eq!(sent(&mut l, HOUR, VehicleState::Parked), None);
        assert_eq!(sent(&mut l, HOUR + 1, cranking), Some((first, cranking)));
        assert_eq!(sent(&mut l, HOUR + 2, cranking), None);
        let t = HOUR + 10_000;
        assert_eq!(
            sent(&mut l, t, running(900)),
            Some((first + 1, running(900)))
        );
        assert_eq!(sent(&mut l, t + 59_999, running(841)), None);
        assert_eq!(
            sent(&mut l, t + 60_000, running(840)),
            Some((first + 2, running(840)))
        );
        assert_eq!(sent(&mut l, t + 60_001, running(839)), None);
        let t = t + 70_000;
        assert_eq!(
            sent(&mut l, t, VehicleState::Parked),
            Some((first + 3, VehicleState::Parked))
        );
        // Parked, the records of the offline log tell the rest.
        assert_eq!(sent(&mut l, t + HOUR, VehicleState::Parked), None);
    }

    /// Locking the car is often the last thing it hears before its bus goes quiet.
    #[test]
    fn a_change_of_the_locks_or_doors_goes_at_once() {
        let mut l = LiveStatus::new(3);
        let mut goes = |lock_state, doors_ajar_mask| {
            let snapshot = TelemetrySnapshot {
                lock_state,
                doors_ajar_mask,
                ..Default::default()
            };
            l.next(1, snapshot).is_some()
        };
        for (lock_state, doors) in [
            (LockState::Unlocked, 0),
            (LockState::Unlocked, DoorMask::DRIVER),
            (LockState::Unlocked, 0),
            (LockState::Locked, 0),
        ] {
            assert!(goes(lock_state, doors), "{lock_state:?} {doors}");
            assert!(!goes(lock_state, doors), "{lock_state:?} {doors} again");
        }
        let pressed = TelemetrySnapshot {
            lock_state: LockState::Locked,
            flags2: ValidityFlags2::LOCK_FROM_PRESS,
            ..Default::default()
        };
        assert!(l.next(1, pressed).is_some() && l.next(1, pressed).is_none());
    }
}
