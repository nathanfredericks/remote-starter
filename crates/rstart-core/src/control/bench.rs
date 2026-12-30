#[cfg(any(test, feature = "bench"))]
use rstart_proto::CommandOutcome;

#[cfg(any(test, feature = "bench"))]
use super::{Board, Controller, TickHooks};
use crate::OutputMask;

/// What a command that switches something on answers in the reduced mode.
pub const REDUCED_REFUSAL: &str = "refused: reduced mode after repeated crashes (power-cycle)";

/// Why the bench console may not switch `output` on beside `held`, the outputs it has on, or
/// `None` if it may. `fob_wait_ms` is how much longer every fob output must stay off.
pub fn bench_output_refusal(
    output: OutputMask,
    held: OutputMask,
    fob_wait_ms: u64,
) -> Option<&'static str> {
    let (fob, start) = (OutputMask::FOB, OutputMask::START);
    let all = held.union(output);
    if all.intersects(fob) && all.contains(start) {
        return Some("refused: a fob output and start are never on together");
    }
    if !output.intersects(fob) {
        return None;
    }
    if held.intersects(fob) {
        return Some("refused: another fob output is on; switch it off first");
    }
    (fob_wait_ms > 0).then_some("refused: start or a fob output went off too recently; try again")
}

#[cfg(any(test, feature = "bench"))]
impl<B: Board> Controller<B> {
    /// The console's `start`, between two passes. It has no counter, but every check of a signed
    /// one. An `Err` says why it was not even asked for.
    pub async fn bench_start(&mut self, run_s: u16) -> Result<CommandOutcome, &'static str> {
        if self.car.state.supervisor.reduced {
            return Err(REDUCED_REFUSAL);
        }
        if self.saves.fault() {
            return Err("refused, the state store is unreadable (erase sec_store)");
        }
        self.car.end_bench_outputs().await;
        if !self.car.outputs_ready().await {
            return Err("refused: the expander does not answer");
        }
        let now_ms = self.car.now_ms();
        let (hooks, state, _) = self.car.bench_parts();
        if hooks.cancelled() {
            return Err("cancelled, not run");
        }
        let outcome = state.supervisor.request_start_with_fuel(
            now_ms,
            state.snap,
            state.engine,
            self.battery.refuses_start(),
            state.can.fuel_pct_x2,
            run_s,
        );
        if outcome == CommandOutcome::Confirmed {
            state.can.reset_warmup_alert();
        }
        Ok(outcome)
    }

    /// The console's `rest on` and `rest off`. Off, the expander is let go at once.
    pub fn bench_allow_rest(&mut self, on: bool) {
        self.settings.parked_rest = on;
        if !on {
            self.car.wake_outputs();
        }
    }

    /// Before each sleep of a test of the console: a tick, and as many more as a CAN listen takes.
    /// Then KILL holds the expander in reset. An `Err` says why nothing may sleep now. No pass of
    /// the main loop comes in between, so nothing goes to the relay during such a test.
    pub async fn bench_before_sleep(&mut self) -> Result<(), &'static str> {
        const LISTEN_MAX_MS: u64 = 10_000;
        let began_ms = self.car.now_ms();
        self.car.note_wake();
        self.car.tick().await;
        while self.car.state.can.can_powered {
            if self.car.now_ms() - began_ms > LISTEN_MAX_MS {
                return Err("refused: CAN stays on (can off, or the car is awake)");
            }
            self.car.idle().await;
            self.car.tick().await;
        }
        if !self.is_parked() || self.car.outputs_busy() {
            return Err("refused: an output is on, or the car is not parked");
        }
        if self.car.state.supervisor.reduced {
            return Err(REDUCED_REFUSAL);
        }
        if self.updates.is_busy() || self.link.hold.active(self.car.now_ms()) {
            return Err("refused: an update, Bluetooth or a command is in progress");
        }
        self.car.begin_rest();
        Ok(())
    }

    /// The voltages at the sense inputs now, without a tick.
    pub fn bench_read_inputs(&mut self) -> crate::RawInputs {
        self.car.read_raw_inputs()
    }

    /// Lends the modem to a test of the console, between two passes. The ticks go on meanwhile.
    pub async fn bench_modem<T>(&mut self, test: impl AsyncFnOnce(&mut B::Modem) -> T) -> T {
        self.link.bench_modem(&mut self.car, test).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOB_OUTPUTS: [OutputMask; 4] = [
        OutputMask::LOCK,
        OutputMask::UNLOCK,
        OutputMask::TRUNK,
        OutputMask::HORN,
    ];

    #[test]
    fn a_fob_output_goes_on_only_alone_and_after_its_wait() {
        let relays = OutputMask::SESSION.without(OutputMask::START);
        for fob in FOB_OUTPUTS {
            assert_eq!(bench_output_refusal(fob, relays, 0), None);
            assert!(bench_output_refusal(fob, relays, 1).is_some());
            assert!(bench_output_refusal(fob, OutputMask::START, 0).is_some());
            for held in FOB_OUTPUTS {
                assert!(bench_output_refusal(fob, held, 0).is_some());
            }
        }
    }

    #[test]
    fn start_goes_on_beside_every_relay_but_no_fob_output() {
        let relays = OutputMask::SESSION.without(OutputMask::START);
        assert_eq!(bench_output_refusal(OutputMask::START, relays, 500), None);
        for fob in FOB_OUTPUTS {
            assert!(bench_output_refusal(OutputMask::START, fob, 0).is_some());
        }
    }
}
