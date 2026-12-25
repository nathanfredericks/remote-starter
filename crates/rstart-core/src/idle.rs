//! Passive accounting for accepted app starts. No relay control or alert consumption.
use crate::trip::{maf_to_ml, MAF_FRESH_MS, MAF_MIN_COVERAGE_PCT};
use crate::{CanProfileConfig, IgnitionState, KillReason};
use rstart_proto::{GpsFix, IdleOutcome, IdleRecord};

/// One start at a time. Poll after each supervisor transition, including handoff.
pub struct IdleTracker {
    afr: u16,
    density: u16,
    armed: Option<u64>,
    run: Option<Run>,
    stop: IdleOutcome,
}

struct Run {
    record: IdleRecord,
    start: u64,
    sample: Option<(u32, u64)>,
    integrated: u64,
    covered: u64,
    released: Option<KillReason>,
}

impl IdleTracker {
    pub const fn new(config: CanProfileConfig) -> Self {
        Self {
            afr: config.afr_x100,
            density: config.fuel_density_g_per_l,
            armed: None,
            run: None,
            stop: IdleOutcome::Stopped,
        }
    }

    /// Call only for an accepted Start. Extend never resets the measurement.
    pub fn arm(&mut self, session_id: u64) {
        if self.run.is_none() {
            self.armed = Some(session_id);
            self.stop = IdleOutcome::Stopped;
        }
    }

    /// Supply the supervisor's idle_stop_outcome before observing a Stop release.
    pub fn stopping(&mut self, outcome: IdleOutcome) {
        if matches!(
            outcome,
            IdleOutcome::Stopped
                | IdleOutcome::Stalled
                | IdleOutcome::Expired
                | IdleOutcome::Fault
                | IdleOutcome::Aborted
        ) && self.run.as_ref().is_none_or(|r| r.released.is_none())
        {
            self.stop = outcome;
        }
    }

    pub fn active(&self) -> Option<IdleRecord> {
        self.run
            .as_ref()
            .filter(|r| r.released.is_none())
            .map(|r| r.record)
    }

    /// MAF is (hundredths of g/s, monotonic sample ms). Returns a final record once.
    pub fn update(
        &mut self,
        now_ms: u64,
        state: IgnitionState,
        maf: Option<(u32, u64)>,
        fuel_pct_x2: Option<u8>,
        fix: Option<GpsFix>,
        wall_unix: u32,
    ) -> Option<IdleRecord> {
        use IgnitionState::*;
        if self.run.is_none() {
            let session_id = self.armed?;
            let start = match state {
                PostCrank { running_ms } => running_ms.min(now_ms),
                RemoteRunning { .. } => now_ms,
                Parked | DrivingKey { .. } | FaultCooldown { .. } | HandingOff { .. } => {
                    self.armed = None;
                    return None;
                }
                _ => return None,
            };
            self.armed = None;
            self.run = Some(Run {
                record: IdleRecord {
                    session_id,
                    start_unix: 0,
                    duration_ms: 0,
                    fuel_used_ml: None,
                    coverage_pct: 0,
                    fuel_start_pct_x2: fuel_pct_x2.filter(|v| *v <= 200),
                    start_fix: fix,
                    outcome: IdleOutcome::Running,
                },
                start,
                sample: None,
                integrated: 0,
                covered: 0,
                released: None,
            });
        }
        let run = self.run.as_mut()?;
        // Time sync may arrive after ignition, even during handoff confirmation.
        if run.record.start_unix == 0 && wall_unix != 0 {
            let age = now_ms.saturating_sub(run.start) / 1000;
            run.record.start_unix =
                wall_unix.saturating_sub(u32::try_from(age).unwrap_or(u32::MAX));
        }
        if run.released.is_none() {
            match state {
                HandingOff {
                    started_ms, reason, ..
                } => {
                    run.advance(started_ms.min(now_ms), maf, self.afr, self.density);
                    run.released = Some(reason);
                }
                RemoteRunning { .. } | PostCrank { .. } => {
                    run.advance(now_ms, maf, self.afr, self.density);
                    return None;
                }
                _ => run.advance(now_ms, maf, self.afr, self.density),
            }
        }
        if matches!(state, HandingOff { .. }) {
            return None;
        }
        let mut finished = self.run.take()?;
        finished.record.outcome = match finished.released {
            Some(KillReason::Fault) => IdleOutcome::Fault,
            Some(KillReason::Stop) => self.stop,
            Some(KillReason::Takeover) if state.is_driving_key() => IdleOutcome::Takeover,
            _ if matches!(state, FaultCooldown { .. }) => IdleOutcome::Fault,
            _ => IdleOutcome::Aborted,
        };
        Some(finished.record)
    }
}

impl Run {
    // Hold each sample forward only until its freshness deadline or replacement.
    fn integrate(&mut self, from: u64, to: u64) {
        if let Some((rate, at)) = self.sample {
            let dt = to
                .min(at.saturating_add(MAF_FRESH_MS))
                .saturating_sub(from.max(at));
            self.covered += dt;
            self.integrated += dt * u64::from(rate);
        }
    }

    fn advance(&mut self, end: u64, maf: Option<(u32, u64)>, afr: u16, density: u16) {
        let duration = end.saturating_sub(self.start).min(u64::from(u32::MAX));
        let mut from = self.start + u64::from(self.record.duration_ms);
        let to = self.start + duration;
        if to < from {
            return;
        }
        if let Some((rate, at)) = maf {
            if at <= to && self.sample.is_none_or(|(_, prev)| at > prev) {
                self.integrate(from, at);
                from = from.max(at);
                self.sample = Some((rate, at));
            }
        }
        self.integrate(from, to);
        self.record.duration_ms = duration as u32;
        self.record.coverage_pct = (100 * self.covered).checked_div(duration).unwrap_or(0) as u8;
        self.record.fuel_used_ml = if self.covered > 0
            && self.covered * 100 >= duration * MAF_MIN_COVERAGE_PCT
            && afr > 0
            && density > 0
        {
            // Scale valid time to the whole run before rounding to ml.
            let adjusted = (self.integrated / self.covered) * duration
                + (self.integrated % self.covered) * duration / self.covered;
            Some(maf_to_ml(adjusted, afr, density))
        } else {
            None
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use IgnitionState::*;

    const KEY: IgnitionState = DrivingKey { off_since_ms: None };
    const REMOTE: IgnitionState = RemoteRunning {
        stall_since_ms: None,
    };

    fn tick(t: &mut IdleTracker, ms: u64, state: IgnitionState) -> Option<IdleRecord> {
        t.update(ms, state, None, None, None, 0)
    }

    #[test]
    fn late_sync_uses_engine_start_and_latches_once() {
        let mut t = IdleTracker::new(Default::default());
        t.arm(5);
        tick(&mut t, 5000, PostCrank { running_ms: 2000 });
        assert_eq!(t.active().unwrap().start_unix, 0);
        t.update(12500, REMOTE, None, None, None, 1010);
        assert_eq!(t.active().unwrap().start_unix, 1000);
        let end = t.update(13000, Parked, None, None, None, 2020).unwrap();
        assert_eq!(end.start_unix, 1000);
        assert_eq!(end.duration_ms, 11000);
    }

    fn started() -> IdleTracker {
        let mut t = IdleTracker::new(CanProfileConfig {
            afr_x100: 1000,
            fuel_density_g_per_l: 1000,
            ..Default::default()
        });
        t.arm(71);
        t.update(
            100,
            PostCrank { running_ms: 100 },
            Some((1000, 100)),
            Some(144),
            None,
            123,
        );
        t
    }

    #[test]
    fn release_freezes_until_handoff_and_emits_once() {
        for (reason, marked, after, expected) in [
            (KillReason::Takeover, None, KEY, IdleOutcome::Takeover),
            (KillReason::Takeover, None, Parked, IdleOutcome::Aborted),
            (KillReason::Stop, None, KEY, IdleOutcome::Stopped),
            (KillReason::Fault, None, KEY, IdleOutcome::Fault),
            (
                KillReason::Stop,
                Some(IdleOutcome::Expired),
                Parked,
                IdleOutcome::Expired,
            ),
            (
                KillReason::Stop,
                Some(IdleOutcome::Stalled),
                Parked,
                IdleOutcome::Stalled,
            ),
            (
                KillReason::Stop,
                Some(IdleOutcome::Fault),
                Parked,
                IdleOutcome::Fault,
            ),
        ] {
            let mut t = started();
            tick(&mut t, 1100, REMOTE);
            assert_eq!(t.active().unwrap().duration_ms, 1000);
            if let Some(mark) = marked {
                t.stopping(mark);
            }
            let handoff = HandingOff {
                started_ms: 2100,
                reason,
                engine_ran: true,
            };
            assert_eq!(tick(&mut t, 2150, handoff), None);
            assert_eq!(t.active(), None);
            assert_eq!(tick(&mut t, 5000, handoff), None);
            let record = tick(&mut t, 5100, after).unwrap();
            assert_eq!(record.outcome, expected);
            assert_eq!(record.duration_ms, 2000);
            assert_eq!(record.fuel_used_ml, Some(2));
            assert_eq!(record.fuel_start_pct_x2, Some(144));
            assert_eq!((record.session_id, record.start_unix), (71, 123));
            assert_eq!(tick(&mut t, 5200, after), None);
        }
    }

    #[test]
    fn coverage_threshold_and_forward_only_sampling() {
        let mut t = started();
        tick(&mut t, 4100, REMOTE);
        let live = t.active().unwrap();
        assert_eq!((live.coverage_pct, live.fuel_used_ml), (75, Some(4)));
        t.update(5100, REMOTE, Some((1000, 5100)), None, None, 0);
        assert_eq!(t.active().unwrap().fuel_used_ml, None);
        t.update(8100, REMOTE, Some((1000, 8100)), None, None, 0);
        tick(&mut t, 10100, REMOTE);
        assert_eq!(t.active().unwrap().fuel_used_ml, Some(10));
        tick(&mut t, 12100, REMOTE);
        assert_eq!(t.active().unwrap().coverage_pct, 75);
    }

    #[test]
    fn failed_start_and_key_operation_do_not_leak_attribution() {
        let mut t = IdleTracker::new(Default::default());
        tick(&mut t, 0, KEY);
        t.arm(4);
        tick(&mut t, 1, SelfTest { done: false });
        assert_eq!(tick(&mut t, 2, FaultCooldown { until_ms: 300 }), None);
        tick(&mut t, 301, REMOTE);
        assert_eq!(t.active(), None);
        t.arm(5);
        tick(&mut t, 401, REMOTE);
        tick(&mut t, 501, REMOTE);
        let r = t.active().unwrap();
        assert_eq!((r.session_id, r.fuel_used_ml, r.start_unix), (5, None, 0));
    }
}
