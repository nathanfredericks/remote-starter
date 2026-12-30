//! Whether the module may rest, and for how long.
//!
//! A rest is a short sleep of the processor while the car is parked. No tick runs meanwhile, so
//! KILL holds the expander in reset from the first rest until an output is needed again
//! ([`Car::wake_outputs`]).

use super::{Board, Controller, Next};
use crate::ntc::CABIN_PARKED_INTERVAL_MS;

#[cfg(doc)]
use super::Car;

/// The longest rest (ms). The car's body bus stays awake for about 7 s after a lock or door event.
pub const REST_MAX_MS: u64 = 5_000;
/// A shorter rest is not worth its wake (ms).
const REST_MIN_MS: u64 = 20;

impl<B: Board> Controller<B> {
    /// For the end of a pass with nothing left to do.
    pub(super) fn rest_or_go_on(&mut self) -> Next {
        match self.rest_ms() {
            Some(max_ms) if max_ms >= REST_MIN_MS => {
                self.car.begin_rest();
                self.rested = true;
                Next::Rest { max_ms }
            }
            _ => Next::Again,
        }
    }

    /// For the begin of a pass, which may be the end of a rest.
    pub(super) fn note_wake(&mut self) {
        if core::mem::take(&mut self.rested) {
            self.car.note_wake();
            self.link.note_wake();
        }
    }

    /// The time until something is to be done. `None` while something is going on.
    fn rest_ms(&mut self) -> Option<u64> {
        if !self.may_rest() {
            return None;
        }
        let keepalive_ms = self.keepalive_interval_ms();
        let until_link_ms = self.link.rest_ms(&self.car, keepalive_ms)?;
        let next = [
            until_link_ms,
            self.car.until_listen_ms(),
            self.until_cabin_read_ms(),
        ];
        next.into_iter().min().map(|ms| ms.min(REST_MAX_MS))
    }

    /// An alert, a record or a change that waits for the relay or for flash is no reason to stay
    /// awake: with the relay's disk full that would be for days. A pass comes after every rest.
    fn may_rest(&self) -> bool {
        self.settings.parked_rest
            && self.car.may_rest()
            && !self.link.hold.active(self.car.now_ms())
            && !self.cabin.is_busy()
            && !self.updates.is_busy()
            && !self.search_is_due()
    }

    pub(super) fn until_cabin_read_ms(&self) -> u64 {
        if !self.settings.has_cabin_sensor {
            return u64::MAX;
        }
        let next_ms = self
            .cabin_asked_ms
            .map_or(0, |asked_ms| asked_ms + CABIN_PARKED_INTERVAL_MS);
        next_ms.saturating_sub(self.car.now_ms())
    }
}
