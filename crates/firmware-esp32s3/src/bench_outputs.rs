//! The outputs that the console's `out <name> on` holds on, each until its time limit.

use embedded_hal_async::i2c::I2c;
use esp_println::println;
use rstart_core::control::{bench_output_refusal, CarState, REDUCED_REFUSAL};
use rstart_core::{fob_wait_ms, HalError, IgnitionState, OutputMask};

use crate::config::mono_now_ms;
use crate::mcp23017::{Channel, Mcp23017};

/// An output switches itself off this long after its `on` (ms).
const MAX_ON_MS: u64 = 30_000;

/// Per [`Channel`]: when it switches itself off, if it is on.
type Deadlines = [Option<u64>; Channel::ALL.len()];

#[derive(Default)]
pub struct BenchOutputs {
    until_ms: Deadlines,
    /// When START was last switched off here.
    start_off_ms: Option<u64>,
    /// When a fob output was last switched off here.
    fob_off_ms: Option<u64>,
}

impl BenchOutputs {
    /// The outputs that are on.
    pub fn held(&self) -> OutputMask {
        mask_of(&self.until_ms)
    }

    /// How much longer (ms) every fob output must stay off because of these outputs.
    pub fn fob_wait_ms(&self, state: &CarState) -> u64 {
        fob_wait_ms(
            mono_now_ms(),
            self.start_off_ms,
            self.fob_off_ms,
            state.supervisor.config().fob_gap_ms,
        )
    }

    /// Switches one output on and leaves the others as they are. One that is on already keeps its
    /// deadline.
    pub async fn switch_on<I: I2c>(
        &mut self,
        channel: Channel,
        state: &CarState,
        relays: &mut Mcp23017<I>,
    ) -> Result<(), &'static str> {
        if state.supervisor.reduced {
            return Err(REDUCED_REFUSAL);
        }
        refuse_unless_idle(state)?;
        if self.held().contains(channel.mask()) {
            return Ok(());
        }
        let now_ms = mono_now_ms();
        // The supervisor's own outputs count too: `out off` cuts its fob press short.
        let supervisor_wait_ms = state.supervisor.fob_wait_ms(now_ms);
        let wait_ms = self.fob_wait_ms(state).max(supervisor_wait_ms);
        if let Some(why) = bench_output_refusal(channel.mask(), self.held(), wait_ms) {
            return Err(why);
        }
        let deadline = now_ms.saturating_add(limit_ms(channel, state));
        self.set_deadline(channel, Some(deadline), relays).await
    }

    /// Switches one output off and leaves the others as they are.
    pub async fn switch_off<I: I2c>(
        &mut self,
        channel: Channel,
        state: &CarState,
        relays: &mut Mcp23017<I>,
    ) -> Result<(), &'static str> {
        refuse_unless_idle(state)?;
        self.set_deadline(channel, None, relays).await
    }

    /// Switches every output off. An error means that the expander did not take the write.
    pub async fn all_off<I: I2c>(
        &mut self,
        state: &CarState,
        relays: &mut Mcp23017<I>,
    ) -> Result<(), HalError> {
        if state.supervisor.state() == IgnitionState::Parked {
            return self.write(Deadlines::default(), relays).await;
        }
        // Outside Parked a session's self-test reset already ended the outputs.
        self.note(Deadlines::default());
        Ok(())
    }

    /// Ends outputs at their limit, and every one at once when the car is not parked.
    pub async fn expire<I: I2c>(
        &mut self,
        now_ms: u64,
        state: &CarState,
        relays: &mut Mcp23017<I>,
    ) {
        if self.held() == OutputMask::NONE {
            return;
        }
        let ignition = state.supervisor.state();
        if ignition != IgnitionState::Parked {
            self.note(Deadlines::default());
            // A session's self-test resets the expander, which ends the outputs, and every
            // other session state is reached only through that self-test. A key drive has
            // no such reset and nothing else writes the outputs, so switch them off here.
            // This runs after this tick's `poll`, so the supervisor's own write for the tick
            // (none in a key drive: its mask is NONE) comes first.
            if ignition.is_driving_key() {
                let _ = relays.bench_set_mask(OutputMask::NONE).await;
                println!("bench: outputs off (key drive)");
            }
            return;
        }
        // The expander was reset or did not answer (`kill`, `hb stop`, a bus fault): forget
        // every output, so a later write for one of them cannot switch the others back on.
        // The write clears the latches, or ends in a KILL if the chip does not take it.
        if !state.expander_ok {
            let _ = self.all_off(state, relays).await;
            println!("bench: outputs off (the expander was reset or did not answer)");
            return;
        }
        self.end_expired(now_ms, state, relays).await;
    }

    async fn end_expired<I: I2c>(
        &mut self,
        now_ms: u64,
        state: &CarState,
        relays: &mut Mcp23017<I>,
    ) {
        let mut until_ms = self.until_ms;
        for channel in Channel::ALL {
            let deadline = &mut until_ms[channel as usize];
            if deadline.is_some_and(|t| now_ms >= t) {
                *deadline = None;
                println!(
                    "bench: out {} off ({} ms limit)",
                    channel.name(),
                    limit_ms(channel, state)
                );
            }
        }
        if until_ms != self.until_ms {
            let _ = self.write(until_ms, relays).await;
        }
    }

    async fn set_deadline<I: I2c>(
        &mut self,
        channel: Channel,
        deadline: Option<u64>,
        relays: &mut Mcp23017<I>,
    ) -> Result<(), &'static str> {
        let mut until_ms = self.until_ms;
        until_ms[channel as usize] = deadline;
        self.write(until_ms, relays)
            .await
            .map_err(|_| "failed: the expander did not take the write (KILL sent)")
    }

    /// Switches on what has a deadline, and the rest off. A failed write sent a KILL, so it counts
    /// as every output off.
    async fn write<I: I2c>(
        &mut self,
        until_ms: Deadlines,
        relays: &mut Mcp23017<I>,
    ) -> Result<(), HalError> {
        let written = relays.bench_set_mask(mask_of(&until_ms)).await;
        self.note(if written.is_ok() {
            until_ms
        } else {
            Deadlines::default()
        });
        written
    }

    /// Notes which outputs are on now, and when START or a fob output went off.
    fn note(&mut self, until_ms: Deadlines) {
        let released = self.held().without(mask_of(&until_ms));
        self.until_ms = until_ms;
        let now_ms = mono_now_ms();
        if released.contains(OutputMask::START) {
            self.start_off_ms = Some(now_ms);
        }
        if released.intersects(OutputMask::FOB) {
            self.fob_off_ms = Some(now_ms);
        }
    }
}

/// How long an output stays on after its `on` (ms): START no longer than the crank cap.
pub fn limit_ms(channel: Channel, state: &CarState) -> u64 {
    if channel == Channel::Start {
        MAX_ON_MS.min(state.supervisor.config().crank_cap_ms)
    } else {
        MAX_ON_MS
    }
}

fn mask_of(until_ms: &Deadlines) -> OutputMask {
    let mut mask = OutputMask::NONE;
    for channel in Channel::ALL {
        if until_ms[channel as usize].is_some() {
            mask.insert(channel.mask());
        }
    }
    mask
}

/// The console leaves the outputs alone while the supervisor uses them.
fn refuse_unless_idle(state: &CarState) -> Result<(), &'static str> {
    let supervisor = &state.supervisor;
    if supervisor.state() != IgnitionState::Parked
        || supervisor.applied_mask() != OutputMask::NONE
        || supervisor.fob_busy()
    {
        return Err("refused: not parked with every output off");
    }
    Ok(())
}
