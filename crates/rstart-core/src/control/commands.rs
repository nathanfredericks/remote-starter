//! A signed command, from its packet to the answer.

use rstart_proto::{
    AuthenticatedCommand, Command, CommandOutcome, FaultCode, OtaManifest, Packet, RefusalReason,
};

use super::{Board, Controller, Kept};
use crate::ignition::FobCommand;

impl<B: Board> Controller<B> {
    pub(super) async fn on_command(&mut self, req_id: u32, cmd: &AuthenticatedCommand) {
        let (now_ms, last) = (self.car.now_ms(), self.saves.state().cmd_counter);
        // Holds the CPU for an estimated 40 to 120 ms.
        let admit = || self.auth.admit(now_ms, last, cmd);
        let outcome = match self.car.between_ticks(admit).await {
            Ok(counter) => self.run_command(counter, cmd.payload.command).await,
            Err(answer) => answer,
        };
        self.auth.remember(outcome);
        let answer = Packet::CommandResult {
            req_id,
            outcome,
            snapshot: self.snapshot(),
        };
        let _ = self.link.send(&mut self.car, &answer).await;
        self.link.hold.on_result(self.car.now_ms());
    }

    /// Runs a command that was admitted with `counter`, which is kept first: after a power loss
    /// nobody can send the command again.
    pub(super) async fn run_command(&mut self, counter: u64, command: Command) -> CommandOutcome {
        if matches!(command, Command::Start { .. }) {
            self.car.make_room_for_start().await;
        }
        let budget = &mut self.link.budget;
        let saved = match self.saves.keep_counter(counter, &self.car, budget).await {
            Kept::InFlash(counter) => Some(counter),
            Kept::InRam => None,
            // Harmless if repeated.
            Kept::NoStore if command == Command::Stop => None,
            Kept::NoStore => return CommandOutcome::Refused(RefusalReason::FaultLatched),
            Kept::Failed(e) => {
                B::print(format_args!("command refused: counter not saved ({e:?})"));
                return CommandOutcome::Refused(RefusalReason::FaultLatched);
            }
        };
        if switches_on(command) {
            if self.car.state.supervisor.reduced {
                return CommandOutcome::Refused(RefusalReason::FaultLatched);
            }
            if !self.car.outputs_ready().await {
                return CommandOutcome::FaultAborted(FaultCode::ExpanderBusFault);
            }
        }
        let now_ms = self.car.now_ms();
        let state = &mut self.car.state;
        match command {
            Command::Stop => self.car.stop().await,
            Command::Start { run_s } => {
                let refuses = self.battery.refuses_start();
                let outcome = self.car.start(saved, run_s, refuses);
                if outcome == CommandOutcome::Confirmed {
                    self.updates.close_bluetooth().await;
                }
                outcome
            }
            Command::ExtendRun { add_s } => state.supervisor.extend_run(add_s),
            Command::Lock => self.car.press(FobCommand::Lock).await,
            Command::Unlock => self.car.press(FobCommand::Unlock).await,
            Command::TrunkRelease => self.car.press(FobCommand::Trunk).await,
            Command::PanicPress => self.car.press(FobCommand::Panic).await,
            Command::RequestStatus => CommandOutcome::Confirmed,
            Command::OtaBegin(manifest) => outcome_of(self.begin_update(manifest).await),
            Command::OtaAbort => outcome_of(self.updates.abort(&self.car).await),
            Command::EnableBleOta => outcome_of(state.ble_window.enable_ble_ota(
                now_ms,
                &state.supervisor,
                &state.engine,
            )),
        }
    }

    async fn begin_update(&mut self, manifest: OtaManifest) -> Result<(), RefusalReason> {
        if self.link.budget.over_cap(self.car.now_ms()) {
            return Err(RefusalReason::OtaUnsafeState);
        }
        let request = self.updates.begin(manifest, &self.car).await?;
        self.request_chunk(request).await;
        Ok(())
    }
}

/// Whether `command` may switch an output on.
const fn switches_on(command: Command) -> bool {
    matches!(
        command,
        Command::Start { .. }
            | Command::Lock
            | Command::Unlock
            | Command::TrunkRelease
            | Command::PanicPress
    )
}

fn outcome_of(result: Result<(), RefusalReason>) -> CommandOutcome {
    match result {
        Ok(()) => CommandOutcome::Confirmed,
        Err(reason) => CommandOutcome::Refused(reason),
    }
}
