//! The second link over Wi-Fi of a development build: when its radio is on.

use rstart_proto::Command;

use super::module::{Answers, Module};
use super::*;

const MINUTE_MS: u64 = 60_000;
/// The longest search for the network.
const SEARCH_MS: u64 = 3 * MINUTE_MS;
/// A battery counts as rested after this long.
const SETTLE_MS: u64 = 30 * MINUTE_MS;
/// Too low for Wi-Fi, but not for a start.
const LOW_MV: u16 = 12_200;
/// Below the voltage at which the module sleeps.
const EMPTY_MV: u16 = 11_400;

/// Connected over Wi-Fi.
async fn on_wifi() -> Module {
    let mut module = Module::new().await;
    module.network.free.set(true);
    module.network.wifi_only.set(true);
    module.run(1_000).await;
    assert!(module.controller.link.is_over_wifi());
    module
}

#[test]
fn the_radio_is_on_after_the_boot_and_off_after_a_search_in_vain() {
    block_on(async {
        let mut module = Module::new().await;
        module.network.out_of_reach.set(true);
        module.run(1_000).await;
        assert!(module.network.wifi_on.get());
        module.rest(SEARCH_MS).await;
        assert!(!module.network.wifi_on.get());
    });
}

#[test]
fn the_radio_is_off_during_a_drive_and_on_after_it() {
    block_on(async {
        let mut module = on_wifi().await;
        let world = module.world.clone();
        world.begin_drive(50);
        for _ in 0..20 {
            world.send_key_on();
            module.run(World::KEY_ON_EVERY_MS).await;
        }
        assert!(module.ignition().is_driving_key());
        assert!(!module.network.wifi_on.get());
        world.end_drive();
        module
            .run_until(|module| module.ignition() == IgnitionState::Parked)
            .await;
        module.run(1_000).await;
        assert!(module.network.wifi_on.get());
    });
}

#[test]
fn wifi_that_is_lost_in_a_remote_run_stays_on_and_brings_the_stop() {
    block_on(async {
        let mut module = on_wifi().await;
        module.start(1_800).await;
        module.network.out_of_reach.set(true);
        module.run(2 * SEARCH_MS).await;
        assert!(!module.controller.link.is_up());
        assert!(module.is_running());
        assert_eq!(module.network.calls_of("set_wifi").len(), 1);

        module.network.out_of_reach.set(false);
        module.network.link_up.set(true);
        module.run(1_000).await;
        let stopped = module.command(Command::Stop).await;
        assert_eq!(stopped, CommandOutcome::Confirmed);
        assert_eq!(module.world.outputs.get(), OutputMask::NONE);
    });
}

#[test]
fn a_low_battery_switches_the_radio_off_and_the_session_ends() {
    block_on(async {
        let mut module = on_wifi().await;
        module.world.vbat_mv.set(LOW_MV);
        module.rest(SETTLE_MS - MINUTE_MS).await;
        assert!(module.network.wifi_on.get(), "it may be a load");
        module.rest(2 * MINUTE_MS).await;
        assert!(!module.network.wifi_on.get());
        assert!(!module.controller.battery.start_locked_out());
    });
}

#[test]
fn the_radio_is_off_in_the_deep_sleep_and_after_it() {
    block_on(async {
        let mut module = on_wifi().await;
        module.world.vbat_mv.set(EMPTY_MV);
        module.rest(SETTLE_MS - 10_000).await;
        assert!(module.network.wifi_on.get());
        module.rest(SETTLE_MS * 9).await;
        let asleep = Next::Sleep { save_age_s: 0 };
        assert_eq!(module.run_to_end(5 * MINUTE_MS).await, asleep);
        assert!(!module.network.wifi_on.get());

        let mut module = module
            .reboot_with(|settings| settings.slept_s = Some(900))
            .await;
        module.world.vbat_mv.set(CHARGING_MV);
        module.run(MINUTE_MS).await;
        assert!(module.controller.link.is_up());
        assert!(module.network.calls_of("set_wifi").is_empty());
    });
}

#[test]
fn a_lockout_from_before_a_reset_keeps_the_radio_off() {
    let locked_out = |state: &mut PersistentState| state.low_battery_lockout = true;
    block_on(async {
        let mut module = Module::with_state(locked_out, |_| {}).await;
        module.run(1_000).await;
        assert!(module.network.calls_of("set_wifi").is_empty());
    });
}

#[test]
fn a_wake_from_the_deep_sleep_alone_keeps_the_radio_off() {
    block_on(async {
        let slept = |settings: &mut Settings| settings.slept_s = Some(900);
        let mut module = Module::with(slept).await;
        module.run(1_000).await;
        assert!(!module.controller.battery.start_locked_out());
        assert!(module.network.calls_of("set_wifi").is_empty());
    });
}

/// Three crashes in a row bring the reduced mode. The start of the radio may be their cause.
#[test]
fn the_radio_stays_off_in_the_reduced_mode() {
    block_on(async {
        let mut module = Module::with(|settings| settings.reduced = true).await;
        module.run(1_000).await;
        assert!(module.network.calls_of("set_wifi").is_empty());
    });
}

#[test]
fn a_session_over_cellular_does_not_keep_the_radio_on() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(1_000).await;
        assert!(module.controller.link.is_up() && module.network.wifi_on.get());
        module.rest(SEARCH_MS).await;
        assert!(module.controller.link.is_up());
        assert!(!module.network.wifi_on.get());
    });
}

#[test]
fn a_search_follows_a_remote_run_that_ends_without_the_network() {
    block_on(async {
        let mut module = on_wifi().await;
        module.start(600).await;
        module.network.out_of_reach.set(true);
        module.run(9 * MINUTE_MS).await;
        assert!(module.is_running());
        module
            .run_until(|module| !module.ignition().is_session())
            .await;
        module.rest(SEARCH_MS - MINUTE_MS).await;
        assert!(module.network.wifi_on.get());
        module.rest(2 * MINUTE_MS).await;
        assert!(!module.network.wifi_on.get());
    });
}

#[test]
fn the_alert_about_a_low_battery_goes_out_before_the_radio_goes_off() {
    /// Locks starts out, but brings no sleep.
    const LOCKOUT_MV: u16 = 11_700;
    block_on(async {
        let mut module = on_wifi().await;
        module.world.vbat_mv.set(LOCKOUT_MV);
        module.rest(SETTLE_MS + 5 * MINUTE_MS).await;
        assert!(module.controller.battery.start_locked_out());
        let low = AlertEvent::LowBatteryWarning {
            vbat_mv: LOCKOUT_MV,
        };
        assert_eq!(module.alerts(), [low]);
        assert!(!module.network.wifi_on.get());
    });
}

#[test]
fn an_alert_that_the_relay_cannot_store_does_not_keep_the_radio_on() {
    block_on(async {
        let mut module = on_wifi().await;
        module.world.vbat_mv.set(LOW_MV);
        module.rest(SETTLE_MS - 2 * MINUTE_MS).await;
        module.relay.answers = Answers::NoAcks;
        module
            .raise(AlertEvent::Fault(FaultCode::CanBusFault))
            .await;
        module.rest(5 * MINUTE_MS).await;
        assert!(!module.controller.journal.alerts_settled());
        assert!(!module.network.wifi_on.get());
    });
}

#[test]
fn an_alert_that_the_flash_does_not_give_out_does_not_keep_the_radio_on() {
    block_on(async {
        let mut module = on_wifi().await;
        module.world.vbat_mv.set(LOW_MV);
        module.rest(SETTLE_MS - MINUTE_MS).await;
        for _ in 0..2 {
            module
                .raise(AlertEvent::Fault(FaultCode::CanBusFault))
                .await;
        }
        for _ in 0..5 * 60 {
            module.world.flash_read_fails_after.set(Some(0));
            module.rest(1_000).await;
        }
        assert!(module.controller.journal.alert_holds_link());
        assert!(!module.network.wifi_on.get());
    });
}

#[test]
fn a_drive_switches_the_radio_off_although_an_alert_waits() {
    block_on(async {
        let mut module = on_wifi().await;
        module.relay.answers = Answers::NoAcks;
        module
            .raise(AlertEvent::Fault(FaultCode::CanBusFault))
            .await;
        let world = module.world.clone();
        world.begin_drive(50);
        for _ in 0..20 {
            world.send_key_on();
            module.run(World::KEY_ON_EVERY_MS).await;
        }
        assert!(module.ignition().is_driving_key());
        assert!(module.controller.journal.alert_holds_link());
        assert!(!module.network.wifi_on.get());
    });
}
