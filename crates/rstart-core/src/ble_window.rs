//! The Bluetooth update window.

use rstart_proto::RefusalReason;

use crate::config::IgnitionConfig;
use crate::hal::EngineView;
use crate::ignition::{seen_moving, IgnitionState, IgnitionSupervisor};

/// Manages the armed BLE OTA window. Only an authenticated `Command::EnableBleOta` opens it.
pub struct BleWindowController {
    config: IgnitionConfig,
    ble_ota_until_ms: Option<u64>,
}

impl Default for BleWindowController {
    fn default() -> Self {
        Self::new()
    }
}

impl BleWindowController {
    /// Creates a new [`BleWindowController`] with default [`IgnitionConfig`].
    pub const fn new() -> Self {
        Self::with_config(IgnitionConfig::default_config())
    }

    /// Creates a new [`BleWindowController`] with an explicit [`IgnitionConfig`].
    pub const fn with_config(config: IgnitionConfig) -> Self {
        Self {
            config,
            ble_ota_until_ms: None,
        }
    }

    /// Arms the BLE OTA window on `Command::EnableBleOta`.
    ///
    /// Refused with [`RefusalReason::AlreadyDriving`] unless the car is `Parked` and may be
    /// updated ([`IgnitionSupervisor::update_allowed`]).
    pub fn enable_ble_ota(
        &mut self,
        now_ms: u64,
        supervisor: &IgnitionSupervisor,
        engine: &EngineView,
    ) -> Result<(), RefusalReason> {
        if supervisor.state() != IgnitionState::Parked || !supervisor.update_allowed(now_ms, engine)
        {
            return Err(RefusalReason::AlreadyDriving);
        }
        self.ble_ota_until_ms = Some(now_ms.saturating_add(self.config.ble_ota_window_ms));
        Ok(())
    }

    /// Closes the window for good. Call it when a start is accepted.
    pub fn close(&mut self) {
        self.ble_ota_until_ms = None;
    }

    /// Whether the window is armed. Until it closes for good the parked CAN listen must run, also
    /// on a low battery: without it the car is not known to stand still.
    pub const fn is_armed(&self) -> bool {
        self.ble_ota_until_ms.is_some()
    }

    /// Whether the BLE OTA window is open now.
    ///
    /// It closes for good when the time is up, when the car is no longer `Parked`, and when the
    /// engine or the car is seen moving. While the car is only not known to stand still (an
    /// opened door wakes the bus), it is closed for that moment.
    pub fn is_ble_window_open(
        &mut self,
        now_ms: u64,
        supervisor: &IgnitionSupervisor,
        engine: &EngineView,
    ) -> bool {
        let Some(until) = self.ble_ota_until_ms else {
            return false;
        };
        if now_ms >= until || supervisor.state() != IgnitionState::Parked || seen_moving(engine) {
            self.close();
            return false;
        }
        supervisor.update_allowed(now_ms, engine)
    }
}

#[cfg(test)]
mod tests {
    use embassy_futures::block_on;
    use rstart_proto::CommandOutcome;

    use super::*;
    use crate::ignition::FobCommand;
    use crate::testing::{Rig, DEAD_BUS};

    /// A parked car asleep, the window armed `now`, and what the sleeping bus looks like.
    async fn armed_window() -> (Rig, BleWindowController, EngineView) {
        let mut rig = Rig::new();
        rig.run_for(10_000).await;
        let asleep = EngineView {
            last_listen_ms: Some(rig.now),
            ..DEAD_BUS
        };
        let mut window = BleWindowController::new();
        assert!(
            !window.is_ble_window_open(rig.now, &rig.sup, &asleep),
            "not armed"
        );
        assert_eq!(window.enable_ble_ota(rig.now, &rig.sup, &asleep), Ok(()));
        assert!(window.is_ble_window_open(rig.now, &rig.sup, &asleep));
        (rig, window, asleep)
    }

    #[test]
    fn update_window_opens_again_after_a_door_woke_the_bus() {
        block_on(async {
            let (rig, mut window, asleep) = armed_window().await;
            let door_opened = EngineView {
                last_hs_rx_ms: Some(rig.now),
                ..asleep
            };
            assert!(!window.is_ble_window_open(rig.now, &rig.sup, &door_opened));
            assert!(window.is_ble_window_open(rig.now, &rig.sup, &asleep));

            // It still ends on time.
            let end = rig.now + rig.cfg().ble_ota_window_ms;
            for (now, open) in [(end - 1, true), (end, false), (end - 1, false)] {
                let engine = EngineView {
                    last_listen_ms: Some(now),
                    ..DEAD_BUS
                };
                assert_eq!(window.is_ble_window_open(now, &rig.sup, &engine), open);
            }
        });
    }

    #[test]
    fn update_window_closes_for_good_when_the_car_is_used() {
        block_on(async {
            for (rpm, speed_kmh) in [(Some(1), Some(0)), (Some(0), Some(1)), (None, Some(1))] {
                let (rig, mut window, asleep) = armed_window().await;
                let used = EngineView {
                    rpm,
                    speed_kmh,
                    ..asleep
                };
                assert!(!window.is_ble_window_open(rig.now, &rig.sup, &used));
                assert!(!window.is_ble_window_open(rig.now, &rig.sup, &asleep));
            }

            // A remote start, also after it has ended.
            let (mut rig, mut window, asleep) = armed_window().await;
            assert_eq!(rig.request(900).await, CommandOutcome::Confirmed);
            assert!(!window.is_ble_window_open(rig.now, &rig.sup, &asleep));
            rig.inp.brake = true;
            rig.run_until(20_000, |r| r.state() == IgnitionState::Parked)
                .await;
            let asleep = EngineView {
                last_listen_ms: Some(rig.now),
                ..DEAD_BUS
            };
            assert!(rig.sup.vehicle_stationary(rig.now, &asleep));
            assert!(!window.is_ble_window_open(rig.now, &rig.sup, &asleep));
        });
    }

    /// With CAN off nothing proves that the car stands still, and updates are what the reduced
    /// mode is for.
    #[test]
    fn reduced_mode_can_be_updated() {
        let mut rig = Rig::new();
        let mut window = BleWindowController::new();
        for reduced in [false, true] {
            rig.sup.reduced = reduced;
            assert!(!rig.sup.vehicle_stationary(rig.now, &DEAD_BUS));
            assert_eq!(rig.sup.update_allowed(rig.now, &DEAD_BUS), reduced);
            let armed = window.enable_ble_ota(rig.now, &rig.sup, &DEAD_BUS).is_ok();
            assert_eq!(armed, reduced);
            assert_eq!(
                window.is_ble_window_open(rig.now, &rig.sup, &DEAD_BUS),
                reduced
            );
        }
    }

    #[test]
    fn update_window_is_refused_when_it_could_not_open() {
        block_on(async {
            let refused = Err(RefusalReason::AlreadyDriving);
            // The bus is awake and no speed is known.
            let (rig, mut window, asleep) = armed_window().await;
            let awake = EngineView {
                last_hs_rx_ms: Some(rig.now),
                ..asleep
            };
            assert_eq!(window.enable_ble_ota(rig.now, &rig.sup, &awake), refused);

            // The car stands still, but a start has begun or has just failed.
            let (mut rig, mut window, asleep) = armed_window().await;
            assert_eq!(rig.request(900).await, CommandOutcome::Confirmed);
            assert_eq!(window.enable_ble_ota(rig.now, &rig.sup, &asleep), refused);

            let (mut rig, mut window, asleep) = armed_window().await;
            rig.relays.fail_next = true;
            rig.sup
                .request_fob(rig.now, FobCommand::Lock, &mut rig.relays)
                .await;
            assert!(matches!(rig.state(), IgnitionState::FaultCooldown { .. }));
            assert_eq!(window.enable_ble_ota(rig.now, &rig.sup, &asleep), refused);
        });
    }
}
