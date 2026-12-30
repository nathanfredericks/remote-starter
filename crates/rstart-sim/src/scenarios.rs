//! End-to-end automated verification suite using real `rstart-core`,
//! real `relay-server` over `127.0.0.1` UDP, real `rstart-ble-ota`, and real `Ed25519` keys.

use std::cell::Cell;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use ed25519_dalek::SigningKey;
use relay_server::{
    spawn_relay, RecordingAlertNotifier, RelayCommandResult, RelayConfig, RelayHandle,
};
use rstart_ble_ota::{BleCentralTransport, BleOtaClient, FirmwarePush};
use rstart_core::ntc::CABIN_PARKED_INTERVAL_MS;
use rstart_core::{
    BatteryTier, BleRadio, FobCommand, GnssFix, IgnitionConfig, IgnitionState, OtaState,
    OutputMask, PowerGpsConfig, SelfTestFailure, StateStore, TripStore, VehicleCanState,
};
use rstart_proto::{
    initiator_start, x25519_public_from_secret, AlertEvent, AuthenticatedCommand, BleFragmenter,
    Command, CommandOutcome, DoorMask, FaultCode, FuelMethod, HandshakeInit, LocationReport,
    LockState, LogBody, OtaBoard, OtaManifest, Packet, ParkSource, RefusalReason,
    SignedCommandPayload, TelemetrySnapshot, ValidityFlags, ValidityFlags2, VehicleState,
    DEFAULT_BLE_ATT_PAYLOAD, UNKNOWN_CABIN_C_X10, UNKNOWN_FUEL_PCT_X2,
};
use sha2::{Digest, Sha256};
use tokio::task::{yield_now, JoinHandle};

use crate::ble_sim::SimMac;
use crate::net_sim::{WallTime, WifiSim, WALL_UNIX};
use crate::plant::{FobButton, PlantConfig};
use crate::trace;
use crate::vehicle::{
    command_key, image_key, SimVehicle, DEVICE_ID, DEVICE_PRIV, MAC_PRIV, RELAY_PRIV,
};

#[cfg(test)]
mod idle;
#[cfg(test)]
mod rest;

/// Sends a signed command through the relay and runs the car until the answer comes.
pub async fn run_signed_command(
    relay: &RelayHandle,
    veh: &mut SimVehicle,
    ios_sk: &SigningKey,
    counter: &mut u64,
    command: Command,
) -> RelayCommandResult {
    let command = begin_command(relay, veh, sign(ios_sk, counter, command)).await;
    run_until_done(veh, command).await
}

/// Signs `command` as the app does, with the next counter, once the car's nonce is there.
fn sign(
    ios_sk: &SigningKey,
    counter: &mut u64,
    command: Command,
) -> impl FnOnce([u8; 16]) -> AuthenticatedCommand + Send + 'static {
    *counter += 1;
    let (ios_sk, monotonic_counter) = (ios_sk.clone(), *counter);
    move |challenge_nonce| {
        SignedCommandPayload {
            device_id: DEVICE_ID,
            challenge_nonce,
            monotonic_counter,
            command,
        }
        .sign(&ios_sk)
    }
}

/// Goes on until the relay has asked the car for a nonce, which has not reached it yet.
async fn begin_command(
    relay: &RelayHandle,
    veh: &mut SimVehicle,
    sign: impl FnOnce([u8; 16]) -> AuthenticatedCommand + Send + 'static,
) -> JoinHandle<RelayCommandResult> {
    // The carrier lets nothing through to a quiet car: a command waits for its next keepalive.
    if !veh.net.blackout.get() {
        let max_ms = PowerGpsConfig::default_config().over_cap_keepalive_ms;
        veh.run_until(max_ms, |veh| veh.net.is_pinhole_open()).await;
    }
    let relay = relay.clone();
    let command = tokio::spawn(async move { relay.execute_command(DEVICE_ID, sign).await });
    veh.net.await_datagram().await;
    command
}

/// Goes on until the car has sent its nonce: the signed command is on its way.
async fn wait_for_nonce(veh: &mut SimVehicle) -> Result<(), String> {
    let nonces = |veh: &SimVehicle| {
        let sent = veh.net.sent.borrow();
        let nonces = sent
            .iter()
            .filter(|(_, p)| matches!(p, Packet::ChallengeResp { .. }));
        nonces.count()
    };
    let before = nonces(veh);
    wait_for(veh, 5_000, "the car's nonce", |veh| nonces(veh) > before).await
}

/// Runs the car until the relay is done with `command`.
async fn run_until_done(
    veh: &mut SimVehicle,
    command: JoinHandle<RelayCommandResult>,
) -> RelayCommandResult {
    while !command.is_finished() {
        veh.take_answers().await;
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    command.await.expect("the command")
}

/// So long that the relay never sends a command again, which it does after a quarter of this. On a
/// busy machine it otherwise would, and the second copy takes up the car's time too.
pub(crate) const AMPLE_TTL: Duration = Duration::from_secs(300);

/// A relay that knows the module, what it notifies the owner of, and the time it goes by.
pub(crate) async fn spawn_test_relay(
    ttl: Duration,
) -> (RelayHandle, Arc<RecordingAlertNotifier>, WallTime) {
    let notifier = Arc::new(RecordingAlertNotifier::new());
    let wall = WallTime::default();
    let clock = wall.clone();
    let cfg = RelayConfig::new(RELAY_PRIV)
        .with_command_ttl(ttl)
        // Hold a challenge no longer than the TTL, so an offline car times out fast.
        .with_challenge_hold(ttl)
        .with_clock(move || clock.unix_s())
        .with_alert_notifier(notifier.clone());
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay
        .register_device(DEVICE_ID, x25519_public_from_secret(&DEVICE_PRIV))
        .await;
    (relay, notifier, wall)
}

/// A car connected to a relay, and the keys that sign commands and images.
pub async fn setup_harness(
    ttl: Duration,
) -> (
    RelayHandle,
    Arc<RecordingAlertNotifier>,
    SimVehicle,
    SigningKey,
    SigningKey,
) {
    setup_resting_harness(ttl, PARKED_REST.get()).await
}

/// The same with a module that may rest while parked, or may not.
pub(crate) async fn setup_resting_harness(
    ttl: Duration,
    parked_rest: bool,
) -> (
    RelayHandle,
    Arc<RecordingAlertNotifier>,
    SimVehicle,
    SigningKey,
    SigningKey,
) {
    let (relay, notifier, wall) = spawn_test_relay(ttl).await;
    let (plant, ignition) = (
        PlantConfig::default_config(),
        IgnitionConfig::default_config(),
    );
    let addr = relay.local_addr();
    let veh = SimVehicle::connect(addr, wall, plant, ignition, parked_rest).await;
    (relay, notifier, veh, command_key(), image_key())
}

thread_local! {
    /// Whether the module of this scenario, which has a thread of its own, may rest while parked.
    static PARKED_REST: Cell<bool> = const { Cell::new(false) };
}

/// Runs a single scenario by id (see [`ALL_SCENARIO_IDS`]), with a module that may rest while
/// parked or may not, and returns its summary string.
///
/// The scenario runs on its own thread and runtime, so a failed assertion (including a plant
/// violation of the fob rules) is reported as this scenario's `Err` rather than ending the
/// whole run.
pub async fn run_scenario(id: u8, parked_rest: bool) -> Result<String, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name(format!("scenario-{id}"))
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("scenario runtime");
                trace::start(id, parked_rest);
                PARKED_REST.set(parked_rest);
                rt.block_on(run_scenario_inner(id))
            }));
            let _ = tx.send(out);
        });
    if let Err(e) = spawned {
        return Err(format!("scenario {id}: could not start its thread: {e}"));
    }
    match rx.await {
        Ok(Ok(result)) => result,
        Ok(Err(panic)) => {
            let msg = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_string()))
                .unwrap_or_else(|| "panic".into());
            Err(format!("scenario {id} failed: {msg}"))
        }
        Err(_) => Err(format!("scenario {id}: its thread ended without a result")),
    }
}

async fn run_scenario_inner(id: u8) -> Result<String, String> {
    match id {
        1 => Box::pin(scenario_1_happy_path_cold_start()).await,
        2 => Box::pin(scenario_2_unlock_and_lock_while_running()).await,
        3 => Box::pin(scenario_3_seamless_takeover()).await,
        4 => Box::pin(scenario_4_unauthorized_brake_abort()).await,
        5 => Box::pin(scenario_5_botched_takeover()).await,
        6 => Box::pin(scenario_6_cold_weather_one_attempt_and_welded_relay()).await,
        7 => Box::pin(scenario_7_mid_run_stall()).await,
        8 => Box::pin(scenario_8_moving_privacy_and_parked_gps()).await,
        9 => Box::pin(scenario_9_underground_garage_blackout()).await,
        10 => Box::pin(scenario_10_adversarial_security_suite()).await,
        11 => Box::pin(scenario_11_low_battery_guardian()).await,
        12 => Box::pin(scenario_12_dual_slot_ota_and_budget()).await,
        14 => Box::pin(scenario_14_trunk_release()).await,
        15 => Box::pin(scenario_15_low_fuel_interlock_cutoff_and_range()).await,
        17 => Box::pin(scenario_17_doors_and_odometer()).await,
        18 => Box::pin(scenario_18_secure_local_mac_ble_ota()).await,
        19 => Box::pin(scenario_19_run_duration_and_extend()).await,
        20 => Box::pin(scenario_20_trunk_gating()).await,
        21 => Box::pin(scenario_21_park_event()).await,
        22 => Box::pin(scenario_22_trip_record_maf_fuel_and_ack()).await,
        23 => Box::pin(scenario_23_refuel_detection()).await,
        24 => Box::pin(scenario_24_cabin_telemetry()).await,
        25 => Box::pin(scenario_25_can_hold_after_park()).await,
        26 => Box::pin(scenario_26_car_awake_at_start()).await,
        27 => Box::pin(scenario_27_welded_run_contact()).await,
        29 => Box::pin(scenario_29_start_sense_fault()).await,
        30 => Box::pin(scenario_30_stuck_start()).await,
        31 => Box::pin(scenario_31_self_test_failure()).await,
        32 => Box::pin(scenario_32_no_pid_reply_after_run()).await,
        33 => Box::pin(scenario_33_fob_held_off_during_start()).await,
        35 => Box::pin(scenario_35_stop_leaves_engine_running()).await,
        37 => Box::pin(scenario_37_brake_sense_fault()).await,
        61 => Box::pin(scenario_61_expander_read_fail_in_master_check()).await,
        65 => Box::pin(scenario_65_ble_mtu_and_reconnect()).await,
        70 => Box::pin(scenario_70_multi_day_blackout_full_drain()).await,
        71 => Box::pin(scenario_71_reboot_mid_backlog()).await,
        72 => Box::pin(scenario_72_record_log_full_history_gap()).await,
        73 => Box::pin(scenario_73_unlock_is_two_presses()).await,
        74 => Box::pin(scenario_74_lock_is_one_press()).await,
        75 => Box::pin(scenario_75_trunk_one_press_when_parked()).await,
        76 => Box::pin(scenario_76_trunk_refused_during_run_and_key_drive()).await,
        77 => Box::pin(scenario_77_panic_is_one_press()).await,
        78 => Box::pin(scenario_78_lock_and_unlock_during_remote_run()).await,
        79 => Box::pin(scenario_79_fob_burst_fifth_refused_busy()).await,
        80 => Box::pin(scenario_80_fob_command_waits_for_start()).await,
        81 => Box::pin(scenario_81_kill_mid_press_releases_and_never_resumes()).await,
        82 => Box::pin(scenario_82_one_crank_attempt_only()).await,
        83 => Box::pin(scenario_83_key_takeover_saves_no_fault()).await,
        84 => Box::pin(scenario_84_frames_in_master_listen_abandon_start()).await,
        85 => Box::pin(scenario_85_trunk_refused_on_quiet_bus_while_charging()).await,
        86 => Box::pin(scenario_86_trunk_allowed_after_parking_once_settled()).await,
        87 => Box::pin(scenario_87_no_speed_reply_no_crank()).await,
        88 => Box::pin(scenario_88_crank_sag_after_long_park_is_no_lockout()).await,
        89 => Box::pin(scenario_89_battery_charger_is_not_a_key_drive()).await,
        90 => Box::pin(scenario_90_wifi_instead_of_a_sim()).await,
        other => Err(format!("unknown scenario {other}")),
    }
}

/// Scenario ids run by [`run_all_scenarios`].
pub const ALL_SCENARIO_IDS: [u8; 55] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 15, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 29,
    30, 31, 32, 33, 35, 37, 61, 65, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85,
    86, 87, 88, 89, 90,
];

/// Runs all automated end-to-end scenarios.
pub async fn run_all_scenarios(parked_rest: bool) -> Result<Vec<(u8, String)>, String> {
    let mut results = Vec::with_capacity(ALL_SCENARIO_IDS.len());
    for id in ALL_SCENARIO_IDS {
        let summary = run_scenario(id, parked_rest).await?;
        results.push((id, summary));
    }
    Ok(results)
}

// ---------------------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------------------

/// Ticks until the relay has the whole offline log, or fails after `max_ms`.
async fn drain_offline_log(veh: &mut SimVehicle, max_ms: u64) -> Result<(), String> {
    let end = veh.now_ms() + max_ms;
    while veh.now_ms() < end {
        veh.tick(500).await;
        if veh.log().is_empty() {
            return Ok(());
        }
    }
    Err(format!(
        "offline log not drained: {} alerts, {} records left",
        veh.log().alert_count(),
        veh.log().record_count()
    ))
}

/// Ticks `ms` and returns every alert the supervisory loop raised during that time.
async fn tick_alerts(veh: &mut SimVehicle, ms: u64) -> Vec<AlertEvent> {
    let before = veh.alert_log().len();
    veh.tick(ms).await;
    veh.alert_log()[before..].to_vec()
}

/// Checks that `ms` have passed since `since_ms`, give or take a few ticks.
fn check_took(veh: &SimVehicle, since_ms: u64, ms: u64, what: &str) -> Result<(), String> {
    let took_ms = veh.now_ms() - since_ms;
    check(
        took_ms.abs_diff(ms) <= 50,
        &format!("{what} took {took_ms} ms, not {ms}"),
    )
}

fn is_remote_running(veh: &SimVehicle) -> bool {
    matches!(veh.sup().state(), IgnitionState::RemoteRunning { .. })
}

fn is_handing_off(veh: &SimVehicle) -> bool {
    matches!(veh.sup().state(), IgnitionState::HandingOff { .. })
}

fn is_cooldown(veh: &SimVehicle) -> bool {
    matches!(veh.sup().state(), IgnitionState::FaultCooldown { .. })
}

fn is_parked(veh: &SimVehicle) -> bool {
    veh.sup().state() == IgnitionState::Parked
}

/// Waits (up to `max_ms`) for `cond`, failing with `what` and the current state otherwise.
async fn wait_for(
    veh: &mut SimVehicle,
    max_ms: u64,
    what: &str,
    cond: impl FnMut(&SimVehicle) -> bool,
) -> Result<(), String> {
    if veh.run_until(max_ms, cond).await {
        Ok(())
    } else {
        Err(format!(
            "timed out waiting for {what}; state {:?}",
            veh.sup().state()
        ))
    }
}

/// Owner turns the key to RUN with the engine running (key start already done).
fn key_on_engine_running(veh: &mut SimVehicle) {
    veh.plant_mut().key_run = true;
    veh.plant_mut().rpm = 900;
}

/// Key on and engine running; waits until the supervisor recognises the key drive. The
/// parked listen has to find the awake bus and the alternator has to charge for 2 s, so this
/// takes up to about 6 s.
async fn key_drive(veh: &mut SimVehicle) -> Result<(), String> {
    key_on_engine_running(veh);
    wait_for(veh, 10_000, "DrivingKey", |v| {
        v.sup().state().is_driving_key()
    })
    .await
}

/// Key off, engine off, stationary (the supervisor notices after its engine-off confirmation).
fn key_off(veh: &mut SimVehicle) {
    veh.plant_mut().speed_kmh = 0;
    veh.plant_mut().rpm = 0;
    veh.plant_mut().key_run = false;
    veh.plant_mut().key_cranking = false;
}

/// Key off, then waits for the key drive to end (`DrivingKey` -> `Parked`).
async fn key_off_and_park(veh: &mut SimVehicle) -> Result<(), String> {
    key_off(veh);
    wait_for(veh, 10_000, "Parked after key off", is_parked).await
}

/// Lets the car's buses go back to sleep so the next start finds a quiet car.
async fn let_car_sleep(veh: &mut SimVehicle) {
    veh.tick(30_000).await;
}

async fn scenario_1_happy_path_cold_start() -> Result<String, String> {
    let (relay, notifier, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    let began_ms = veh.now_ms();
    let res = run_signed_command(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Start { run_s: 1800 },
    )
    .await;
    assert!(matches!(
        res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Confirmed,
            ..
        }
    ));
    assert!(veh.now_ms() - began_ms < 15_000);

    // Self-test, then 3 s listen with every output off.
    wait_for(&mut veh, 2_000, "AwakeCheck", |v| {
        matches!(v.sup().state(), IgnitionState::AwakeCheck { .. })
    })
    .await?;
    let listening_ms = veh.now_ms();
    check(veh.plant().self_tests_run == 1, "self-test ran once")?;
    check(
        veh.plant().outputs == OutputMask::NONE,
        "AwakeCheck: all off",
    )?;

    // M on, then a second 3 s listen with M the only output.
    wait_for(&mut veh, 4_000, "MasterCheck", |v| {
        matches!(v.sup().state(), IgnitionState::MasterCheck { .. })
    })
    .await?;
    check_took(&veh, listening_ms, 3_000, "the first listen")?;
    let listening_ms = veh.now_ms();
    veh.tick(20).await;
    check(
        veh.plant().outputs == OutputMask::M,
        "MasterCheck: only M on",
    )?;

    // Bypass trigger 2 s before RUN.
    wait_for(&mut veh, 5_000, "Bypass", |v| {
        matches!(v.sup().state(), IgnitionState::Bypass { .. })
    })
    .await?;
    check_took(&veh, listening_ms, 3_000, "the second listen")?;
    let bypass_ms = veh.now_ms();
    check(
        veh.plant().outputs == (OutputMask::M | OutputMask::BYPASS),
        "Bypass: M + BYPASS, no RUN yet",
    )?;
    wait_for(&mut veh, 3_000, "WakeWait", |v| {
        matches!(v.sup().state(), IgnitionState::WakeWait { .. })
    })
    .await?;
    check_took(&veh, bypass_ms, 2_000, "the bypass lead")?;
    check(
        veh.plant().outputs == (OutputMask::M | OutputMask::BYPASS | OutputMask::RUN),
        "WakeWait: RUN on, no START without a 0 rpm reply",
    )?;

    // START request only after the PCM reported 0 rpm.
    wait_for(&mut veh, 6_000, "Cranking", |v| {
        matches!(v.sup().state(), IgnitionState::Cranking { .. })
    })
    .await?;
    let start_ms = veh.now_ms();
    veh.tick(20).await;
    check(
        veh.plant().outputs.contains(OutputMask::START)
            && veh.plant().outputs.contains(OutputMask::M)
            && veh.plant().outputs.contains(OutputMask::RUN)
            && veh.plant().outputs.contains(OutputMask::BYPASS),
        "START with M, RUN and BYPASS",
    )?;
    check(
        veh.plant().start_sense(),
        "START wire reads high during the request",
    )?;
    check(
        !veh.plant().outputs.contains(OutputMask::HORN),
        "no horn during START",
    )?;

    // The request is one 0.5 s pulse; the PCM keeps cranking by itself.
    wait_for(&mut veh, 2_000, "START released", |v| {
        !v.plant().outputs.contains(OutputMask::START)
    })
    .await?;
    check_took(&veh, start_ms, 500, "the START pulse")?;
    check(
        veh.plant().starter_solenoid_energized && veh.plant().rpm < 400,
        "PCM keeps cranking after the pulse",
    )?;
    wait_for(&mut veh, 3_000, "PostCrank", |v| {
        matches!(v.sup().state(), IgnitionState::PostCrank { .. })
    })
    .await?;
    let running_ms = veh.now_ms();
    check(veh.plant().rpm > 400, "engine running")?;
    check(
        veh.plant().bypass_was_active_at_crank,
        "bypass active when cranking began",
    )?;

    // +2 s ACC, +3 s bypass released, then RemoteRunning.
    wait_for(&mut veh, 2_500, "ACC", |v| {
        v.plant().outputs.contains(OutputMask::ACC)
    })
    .await?;
    check_took(&veh, running_ms, 2_000, "ACC")?;
    check(
        veh.plant().outputs.contains(OutputMask::BYPASS),
        "bypass still held at ACC",
    )?;
    wait_for(&mut veh, 2_000, "RemoteRunning", is_remote_running).await?;
    check_took(&veh, running_ms, 3_000, "the bypass release")?;
    check(
        !veh.plant().outputs.contains(OutputMask::BYPASS),
        "bypass released",
    )?;
    check(
        veh.plant().bypass_dropped_after_start,
        "bypass dropped after start",
    )?;
    let rem = remaining_s(&veh.snapshot())?;
    check(
        (1_790..=1_800).contains(&rem),
        "timer counts from engine start",
    )?;
    let shown = relay_snapshot(&relay, &veh).await?;
    check(
        remaining_s(&shown)?.abs_diff(rem) <= 5,
        "the relay shows the running engine",
    )?;

    // 30-min auto-stop, counted from the confirmed running engine.
    let alerts = tick_alerts(&mut veh, 1_800_000).await;
    check(
        alerts.contains(&AlertEvent::RemoteStartExpired),
        "RemoteStartExpired",
    )?;
    wait_for(&mut veh, 5_000, "Parked", is_parked).await?;
    assert_eq!(veh.plant().outputs, OutputMask::NONE);

    tokio::time::sleep(Duration::from_millis(10)).await;
    let alerts = notifier.snapshot().await;
    assert!(alerts
        .iter()
        .any(|(_, a, _)| *a == AlertEvent::RemoteStartExpired));

    relay.shutdown().await;
    Ok(
        "Happy-path start: self-test, 3 s + 3 s listens, bypass lead, 0 rpm gate, 0.5 s START pulse, +2 s ACC, +3 s bypass drop, 30-min auto-stop"
            .into(),
    )
}

async fn scenario_2_unlock_and_lock_while_running() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    // Remote Unlock while running: two presses of the fob's unlock button, 500 ms on and a
    // 500 ms gap; the second press unlocks every door. The first press starts at once.
    let res = run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, Command::Unlock).await;
    assert!(matches!(
        res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Confirmed,
            ..
        }
    ));
    assert!(veh.plant().outputs.contains(OutputMask::UNLOCK));
    assert_eq!(
        veh.plant().lock_state,
        LockState::Locked,
        "one press: driver door only"
    );
    veh.tick(2_300).await;
    assert_eq!(veh.plant().lock_state, LockState::Unlocked);
    assert_eq!(veh.plant().presses_of(FobButton::Unlock), 2);
    assert!(is_remote_running(&veh));

    // Remote Lock while running: one press.
    let res = run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, Command::Lock).await;
    assert!(matches!(
        res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Confirmed,
            ..
        }
    ));
    assert!(veh.plant().outputs.contains(OutputMask::LOCK));
    assert_eq!(veh.plant().lock_state, LockState::Locked);
    veh.tick(700).await;
    assert!(!veh.plant().outputs.contains(OutputMask::LOCK));
    assert_eq!(veh.plant().presses_of(FobButton::Lock), 1);
    assert!(is_remote_running(&veh));
    // The fob presses never disturb the ignition outputs.
    assert!(veh
        .plant()
        .outputs
        .contains(OutputMask::RUN | OutputMask::ACC));

    relay.shutdown().await;
    Ok("Remote Unlock (two fob presses) & Lock (one press) while engine remote-running".into())
}

async fn scenario_3_seamless_takeover() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    // Driver turns the key to RUN (engine keeps running on the key) and presses the brake.
    veh.plant_mut().key_run = true;
    veh.plant_mut().brake_pressed = true;
    veh.tick(50).await;
    assert_eq!(veh.plant().outputs, OutputMask::NONE, "brake is a KILL");
    assert!(is_handing_off(&veh));
    assert!(veh.plant().kill_count >= 1);

    // The engine is still running when the 3 s watch window ends -> DrivingKey.
    check(
        !veh.sup().state().is_driving_key(),
        "not yet: still inside the window",
    )?;
    wait_for(&mut veh, 5_000, "DrivingKey", |v| {
        v.sup().state().is_driving_key()
    })
    .await?;
    assert!(veh.plant().rpm > 400);
    assert!(
        !veh.alert_log()
            .contains(&AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort)),
        "a key takeover is not an abort"
    );
    assert!(veh.sup().latched_fault().is_none());

    // Delayed Stop command is refused with AlreadyDriving.
    let res = run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, Command::Stop).await;
    assert!(matches!(
        res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Refused(RefusalReason::AlreadyDriving),
            ..
        }
    ));

    // The end of the 15 min of the remote start does nothing to the drive.
    let kills = veh.plant().kill_count;
    let alerts = tick_alerts(&mut veh, 901_000).await;
    check(
        !alerts.contains(&AlertEvent::RemoteStartExpired),
        "the run timer is off",
    )?;
    check(veh.plant().kill_count == kills, "no KILL during the drive")?;
    check(veh.sup().state().is_driving_key(), "still a key drive")?;

    relay.shutdown().await;
    Ok("Seamless takeover: key in RUN + brake -> KILL, engine survives the 3 s window -> DrivingKey; run timer and delayed Stop disarmed".into())
}

async fn scenario_4_unauthorized_brake_abort() -> Result<String, String> {
    let (relay, notifier, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // No start while the pedal is pressed.
    veh.plant_mut().brake_pressed = true;
    veh.tick(50).await;
    expect_start_refused(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        RefusalReason::BrakePressed,
    )
    .await?;
    veh.plant_mut().brake_pressed = false;
    veh.tick(50).await;

    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    // A flicker on the brake wire is not a press.
    veh.plant_mut().brake_pressed = true;
    veh.tick(10).await;
    veh.plant_mut().brake_pressed = false;
    veh.tick(50).await;
    assert!(is_remote_running(&veh));

    // Brake with no key in RUN -> KILL once it has read pressed for 20 ms; the engine dies with
    // the ignition.
    veh.plant_mut().brake_pressed = true;
    veh.tick(30).await;
    assert_eq!(veh.plant().outputs, OutputMask::NONE);
    assert!(is_handing_off(&veh));
    veh.tick(100).await;
    assert_eq!(veh.plant().rpm, 0);

    // After the 3 s window with no engine: UnauthorizedBrakeAbort and straight back to Parked.
    let alerts = tick_alerts(&mut veh, 3_100).await;
    check(
        alerts.contains(&AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort)),
        "UnauthorizedBrakeAbort after the window",
    )?;
    assert!(is_parked(&veh));
    assert!(veh.sup().latched_fault().is_none());

    tokio::time::sleep(Duration::from_millis(10)).await;
    let alerts = notifier.snapshot().await;
    assert!(alerts
        .iter()
        .any(|(_, a, _)| *a == AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort)));

    relay.shutdown().await;
    Ok("Brake pressed: no start. Brake without a key drive: KILL within 30 ms, engine stops, UnauthorizedBrakeAbort alert after the 3 s window, back to Parked".into())
}

async fn scenario_5_botched_takeover() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    // Brake -> KILL -> the engine dies. The key only reaches RUN afterwards: too late.
    veh.plant_mut().brake_pressed = true;
    veh.tick(50).await;
    assert_eq!(veh.plant().outputs, OutputMask::NONE);
    veh.tick(500).await;
    assert_eq!(veh.plant().rpm, 0);
    veh.plant_mut().key_run = true;
    veh.tick(500).await;
    assert_eq!(veh.plant().rpm, 0, "the engine does not restart by itself");

    // No engine at the end of the window: cleanly back to Parked with the abort alert.
    let alerts = tick_alerts(&mut veh, 3_000).await;
    check(
        alerts.contains(&AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort)),
        "abort alert",
    )?;
    assert!(is_parked(&veh));

    relay.shutdown().await;
    Ok(
        "Botched takeover (key reaches RUN after the engine died) cleanly shut down to Parked"
            .into(),
    )
}

async fn scenario_6_cold_weather_one_attempt_and_welded_relay() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // Part A: -30 C, the engine never catches. One attempt, then the cooldown: no second crank.
    // The module does not read battery sag during a crank; the PCM's own 10 s limit and the
    // 0 rpm gate protect the starter.
    veh.plant_mut().ambient_temp_c = -30;
    veh.plant_mut().fail_crank_attempts = 5;
    let out = send_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Start { run_s: 900 },
    )
    .await?;
    check(out == CommandOutcome::Confirmed, "start accepted")?;
    let before = veh.alert_log().len();
    wait_for(
        &mut veh,
        40_000,
        "attempt abandoned",
        is_handing_off_or_cooldown,
    )
    .await?;
    check(
        veh.alert_log()[before..].contains(&AlertEvent::Fault(FaultCode::CrankFailedNoRpm)),
        "CrankFailedNoRpm after the one attempt",
    )?;
    check(
        veh.plant().outputs == OutputMask::NONE,
        "KILL after the attempt",
    )?;
    check(veh.plant().kill_count >= 1, "the attempt ended in a KILL")?;
    wait_for(&mut veh, 5_000, "FaultCooldown", is_cooldown).await?;
    // Nothing starts again by itself: no second crank in the next 90 s.
    veh.tick(90_000).await;
    check(
        veh.plant().crank_attempts_seen == 1,
        "exactly one attempt, never a second",
    )?;
    check(is_parked(&veh), "cooldown over, parked")?;
    veh.plant_mut().fail_crank_attempts = 0;

    // The cooldown refuses a new start while it lasts (a fresh failed start first).
    veh.plant_mut().fail_crank_attempts = 5;
    let out = send_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Start { run_s: 900 },
    )
    .await?;
    check(
        out == CommandOutcome::Confirmed,
        "second start command accepted",
    )?;
    wait_for(&mut veh, 40_000, "cooldown", is_cooldown).await?;
    let out = send_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Start { run_s: 900 },
    )
    .await?;
    check(
        out == CommandOutcome::Refused(RefusalReason::CooldownActive),
        "cooldown refuses a new start",
    )?;
    check(
        veh.plant().crank_attempts_seen == 2,
        "one attempt per start command",
    )?;
    veh.tick(61_000).await;
    check(is_parked(&veh), "cooldown over")?;
    veh.plant_mut().fail_crank_attempts = 0;

    // Part C: a welded START contact never reaches the car while the master relay is off.
    veh.plant_mut().welded_start = true;
    veh.tick(5_000).await;
    check(
        !veh.plant().start_sense() && !veh.plant().starter_solenoid_energized,
        "welded START isolated by M",
    )?;
    check(veh.plant().rpm == 0, "no crank")?;
    check(is_parked(&veh), "module stays parked")?;

    relay.shutdown().await;
    Ok("-30 C: one crank attempt, CrankFailedNoRpm, cooldown and no second crank; welded START isolated by master relay".into())
}

fn is_handing_off_or_cooldown(veh: &SimVehicle) -> bool {
    is_handing_off(veh) || is_cooldown(veh)
}

async fn scenario_7_mid_run_stall() -> Result<String, String> {
    let (relay, notifier, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    // Mid-run stall: RPM replies drop to 0 -> KILL after 1 s, no re-crank, MidRunStall alert.
    veh.plant_mut().force_stall = true;
    let alerts = tick_alerts(&mut veh, 1_500).await;
    check(
        alerts.contains(&AlertEvent::Fault(FaultCode::MidRunStall)),
        "MidRunStall",
    )?;
    assert_eq!(veh.plant().outputs, OutputMask::NONE);
    assert!(!veh.plant().starter_solenoid_energized);
    veh.plant_mut().force_stall = false;
    wait_for(&mut veh, 5_000, "Parked", is_parked).await?;
    assert!(!veh.plant().starter_solenoid_energized);
    assert_eq!(veh.plant().crank_attempts_seen, 1, "never re-cranked");

    tokio::time::sleep(Duration::from_millis(10)).await;
    let alerts = notifier.snapshot().await;
    assert!(alerts
        .iter()
        .any(|(_, a, _)| *a == AlertEvent::Fault(FaultCode::MidRunStall)));

    relay.shutdown().await;
    Ok("Mid-run engine stall: KILL after 1 s, no re-crank, MidRunStall alert".into())
}

async fn scenario_8_moving_privacy_and_parked_gps() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // Seed initial parked fix at home
    veh.tick(1_000).await;
    veh.tick(15_000).await;
    assert_eq!(veh.net.gps_fixes.get(), 1);

    // Stationary remote start + stop -> 0 new GPS acquisitions
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    let _ = run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, Command::Stop).await;
    wait_for(&mut veh, 5_000, "Parked", is_parked).await?;
    veh.tick(25_000).await;
    assert_eq!(
        veh.net.gps_fixes.get(),
        1,
        "stationary remote start must trigger 0 GPS acquisitions"
    );

    // Drive 2 km -> MovingHidden while driving
    key_drive(&mut veh).await?;
    veh.plant_mut().speed_kmh = 60;
    veh.tick(2_000).await;
    assert_eq!(veh.snapshot().location, LocationReport::MovingHidden);

    // Park 2 km away -> 1 GPS fix after the 15 s settle
    veh.net.gps_pos.set(GnssFix {
        lat_e7: 446_656_000, // ~2 km north
        lon_e7: -635_806_000,
        acc_m: 6,
        utc_unix_s: None,
    });
    key_off_and_park(&mut veh).await?;
    veh.tick(16_000).await;
    assert_eq!(veh.net.gps_fixes.get(), 2);
    assert!(matches!(
        veh.snapshot().location,
        LocationReport::ParkedFix {
            lat_e7: 446_656_000,
            ..
        }
    ));

    // < 50 m wander suppressed
    let now_ms = veh.now_ms();
    let gps = &mut veh.controller.car.state.drive.gps;
    gps.on_fix_result(
        now_ms + 5_000,
        Some(GnssFix {
            lat_e7: 446_656_100, // ~1.1 m wander
            lon_e7: -635_806_000,
            acc_m: 5,
            utc_unix_s: None,
        }),
    );
    assert_eq!(gps.last_fix().unwrap().lat_e7, 446_656_000);

    relay.shutdown().await;
    Ok("MovingHidden while driving, 0 GPS on stationary start, 1 GPS fix 15s after 2km drive, <50m deadband".into())
}

async fn scenario_9_underground_garage_blackout() -> Result<String, String> {
    // Use short 150 ms TTL in test to verify strict TTL timeout without blocking 15 real seconds.
    let (relay, _, mut veh, ios_sk, _) = setup_harness(Duration::from_millis(150)).await;
    let mut counter = 0;

    // Enter underground garage blackout
    veh.net.blackout.set(true);
    let res = run_signed_command(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Start { run_s: 900 },
    )
    .await;
    assert_eq!(
        res,
        RelayCommandResult::TimeoutUnknown,
        "offline command must expire with TimeoutUnknown and never queue"
    );

    // Bounded flash offline log wraps: oldest records dropped, HISTORY_GAP set.
    log_snapshots(&mut veh, 3_000).await;
    assert!(veh.log().history_gap());
    assert!(veh.log().dropped_records() > 0);
    let first_kept = veh.log().first_record_seq();

    // Exit garage -> the module drains the log in order and the relay acks it.
    let known = relay_log_seqs(&relay, &veh).await.len();
    veh.net.blackout.set(false);
    drain_offline_log(&mut veh, 3_600_000).await?;
    let entries = relay.log_entries(veh.device_id).await.split_off(known);
    check(
        entries.first().map(|e| e.seq) == Some(first_kept),
        "relay gets the oldest record kept on flash first",
    )?;
    let gap_flagged = entries
        .iter()
        .filter(|e| {
            matches!(e.record().map(|r| r.body), Some(LogBody::Telem(s)) if s.flags & ValidityFlags::HISTORY_GAP != 0)
        })
        .count();
    check(
        gap_flagged == 1,
        "HISTORY_GAP on exactly one uploaded snapshot",
    )?;
    check(
        !veh.log().history_gap(),
        "history gap cleared after the ack",
    )?;

    relay.shutdown().await;
    Ok("Blackout TTL TimeoutUnknown (no queuing), flash log wrap HistoryGap & LogAck drain".into())
}

async fn scenario_10_adversarial_security_suite() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let writes_before = veh.plant().relay_write_count;

    let start = Command::Start { run_s: 900 };

    // 1. Forged command signed by attacker key (compromised relay)
    let attacker_sk = SigningKey::from_bytes(&[0xEEu8; 32]);
    let out = send_outcome(&relay, &mut veh, &attacker_sk, &mut 0, start).await?;
    assert_eq!(
        out,
        CommandOutcome::Refused(RefusalReason::InvalidSignature)
    );

    // 2. Expired nonce: the command is on its way to the car for 11 s, and 10 s are allowed.
    let mut counter = 1;
    let command = begin_command(&relay, &mut veh, sign(&ios_sk, &mut counter, start)).await;
    wait_for_nonce(&mut veh).await?;
    veh.skip_ms(11_000);
    let (out, _) = completed(run_until_done(&mut veh, command).await)?;
    assert_eq!(
        out,
        CommandOutcome::Refused(RefusalReason::ExpiredOrUnknownNonce)
    );

    // 3. Mutated payload byte
    let unlock = sign(&ios_sk, &mut counter, Command::Unlock);
    let mutate = move |nonce| {
        let mut cmd = unlock(nonce);
        cmd.payload.command = start;
        cmd
    };
    let command = begin_command(&relay, &mut veh, mutate).await;
    let (out, _) = completed(run_until_done(&mut veh, command).await)?;
    assert_eq!(
        out,
        CommandOutcome::Refused(RefusalReason::InvalidSignature)
    );

    // 4. Replayed command (stale counter after a valid RequestStatus)
    let status = Command::RequestStatus;
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut 0, status).await?;
    assert_eq!(out, CommandOutcome::Confirmed);
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut 0, start).await?;
    assert_eq!(
        out,
        CommandOutcome::Refused(RefusalReason::ReplayOrStaleCounter)
    );

    // Zero relay writes occurred during all 4 attacks!
    assert_eq!(veh.plant().relay_write_count, writes_before);

    relay.shutdown().await;
    Ok("Adversarial suite (forged, 11s expired nonce, mutated byte, replay): 100% rejected before RelayOutputs".into())
}

const HOUR_MS: u64 = 60 * 60_000;

async fn scenario_11_low_battery_guardian() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    let low_alerts = |veh: &SimVehicle| {
        let log = veh.alert_log();
        let low = |a: &&AlertEvent| matches!(a, AlertEvent::LowBatteryWarning { .. });
        log.iter().filter(low).count()
    };

    // 12.30 V in the cold: a reminder after a full day of rest, and nothing slows down.
    let ambient_temp_c = veh.plant().ambient_temp_c;
    veh.plant_mut().ambient_temp_c = -10;
    veh.plant_mut().cabin_temp_c = -10.0;
    veh.plant_mut().open_circuit_vbat_mv = 12_300;
    veh.tick(23 * HOUR_MS).await;
    check(low_alerts(&veh) == 0, "no reminder within the day")?;
    let keepalives = |veh: &SimVehicle| {
        let sent = veh.net.sent.borrow();
        let kept = sent
            .iter()
            .filter(|(_, p)| matches!(p, Packet::Keepalive { .. }));
        kept.count()
    };
    let before = keepalives(&veh);
    veh.tick(2 * HOUR_MS).await;
    check(low_alerts(&veh) == 1, "one reminder after the day")?;
    check(
        keepalives(&veh) - before >= 39,
        "a keepalive every 3 minutes",
    )?;
    check(!veh.battery().start_locked_out(), "a start may charge it")?;
    veh.plant_mut().ambient_temp_c = ambient_temp_c;

    // 11.80 V settled -> CriticalBatteryLockout: Start refused, Unlock & PanicPress still work
    veh.plant_mut().open_circuit_vbat_mv = 11_800;
    veh.tick(60_000).await;
    assert_eq!(veh.battery().tier(), BatteryTier::CriticalBatteryLockout);
    assert!(veh.battery().start_locked_out());

    let start_res = run_signed_command(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Start { run_s: 900 },
    )
    .await;
    assert!(matches!(
        start_res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Refused(RefusalReason::LowBatteryLockout),
            ..
        }
    ));
    let unlock_res =
        run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, Command::Unlock).await;
    assert!(matches!(
        unlock_res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Confirmed,
            ..
        }
    ));
    let panic_res =
        run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, Command::PanicPress).await;
    assert!(matches!(
        panic_res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Confirmed,
            ..
        }
    ));

    // Recovery via a key start: the starter turns, the engine catches, the alternator charges
    // and the supervisor sees a key drive (the engine running with no remote session).
    veh.plant_mut().key_run = true;
    veh.plant_mut().key_cranking = true;
    veh.tick(1_000).await;
    veh.plant_mut().key_cranking = false;
    assert!(veh.plant().rpm > 400, "engine caught on the key");
    wait_for(&mut veh, 10_000, "DrivingKey", |v| {
        v.sup().state().is_driving_key()
    })
    .await?;
    veh.tick(500).await;
    assert!(!veh.battery().start_locked_out());
    assert_eq!(veh.battery().tier(), BatteryTier::Normal);

    // 12.10 V: one last notice after 4 h, and a start is still allowed. An hour later a deep
    // sleep, and a short look every 15 minutes.
    key_off_and_park(&mut veh).await?;
    veh.plant_mut().open_circuit_vbat_mv = 12_100;
    veh.tick(1_000).await;
    let before = low_alerts(&veh);
    veh.tick(4 * HOUR_MS - 120_000).await;
    check(low_alerts(&veh) == before, "no notice within 4 h")?;
    veh.tick(240_000).await;
    check(low_alerts(&veh) == before + 1, "the last notice")?;
    check(!veh.battery().refuses_start(), "a start may still save it")?;
    veh.tick(HOUR_MS - 240_000).await;
    check(!veh.is_asleep(), "awake for the hour")?;
    veh.tick(300_000).await;
    assert_eq!(veh.battery().tier(), BatteryTier::SelfHibernating);
    check(veh.is_asleep(), "a deep sleep with everything off")?;
    check(!veh.battery().start_locked_out(), "no start lockout")?;
    let device_id = veh.device_id;
    let told_state = async || {
        let shadow = relay.shadow_state(device_id).await?;
        Some(shadow.latest_snapshot?.vehicle_state)
    };
    let told = told_state().await;
    check(
        told == Some(VehicleState::Hibernating),
        &format!("the relay knows that the car sleeps: {told:?}"),
    )?;

    let writes = veh.flash().writes();
    let (from_ms, mut awake_ms) = (veh.now_ms(), 0);
    while veh.now_ms() < from_ms + 72 * HOUR_MS {
        const STEP_MS: u64 = 1_000;
        let (began_ms, was_asleep) = (veh.now_ms(), veh.is_asleep());
        veh.tick(STEP_MS).await;
        // The whole of a look at the battery is one pass.
        let slept_ms = if was_asleep { STEP_MS } else { 0 };
        awake_ms += veh.now_ms() - began_ms - slept_ms;
    }
    check(low_alerts(&veh) == before + 1, "one alert in three days")?;
    check(
        veh.flash().writes() == writes,
        "nothing written in three days",
    )?;
    check(
        (270 * 30_000..72 * HOUR_MS * 4 / 100).contains(&awake_ms),
        &format!("awake for less than 4 % of the time: {awake_ms} ms"),
    )?;

    // The owner charges the battery meanwhile. The module looks within 15 minutes, connects and
    // takes a start.
    veh.plant_mut().open_circuit_vbat_mv = 12_600;
    veh.tick(17 * 60_000).await;
    check(!veh.is_asleep(), "awake again")?;
    let told = told_state().await;
    check(
        told == Some(VehicleState::Parked),
        &format!("the relay knows that the car is awake: {told:?}"),
    )?;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    relay.shutdown().await;
    Ok("Low-battery guardian: one reminder a day at 12.30V in the cold, 11.80V start lockout (Unlock/PanicPress work), key recovery, one last notice at 12.10V after 4h and an hour later a deep sleep for 3 days without a write to flash, a start once charged".into())
}

async fn scenario_12_dual_slot_ota_and_budget() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, ota_sk) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    let image = vec![0xA5u8; 700];
    let digest: [u8; 32] = Sha256::digest(&image).into();
    let valid_manifest =
        OtaManifest::sign(OtaBoard::LilyGo, 2, image.len() as u32, digest, &ota_sk);

    // 0. The engine runs on the key, but the engine bus is dead: a missing RPM is not 0.
    veh.plant_mut().pcm_no_reply = true;
    veh.plant_mut().hs_silent_unless_asked = true;
    key_on_engine_running(&mut veh);
    veh.tick(20_000).await;
    check(is_parked(&veh), "a drive without any RPM is not recognised")?;
    let begin = Command::OtaBegin(valid_manifest);
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, begin).await?;
    check(
        out == CommandOutcome::Refused(RefusalReason::OtaUnsafeState),
        "no update while the car is not known to stand still",
    )?;
    key_off(&mut veh);
    veh.plant_mut().pcm_no_reply = false;
    veh.plant_mut().hs_silent_unless_asked = false;
    let_car_sleep(&mut veh).await;

    // 1. Downgrade rejection (version 1 <= current 1)
    let downgrade = OtaManifest::sign(OtaBoard::LilyGo, 1, image.len() as u32, digest, &ota_sk);
    let res = run_signed_command(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::OtaBegin(downgrade),
    )
    .await;
    assert!(matches!(
        res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Refused(RefusalReason::OtaDowngradeRejected),
            ..
        }
    ));

    // 2. Tampered manifest signature rejection
    let mut tampered = OtaManifest::sign(OtaBoard::LilyGo, 2, image.len() as u32, digest, &ota_sk);
    tampered.signature[0] ^= 0xFF;
    let res = run_signed_command(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::OtaBegin(tampered),
    )
    .await;
    assert!(matches!(
        res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Refused(RefusalReason::InvalidSignature),
            ..
        }
    ));

    // 3. Valid dual-slot OTA stream over real UDP relay
    relay.register_ota_image(2, image.clone()).await;
    let res = run_signed_command(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::OtaBegin(valid_manifest),
    )
    .await;
    assert!(matches!(
        res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Confirmed,
            ..
        }
    ));

    // 4. The module restarts with the new image. The first packet from the relay confirms it.
    wait_for(&mut veh, 10_000, "the new image", |v| v.version() == 2).await?;
    check(
        veh.slots().borrow().buf == image,
        "the whole image is in the slot",
    )?;
    let updated = AlertEvent::OtaCompleted {
        firmware_version: 2,
    };
    check(
        !veh.alert_log().contains(&updated),
        "not confirmed before it has heard the relay",
    )?;
    veh.tick(2_000).await;
    check(
        veh.slots().borrow().marked_valid,
        "the relay's answer confirms the image",
    )?;
    check(veh.alert_log().contains(&updated), "OtaCompleted reported")?;

    // Without one packet from the relay it is not: the module goes back to the old image.
    veh.net.blackout.set(true);
    veh.boot_new_image(3).await;
    veh.tick(119_000).await;
    let unconfirmed = veh.controller.updates().ota.awaiting_boot_confirm();
    check(unconfirmed, "still unconfirmed at 119 s")?;
    veh.tick(1_000).await;
    check(veh.slots().borrow().rolled_back, "rolled back at 120 s")?;
    check(!veh.slots().borrow().marked_valid, "and never confirmed")?;
    let rolled_back = AlertEvent::Fault(FaultCode::OtaRolledBack);
    check(
        veh.alert_log().contains(&rolled_back),
        "OtaRolledBack reported",
    )?;
    // The restart waits a minute for the relay to get the alert.
    veh.tick(61_000).await;
    check(veh.version() == 2, "the old image runs again")?;

    // 5. Thirty times what the module counts for a day with one remote start, the rest parked.
    veh.net.blackout.set(false);
    wait_for(&mut veh, 3_600_000, "a session", |v| {
        v.controller.link().is_up()
    })
    .await?;
    let used_before = veh.controller.link().data_used();
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    veh.tick(24 * 3_600_000).await;
    let monthly_bytes = 30 * (veh.controller.link().data_used() - used_before);
    check(
        monthly_bytes > 30 * 480 * 28,
        "every keepalive of the day counts",
    )?;
    assert!(
        monthly_bytes < 50_000_000,
        "monthly cellular usage {monthly_bytes} B exceeded 50 MB cap"
    );

    relay.shutdown().await;
    Ok(format!(
        "Dual-slot OTA streamed & staged, downgrade/tamper rejected, confirmed by the relay's first packet, 120s rollback without one, 30 days with a start and no drive {:.2} MB < 50 MB",
        monthly_bytes as f64 / 1_000_000.0
    ))
}

async fn scenario_14_trunk_release() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // 1. Parked trunk release: one 500 ms TRUNK press opens it. (The module needs a listen on the
    // quiet bus and 5 s of resting battery voltage first.)
    veh.tick(10_000).await;
    let out = send_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::TrunkRelease,
    )
    .await?;
    check(
        out == CommandOutcome::Confirmed,
        "parked trunk release accepted",
    )?;
    check(
        veh.plant().outputs.contains(OutputMask::TRUNK),
        "the press starts at once",
    )?;
    check(
        veh.plant().outputs == OutputMask::TRUNK,
        "TRUNK is the only output",
    )?;
    veh.tick(2_700).await;
    check(veh.plant().trunk_popped_count == 1, "the trunk opens")?;
    check(veh.plant().presses_of(FobButton::Trunk) == 1, "one press")?;
    check(
        veh.plant().outputs == OutputMask::NONE,
        "all fob outputs off afterwards",
    )?;

    // 2. Works during LowBatteryLockout (parked).
    veh.plant_mut().open_circuit_vbat_mv = 11_800;
    veh.tick(1_000).await;
    veh.tick(1_800_000).await;
    check(veh.battery().start_locked_out(), "start locked out")?;
    let out = send_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::TrunkRelease,
    )
    .await?;
    check(
        out == CommandOutcome::Confirmed,
        "trunk allowed in the lockout",
    )?;
    veh.tick(2_500).await;
    check(veh.plant().trunk_popped_count == 2, "trunk opened again")?;

    // 3. Refused with NotParked while driving on the key
    veh.plant_mut().open_circuit_vbat_mv = 12_600;
    key_drive(&mut veh).await?;
    veh.plant_mut().speed_kmh = 25;
    veh.tick(1_000).await;
    let out = send_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::TrunkRelease,
    )
    .await?;
    check(
        out == CommandOutcome::Refused(RefusalReason::NotParked),
        "NotParked while driving",
    )?;
    check(veh.plant().trunk_popped_count == 2, "no extra trunk pops")?;

    relay.shutdown().await;
    Ok("Trunk release: one 500 ms TRUNK press opens it, works in LowBatteryLockout, NotParked while driving".into())
}

async fn scenario_15_low_fuel_interlock_cutoff_and_range() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // 0. Fresh install, no fuel reading ever: reported as unknown, Start refused with FuelUnknown.
    veh.controller.car.state.can = VehicleCanState::with_config(*veh.can().config());
    let snap = veh.snapshot();
    check(
        snap.fuel_pct_x2 == UNKNOWN_FUEL_PCT_X2,
        "unknown fuel sent as 0xFF",
    )?;
    check(snap.fuel_age_min == u16::MAX, "unknown fuel age")?;
    let res = run_signed_command(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Start { run_s: 900 },
    )
    .await;
    assert!(matches!(
        res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Refused(RefusalReason::FuelUnknown),
            ..
        }
    ));
    assert_eq!(veh.sup().state(), IgnitionState::Parked);

    // 1. Cached 8.0% fuel (16 in 0.5% units < 20 = 10.0% threshold) -> Start refused with LowFuelLockout.
    let now_ms = veh.now_ms();
    veh.controller
        .car
        .state
        .can
        .restore_cached_fuel(16, Some(now_ms));
    let res = run_signed_command(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Start { run_s: 900 },
    )
    .await;
    assert!(matches!(
        res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Refused(RefusalReason::LowFuelLockout),
            ..
        }
    ));
    assert_eq!(veh.sup().state(), IgnitionState::Parked);

    // 2. Refuel to 50.0% (100 in 0.5% units) -> estimated km to E (~327 km) with RANGE_ESTIMATED flag.
    let now_ms = veh.now_ms();
    veh.controller
        .car
        .state
        .can
        .restore_cached_fuel(100, Some(now_ms));
    veh.plant_mut().fuel_raw_u8 = 128; // ~50%
    let snap = veh.snapshot();
    assert_ne!(snap.flags & ValidityFlags::RANGE_ESTIMATED, 0);
    assert!(
        (300..=350).contains(&snap.range_km),
        "expected ~327 km estimated range, got {}",
        snap.range_km
    );

    // 3. Remote start succeeds, then live fuel drops to 7.5% -> immediate LowFuelCutoff.
    veh.tick(5_000).await;
    let res = run_signed_command(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Start { run_s: 900 },
    )
    .await;
    assert!(matches!(
        res,
        RelayCommandResult::Completed {
            outcome: CommandOutcome::Confirmed,
            ..
        }
    ));
    wait_for(&mut veh, 40_000, "RemoteRunning", is_remote_running).await?;

    // Drop tank below 10% and advance UDS fuel poll intervals until EMA crosses < 10% -> LowFuelCutoff.
    veh.plant_mut().fuel_raw_u8 = 10; // ~3.9%
    let mut cutoff_alert = None;
    for _ in 0..10 {
        let alerts = tick_alerts(&mut veh, 61_000).await;
        if alerts.contains(&AlertEvent::Fault(FaultCode::LowFuelCutoff)) {
            cutoff_alert = Some(AlertEvent::Fault(FaultCode::LowFuelCutoff));
            break;
        }
    }
    assert_eq!(
        cutoff_alert,
        Some(AlertEvent::Fault(FaultCode::LowFuelCutoff))
    );
    assert_eq!(veh.plant().outputs, OutputMask::NONE);
    wait_for(&mut veh, 5_000, "Parked", is_parked).await?;

    relay.shutdown().await;
    Ok("Fuel unknown refused (FuelUnknown, 0xFF), low-fuel interlock (8% refused), live LowFuelCutoff during RemoteRunning, estimated km-to-E".into())
}

async fn scenario_17_doors_and_odometer() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // 1. Drive on the key: the odometer advances, and the live 4-door + sedan trunk ajar
    //    bitmask on MS-CAN 0x3B1 is decoded (CAN is up because the alternator charges).
    let start_odo = veh.plant().odometer_km();
    key_drive(&mut veh).await?;
    let mask = DoorMask::DRIVER | DoorMask::REAR_RIGHT | DoorMask::TRUNK_AJAR;
    veh.plant_mut().set_doors(mask);
    veh.tick(200).await;
    check(veh.snapshot().doors_ajar_mask == mask, "door mask decoded")?;
    veh.plant_mut().set_doors(0);
    // 72 km/h = 20 m/s -> 110 s = 2.2 km. The odometer is a cluster reply every 5 s, so the
    // last reading before parking can trail the car by up to 100 m.
    veh.plant_mut().speed_kmh = 72;
    veh.tick(110_000).await;
    assert!(veh.sup().state().is_driving_key());
    // Lock and unlock are accepted in every state, driving included (the old AlreadyDriving
    // refusal is gone): they are presses of the fob's buttons, queued and pressed in order.
    for cmd in [Command::Lock, Command::Unlock] {
        let res = run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, cmd).await;
        check(
            matches!(
                res,
                RelayCommandResult::Completed {
                    outcome: CommandOutcome::Confirmed,
                    ..
                }
            ),
            "lock/unlock accepted while driving",
        )?;
    }
    wait_fob_idle(&mut veh, 5_000).await?;
    check(
        veh.plant().presses_of(FobButton::Lock) == 1
            && veh.plant().presses_of(FobButton::Unlock) == 2,
        "one lock press and two unlock presses made while driving",
    )?;

    // Park and capture post-drive odometer & parked GNSS fix.
    veh.plant_mut().gear_park = true;
    key_off_and_park(&mut veh).await?;
    veh.tick(20_000).await;
    let post_drive_snap = veh.snapshot();
    assert!(
        post_drive_snap.odometer_km >= start_odo + 2,
        "odometer must advance after drive: start={start_odo}, post={}",
        post_drive_snap.odometer_km
    );

    // 2. The car starts rolling, out of Park, during a remote run: the module KILLs, exactly
    //    as for the brake. No key drive is detected, so the engine dying ends in the abort
    //    alert.
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    veh.plant_mut().speed_kmh = 15;
    wait_for(&mut veh, 2_000, "KILL when it rolls", is_handing_off).await?;
    assert_eq!(veh.plant().outputs, OutputMask::NONE);
    veh.plant_mut().speed_kmh = 0;
    let alerts = tick_alerts(&mut veh, 3_500).await;
    check(
        alerts.contains(&AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort)),
        "abort alert after the KILL",
    )?;
    assert!(is_parked(&veh));
    veh.tick(1_000).await;

    relay.shutdown().await;
    Ok("4-door+trunk ajar mask, post-drive odometer capture, KILL when the car rolls during a session".into())
}

async fn scenario_18_secure_local_mac_ble_ota() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, ota_sk) = setup_harness(AMPLE_TTL).await;
    let device_pub = x25519_public_from_secret(&DEVICE_PRIV);
    let attacker_priv = [0x66u8; 32];

    // 1. BLE is OFF by default when parked.
    assert!(!veh.ble_window_open());

    // 2. Brake presses with the engine off arm nothing.
    for _ in 0..5 {
        veh.plant_mut().brake_pressed = true;
        veh.tick(200).await;
        veh.plant_mut().brake_pressed = false;
        veh.tick(200).await;
    }
    let open = veh.ble_window_open();
    assert!(
        !open,
        "brake presses while parked must not open the BLE OTA window"
    );
    assert!(!veh.radio().is_enabled());

    // 2b. The brake-press gesture is gone: five presses on the key drive, then engine off,
    // open nothing. Only the signed EnableBleOta command opens the window.
    key_drive(&mut veh).await?;
    for _ in 0..5 {
        veh.plant_mut().brake_pressed = true;
        veh.tick(200).await;
        veh.plant_mut().brake_pressed = false;
        veh.tick(200).await;
    }
    let open = veh.ble_window_open();
    assert!(!open, "not open while the engine runs");
    key_off_and_park(&mut veh).await?;
    let open = veh.ble_window_open();
    assert!(
        !open,
        "five brake presses in a key drive open nothing: only EnableBleOta does"
    );
    // The module needs evidence the car stands still: let the bus go quiet first.
    let_car_sleep(&mut veh).await;
    // The battery has recovered enough for an update, not enough to end the start lockout.
    veh.plant_mut().open_circuit_vbat_mv = 11_800;
    veh.tick(1_900_000).await;
    veh.plant_mut().open_circuit_vbat_mv = 12_300;
    veh.tick(60_000).await;
    check(
        veh.battery().tier() == BatteryTier::CriticalBatteryLockout,
        "start lockout",
    )?;
    open_ble_window(&relay, &mut veh, &ios_sk).await?;

    // The window stays open: the parked listens show a quiet bus.
    for _ in 0..200 {
        veh.tick(1_000).await;
        check(veh.ble_window_open(), "window stays open on a low battery")?;
        assert!(veh.radio().is_enabled());
    }

    // 2c. The owner opens a door to sit in the car with the laptop, which wakes the bus: the
    // window waits and opens again once the bus is quiet.
    veh.plant_mut().set_doors(1);
    let mut paused = false;
    for _ in 0..60 {
        veh.tick(1_000).await;
        paused |= !veh.ble_window_open();
    }
    check(paused, "window closed while the bus was awake")?;
    check(veh.ble_window_open(), "window open again on the quiet bus")?;

    // 3. Unauthenticated attacker BLE HandshakeInit is rejected.
    let mut attacker = veh.radio().connect(DEFAULT_ATT_MTU);
    let (bad_init, _) = initiator_start(attacker_priv, [0x44u8; 32], device_pub).unwrap();
    let mut init_buf = [0u8; HandshakeInit::WIRE_LEN];
    bad_init.encode(&mut init_buf).unwrap();
    let mut fragger = BleFragmenter::new(&init_buf, 0, DEFAULT_BLE_ATT_PAYLOAD).unwrap();
    let mut frag = [0u8; DEFAULT_BLE_ATT_PAYLOAD];
    while let Some(n) = fragger.next_fragment(&mut frag) {
        attacker.write_tx(&frag[..n]).await.unwrap();
    }
    veh.tick(10).await;
    assert!(
        !veh.controller.updates().bluetooth().is_connected(),
        "attacker with unknown X25519 key must be rejected"
    );
    veh.radio().drop_link();

    // 4. Real rstart_ble_ota::BleOtaClient::push_firmware streams Ed25519-signed firmware over
    //    180 B fragmented GATT, and nothing of it over the mobile network.
    let firmware_image: Vec<u8> = (0..1_200usize)
        .map(|i| ((i * 31 + 7) & 0xFF) as u8)
        .collect();
    let fw_version = 2u32;
    let mut last_progress = (0usize, 0usize);
    let mut mac = veh.radio().connect(DEFAULT_ATT_MTU);
    let update = FirmwarePush {
        device_id: veh.device_id,
        client_x25519_priv: MAC_PRIV,
        device_x25519_pub: device_pub,
        ios_ed25519_priv: ios_sk.to_bytes(),
        ota_ed25519_priv: ota_sk.to_bytes(),
        monotonic_counter: veh.controller.saves().state().cmd_counter + 1,
        firmware_version: fw_version,
        image: &firmware_image,
        att_mtu: DEFAULT_BLE_ATT_PAYLOAD,
    };
    let push = BleOtaClient::push_firmware(&mut mac, &update, |sent, total| {
        last_progress = (sent, total);
    });
    // Runs until the Mac's push completes on the device's OtaCompleted alert.
    let pushed = tick_during_push(&mut veh, push).await;
    pushed.map_err(|e| format!("BleOtaClient failed: {e}"))?;

    assert_eq!(last_progress, (firmware_image.len(), firmware_image.len()));
    // The module restarts with the image, which closes the window.
    wait_for(&mut veh, 10_000, "the new image", |v| {
        v.version() == fw_version
    })
    .await?;
    assert_eq!(veh.slots().borrow().buf, firmware_image);
    assert!(!veh.radio().is_enabled());
    let over_the_network = |(_, p): &(u64, Packet)| matches!(p, Packet::OtaChunkReq(_));
    assert!(!veh.net.sent.borrow().iter().any(over_the_network));

    // 5. BLE auto-closes on 5-minute timeout.
    open_ble_window(&relay, &mut veh, &ios_sk).await?;
    let _mac = veh.radio().connect(DEFAULT_ATT_MTU);
    assert!(veh.ble_window_open());
    veh.skip_ms(301_000);
    veh.tick(10).await;
    assert!(!veh.ble_window_open());
    assert!(!veh.radio().is_enabled());
    assert!(!veh.controller.updates().bluetooth().is_connected());

    relay.shutdown().await;
    Ok("Secure local Mac BLE OTA: OFF when parked, brake taps do not arm, app command arms, attacker rejected, BleOtaClient 180B GATT transfer (0 cellular bytes), OtaManager verified & staged, auto-close on timeout".into())
}

/// An ATT MTU whose fragments are [`DEFAULT_BLE_ATT_PAYLOAD`] long.
const DEFAULT_ATT_MTU: u16 = DEFAULT_BLE_ATT_PAYLOAD as u16 + 3;

/// Runs the car until the Mac's `push` is over.
async fn tick_during_push(
    veh: &mut SimVehicle,
    push: impl Future<Output = Result<(), String>>,
) -> Result<(), String> {
    let mut push = pin!(push);
    loop {
        veh.tick(10).await;
        tokio::select! {
            biased;
            pushed = &mut push => return pushed,
            () = yield_now() => {}
        }
    }
}

fn image_of(version: u32) -> Vec<u8> {
    (0..3_000usize)
        .map(|i| ((i * 13 + version as usize * 7) & 0xFF) as u8)
        .collect()
}

/// The owner's Mac updates the module to `version` with the real `BleOtaClient`, over a new
/// connection with `att_mtu`. The link drops once the Mac has served `drop_after` bytes.
async fn update_from_mac(
    veh: &mut SimVehicle,
    ios_sk: &SigningKey,
    ota_sk: &SigningKey,
    version: u32,
    att_mtu: u16,
    drop_after: Option<usize>,
) -> (SimMac, Result<(), String>) {
    let radio = veh.radio().clone();
    let mut mac = radio.connect(att_mtu);
    let image = image_of(version);
    let update = FirmwarePush {
        device_id: veh.device_id,
        client_x25519_priv: MAC_PRIV,
        device_x25519_pub: x25519_public_from_secret(&DEVICE_PRIV),
        ios_ed25519_priv: ios_sk.to_bytes(),
        ota_ed25519_priv: ota_sk.to_bytes(),
        monotonic_counter: veh.controller.saves().state().cmd_counter + 1,
        firmware_version: version,
        image: &image,
        att_mtu: usize::from(att_mtu) - 3,
    };
    let push = BleOtaClient::push_firmware(&mut mac, &update, |sent, _| {
        if drop_after.is_some_and(|limit| sent >= limit) {
            radio.drop_link();
        }
    });
    let pushed = tick_during_push(veh, push).await;
    (mac, pushed)
}

/// Opens the update window with the app command, once the car sleeps.
async fn open_ble_window(
    relay: &RelayHandle,
    veh: &mut SimVehicle,
    ios_sk: &SigningKey,
) -> Result<(), String> {
    let_car_sleep(veh).await;
    let mut counter = veh.controller.saves().state().cmd_counter;
    let out = send_outcome(relay, veh, ios_sk, &mut counter, Command::EnableBleOta).await?;
    check(out == CommandOutcome::Confirmed, "EnableBleOta accepted")?;
    veh.tick(10).await;
    check(veh.ble_window_open(), "window open")
}

async fn scenario_65_ble_mtu_and_reconnect() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, ota_sk) = setup_harness(AMPLE_TTL).await;

    let max_payload = |veh: &SimVehicle| veh.controller.updates().bluetooth().max_att_payload();

    // 1. Small MTU (100): fragments are 97 bytes each way.
    // 2. Large MTU (247): fragments are 244 bytes.
    for (mtu, version) in [(100u16, 2u32), (247, 3)] {
        open_ble_window(&relay, &mut veh, &ios_sk).await?;
        assert_eq!(max_payload(&veh), DEFAULT_BLE_ATT_PAYLOAD);
        let (mac, pushed) = update_from_mac(&mut veh, &ios_sk, &ota_sk, version, mtu, None).await;
        pushed.map_err(|e| format!("BleOtaClient failed: {e}"))?;
        let payload = usize::from(mtu) - 3;
        assert_eq!(mac.max_write, payload, "Mac writes fill the MTU");
        assert!(mac.max_notify <= payload, "device notifies fit the MTU");
        wait_for(&mut veh, 10_000, "the new image", |v| {
            v.version() == version
        })
        .await?;
        assert_eq!(veh.slots().borrow().buf, image_of(version));
    }

    // 3. Drop mid-transfer: the device aborts (slot not staged), then the Mac reconnects
    //    and a full push completes and verifies.
    open_ble_window(&relay, &mut veh, &ios_sk).await?;
    let (_, pushed) = update_from_mac(&mut veh, &ios_sk, &ota_sk, 4, 185, Some(1_024)).await;
    assert!(pushed.is_err(), "the Mac sees the link drop");
    assert_eq!(max_payload(&veh), 182, "the MTU of this connection");
    assert!(matches!(
        veh.ota_state(),
        OtaState::Receiving { version: 4, .. }
    ));
    veh.tick(10).await;
    assert!(!veh.controller.updates().bluetooth().is_connected());
    assert_eq!(veh.ota_state(), OtaState::Idle);
    assert!(
        !veh.slots().borrow().staged,
        "a half-written slot is never staged"
    );
    assert_eq!(max_payload(&veh), DEFAULT_BLE_ATT_PAYLOAD);

    let (mac, pushed) = update_from_mac(&mut veh, &ios_sk, &ota_sk, 4, 247, None).await;
    pushed.map_err(|e| format!("BleOtaClient failed: {e}"))?;
    assert_eq!(mac.max_write, 244);
    wait_for(&mut veh, 10_000, "the new image", |v| v.version() == 4).await?;
    assert_eq!(veh.slots().borrow().buf, image_of(4));

    relay.shutdown().await;
    Ok("BLE MTU and reconnect: MTU 100 -> 97 B and MTU 247 -> 244 B fragments both stage; link drop mid-transfer aborts the OTA (slot not staged), reconnect handshakes again and a full push verifies".into())
}

// ---------------------------------------------------------------------------------------
// Scenarios 19-24: run duration/extend, trunk gating, park event, trips, refuel, cabin.
// ---------------------------------------------------------------------------------------

/// Extracts the outcome and snapshot from a completed relay command.
fn completed(res: RelayCommandResult) -> Result<(CommandOutcome, TelemetrySnapshot), String> {
    match res {
        RelayCommandResult::Completed { outcome, snapshot } => Ok((outcome, snapshot)),
        RelayCommandResult::TimeoutUnknown => Err("command timed out".into()),
    }
}

/// Sends `command` and returns just the outcome.
async fn send_outcome(
    relay: &RelayHandle,
    veh: &mut SimVehicle,
    ios_sk: &SigningKey,
    counter: &mut u64,
    command: Command,
) -> Result<CommandOutcome, String> {
    Ok(completed(run_signed_command(relay, veh, ios_sk, counter, command).await)?.0)
}

/// Starts a remote run and advances through the whole start sequence until `RemoteRunning`
/// (about 12 s of simulated time).
async fn start_and_run(
    relay: &RelayHandle,
    veh: &mut SimVehicle,
    ios_sk: &SigningKey,
    counter: &mut u64,
    run_s: u16,
) -> Result<(), String> {
    let out = send_outcome(relay, veh, ios_sk, counter, Command::Start { run_s }).await?;
    if out != CommandOutcome::Confirmed {
        return Err(format!("start refused: {out:?}"));
    }
    wait_for(veh, 40_000, "RemoteRunning", is_remote_running).await
}

fn check(cond: bool, msg: &str) -> Result<(), String> {
    if cond {
        Ok(())
    } else {
        Err(msg.to_string())
    }
}

fn remaining_s(snap: &TelemetrySnapshot) -> Result<u16, String> {
    match snap.vehicle_state {
        rstart_proto::VehicleState::RemoteRunning { remaining_s } => Ok(remaining_s),
        other => Err(format!("expected RemoteRunning, got {other:?}")),
    }
}

/// The snapshot the relay shows the app.
async fn relay_snapshot(
    relay: &RelayHandle,
    veh: &SimVehicle,
) -> Result<TelemetrySnapshot, String> {
    tokio::time::sleep(Duration::from_millis(10)).await;
    let shadow = relay.shadow_state(veh.device_id).await.ok_or("no shadow")?;
    shadow.latest_snapshot.ok_or("no snapshot".into())
}

async fn scenario_19_run_duration_and_extend() -> Result<String, String> {
    let (relay, notifier, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // Extend while parked -> refused.
    let out = send_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::ExtendRun { add_s: 300 },
    )
    .await?;
    check(
        out == CommandOutcome::Refused(RefusalReason::NotRunning),
        "extend while parked must be refused",
    )?;

    // Out-of-range run durations are refused with InvalidArgument and never energize relays.
    for bad in [0u16, 59, 1_801] {
        let out = send_outcome(
            &relay,
            &mut veh,
            &ios_sk,
            &mut counter,
            Command::Start { run_s: bad },
        )
        .await?;
        check(
            out == CommandOutcome::Refused(RefusalReason::InvalidArgument),
            "bad run_s must be InvalidArgument",
        )?;
    }
    check(
        veh.plant().outputs == OutputMask::NONE,
        "no relays on refused start",
    )?;

    // 120 s run; the timer starts when the engine is confirmed running, so the remaining time
    // is run_s minus the ~3 s PostCrank phase.
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 120).await?;
    let (out, snap) = completed(
        run_signed_command(
            &relay,
            &mut veh,
            &ios_sk,
            &mut counter,
            Command::RequestStatus,
        )
        .await,
    )?;
    check(out == CommandOutcome::Confirmed, "status")?;
    let rem = remaining_s(&snap)?;
    check(
        (110..=120).contains(&rem),
        "remaining ~117 s for a 120 s run",
    )?;

    // Extend: bad arguments refused, +300 s adds exactly 300 s.
    for bad in [30u16, 1_801] {
        let out = send_outcome(
            &relay,
            &mut veh,
            &ios_sk,
            &mut counter,
            Command::ExtendRun { add_s: bad },
        )
        .await?;
        check(
            out == CommandOutcome::Refused(RefusalReason::InvalidArgument),
            "bad add_s must be InvalidArgument",
        )?;
    }
    let (out, snap) = completed(
        run_signed_command(
            &relay,
            &mut veh,
            &ios_sk,
            &mut counter,
            Command::ExtendRun { add_s: 300 },
        )
        .await,
    )?;
    check(out == CommandOutcome::Confirmed, "extend +300")?;
    let rem2 = remaining_s(&snap)?;
    check(
        (rem2 >= rem + 295) && (rem2 <= rem + 300),
        "extend adds 300 s to remaining",
    )?;

    // +1800 is clamped to the 1800 s total since the first crank.
    let (out, snap) = completed(
        run_signed_command(
            &relay,
            &mut veh,
            &ios_sk,
            &mut counter,
            Command::ExtendRun { add_s: 1_800 },
        )
        .await,
    )?;
    check(out == CommandOutcome::Confirmed, "clamped extend confirmed")?;
    let rem3 = remaining_s(&snap)?;
    check(
        (1_785..=1_797).contains(&rem3),
        "clamped to 1800 s total (remaining ~1797)",
    )?;

    // At the cap -> RunLimitReached.
    let out = send_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::ExtendRun { add_s: 60 },
    )
    .await?;
    check(
        out == CommandOutcome::Refused(RefusalReason::RunLimitReached),
        "extend at cap must be RunLimitReached",
    )?;

    // Still running at ~1700 s, expires at the 1800 s cap with RemoteStartExpired.
    veh.tick(1_700_000).await;
    check(
        matches!(veh.sup().state(), IgnitionState::RemoteRunning { .. }),
        "still running before the cap",
    )?;
    let alerts = tick_alerts(&mut veh, 100_000).await;
    check(
        alerts.contains(&AlertEvent::RemoteStartExpired),
        "RemoteStartExpired at the cap",
    )?;
    check(veh.plant().outputs == OutputMask::NONE, "relays dropped")?;
    tokio::time::sleep(Duration::from_millis(10)).await;
    check(
        notifier
            .snapshot()
            .await
            .iter()
            .any(|(_, a, _)| *a == AlertEvent::RemoteStartExpired),
        "relay saw RemoteStartExpired",
    )?;

    relay.shutdown().await;
    Ok("Start{run_s} 60..=1800 validated (InvalidArgument), ExtendRun adds time, clamps to 1800 s total, RunLimitReached at cap, expiry at cap".into())
}

async fn scenario_20_trunk_gating() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    let trunk = Command::TrunkRelease;

    // 1. Parked (CAN asleep, so no gear information): speed unknown but the bus is quiet -> allowed.
    veh.tick(10_000).await;
    check(is_parked(&veh), "parked")?;
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, trunk).await?;
    check(out == CommandOutcome::Confirmed, "parked trunk allowed")?;
    veh.tick(2_500).await;
    check(veh.plant().trunk_popped_count == 1, "trunk popped once")?;
    let_car_sleep(&mut veh).await;

    // 2. RemoteRunning in Park -> NotParked now (trunk is engine-off only; it was allowed
    // before the fob rework).
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    veh.tick(500).await;
    check(
        veh.can().gear_is_park() == Some(true),
        "gear frame decoded as Park",
    )?;
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, trunk).await?;
    check(
        out == CommandOutcome::Refused(RefusalReason::NotParked),
        "RemoteRunning in Park must refuse",
    )?;

    // 3. The driver turns the key to RUN and shifts out of Park. The brake wire is broken, so
    // the gear alone is the takeover: KILL -> NotParked.
    veh.plant_mut().key_run = true;
    veh.plant_mut().gear_park = false;
    wait_for(&mut veh, 500, "KILL on the gear", is_handing_off).await?;
    check(veh.plant().outputs == OutputMask::NONE, "every output off")?;
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, trunk).await?;
    check(
        out == CommandOutcome::Refused(RefusalReason::NotParked),
        "after the KILL, in D, must refuse",
    )?;

    // 4. The engine goes on running on the key -> DrivingKey, no alert -> NotParked.
    wait_for(&mut veh, 6_000, "DrivingKey", |v| {
        v.sup().state().is_driving_key()
    })
    .await?;
    let aborted = AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort);
    check(
        !veh.alert_log().contains(&aborted),
        "a key takeover is not an abort",
    )?;
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, trunk).await?;
    check(
        out == CommandOutcome::Refused(RefusalReason::NotParked),
        "DrivingKey must refuse",
    )?;

    // 5. Moving -> NotParked.
    veh.plant_mut().speed_kmh = 20;
    veh.tick(1_000).await;
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, trunk).await?;
    check(
        out == CommandOutcome::Refused(RefusalReason::NotParked),
        "moving must refuse",
    )?;
    check(veh.plant().trunk_popped_count == 1, "no extra trunk pops")?;

    relay.shutdown().await;
    Ok("Trunk only when parked with the engine off; NotParked for RemoteRunning (even in Park), DrivingKey, moving; shifting out of Park ends the run like a key takeover".into())
}

async fn scenario_21_park_event() -> Result<String, String> {
    let (relay, notifier, mut veh, _ios_sk, _) = setup_harness(AMPLE_TTL).await;

    // Drive 1 (gear path): key on, drive, stop and shift to Park -> exactly one Parked alert.
    key_drive(&mut veh).await?;
    veh.plant_mut().speed_kmh = 50;
    for _ in 0..10 {
        veh.tick(1_000).await;
    }
    // The driver brakes to a stop (a stop with no brake press is a brake sense fault).
    veh.plant_mut().brake_pressed = true;
    veh.tick(500).await;
    veh.plant_mut().speed_kmh = 0;
    veh.tick(500).await;
    veh.plant_mut().brake_pressed = false;
    // Stopped in D (gear not Park): no event yet.
    let mut parked_alerts = 0;
    for _ in 0..3 {
        if matches!(veh.tick(1_000).await, Some(AlertEvent::Parked { .. })) {
            parked_alerts += 1;
        }
    }
    check(parked_alerts == 0, "no park event while still in D")?;
    // Shift to Park.
    veh.plant_mut().gear_park = true;
    let alert = veh.tick(1_000).await;
    match alert {
        Some(AlertEvent::Parked {
            source: ParkSource::GearPark,
            last_fix: None,
            fuel_pct_x2,
            odometer_km,
        }) => {
            check(fuel_pct_x2 != 0xFF, "fuel known in park event")?;
            check(odometer_km >= 142_500, "odometer reported")?;
        }
        other => return Err(format!("expected GearPark event, got {other:?}")),
    }
    // Idle in Park, then key-off: still exactly one event for this drive.
    for _ in 0..5 {
        if matches!(veh.tick(1_000).await, Some(AlertEvent::Parked { .. })) {
            return Err("duplicate park event while idling in Park".into());
        }
    }
    key_off(&mut veh);
    if !tick_alerts(&mut veh, 6_000)
        .await
        .iter()
        .all(|a| !matches!(a, AlertEvent::Parked { .. }))
    {
        return Err("key-off after gear park must not emit a second event".into());
    }
    veh.tick(20_000).await;

    // Drive 2 (key-off fallback): gear never returns to Park before key-off.
    key_drive(&mut veh).await?;
    veh.plant_mut().speed_kmh = 40;
    for _ in 0..5 {
        veh.tick(1_000).await;
    }
    veh.plant_mut().brake_pressed = true;
    veh.tick(500).await;
    veh.plant_mut().speed_kmh = 0;
    veh.plant_mut().gear_park = false; // stopped in D / N, engine then switched off
    veh.tick(500).await;
    veh.plant_mut().brake_pressed = false;
    veh.tick(1_000).await;
    key_off(&mut veh);
    let alerts = tick_alerts(&mut veh, 6_000).await;
    check(
        alerts.iter().any(|a| {
            matches!(
                a,
                AlertEvent::Parked {
                    source: ParkSource::KeyOff,
                    ..
                }
            )
        }),
        "key-off fallback emits Parked{KeyOff}",
    )?;
    for _ in 0..3 {
        if matches!(veh.tick(1_000).await, Some(AlertEvent::Parked { .. })) {
            return Err("duplicate key-off park event".into());
        }
    }
    veh.plant_mut().gear_park = true;

    // The relay received both as alerts (acked, deduplicated, forwarded to the notifier).
    tokio::time::sleep(Duration::from_millis(30)).await;
    veh.take_answers().await;
    let parked: Vec<_> = notifier
        .snapshot()
        .await
        .into_iter()
        .filter_map(|(_, a, _)| match a {
            AlertEvent::Parked { source, .. } => Some(source),
            _ => None,
        })
        .collect();
    check(
        parked == vec![ParkSource::GearPark, ParkSource::KeyOff],
        &format!("relay alerts: {parked:?}"),
    )?;
    let shadow = relay.shadow_state(veh.device_id).await.ok_or("no shadow")?;
    check(
        shadow.alerts_received == 2,
        &format!("relay counted 2 alerts: {:?}", veh.alert_log()),
    )?;

    relay.shutdown().await;
    Ok("Parked event once per drive: gear->Park path (speed 0) and key-off fallback, delivered to relay as alerts".into())
}

async fn scenario_22_trip_record_maf_fuel_and_ack() -> Result<String, String> {
    let (relay, _, mut veh, _ios_sk, _) = setup_harness(AMPLE_TTL).await;

    // Initial parked fix (becomes the trip start point).
    veh.tick(1_000).await;
    veh.tick(15_000).await;
    check(veh.net.gps_fixes.get() == 1, "initial parked fix")?;
    check(
        veh.controller
            .car
            .state
            .drive
            .trip
            .last_parked_fix()
            .is_some(),
        "tracker knows last parked fix",
    )?;

    // 10-minute drive at 50 km/h (2 s ticks), after 4 s idle.
    key_drive(&mut veh).await?;
    let truth0 = veh.plant().true_fuel_used_ml;
    let odo0 = veh.plant().odometer_km();
    veh.tick(4_000).await;
    veh.plant_mut().speed_kmh = 50;
    for _ in 0..300 {
        veh.tick(2_000).await;
    }
    check(veh.can().maf_x100.is_some(), "MAF polled and decoded")?;
    let truth_ml = veh.plant().true_fuel_used_ml - truth0;

    // Park 2 km away under cellular blackout: record is finalized but cannot upload yet.
    veh.net.blackout.set(true);
    let home = veh.net.gps_pos.get();
    veh.net.gps_pos.set(GnssFix {
        lat_e7: home.lat_e7 + 180_000,
        ..home
    });
    key_off(&mut veh);
    veh.tick(5_000).await;
    check(
        veh.controller.car.state.drive.trip.is_awaiting_fix(),
        "waiting for parked fix",
    )?;
    // The Parked alert may keep the modem for the relay for a while.
    let is_queued = |veh: &SimVehicle| veh.controller.car.state.trips.len() == 1;
    wait_for(&mut veh, 120_000, "the trip in the queue", is_queued).await?;
    check(
        relay.trips(veh.device_id).await.is_empty(),
        "relay has no trip yet",
    )?;
    check(
        veh.sec_store().load_trips().await.map(|q| q.len()) == Ok(1),
        "queue persisted",
    )?;

    // Link restored: the queued record is pushed, relay acks, record removed.
    veh.net.blackout.set(false);
    wait_for(&mut veh, 120_000, "TripAck", |v| {
        v.controller.car.state.trips.is_empty()
    })
    .await?;
    check(
        veh.sec_store().load_trips().await.map(|q| q.len()) == Ok(0),
        "persisted queue cleared by ack",
    )?;

    let trips = relay.trips(veh.device_id).await;
    check(trips.len() == 1, "relay stored one trip")?;
    let t = trips[0];
    check(t.fuel_method == FuelMethod::Maf, "fuel method MAF")?;
    let err = (f64::from(t.fuel_used_ml) - truth_ml).abs() / truth_ml;
    check(
        err < 0.03,
        &format!("MAF fuel {} ml vs truth {truth_ml:.0} ml", t.fuel_used_ml),
    )?;
    check((600..=612).contains(&t.duration_s), "duration ~604 s")?;
    check(t.max_speed_kmh == 50, "max speed")?;
    check(
        t.odo_end_km >= t.odo_start_km && t.odo_end_km - t.odo_start_km <= 10,
        "odometer delta ~8 km",
    )?;
    check(
        t.odo_start_km == odo0 && t.odo_end_km - t.odo_start_km >= 7,
        &format!("odometer start/end captured: {t:?} odo0={odo0}"),
    )?;
    check(
        t.start_fix.is_some() && t.end_fix.is_some(),
        "start/end fixes",
    )?;
    check(
        t.distance_quality == rstart_proto::DistanceQuality::Odometer
            && (8_100..=8_400).contains(&t.distance_m),
        "driven distance ~8 km (odometer delta)",
    )?;
    check(t.start_unix >= WALL_UNIX, "wall-clock start")?;
    check(t.end_unix > t.start_unix, "end after start")?;
    check(
        t.fuel_start_pct_x2 != 0xFF && t.fuel_end_pct_x2 != 0xFF,
        "fuel levels",
    )?;
    check(
        veh.sec_store().load().await.map(|s| s.next_trip_id) == Ok(1),
        "next_trip_id persisted",
    )?;

    relay.shutdown().await;
    Ok(format!(
        "Trip record: MAF fuel {} ml (truth {:.0} ml), fixes, odo, queued during blackout and removed only on TripAck",
        t.fuel_used_ml, truth_ml
    ))
}

async fn scenario_23_refuel_detection() -> Result<String, String> {
    let (relay, notifier, mut veh, _ios_sk, _) = setup_harness(AMPLE_TTL).await;

    // Parked fix first so the refuel carries a location.
    veh.plant_mut().fuel_raw_u8 = 100;
    veh.tick(1_000).await;
    veh.tick(15_000).await;

    // Drive 1 at ~39% fuel: baseline only, no refuel.
    key_drive(&mut veh).await?;
    veh.plant_mut().speed_kmh = 50;
    let mut refuels = 0u32;
    for _ in 0..25 {
        if matches!(
            veh.tick(2_000).await,
            Some(AlertEvent::RefuelDetected { .. })
        ) {
            refuels += 1;
        }
    }
    check(refuels == 0, "first drive establishes the baseline only")?;
    key_off_and_park(&mut veh).await?;
    veh.tick(90_000).await; // parked, CAN idle off, fuel poll interval elapsed
    let baseline = veh
        .controller
        .car
        .state
        .drive
        .refuel
        .prev_end_x2()
        .ok_or("no baseline")?;
    check(
        (76..=78).contains(&baseline),
        "baseline ~39% (78 half-percent)",
    )?;
    check(
        veh.sec_store()
            .load()
            .await
            .map(|s| s.prev_end_fuel_pct_x2.is_some())
            == Ok(true),
        "end-of-drive fuel persisted",
    )?;

    // Fill up 40% of the tank, then drive again.
    veh.plant_mut().refuel(40);
    key_drive(&mut veh).await?;
    veh.plant_mut().speed_kmh = 50;
    let mut detected = None;
    for _ in 0..25 {
        if let Some(AlertEvent::RefuelDetected {
            pct_before_x2,
            pct_after_x2,
            location,
        }) = veh.tick(2_000).await
        {
            detected = Some((pct_before_x2, pct_after_x2, location));
        }
    }
    let Some((before, after, location)) = detected else {
        return Err("refuel not detected".into());
    };
    check((76..=78).contains(&before), "pct_before ~78")?;
    check((156..=158).contains(&after), "pct_after ~158")?;
    check(location.is_some(), "refuel carries last parked fix")?;
    key_off_and_park(&mut veh).await?;
    veh.tick(90_000).await;

    // Drive 3 without refuelling: no new alert.
    key_drive(&mut veh).await?;
    veh.plant_mut().speed_kmh = 50;
    for _ in 0..25 {
        if matches!(
            veh.tick(2_000).await,
            Some(AlertEvent::RefuelDetected { .. })
        ) {
            return Err("spurious refuel on a drive without fill-up".into());
        }
    }

    tokio::time::sleep(Duration::from_millis(30)).await;
    veh.take_answers().await;
    let n = notifier
        .snapshot()
        .await
        .iter()
        .filter(|(_, a, _)| matches!(a, AlertEvent::RefuelDetected { .. }))
        .count();
    check(n == 1, "relay recorded exactly one RefuelDetected")?;

    relay.shutdown().await;
    Ok(format!(
        "Refuel detected at next start: {:.1}% -> {:.1}% (>= 10 points), once, with parked location",
        f32::from(before) / 2.0,
        f32::from(after) / 2.0
    ))
}

async fn scenario_24_cabin_telemetry() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // Cold morning: parked cabin at ambient, reported with CABIN_VALID.
    veh.plant_mut().ambient_temp_c = -20;
    veh.plant_mut().coolant_c = -20.0;
    veh.plant_mut().cabin_temp_c = -20.0;
    let now_ms = veh.now_ms();
    veh.controller
        .car
        .state
        .can
        .restore_cached_fuel(140, Some(now_ms));
    // The time from one reading of a parked car's sensor to the next.
    veh.tick(CABIN_PARKED_INTERVAL_MS + 1_000).await;
    let (_, snap) = completed(
        run_signed_command(
            &relay,
            &mut veh,
            &ios_sk,
            &mut counter,
            Command::RequestStatus,
        )
        .await,
    )?;
    check(
        snap.flags2 & ValidityFlags2::CABIN_VALID != 0,
        "cabin valid flag",
    )?;
    check(snap.cabin_c_x10 == -200, "cabin -20.0 C")?;

    // Remote run warms the cabin; WarmupReady fires exactly once as coolant crosses 55 C.
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    let mut warmups = 0u32;
    for _ in 0..25 {
        warmups += tick_alerts(&mut veh, 15_000)
            .await
            .iter()
            .filter(|a| matches!(a, AlertEvent::WarmupReady { .. }))
            .count() as u32;
    }
    check(warmups == 1, "WarmupReady exactly once")?;
    let (_, snap) = completed(
        run_signed_command(
            &relay,
            &mut veh,
            &ios_sk,
            &mut counter,
            Command::RequestStatus,
        )
        .await,
    )?;
    check(
        snap.flags2 & ValidityFlags2::CABIN_VALID != 0,
        "valid while running",
    )?;
    check(
        snap.cabin_c_x10 > -100,
        "cabin warmed above -10 C at the relay",
    )?;

    // Sensor failure -> unknown sentinels, flag cleared.
    veh.plant_mut().cabin_sensor_fail = true;
    // Three reads must fail, and they are 30 s apart while the engine runs.
    veh.tick(100_000).await;
    let (_, snap) = completed(
        run_signed_command(
            &relay,
            &mut veh,
            &ios_sk,
            &mut counter,
            Command::RequestStatus,
        )
        .await,
    )?;
    check(
        snap.flags2 & ValidityFlags2::CABIN_VALID == 0,
        "flag cleared on sensor failure",
    )?;
    check(snap.cabin_c_x10 == UNKNOWN_CABIN_C_X10, "unknown sentinel")?;

    relay.shutdown().await;
    Ok("Cabin temperature in snapshots (flags2 CABIN_VALID) warms during run, unknown sentinel on sensor failure; WarmupReady once".into())
}

async fn scenario_25_can_hold_after_park() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    veh.plant_mut().lock_state = LockState::Unlocked;
    let quiet_ms = veh.can().config().can_quiet_poweroff_ms;
    let awake_ms = veh.plant().config().bus_awake_after_keyoff_ms;

    // Drive, then park and walk away without locking: key-off.
    key_drive(&mut veh).await?;
    veh.tick(3_000).await;
    check(veh.can().can_powered, "CAN powered while driving")?;
    check(
        veh.can().lock_state == LockState::Unlocked,
        "unlocked state seen while driving",
    )?;
    key_off_and_park(&mut veh).await?;

    // CAN stays up while frames keep coming, then through the quiet window after the car goes
    // to sleep: no fixed hold.
    veh.tick(awake_ms / 2).await;
    check(veh.can().can_powered, "CAN powered while the car is awake")?;
    check(
        veh.snapshot().flags2 & ValidityFlags2::LOCK_LIVE != 0,
        "lock state live",
    )?;
    // The bus falls silent about `awake_ms` after key-off. Half-way through the quiet window
    // the rail is still on and the lock state is still live.
    veh.tick(awake_ms + quiet_ms / 2).await;
    check(!veh.plant().bus_awake(), "car asleep")?;
    check(
        veh.can().can_powered,
        "CAN still powered inside the quiet window",
    )?;
    check(
        veh.snapshot().lock_state == LockState::Unlocked,
        "unlocked inside the window",
    )?;

    // Owner locks with the fob inside the quiet window: the bus wakes and the change is seen.
    veh.plant_mut().fob_set_lock(LockState::Locked);
    veh.tick(1_000).await;
    check(
        veh.snapshot().lock_state == LockState::Locked,
        "fob lock after parking is seen",
    )?;
    check(veh.can().lock_age_s(veh.now_ms()) < 5, "lock age fresh")?;

    // The quiet window restarts from the last frame; CAN powers down after it, not before.
    veh.tick(awake_ms + quiet_ms / 2).await;
    check(
        veh.can().can_powered,
        "still powered before the window ends",
    )?;
    veh.tick(quiet_ms).await;
    // From here CAN is off except for the short parked listen every few seconds.
    let sample_ms = veh.can().config().can_parked_sample_ms;
    let every_ms = veh.can().config().can_parked_sample_interval_ms;
    let mut off_seen = false;
    for _ in 0..(2 * every_ms / 1_000) {
        off_seen |= !veh.can().can_powered;
        veh.tick(1_000).await;
    }
    check(off_seen, "CAN off once both buses have been quiet")?;
    check(
        sample_ms < every_ms,
        "parked listen is a small part of the time",
    )?;
    let (_, snap) = completed(
        run_signed_command(
            &relay,
            &mut veh,
            &ios_sk,
            &mut counter,
            Command::RequestStatus,
        )
        .await,
    )?;
    check(
        snap.flags2 & ValidityFlags2::LOCK_LIVE == 0,
        "lock state not live once CAN is off",
    )?;
    check(
        snap.lock_state == LockState::Locked,
        "last-known lock state kept",
    )?;

    // A change made while the car and the CAN boards are asleep: the fob wakes the car's
    // bus, the next parked listen catches a frame, and CAN stays on for the quiet window.
    veh.tick(120_000).await;
    check(!veh.plant().bus_awake(), "car asleep again")?;
    veh.plant_mut().fob_set_lock(LockState::Unlocked);
    veh.tick(every_ms + 2_000).await;
    check(
        veh.can().lock_state == LockState::Unlocked && veh.can().lock_age_s(veh.now_ms()) < 15,
        "fob unlock while asleep is seen by the parked listen",
    )?;
    check(veh.can().can_powered, "CAN kept on while the bus is awake")?;
    veh.tick(awake_ms + quiet_ms + 2 * every_ms).await;
    check(
        veh.snapshot().flags2 & ValidityFlags2::LOCK_LIVE == 0,
        "not live again once the bus has slept",
    )?;

    relay.shutdown().await;
    Ok("Park unlocked: CAN powers off after the quiet window (no frames for 60 s), not a fixed hold; fob lock inside the window seen, lock_state not live after; a fob unlock while asleep is caught by the parked listen".into())
}

// ---------------------------------------------------------------------------------------
// Scenarios 26-37: self-checks, faults and refusals of the new start sequence.
// ---------------------------------------------------------------------------------------

/// Sends a Start and expects it to be accepted.
async fn send_start(
    relay: &RelayHandle,
    veh: &mut SimVehicle,
    ios_sk: &SigningKey,
    counter: &mut u64,
) -> Result<(), String> {
    let out = send_outcome(relay, veh, ios_sk, counter, Command::Start { run_s: 900 }).await?;
    check(
        out == CommandOutcome::Confirmed,
        &format!("start accepted: {out:?}"),
    )
}

/// Sends a Start and expects it to be refused with `reason`.
async fn expect_start_refused(
    relay: &RelayHandle,
    veh: &mut SimVehicle,
    ios_sk: &SigningKey,
    counter: &mut u64,
    reason: RefusalReason,
) -> Result<(), String> {
    let out = send_outcome(relay, veh, ios_sk, counter, Command::Start { run_s: 900 }).await?;
    check(
        out == CommandOutcome::Refused(reason),
        &format!("start must be refused with {reason:?}, got {out:?}"),
    )
}

async fn scenario_26_car_awake_at_start() -> Result<String, String> {
    let (relay, notifier, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // The owner's fob wakes the car just after the start command arrives.
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    veh.plant_mut().wake_bus_for(30_000);

    // The 3 s listen with M off hears HS-CAN frames: the session is abandoned, no fault.
    let alerts = tick_alerts(&mut veh, 3_500).await;
    check(
        alerts.contains(&AlertEvent::Fault(FaultCode::StartAbandonedCarAwake)),
        "StartAbandonedCarAwake",
    )?;
    check(is_parked(&veh), "straight back to Parked (no cooldown)")?;
    check(veh.sup().latched_fault().is_none(), "nothing latched")?;
    check(
        veh.plant().relay_write_count == 0 && veh.plant().kill_count == 0,
        "no relay was ever energised",
    )?;

    // The frames just heard keep an immediate retry out too.
    expect_start_refused(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        RefusalReason::CarAwake,
    )
    .await?;

    // Once the car is asleep the start goes through.
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    tokio::time::sleep(Duration::from_millis(10)).await;
    check(
        notifier
            .snapshot()
            .await
            .iter()
            .any(|(_, a, _)| *a == AlertEvent::Fault(FaultCode::StartAbandonedCarAwake)),
        "relay saw the abandoned start",
    )?;

    relay.shutdown().await;
    Ok("Car awake at start: listen hears HS frames, start abandoned with no fault, relays never energised, CarAwake refusal while frames flow, next start fine".into())
}

async fn scenario_27_welded_run_contact() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // The RUN relay contact is welded: the RUN wire is live as soon as M closes. The module
    // can no longer tell this from a car that woke up: frames in the master listen abandon the
    // start, as CarAwake does, and nothing is saved.
    veh.plant_mut().welded_run = true;
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    let alerts = tick_alerts(&mut veh, 10_000).await;
    check(
        alerts.contains(&AlertEvent::Fault(FaultCode::StartAbandonedCarAwake)),
        "StartAbandonedCarAwake: the car woke with RUN off",
    )?;
    check(veh.sup().latched_fault().is_none(), "nothing latched")?;
    check(veh.plant().outputs == OutputMask::NONE, "KILL: M dropped")?;
    check(
        veh.plant().crank_attempts_seen == 0 && veh.plant().rpm == 0,
        "never cranked",
    )?;
    check(is_parked(&veh), "back to Parked, no cooldown")?;

    // No lasting refusal: a later start is accepted (and abandoned again while the contact
    // stays welded).
    veh.tick(120_000).await;
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    let alerts = tick_alerts(&mut veh, 10_000).await;
    check(
        alerts.contains(&AlertEvent::Fault(FaultCode::StartAbandonedCarAwake)),
        "abandoned again while still welded",
    )?;
    check(veh.sup().latched_fault().is_none(), "still nothing latched")?;

    // After the repair the next start works with no bench command.
    veh.plant_mut().welded_run = false;
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    relay.shutdown().await;
    Ok("Welded RUN contact: HS frame during MasterCheck -> start abandoned (StartAbandonedCarAwake), KILL, nothing latched, later starts accepted".into())
}

async fn scenario_29_start_sense_fault() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // START_SENSE never reads high (open sense path), though the request is made.
    veh.plant_mut().start_sense_dead = true;
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    let alerts = tick_alerts(&mut veh, 25_000).await;
    check(
        alerts.contains(&AlertEvent::Fault(FaultCode::StartSenseFault)),
        "StartSenseFault",
    )?;
    check(
        veh.sup().latched_fault() == Some(FaultCode::StartSenseFault),
        "latched",
    )?;
    check(veh.plant().outputs == OutputMask::NONE, "KILL")?;
    check(veh.plant().rpm == 0, "engine never started")?;
    check(
        veh.plant().crank_attempts_seen <= 1,
        "the request was cut at the sense deadline, no retry",
    )?;
    veh.tick(70_000).await;
    expect_start_refused(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        RefusalReason::FaultLatched,
    )
    .await?;

    relay.shutdown().await;
    Ok("START sense fault: no high reading inside 50-150 ms of the request -> StartSenseFault latched, KILL, no retry".into())
}

async fn scenario_30_stuck_start() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // The START contact is welded: the START wire is live whenever M closes.
    veh.plant_mut().welded_start = true;
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    let mut saw_start_output = false;
    let before = veh.alert_log().len();
    for _ in 0..1_200 {
        veh.tick(10).await;
        saw_start_output |= veh.plant().outputs.contains(OutputMask::START);
    }
    check(
        veh.alert_log()[before..].contains(&AlertEvent::Fault(FaultCode::StartStuck)),
        "StartStuck",
    )?;
    check(
        veh.sup().latched_fault() == Some(FaultCode::StartStuck),
        "latched",
    )?;
    check(!saw_start_output, "the START output was never asserted")?;
    check(veh.plant().outputs == OutputMask::NONE, "KILL")?;
    check(
        veh.plant().crank_attempts_seen == 0 && veh.plant().rpm == 0,
        "the starter never turned (no RUN, no PCM)",
    )?;
    veh.tick(70_000).await;
    expect_start_refused(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        RefusalReason::FaultLatched,
    )
    .await?;

    relay.shutdown().await;
    Ok("Stuck START: START wire high with the output off right after M closes -> StartStuck latched, KILL before any RUN".into())
}

async fn scenario_31_self_test_failure() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    veh.plant_mut().self_test_result = Err(SelfTestFailure::HeartbeatDidNotReset);
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    let alerts = tick_alerts(&mut veh, 2_000).await;
    check(
        alerts.contains(&AlertEvent::Fault(FaultCode::FailSafeSelfTestFailed)),
        "FailSafeSelfTestFailed",
    )?;
    check(
        veh.sup().latched_fault() == Some(FaultCode::FailSafeSelfTestFailed),
        "latched",
    )?;
    check(is_cooldown(&veh), "fault cooldown")?;
    check(
        veh.plant().relay_write_count == 0 && veh.plant().kill_count == 0,
        "no output was ever energised",
    )?;
    check(veh.plant().self_tests_run == 1, "one self-test run")?;

    // Even after the cooldown the latched fault refuses the start.
    veh.tick(65_000).await;
    expect_start_refused(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        RefusalReason::FaultLatched,
    )
    .await?;

    // Repaired: clear and start again.
    veh.plant_mut().self_test_result = Ok(());
    veh.controller.car.state.supervisor.clear_latched_fault();
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    check(veh.plant().self_tests_run == 2, "self-test passed on retry")?;

    relay.shutdown().await;
    Ok("Self-test failure: FailSafeSelfTestFailed latched, cooldown, nothing energised, FaultLatched refusals until cleared".into())
}

async fn scenario_32_no_pid_reply_after_run() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // The PCM never answers: no 0 rpm reply, so no START request, ever.
    veh.plant_mut().pcm_no_reply = true;
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    let before = veh.alert_log().len();
    let mut run_on_ms = 0;
    let saw_start = veh
        .run_until(30_000, |v| {
            run_on_ms += 10 * u64::from(v.plant().outputs.contains(OutputMask::RUN));
            v.plant().outputs.contains(OutputMask::START)
        })
        .await;
    check(!saw_start, "START is never requested without a 0 rpm reply")?;
    check(
        run_on_ms.abs_diff(10_000) <= 50,
        &format!("RUN was on for {run_on_ms} ms"),
    )?;
    check(
        veh.alert_log()[before..].contains(&AlertEvent::Fault(FaultCode::CanBusFault)),
        "CanBusFault after the PCM wake limit",
    )?;
    check(veh.plant().outputs == OutputMask::NONE, "KILL")?;
    check(veh.plant().crank_attempts_seen == 0, "never cranked")?;
    wait_for(&mut veh, 5_000, "FaultCooldown", is_cooldown).await?;
    check(veh.sup().latched_fault().is_none(), "not a latched fault")?;

    // The PCM comes back: after the cooldown the start works.
    veh.plant_mut().pcm_no_reply = false;
    veh.tick(65_000).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    relay.shutdown().await;
    Ok("No PID reply after RUN: waits the 10 s PCM wake limit, CanBusFault, KILL, START never asserted, cooldown then recovers".into())
}

async fn scenario_33_fob_held_off_during_start() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    wait_for(&mut veh, 20_000, "Cranking", |v| {
        matches!(v.sup().state(), IgnitionState::Cranking { .. })
    })
    .await?;
    check(
        veh.plant().outputs.contains(OutputMask::START),
        "START request on",
    )?;

    // Panic arrives in the middle of the START request: the press waits until it is over.
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, Command::PanicPress).await?;
    check(out == CommandOutcome::Confirmed, "panic accepted")?;
    check(veh.sup().fob_busy(), "panic queued")?;
    check(
        !veh.plant().outputs.contains(OutputMask::HORN),
        "no panic press while START is on",
    )?;
    wait_for(&mut veh, 2_000, "START released", |v| {
        !v.plant().outputs.contains(OutputMask::START)
    })
    .await?;
    check(
        !veh.plant().outputs.contains(OutputMask::HORN),
        "still no press right after START",
    )?;

    // Once START is over (plus the 100 ms hold-off) the panic button is pressed once.
    wait_for(&mut veh, 3_000, "panic press", |v| {
        v.plant().presses_of(FobButton::Panic) == 1
    })
    .await?;
    let drop_ms = *veh
        .plant()
        .start_drops_ms
        .last()
        .ok_or("no START drop seen")?;
    let press = veh.plant().fob_presses[0];
    check(
        press.button == FobButton::Panic,
        "the press is the panic button",
    )?;
    check(
        press.start_ms >= drop_ms + 100,
        &format!(
            "press began {} ms after START dropped, wanted 100",
            press.start_ms - drop_ms
        ),
    )?;
    wait_for(&mut veh, 10_000, "RemoteRunning", is_remote_running).await?;
    veh.tick(1_000).await;
    check(
        veh.plant().presses_of(FobButton::Panic) == 1,
        "exactly one press",
    )?;
    check(
        veh.plant().violation.is_none(),
        "plant saw no fob rule broken",
    )?;

    relay.shutdown().await;
    Ok("Panic sent during the START request waits for START and a 100 ms hold-off, then is pressed once; START never overlaps a fob output".into())
}

async fn scenario_35_stop_leaves_engine_running() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    // The ignition is held on from outside the module, so KILL does not stop the engine.
    veh.plant_mut().ignition_backfed = true;
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, Command::Stop).await?;
    check(out == CommandOutcome::Confirmed, "stop accepted")?;
    check(
        veh.plant().outputs == OutputMask::NONE,
        "KILL: every output off",
    )?;
    let alerts = tick_alerts(&mut veh, 3_500).await;
    check(
        alerts.contains(&AlertEvent::Fault(FaultCode::EngineStillRunning)),
        "EngineStillRunning",
    )?;
    check(
        veh.sup().latched_fault().is_none(),
        "reported, never latched (it was a key takeover)",
    )?;
    check(veh.plant().rpm > 400, "engine still running")?;
    check(
        veh.sup().state().is_driving_key(),
        "treated as a key drive (hands off)",
    )?;

    // Once it has been repaired and the engine is off, the next start is accepted with no
    // bench command.
    veh.plant_mut().ignition_backfed = false;
    wait_for(&mut veh, 10_000, "Parked", is_parked).await?;
    check(
        veh.sup().latched_fault().is_none(),
        "nothing latched afterwards",
    )?;
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    relay.shutdown().await;
    Ok("Stop with the engine still running after KILL: EngineStillRunning alerted (not latched), key-drive hands-off, next start accepted".into())
}

async fn scenario_37_brake_sense_fault() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // One drive segment: up to 50 km/h and back to rest, braking `brake_after_ms` after the
    // stop (`None` = never). Returns the alerts raised.
    async fn segment(veh: &mut SimVehicle, brake_after_ms: Option<u64>) -> Vec<AlertEvent> {
        veh.plant_mut().speed_kmh = 50;
        veh.tick(5_000).await;
        veh.plant_mut().speed_kmh = 0;
        let mut alerts = Vec::new();
        match brake_after_ms {
            Some(ms) => {
                alerts.extend(tick_alerts(veh, ms).await);
                veh.plant_mut().brake_pressed = true;
                alerts.extend(tick_alerts(veh, 500).await);
                veh.plant_mut().brake_pressed = false;
                alerts.extend(tick_alerts(veh, 1_500).await);
            }
            None => alerts.extend(tick_alerts(veh, 8_000).await),
        }
        alerts
    }
    let fault = AlertEvent::Fault(FaultCode::BrakeSenseFault);

    // One unbraked stop does not latch.
    key_drive(&mut veh).await?;
    check(
        !segment(&mut veh, None).await.contains(&fault),
        "one unbraked stop: no fault",
    )?;
    check(
        veh.sup().latched_fault().is_none(),
        "nothing latched after one",
    )?;

    // Coasting to a stop and braking 2 s later counts as braked. The press proves the wire
    // works: it resets the count, and the rest of the drive is not judged.
    check(
        !segment(&mut veh, Some(2_000)).await.contains(&fault),
        "braking 2 s after the stop is not unbraked",
    )?;
    for _ in 0..2 {
        check(
            !segment(&mut veh, None).await.contains(&fault),
            "no fault in a drive with a press",
        )?;
    }

    // On the next drive a second unbraked segment in a row latches it.
    key_off_and_park(&mut veh).await?;
    key_drive(&mut veh).await?;
    check(
        !segment(&mut veh, None).await.contains(&fault),
        "count was reset: one unbraked, no fault",
    )?;
    let alerts = segment(&mut veh, None).await;
    check(
        alerts.contains(&fault),
        "BrakeSenseFault on the second unbraked stop in a row",
    )?;
    check(
        veh.sup().latched_fault() == Some(FaultCode::BrakeSenseFault),
        "latched",
    )?;
    key_off_and_park(&mut veh).await?;
    let_car_sleep(&mut veh).await;
    expect_start_refused(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        RefusalReason::FaultLatched,
    )
    .await?;

    relay.shutdown().await;
    Ok("Brake sense fault: needs two unbraked 20+ km/h stops in a row; one does not latch, any brake press resets the count and ends the check for that drive; then starts are refused".into())
}

// ---------------------------------------------------------------------------------------
// Scenario 61: expander failures in the master check.
// ---------------------------------------------------------------------------------------

async fn scenario_61_expander_read_fail_in_master_check() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    let abort_ms = veh.sup().config().expander_fail_abort_ms;

    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    wait_for(&mut veh, 10_000, "MasterCheck", |v| {
        matches!(v.sup().state(), IgnitionState::MasterCheck { .. })
    })
    .await?;
    check(veh.plant().outputs == OutputMask::M, "M on")?;

    // The expander stops answering with M on (I2C fault).
    veh.plant_mut().expander_read_fail = true;
    let before = veh.alert_log().len();
    let mut ticks = 0u64;
    while matches!(veh.sup().state(), IgnitionState::MasterCheck { .. }) && ticks < 200 {
        veh.tick(10).await;
        ticks += 1;
    }
    let waited = ticks * 10;
    check(
        is_handing_off(&veh),
        &format!("start abandoned by KILL; state {:?}", veh.sup().state()),
    )?;
    check(
        waited >= abort_ms && waited <= abort_ms + 50,
        &format!("aborted after the bounded wait ({waited} ms, limit {abort_ms} ms)"),
    )?;
    check(
        veh.alert_log()[before..].contains(&AlertEvent::Fault(FaultCode::ExpanderBusFault)),
        "ExpanderBusFault alert",
    )?;
    check(veh.sup().latched_fault().is_none(), "nothing latched")?;
    check(
        veh.plant().outputs == OutputMask::NONE,
        "KILL: every output off",
    )?;
    check(
        veh.plant().crank_attempts_seen == 0 && veh.plant().rpm == 0,
        "never reached RUN or START",
    )?;

    // The bus recovers; the outage must leave nothing behind.
    veh.plant_mut().expander_read_fail = false;
    wait_for(&mut veh, 10_000, "FaultCooldown", is_cooldown).await?;
    veh.tick(65_000).await;
    check(veh.sup().latched_fault().is_none(), "still nothing latched")?;
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    relay.shutdown().await;
    Ok(format!(
        "Expander read failure in MasterCheck: checks pause, start abandoned by KILL after {waited} ms with ExpanderBusFault, nothing latched, next start runs"
    ))
}

/// Seqs of the records the relay stored for `veh`, oldest first.
async fn relay_log_seqs(relay: &RelayHandle, veh: &SimVehicle) -> Vec<u32> {
    relay
        .log_entries(veh.device_id)
        .await
        .iter()
        .map(|e| e.seq)
        .collect()
}

/// Lets `count` keepalive intervals pass while a charger makes the battery's voltage go up and
/// down, so that every one of them leaves a snapshot in the offline log. Returns the new seqs.
async fn log_snapshots(veh: &mut SimVehicle, count: u32) -> Vec<u32> {
    let before = veh.log().last_seq();
    for i in 0..count {
        veh.skip_ms(180_000);
        veh.plant_mut().open_circuit_vbat_mv = if i % 2 == 0 { 12_900 } else { 12_500 };
        veh.tick(10).await;
    }
    (before + 1..=veh.log().last_seq()).collect()
}

async fn scenario_70_multi_day_blackout_full_drain() -> Result<String, String> {
    let (relay, _, mut veh, _, _) = setup_harness(AMPLE_TTL).await;
    drain_offline_log(&mut veh, 60_000).await?;
    veh.net.blackout.set(true);
    let known = relay_log_seqs(&relay, &veh).await;
    let before = veh.log().last_seq();

    // Three days parked out of coverage, with two alerts.
    for i in 0..(3 * 24 * 12u32) {
        veh.skip_ms(300_000);
        if i == 100 || i == 700 {
            let alert = AlertEvent::LowBatteryWarning { vbat_mv: 11_900 };
            veh.controller.car.state.push_alert(alert);
        }
        veh.tick(10).await;
    }
    let logged: Vec<u32> = (before + 1..=veh.log().last_seq()).collect();
    check(
        logged.len() >= 3 * 24 * 4,
        "a snapshot at least every 15 minutes",
    )?;
    check(!veh.log().history_gap(), "3 days fit in the record range")?;
    check(
        veh.log().alert_count() == 2,
        "both alerts held while offline",
    )?;
    check(
        relay_log_seqs(&relay, &veh).await == known,
        "nothing reached the relay",
    )?;

    veh.net.blackout.set(false);
    drain_offline_log(&mut veh, 3_600_000).await?;

    let seqs = relay_log_seqs(&relay, &veh).await;
    check(
        seqs[known.len()..].starts_with(&logged),
        "relay holds every record once, in order",
    )?;
    check(
        relay.log_cursor(veh.device_id).await == veh.log().last_seq(),
        "relay cursor at the last record",
    )?;
    let alerts = relay.log_alerts(veh.device_id).await;
    check(alerts.len() == 2, "both alerts delivered")?;
    check(
        alerts.iter().all(|a| a.age_s > 0 && a.age_s != u32::MAX),
        "alert ages from the monotonic clock",
    )?;
    relay.shutdown().await;
    Ok(format!(
        "3-day blackout: {} records and 2 alerts held in flash, drained in order after coverage returned, cursor acked",
        logged.len()
    ))
}

async fn scenario_71_reboot_mid_backlog() -> Result<String, String> {
    let (relay, _, mut veh, _, _) = setup_harness(AMPLE_TTL).await;
    drain_offline_log(&mut veh, 60_000).await?;
    veh.net.blackout.set(true);
    let known = relay_log_seqs(&relay, &veh).await;
    let mut logged = log_snapshots(&mut veh, 500).await;
    let state = &mut veh.controller.car.state;
    state.push_alert(AlertEvent::RemoteStartExpired);
    state.push_alert(AlertEvent::LowBatteryWarning { vbat_mv: 11_800 });
    veh.tick(10).await;

    // Coverage returns: both alerts and part of the backlog go up.
    veh.net.blackout.set(false);
    wait_for(&mut veh, 600_000, "a new session", |v| {
        v.controller.link().is_up()
    })
    .await?;
    for _ in 0..30 {
        veh.tick(500).await;
    }
    let partial = relay.log_cursor(veh.device_id).await;
    let before_reboot_last = veh.log().last_seq();
    check(
        partial > logged[0] && partial < before_reboot_last,
        "part of the backlog uploaded before the reboot",
    )?;
    // A chunk is in flight when the controller resets.
    let pushes = |veh: &SimVehicle| {
        let sent = veh.net.sent.borrow();
        sent.iter()
            .filter(|(_, p)| matches!(p, Packet::LogPush(_)))
            .count()
    };
    let before = pushes(&veh);
    wait_for(&mut veh, 5_000, "a chunk in flight", |v| pushes(v) > before).await?;
    check(
        relay.log_cursor(veh.device_id).await > partial,
        "the relay has stored it",
    )?;
    veh.net.blackout.set(true);
    let before_reboot_last = veh.log().last_seq();
    logged.extend(logged.last().unwrap() + 1..=before_reboot_last);

    veh.reboot().await;
    check(
        veh.log().alert_count() == 0,
        "acked alerts are gone after the reboot",
    )?;
    veh.tick(10).await;
    let first_after = veh.log().last_seq();
    check(
        first_after > before_reboot_last,
        "seqs continue above every pre-reboot seq",
    )?;
    let after = log_snapshots(&mut veh, 20).await;
    check(after.len() == 20, "a snapshot in each interval")?;

    veh.net.blackout.set(false);
    drain_offline_log(&mut veh, 3_600_000).await?;
    let seqs = relay_log_seqs(&relay, &veh).await.split_off(known.len());
    check(
        seqs.windows(2).all(|w| w[0] < w[1]),
        "relay seqs strictly increasing, no duplicates",
    )?;
    let (old, new) = seqs.split_at(logged.len());
    check(
        old == logged,
        "every record from before the reboot stored exactly once",
    )?;
    check(
        new.windows(after.len()).any(|w| w == after),
        "and every one from after it",
    )?;
    let alerts = relay.log_alerts(veh.device_id).await;
    check(alerts.len() == 2, "each alert stored once")?;
    relay.shutdown().await;
    Ok(format!(
        "Reboot with {partial} of {before_reboot_last} records acked and a chunk in flight: no duplicate, seqs continue at {first_after}, every record and 2 alerts stored once",
    ))
}

async fn scenario_72_record_log_full_history_gap() -> Result<String, String> {
    let (relay, _, mut veh, _, _) = setup_harness(AMPLE_TTL).await;
    drain_offline_log(&mut veh, 60_000).await?;
    veh.net.blackout.set(true);
    let known = relay_log_seqs(&relay, &veh).await.len();
    for _ in 0..3 {
        let state = &mut veh.controller.car.state;
        state.push_alert(AlertEvent::RemoteStartExpired);
    }
    let logged = log_snapshots(&mut veh, 3_000).await;
    check(
        veh.log().history_gap(),
        "record range overflow sets HISTORY_GAP",
    )?;
    check(veh.log().alert_count() == 3, "alerts survive the overflow")?;
    let kept = veh.log().record_count();
    let first = veh.log().first_record_seq();

    veh.net.blackout.set(false);
    drain_offline_log(&mut veh, 3_600_000).await?;
    let entries = relay.log_entries(veh.device_id).await.split_off(known);
    let last = *logged.last().unwrap();
    let uploaded = entries.iter().filter(|e| e.seq <= last).count();
    check(uploaded as u32 == kept, "every kept record uploaded")?;
    check(
        entries[0].seq == first,
        "upload starts at the oldest kept record",
    )?;
    let flagged: Vec<u32> = entries
        .iter()
        .filter(|e| {
            matches!(e.record().map(|r| r.body), Some(LogBody::Telem(s)) if s.flags & ValidityFlags::HISTORY_GAP != 0)
        })
        .map(|e| e.seq)
        .collect();
    check(
        flagged == vec![first],
        "HISTORY_GAP on the first uploaded snapshot only",
    )?;
    check(
        relay.log_alerts(veh.device_id).await.len() == 3,
        "all 3 alerts delivered",
    )?;
    check(!veh.log().history_gap(), "gap cleared once acked")?;
    relay.shutdown().await;
    Ok(format!(
        "{} records into a {kept}-record flash log: {} dropped oldest-first, HISTORY_GAP on seq {first} only, 3 alerts intact and delivered",
        logged.len(),
        veh.log().dropped_records()
    ))
}

// ---------------------------------------------------------------------------------------
// Scenarios 73-84: the fob press engine, trunk and panic rules, one crank attempt, and the
// takeover / listen cases that no longer save a fault.
// ---------------------------------------------------------------------------------------

use crate::plant::FobPressRecord;

/// Presses recorded by the plant after the first `base`.
fn presses_since(veh: &SimVehicle, base: usize) -> Vec<FobPressRecord> {
    veh.plant().fob_presses[base..].to_vec()
}

fn buttons_of(presses: &[FobPressRecord]) -> Vec<FobButton> {
    presses.iter().map(|p| p.button).collect()
}

/// Every press lasted the configured time (a little over, never under, at most one 10 ms
/// tick) and each began at least the configured gap after the one before.
fn check_press_shape(veh: &SimVehicle, presses: &[FobPressRecord]) -> Result<(), String> {
    let press_ms = veh.sup().config().fob_press_ms;
    let gap_ms = veh.sup().config().fob_gap_ms;
    for p in presses {
        let len = p.len_ms().ok_or("a press is still held")?;
        check(
            (press_ms..=press_ms + 10).contains(&len),
            &format!("press of {len} ms, wanted {press_ms} ms"),
        )?;
    }
    for pair in presses.windows(2) {
        let gap = pair[1]
            .start_ms
            .saturating_sub(pair[0].end_ms.unwrap_or(u64::MAX));
        check(
            gap >= gap_ms,
            &format!("gap of {gap} ms between presses, wanted at least {gap_ms} ms"),
        )?;
    }
    Ok(())
}

/// Waits until no fob command is pressed or queued and every fob output is off.
async fn wait_fob_idle(veh: &mut SimVehicle, max_ms: u64) -> Result<(), String> {
    wait_for(veh, max_ms, "the fob queue to empty", |v| {
        !v.sup().fob_busy() && !v.plant().outputs.intersects(OutputMask::FOB)
    })
    .await
}

async fn expect_outcome(
    relay: &RelayHandle,
    veh: &mut SimVehicle,
    ios_sk: &SigningKey,
    counter: &mut u64,
    command: Command,
    want: CommandOutcome,
) -> Result<(), String> {
    let out = send_outcome(relay, veh, ios_sk, counter, command).await?;
    check(
        out == want,
        &format!("{command:?}: wanted {want:?}, got {out:?}"),
    )
}

/// Stops a remote run and waits for the module to be parked again with the car asleep.
async fn stop_and_settle(
    relay: &RelayHandle,
    veh: &mut SimVehicle,
    ios_sk: &SigningKey,
    counter: &mut u64,
) -> Result<(), String> {
    expect_outcome(
        relay,
        veh,
        ios_sk,
        counter,
        Command::Stop,
        CommandOutcome::Confirmed,
    )
    .await?;
    wait_for(veh, 10_000, "Parked", is_parked).await?;
    wait_fob_idle(veh, 10_000).await?;
    let_car_sleep(veh).await;
    Ok(())
}

async fn scenario_73_unlock_is_two_presses() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    check(veh.plant().lock_state == LockState::Locked, "starts locked")?;
    check(!veh.plant().bus_awake(), "car asleep")?;

    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Unlock,
        CommandOutcome::Confirmed,
    )
    .await?;
    check(
        veh.plant().outputs == OutputMask::UNLOCK,
        "first press starts at once, alone",
    )?;
    // After the first press the car has unlocked the driver door only.
    veh.tick(700).await;
    check(
        veh.plant().outputs == OutputMask::NONE,
        "gap: every fob output off",
    )?;
    check(
        veh.plant().driver_door_unlocked,
        "driver door unlocked by press 1",
    )?;
    check(
        veh.plant().lock_state == LockState::Locked,
        "not all doors yet",
    )?;
    check(
        veh.plant().all_doors_unlock_count == 0,
        "no all-doors unlock yet",
    )?;
    wait_fob_idle(&mut veh, 3_000).await?;

    let presses = presses_since(&veh, 0);
    check(
        buttons_of(&presses) == [FobButton::Unlock; 2],
        "two unlock presses",
    )?;
    check_press_shape(&veh, &presses)?;
    check(
        presses[1].start_ms - presses[0].start_ms <= 3_000,
        "second press inside the car's 3 s window",
    )?;
    check(
        veh.plant().all_doors_unlock_count == 1,
        "second press unlocked every door",
    )?;
    check(
        veh.plant().lock_state == LockState::Unlocked,
        "all doors unlocked",
    )?;
    veh.tick(5_000).await;
    check(
        veh.plant().presses_of(FobButton::Unlock) == 2,
        "no third press",
    )?;
    check(veh.plant().violation.is_none(), "no fob rule broken")?;

    relay.shutdown().await;
    Ok("Unlock = two 500 ms presses with a 500 ms gap: first unlocks the driver door, second unlocks all doors".into())
}

async fn scenario_74_lock_is_one_press() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    veh.plant_mut().lock_state = LockState::Unlocked;
    veh.plant_mut().driver_door_unlocked = true;

    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Lock,
        CommandOutcome::Confirmed,
    )
    .await?;
    check(
        veh.plant().outputs == OutputMask::LOCK,
        "press starts at once, alone",
    )?;
    check(
        veh.plant().lock_state == LockState::Locked,
        "one press locks",
    )?;
    wait_fob_idle(&mut veh, 2_000).await?;
    veh.tick(5_000).await;
    let presses = presses_since(&veh, 0);
    check(
        buttons_of(&presses) == [FobButton::Lock],
        "exactly one lock press",
    )?;
    check_press_shape(&veh, &presses)?;
    check(
        veh.plant().lock_count == 1 && !veh.plant().driver_door_unlocked,
        "car locked once",
    )?;
    check(veh.plant().violation.is_none(), "no fob rule broken")?;

    relay.shutdown().await;
    Ok("Lock = one 500 ms press of the fob's lock button".into())
}

async fn scenario_75_trunk_one_press_when_parked() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    check(!veh.plant().bus_awake(), "car asleep")?;
    veh.tick(10_000).await; // a listen on the quiet bus, and the battery seen at rest
    check(is_parked(&veh), "parked")?;

    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::TrunkRelease,
        CommandOutcome::Confirmed,
    )
    .await?;
    check(
        veh.plant().outputs == OutputMask::TRUNK,
        "the press starts at once, alone",
    )?;
    wait_fob_idle(&mut veh, 3_000).await?;
    let presses = presses_since(&veh, 0);
    check(
        buttons_of(&presses) == [FobButton::Trunk],
        "one trunk press",
    )?;
    check_press_shape(&veh, &presses)?;
    veh.tick(5_000).await;
    check(
        veh.plant().presses_of(FobButton::Trunk) == 1,
        "no second press",
    )?;
    check(veh.plant().trunk_popped_count == 1, "the trunk opened once")?;
    check(veh.plant().violation.is_none(), "no fob rule broken")?;

    relay.shutdown().await;
    Ok("Trunk when parked and asleep = one press".into())
}

async fn scenario_76_trunk_refused_during_run_and_key_drive() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    let not_parked = CommandOutcome::Refused(RefusalReason::NotParked);
    let trunk = Command::TrunkRelease;

    // While a start is in progress (START request on) and during the remote run.
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    wait_for(&mut veh, 20_000, "Cranking", |v| {
        matches!(v.sup().state(), IgnitionState::Cranking { .. })
    })
    .await?;
    expect_outcome(&relay, &mut veh, &ios_sk, &mut counter, trunk, not_parked).await?;
    wait_for(&mut veh, 20_000, "RemoteRunning", is_remote_running).await?;
    expect_outcome(&relay, &mut veh, &ios_sk, &mut counter, trunk, not_parked).await?;
    check(veh.plant().gear_park, "the car is in Park: still refused")?;

    // Key takeover: driving on the key, then moving.
    veh.plant_mut().key_run = true;
    veh.plant_mut().brake_pressed = true;
    wait_for(&mut veh, 6_000, "DrivingKey", |v| {
        v.sup().state().is_driving_key()
    })
    .await?;
    veh.plant_mut().brake_pressed = false;
    expect_outcome(&relay, &mut veh, &ios_sk, &mut counter, trunk, not_parked).await?;
    veh.plant_mut().speed_kmh = 30;
    veh.tick(1_000).await;
    expect_outcome(&relay, &mut veh, &ios_sk, &mut counter, trunk, not_parked).await?;
    veh.plant_mut().speed_kmh = 0;
    veh.tick(1_000).await;

    // A key drive from parked, stopped in Park with the engine running.
    key_off_and_park(&mut veh).await?;
    let_car_sleep(&mut veh).await;
    key_drive(&mut veh).await?;
    veh.tick(1_000).await;
    expect_outcome(&relay, &mut veh, &ios_sk, &mut counter, trunk, not_parked).await?;

    check(
        veh.plant().presses_of(FobButton::Trunk) == 0,
        "the trunk button was never pressed",
    )?;
    check(veh.plant().trunk_popped_count == 0, "trunk never opened")?;
    relay.shutdown().await;
    Ok("Trunk refused with NotParked while cranking, during a remote run (even in Park) and while key-driving; no TRUNK press ever made".into())
}

async fn scenario_77_panic_is_one_press() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    let panic = Command::PanicPress;

    // Parked: one press sounds the alarm; a later command presses again, which stops it.
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        panic,
        CommandOutcome::Confirmed,
    )
    .await?;
    check(
        veh.plant().outputs == OutputMask::HORN,
        "press starts at once, alone",
    )?;
    wait_fob_idle(&mut veh, 2_000).await?;
    veh.tick(10_000).await;
    check(
        veh.plant().presses_of(FobButton::Panic) == 1,
        "exactly one press: no cadence, no timer",
    )?;
    check(veh.plant().alarm_sounding, "the car's alarm is sounding")?;
    veh.tick(130_000).await;
    check(
        veh.plant().presses_of(FobButton::Panic) == 1,
        "nothing presses it again by itself",
    )?;
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        panic,
        CommandOutcome::Confirmed,
    )
    .await?;
    wait_fob_idle(&mut veh, 2_000).await?;
    check(
        !veh.plant().alarm_sounding,
        "the next press stops the alarm",
    )?;
    let presses = presses_since(&veh, 0);
    check_press_shape(&veh, &presses)?;
    let base = veh.plant().fob_presses.len();

    // During a remote run: one press, the ignition outputs untouched.
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        panic,
        CommandOutcome::Confirmed,
    )
    .await?;
    for _ in 0..30 {
        veh.tick(50).await;
        check(
            veh.plant()
                .outputs
                .contains(OutputMask::M | OutputMask::RUN | OutputMask::ACC),
            "ignition outputs held through the press",
        )?;
    }
    check(
        veh.plant().presses_of(FobButton::Panic) == 3,
        "one press during the run",
    )?;
    check(is_remote_running(&veh), "still running")?;
    check(veh.plant().alarm_sounding, "alarm toggled on")?;
    let during_run = presses_since(&veh, base);
    check_press_shape(&veh, &during_run)?;
    stop_and_settle(&relay, &mut veh, &ios_sk, &mut counter).await?;
    let base = veh.plant().fob_presses.len();

    // Driving on the key: panic is allowed with the engine on (and while moving).
    key_drive(&mut veh).await?;
    veh.plant_mut().speed_kmh = 30;
    veh.tick(1_000).await;
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        panic,
        CommandOutcome::Confirmed,
    )
    .await?;
    wait_fob_idle(&mut veh, 2_000).await?;
    check(
        presses_since(&veh, base).len() == 1,
        "one press while key-driving",
    )?;
    check(veh.plant().violation.is_none(), "no fob rule broken")?;

    relay.shutdown().await;
    Ok("Panic = one press, never repeated or timed; works parked, during a remote run and while key-driving".into())
}

async fn scenario_78_lock_and_unlock_during_remote_run() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    let kills = veh.plant().kill_count;
    let base = veh.plant().fob_presses.len();

    // Both accepted back to back: the lock waits for nothing, the unlock follows in order.
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Lock,
        CommandOutcome::Confirmed,
    )
    .await?;
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Unlock,
        CommandOutcome::Confirmed,
    )
    .await?;
    for _ in 0..70 {
        veh.tick(50).await;
        check(
            veh.plant()
                .outputs
                .contains(OutputMask::M | OutputMask::RUN | OutputMask::ACC),
            "ignition outputs held through the presses",
        )?;
    }
    wait_fob_idle(&mut veh, 3_000).await?;
    let presses = presses_since(&veh, base);
    check(
        buttons_of(&presses) == [FobButton::Lock, FobButton::Unlock, FobButton::Unlock],
        "lock once, then unlock twice, in order",
    )?;
    check_press_shape(&veh, &presses)?;
    check(veh.plant().lock_count == 1, "locked once")?;
    check(
        veh.plant().lock_state == LockState::Unlocked,
        "all doors unlocked at the end",
    )?;
    check(is_remote_running(&veh), "the run was undisturbed")?;
    check(veh.plant().kill_count == kills, "no KILL")?;
    check(veh.plant().violation.is_none(), "no fob rule broken")?;

    relay.shutdown().await;
    Ok("Lock and unlock accepted during a remote run, pressed in order, ignition outputs untouched".into())
}

/// Fob presses at one moment. Commands through the relay are up to 500 ms apart, which is as long
/// as one press.
async fn press_at_once(veh: &mut SimVehicle, buttons: &[FobCommand]) -> Result<(), String> {
    for &button in buttons {
        let outcome = veh.controller.car.press(button).await;
        check(
            outcome == CommandOutcome::Confirmed,
            &format!("{button:?}: {outcome:?}"),
        )?;
    }
    Ok(())
}

async fn scenario_79_fob_burst_fifth_refused_busy() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    let busy = CommandOutcome::Refused(RefusalReason::Busy);

    // A. While START is on nothing can be pressed, so the queue shows its size: four wait,
    // the fifth is refused Busy. All four then run in full, in order, after START.
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    wait_for(&mut veh, 20_000, "Cranking", |v| {
        matches!(v.sup().state(), IgnitionState::Cranking { .. })
    })
    .await?;
    check(veh.plant().outputs.contains(OutputMask::START), "START on")?;
    let base = veh.plant().fob_presses.len();
    let four = [
        FobCommand::Lock,
        FobCommand::Unlock,
        FobCommand::Panic,
        FobCommand::Lock,
    ];
    press_at_once(&mut veh, &four).await?;
    check(
        veh.controller.car.press(FobCommand::Panic).await == busy,
        "the fifth is refused",
    )?;
    check(
        veh.plant().fob_presses.len() == base,
        "nothing pressed while START is on",
    )?;
    wait_for(&mut veh, 10_000, "RemoteRunning", is_remote_running).await?;
    wait_fob_idle(&mut veh, 10_000).await?;
    let presses = presses_since(&veh, base);
    check(
        buttons_of(&presses)
            == [
                FobButton::Lock,
                FobButton::Unlock,
                FobButton::Unlock,
                FobButton::Panic,
                FobButton::Lock,
            ],
        "the four commands ran in full and in order; the refused fifth never ran",
    )?;
    check_press_shape(&veh, &presses)?;
    stop_and_settle(&relay, &mut veh, &ios_sk, &mut counter).await?;

    // B. Idle: the first command is already being pressed, so four more may wait behind
    // it (five accepted); the sixth is refused Busy.
    let base = veh.plant().fob_presses.len();
    press_at_once(&mut veh, &[FobCommand::Lock]).await?;
    veh.tick(10).await;
    let four = [
        FobCommand::Unlock,
        FobCommand::Panic,
        FobCommand::Lock,
        FobCommand::Unlock,
    ];
    press_at_once(&mut veh, &four).await?;
    check(
        veh.controller.car.press(FobCommand::Panic).await == busy,
        "the sixth is refused",
    )?;
    wait_fob_idle(&mut veh, 12_000).await?;
    let presses = presses_since(&veh, base);
    check(
        buttons_of(&presses)
            == [
                FobButton::Lock,
                FobButton::Unlock,
                FobButton::Unlock,
                FobButton::Panic,
                FobButton::Lock,
                FobButton::Unlock,
                FobButton::Unlock,
            ],
        "five accepted commands ran in order; the sixth never ran",
    )?;
    check_press_shape(&veh, &presses)?;
    check(veh.plant().violation.is_none(), "no fob rule broken")?;

    relay.shutdown().await;
    Ok("Fob queue: four commands wait behind START (the fifth is refused Busy); idle, one pressing plus four waiting, the sixth refused; all accepted ones run in full, in order".into())
}

async fn scenario_80_fob_command_waits_for_start() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // A. A command in progress when the start reaches its START request: START waits for the
    // press to finish (no fob output with START).
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    wait_for(&mut veh, 20_000, "WakeWait", |v| {
        matches!(v.sup().state(), IgnitionState::WakeWait { .. })
    })
    .await?;
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Unlock,
        CommandOutcome::Confirmed,
    )
    .await?;
    wait_for(&mut veh, 20_000, "RemoteRunning", is_remote_running).await?;
    wait_fob_idle(&mut veh, 5_000).await?;
    let first = veh.plant().fob_presses.len();
    check(first >= 1, "the unlock was pressed")?;
    let rise = *veh
        .plant()
        .start_rises_ms
        .last()
        .ok_or("START never rose")?;
    let drop = *veh
        .plant()
        .start_drops_ms
        .last()
        .ok_or("START never dropped")?;
    for p in &veh.plant().fob_presses {
        let end = p.end_ms.ok_or("press still held")?;
        check(
            end <= rise || p.start_ms >= drop + 100,
            "no fob press overlaps START or its 100 ms hold-off",
        )?;
    }
    stop_and_settle(&relay, &mut veh, &ios_sk, &mut counter).await?;

    // B. A command sent while START is on waits until START has dropped, plus 100 ms.
    let base = veh.plant().fob_presses.len();
    let drops = veh.plant().start_drops_ms.len();
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    wait_for(&mut veh, 20_000, "Cranking", |v| {
        matches!(v.sup().state(), IgnitionState::Cranking { .. })
    })
    .await?;
    check(veh.plant().outputs.contains(OutputMask::START), "START on")?;
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Unlock,
        CommandOutcome::Confirmed,
    )
    .await?;
    check(
        veh.plant().fob_presses.len() == base && !veh.plant().outputs.intersects(OutputMask::FOB),
        "nothing pressed while START is on",
    )?;
    wait_for(&mut veh, 10_000, "RemoteRunning", is_remote_running).await?;
    wait_fob_idle(&mut veh, 5_000).await?;
    let presses = presses_since(&veh, base);
    check(
        buttons_of(&presses) == [FobButton::Unlock; 2],
        "the unlock ran in full, twice",
    )?;
    check_press_shape(&veh, &presses)?;
    let drop = *veh
        .plant()
        .start_drops_ms
        .get(drops)
        .ok_or("START never dropped")?;
    check(
        presses[0].start_ms >= drop + 100,
        &format!(
            "first press {} ms after START dropped, wanted 100",
            presses[0].start_ms - drop
        ),
    )?;
    check(
        veh.plant().all_doors_unlock_count >= 1,
        "all doors unlocked",
    )?;
    check(veh.plant().violation.is_none(), "no fob rule broken")?;
    check(
        veh.plant().starter_solenoid_energized || veh.plant().rpm > 0,
        "the engine started",
    )?;

    relay.shutdown().await;
    Ok("A fob command waits for START to drop plus 100 ms; a press in progress holds START back; no overlap".into())
}

async fn scenario_81_kill_mid_press_releases_and_never_resumes() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    let press_ms = veh.sup().config().fob_press_ms;
    let gap_ms = veh.sup().config().fob_gap_ms;

    // A. Stop (KILL) in the middle of the first unlock press, with a lock waiting behind it.
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    let base = veh.plant().fob_presses.len();
    let stop = begin_command(&relay, &mut veh, sign(&ios_sk, &mut counter, Command::Stop)).await;
    wait_for_nonce(&mut veh).await?;
    press_at_once(&mut veh, &[FobCommand::Unlock, FobCommand::Lock]).await?;
    veh.tick(10).await;
    check(
        veh.plant().outputs.contains(OutputMask::UNLOCK),
        "mid-press",
    )?;
    let (out, _) = completed(run_until_done(&mut veh, stop).await)?;
    check(out == CommandOutcome::Confirmed, "stop accepted")?;
    check(
        veh.plant().outputs == OutputMask::NONE,
        "KILL released the button and every output",
    )?;
    let cut = presses_since(&veh, base);
    check(cut.len() == 1, "one press made")?;
    let len = cut[0].len_ms().ok_or("press still held")?;
    check(
        len < press_ms,
        &format!("the press was cut short ({len} ms)"),
    )?;
    check(!veh.sup().fob_busy(), "queue and press cleared")?;
    veh.tick(10_000).await;
    check(
        presses_since(&veh, base).len() == 1,
        "nothing resumed: no second unlock press, no lock",
    )?;
    check(
        veh.plant().all_doors_unlock_count == 0,
        "doors were not unlocked",
    )?;
    check(veh.plant().lock_count == 0, "the queued lock never ran")?;

    // A new command after the KILL is pressed.
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Lock,
        CommandOutcome::Confirmed,
    )
    .await?;
    wait_fob_idle(&mut veh, 3_000).await?;
    let lock = *veh.plant().fob_presses.last().ok_or("no press")?;
    check(lock.button == FobButton::Lock, "the new lock was pressed")?;
    wait_for(&mut veh, 10_000, "Parked", is_parked).await?;
    let_car_sleep(&mut veh).await;

    // B. A brake takeover (KILL) in the middle of a panic press.
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    let base = veh.plant().fob_presses.len();
    press_at_once(&mut veh, &[FobCommand::Panic, FobCommand::Unlock]).await?;
    veh.tick(200).await;
    check(veh.plant().outputs.contains(OutputMask::HORN), "mid-press")?;
    veh.plant_mut().brake_pressed = true;
    veh.tick(50).await;
    check(
        !veh.plant().outputs.intersects(OutputMask::FOB),
        "brake KILL released the button",
    )?;
    check(veh.plant().outputs == OutputMask::NONE, "every output off")?;
    veh.plant_mut().brake_pressed = false;
    // The next press, asked for at once, waits the gap.
    press_at_once(&mut veh, &[FobCommand::Lock]).await?;
    veh.tick(10_000).await;
    let made = presses_since(&veh, base);
    let buttons: Vec<_> = made.iter().map(|press| press.button).collect();
    check(
        buttons == [FobButton::Panic, FobButton::Lock],
        &format!("nothing resumed: {made:?}"),
    )?;
    let cut_ms = made[0].start_ms + made[0].len_ms().ok_or("press still held")?;
    check(
        made[1].start_ms >= cut_ms + gap_ms,
        "the gap after the cut press",
    )?;
    check(veh.plant().violation.is_none(), "no fob rule broken")?;

    relay.shutdown().await;
    Ok("KILL (stop command or brake) in the middle of a press releases the button at once, clears the queue, nothing resumes; the next press waits the gap".into())
}

async fn scenario_82_one_crank_attempt_only() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // The first crank would fail and a second would catch. There is no second.
    veh.plant_mut().fail_crank_attempts = 1;
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    let before = veh.alert_log().len();
    wait_for(
        &mut veh,
        40_000,
        "the attempt to end",
        is_handing_off_or_cooldown,
    )
    .await?;
    check(
        veh.alert_log()[before..].contains(&AlertEvent::Fault(FaultCode::CrankFailedNoRpm)),
        "CrankFailedNoRpm",
    )?;
    check(veh.plant().crank_attempts_seen == 1, "one crank attempt")?;
    check(
        veh.plant().outputs == OutputMask::NONE,
        "KILL after the failed attempt",
    )?;
    wait_for(&mut veh, 5_000, "FaultCooldown", is_cooldown).await?;
    expect_start_refused(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        RefusalReason::CooldownActive,
    )
    .await?;
    // Nothing re-cranks during or after the cooldown.
    veh.tick(120_000).await;
    check(
        veh.plant().crank_attempts_seen == 1,
        "no second crank without a new command",
    )?;
    check(is_parked(&veh), "parked after the cooldown")?;
    check(
        veh.sup().latched_fault().is_none(),
        "a failed crank latches nothing",
    )?;
    check(
        !veh.plant().starter_solenoid_energized && veh.plant().rpm == 0,
        "engine off",
    )?;

    // A new command is a new single attempt, and this one catches.
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    check(
        veh.plant().crank_attempts_seen == 2,
        "the new command cranked once",
    )?;

    relay.shutdown().await;
    Ok("One crank attempt per start command: a failed crank ends with CrankFailedNoRpm, KILL and the cooldown, never a second crank; a new command gets its own single attempt".into())
}

async fn scenario_83_key_takeover_saves_no_fault() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // A. The owner cranks on the key (START wire high, START output off) during a remote run.
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    veh.plant_mut().key_run = true;
    veh.plant_mut().key_cranking = true;
    veh.tick(500).await;
    veh.plant_mut().key_cranking = false;
    check(
        veh.plant().outputs == OutputMask::NONE,
        "KILL on the key crank",
    )?;
    wait_for(&mut veh, 10_000, "key drive", |v| {
        v.sup().state().is_driving_key()
    })
    .await?;
    check(
        veh.sup().latched_fault().is_none(),
        "no fault saved after the key crank",
    )?;
    key_off_and_park(&mut veh).await?;
    check(
        veh.sup().latched_fault().is_none(),
        "still none after key off",
    )?;
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    // B. Key to RUN with the brake pressed (the usual takeover) during a remote run.
    veh.plant_mut().key_run = true;
    veh.plant_mut().brake_pressed = true;
    wait_for(&mut veh, 10_000, "key drive", |v| {
        v.sup().state().is_driving_key()
    })
    .await?;
    veh.plant_mut().brake_pressed = false;
    check(
        veh.sup().latched_fault().is_none(),
        "no fault saved after the brake takeover",
    )?;
    key_off_and_park(&mut veh).await?;
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    check(
        veh.sup().latched_fault().is_none(),
        "a later start is accepted and runs",
    )?;

    // C. A stop with the engine still running (taken over on the key): reported, not saved.
    veh.plant_mut().ignition_backfed = true;
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::Stop,
        CommandOutcome::Confirmed,
    )
    .await?;
    wait_for(&mut veh, 10_000, "key drive", |v| {
        v.sup().state().is_driving_key()
    })
    .await?;
    check(
        veh.sup().latched_fault().is_none(),
        "nothing saved after the engine kept running",
    )?;
    veh.plant_mut().ignition_backfed = false;
    wait_for(&mut veh, 10_000, "Parked", is_parked).await?;
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    // D. A welded START contact is not a takeover: START sense still high right after the
    // request is released (engine caught, PostCrank) is KILL and a latched StartStuck.
    veh.controller.car.state.supervisor.clear_latched_fault();
    stop_and_settle(&relay, &mut veh, &ios_sk, &mut counter).await?;
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    wait_for(&mut veh, 20_000, "Cranking", |v| {
        matches!(v.sup().state(), IgnitionState::Cranking { .. })
    })
    .await?;
    veh.plant_mut().welded_start = true;
    let before = veh.alert_log().len();
    wait_for(&mut veh, 10_000, "KILL on the welded START", |v| {
        v.sup().latched_fault().is_some()
    })
    .await?;
    check(
        veh.sup().latched_fault() == Some(FaultCode::StartStuck),
        "StartStuck latched",
    )?;
    veh.tick(100).await;
    check(
        veh.alert_log()[before..].contains(&AlertEvent::Fault(FaultCode::StartStuck)),
        "StartStuck alert",
    )?;
    check(
        !veh.plant().outputs.contains(OutputMask::M),
        "KILL: M dropped",
    )?;
    veh.plant_mut().welded_start = false;
    veh.tick(70_000).await;
    expect_start_refused(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        RefusalReason::FaultLatched,
    )
    .await?;

    relay.shutdown().await;
    Ok("Key takeover during a remote run (key crank, brake, or engine still running after a stop) saves no fault and the next start is accepted; a welded START after the engine catches latches StartStuck and refuses the next start".into())
}

async fn scenario_84_frames_in_master_listen_abandon_start() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    wait_for(&mut veh, 20_000, "MasterCheck", |v| {
        matches!(
            v.sup().state(),
            IgnitionState::MasterCheck { m_ok: true, .. }
        )
    })
    .await?;
    check(veh.plant().outputs == OutputMask::M, "M on, nothing else")?;
    // The car wakes while the master listen is under way (a door, a fob, a neighbour).
    veh.plant_mut().wake_bus_for(30_000);
    let before = veh.alert_log().len();
    veh.tick(1_000).await;
    check(
        veh.alert_log()[before..].contains(&AlertEvent::Fault(FaultCode::StartAbandonedCarAwake)),
        "StartAbandonedCarAwake",
    )?;
    check(veh.plant().outputs == OutputMask::NONE, "KILL: M dropped")?;
    check(
        veh.plant().crank_attempts_seen == 0 && !veh.plant().outputs.contains(OutputMask::RUN),
        "never reached RUN or START",
    )?;
    check(veh.sup().latched_fault().is_none(), "no fault saved")?;
    wait_for(&mut veh, 10_000, "Parked", is_parked).await?;
    check(!is_cooldown(&veh), "no cooldown")?;

    // The next start, once the car sleeps, is accepted and runs.
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    relay.shutdown().await;
    Ok("Frames heard during the master listen abandon the start with StartAbandonedCarAwake, KILL, nothing saved, no cooldown".into())
}

async fn scenario_85_trunk_refused_on_quiet_bus_while_charging() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // Driven on the key, then no HS-CAN frame and no PCM reply reaches the module (a dead
    // receiver). The bus looks quiet and speed and RPM are stale, but the alternator is
    // charging: that is not evidence the car is parked.
    key_drive(&mut veh).await?;
    veh.tick(1_000).await;
    veh.plant_mut().hs_silent_unless_asked = true;
    veh.plant_mut().pcm_no_reply = true;
    veh.tick(8_000).await;
    check(
        veh.plant().vbat_mv >= 13_200,
        "battery shows charging voltage",
    )?;
    check(
        veh.can().engine_view(veh.now_ms()).speed_kmh.is_none(),
        "speed is stale",
    )?;
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::TrunkRelease,
        CommandOutcome::Refused(RefusalReason::NotParked),
    )
    .await?;
    check(
        veh.plant().presses_of(FobButton::Trunk) == 0,
        "no TRUNK press",
    )?;

    relay.shutdown().await;
    Ok("Trunk refused with NotParked on a quiet bus with stale speed while the battery shows charging voltage".into())
}

async fn scenario_86_trunk_allowed_after_parking_once_settled() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    key_drive(&mut veh).await?;
    veh.tick(1_000).await;
    key_off_and_park(&mut veh).await?;
    // Right after parking the bus is still awake and speed is no longer answered.
    veh.tick(2_000).await;
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::TrunkRelease,
        CommandOutcome::Refused(RefusalReason::NotParked),
    )
    .await?;
    // A while later the bus is quiet and the battery has settled below running voltage.
    let_car_sleep(&mut veh).await;
    check(veh.plant().vbat_mv < 13_200, "battery at rest")?;
    expect_outcome(
        &relay,
        &mut veh,
        &ios_sk,
        &mut counter,
        Command::TrunkRelease,
        CommandOutcome::Confirmed,
    )
    .await?;
    wait_fob_idle(&mut veh, 3_000).await?;
    check(veh.plant().presses_of(FobButton::Trunk) == 1, "one press")?;
    check(veh.plant().trunk_popped_count == 1, "trunk opened")?;

    relay.shutdown().await;
    Ok("Trunk refused while the bus is still awake after parking, allowed once the bus is quiet and the voltage has settled".into())
}

async fn scenario_87_no_speed_reply_no_crank() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // The engine computer answers RPM but never road speed: START needs both fresh.
    veh.plant_mut().pcm_no_speed_reply = true;
    send_start(&relay, &mut veh, &ios_sk, &mut counter).await?;
    let before = veh.alert_log().len();
    wait_for(
        &mut veh,
        40_000,
        "the start to end",
        is_handing_off_or_cooldown,
    )
    .await?;
    check(
        veh.alert_log()[before..].contains(&AlertEvent::Fault(FaultCode::CanBusFault)),
        "CanBusFault alert",
    )?;
    check(
        veh.plant().crank_attempts_seen == 0 && !veh.plant().outputs.contains(OutputMask::START),
        "START never asserted, no crank",
    )?;
    check(veh.plant().outputs == OutputMask::NONE, "KILL")?;
    wait_for(&mut veh, 5_000, "FaultCooldown", is_cooldown).await?;
    check(veh.sup().latched_fault().is_none(), "nothing latched")?;

    // Repaired: after the cooldown a normal start works.
    veh.plant_mut().pcm_no_speed_reply = false;
    veh.tick(65_000).await;
    let_car_sleep(&mut veh).await;
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;

    relay.shutdown().await;
    Ok("RPM answered but no speed reply: no START, CanBusFault alert, KILL, cooldown, nothing latched; later start runs".into())
}

async fn scenario_88_crank_sag_after_long_park_is_no_lockout() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;

    // Parked for over 30 minutes with a good battery: the settle timer has long expired.
    veh.tick(1_900_000).await;
    check(
        veh.battery().tier() == BatteryTier::Normal,
        "normal tier while parked",
    )?;

    // The crank pulls the battery to about 10 V with RPM still 0 (the monitor is given "engine
    // not confirmed off" during a session, as the firmware does).
    veh.plant_mut().extra_crank_sag_mv = 1_200; // 12.6 - 1.2 - 1.2 = 10.2 V
    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    check(veh.plant().vbat_mv >= 13_200, "the engine runs and charges")?;
    check(!veh.battery().start_locked_out(), "no start lockout")?;
    check(
        veh.battery().tier() == BatteryTier::Normal,
        "no hibernate or warning tier",
    )?;
    check(
        !veh.alert_log()
            .iter()
            .any(|a| matches!(a, AlertEvent::LowBatteryWarning { .. })),
        "no low-battery alert",
    )?;
    veh.tick(5_000).await;
    check(is_remote_running(&veh), "still running")?;

    // The same on the key after another long park: the car still counts as parked while it
    // cranks.
    send_outcome(&relay, &mut veh, &ios_sk, &mut counter, Command::Stop).await?;
    veh.tick(1_900_000).await;
    veh.plant_mut().key_run = true;
    veh.plant_mut().key_cranking = true;
    for _ in 0..20 {
        veh.tick(50).await;
        check(
            !veh.battery().start_locked_out(),
            "no start lockout in a key crank",
        )?;
        check(
            veh.battery().tier() == BatteryTier::Normal,
            "no hibernate in a key crank",
        )?;
    }
    veh.plant_mut().key_cranking = false;
    wait_for(&mut veh, 10_000, "DrivingKey", |v| {
        v.sup().state().is_driving_key()
    })
    .await?;

    relay.shutdown().await;
    Ok("Parked 30+ min, crank sags the battery to ~10 V with RPM 0: a remote start runs, a key start becomes a key drive, no lockout, no hibernate".into())
}

async fn scenario_89_battery_charger_is_not_a_key_drive() -> Result<String, String> {
    let (relay, _, mut veh, _, _) = setup_harness(AMPLE_TTL).await;

    // Parked and asleep, then a battery charger holds the battery at 13.8 V.
    let_car_sleep(&mut veh).await;
    veh.plant_mut().open_circuit_vbat_mv = 13_800;
    veh.tick(120_000).await;
    check(
        veh.plant().vbat_mv >= 13_200,
        "the charger shows charging voltage",
    )?;
    let asked = veh.plant().hs_requests_seen;
    let mut can_on = 0;
    for _ in 0..600 {
        veh.tick(100).await;
        can_on += u32::from(veh.can().can_powered);
    }
    check(
        veh.plant().hs_requests_seen == asked,
        "no request on a sleeping bus",
    )?;
    check(can_on < 90, "CAN is on only for the parked listens")?;
    check(is_parked(&veh), "still parked")?;

    // The bus wakes for a door with the key off: still no request.
    veh.plant_mut().wake_bus_for(20_000);
    veh.tick(20_000).await;
    check(
        veh.plant().hs_requests_seen == asked,
        "no request with the key off",
    )?;

    // A real key start with the charger still on is noticed, and ends normally.
    key_drive(&mut veh).await?;
    check(
        veh.plant().hs_requests_seen > asked,
        "engine requests in a key drive",
    )?;
    key_off_and_park(&mut veh).await?;
    veh.tick(30_000).await;
    let asked = veh.plant().hs_requests_seen;
    veh.tick(120_000).await;
    check(
        veh.plant().hs_requests_seen == asked,
        "requests stop after the drive",
    )?;

    relay.shutdown().await;
    Ok("Battery charger at 13.8 V on a parked car: no requests, CAN off between listens; a key start is still noticed".into())
}

/// The Wi-Fi build without a SIM: drive home, park, start, lose the network and stop.
async fn scenario_90_wifi_instead_of_a_sim() -> Result<String, String> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    let wifi = |veh: &SimVehicle| veh.net.wifi.borrow().expect("a Wi-Fi build");
    let connected = |veh: &SimVehicle| veh.controller.link().is_up();
    *veh.net.wifi.borrow_mut() = Some(WifiSim::default());
    veh.reboot().await;
    veh.tick(1_000).await;
    check(wifi(&veh).radio_on, "searches at boot")?;

    key_drive(&mut veh).await?;
    veh.plant_mut().speed_kmh = 50;
    veh.tick(5_000).await;
    check(!wifi(&veh).radio_on, "the radio is off while driving")?;
    veh.plant_mut().brake_pressed = true;
    veh.tick(500).await;
    veh.plant_mut().speed_kmh = 0;
    veh.tick(500).await;
    veh.plant_mut().brake_pressed = false;
    veh.plant_mut().gear_park = true;
    veh.net.set_wifi_in_reach(true);
    key_off_and_park(&mut veh).await?;
    wait_for(&mut veh, 20_000, "a session after parking", connected).await?;
    let_car_sleep(&mut veh).await;

    start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900).await?;
    let switches = wifi(&veh).switches;
    veh.net.set_wifi_in_reach(false);
    veh.tick(240_000).await;
    check(!connected(&veh), "no session without the network")?;
    check(is_remote_running(&veh), "the run goes on")?;
    veh.net.set_wifi_in_reach(true);
    wait_for(&mut veh, 10_000, "a session in the run", connected).await?;
    check(
        wifi(&veh).switches == switches,
        "the radio is not switched in a run",
    )?;
    let out = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, Command::Stop).await?;
    check(out == CommandOutcome::Confirmed, "stop accepted")?;
    check(veh.plant().outputs == OutputMask::NONE, "every output off")?;

    relay.shutdown().await;
    Ok("Wi-Fi build without a SIM: radio off while driving, session after parking, remote start; the network is lost and found in the run, and the stop arrives".into())
}

#[cfg(test)]
mod tests {
    use rstart_core::{CanProfileConfig, StartMode};

    use super::*;

    #[tokio::test]
    async fn all_end_to_end_scenarios_pass() {
        for parked_rest in [false, true] {
            let results = run_all_scenarios(parked_rest).await;
            assert_eq!(results.map(|r| r.len()), Ok(ALL_SCENARIO_IDS.len()));
        }
    }

    #[tokio::test]
    async fn a_start_that_is_over_at_once_still_closes_the_update_window() {
        let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
        let mut counter = 0;
        let_car_sleep(&mut veh).await;
        for command in [Command::EnableBleOta, Command::Start { run_s: 900 }] {
            let outcome = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, command).await;
            assert_eq!(outcome, Ok(CommandOutcome::Confirmed));
        }

        assert!(!veh.radio().is_enabled());

        // The brake ends the session before the main loop looks at the window again.
        veh.plant_mut().brake_pressed = true;
        wait_for(&mut veh, 20_000, "Parked", is_parked)
            .await
            .unwrap();
        let_car_sleep(&mut veh).await;
        let (now_ms, state) = (veh.now_ms(), &veh.controller.car.state);
        assert!(state.supervisor.vehicle_stationary(now_ms, &state.engine));
        assert!(!veh.ble_window_open());
        relay.shutdown().await;
    }

    /// A Mac that can write nothing more once it `has_sent_all` of the image.
    struct MacWithoutAck<'a> {
        mac: SimMac,
        has_sent_all: &'a Cell<bool>,
    }

    impl BleCentralTransport for MacWithoutAck<'_> {
        async fn write_tx(&mut self, fragment: &[u8]) -> Result<(), String> {
            if self.has_sent_all.get() {
                return Err("GATT TX write failed".into());
            }
            self.mac.write_tx(fragment).await
        }

        async fn recv_rx(&mut self) -> Result<Vec<u8>, String> {
            self.mac.recv_rx().await
        }
    }

    #[tokio::test]
    async fn an_update_whose_last_ack_cannot_be_written_has_succeeded() {
        let (relay, _, mut veh, ios_sk, ota_sk) = setup_harness(AMPLE_TTL).await;
        open_ble_window(&relay, &mut veh, &ios_sk).await.unwrap();
        let has_sent_all = Cell::new(false);
        let mut mac = MacWithoutAck {
            mac: veh.radio().connect(DEFAULT_ATT_MTU),
            has_sent_all: &has_sent_all,
        };
        let image = image_of(2);
        let update = FirmwarePush {
            device_id: veh.device_id,
            client_x25519_priv: MAC_PRIV,
            device_x25519_pub: x25519_public_from_secret(&DEVICE_PRIV),
            ios_ed25519_priv: ios_sk.to_bytes(),
            ota_ed25519_priv: ota_sk.to_bytes(),
            monotonic_counter: veh.controller.saves().state().cmd_counter + 1,
            firmware_version: 2,
            image: &image,
            att_mtu: DEFAULT_BLE_ATT_PAYLOAD,
        };
        let push = BleOtaClient::push_firmware(&mut mac, &update, |sent, total| {
            has_sent_all.set(sent == total)
        });
        assert_eq!(tick_during_push(&mut veh, push).await, Ok(()));
        assert!(has_sent_all.get());
        wait_for(&mut veh, 10_000, "the new image", |v| v.version() == 2)
            .await
            .unwrap();
        relay.shutdown().await;
    }

    #[tokio::test]
    async fn an_image_for_another_board_is_refused_with_nothing_written() {
        let (relay, _, mut veh, ios_sk, ota_sk) = setup_harness(AMPLE_TTL).await;
        open_ble_window(&relay, &mut veh, &ios_sk).await.unwrap();
        let mut mac = veh.radio().connect(DEFAULT_ATT_MTU);
        let update = FirmwarePush {
            device_id: veh.device_id,
            client_x25519_priv: MAC_PRIV,
            device_x25519_pub: x25519_public_from_secret(&DEVICE_PRIV),
            ios_ed25519_priv: ios_sk.to_bytes(),
            ota_ed25519_priv: ota_sk.to_bytes(),
            monotonic_counter: veh.controller.saves().state().cmd_counter + 1,
            firmware_version: 2,
            image: OtaBoard::Waveshare.marker().as_bytes(),
            att_mtu: DEFAULT_BLE_ATT_PAYLOAD,
        };
        let push = BleOtaClient::push_firmware(&mut mac, &update, |_, _| {});
        let error = tick_during_push(&mut veh, push).await.unwrap_err();
        assert!(error.contains("InvalidSignature"), "{error}");
        assert_eq!(veh.ota_state(), OtaState::Idle);
        assert!(veh.slots().borrow().buf.is_empty());
        relay.shutdown().await;
    }

    fn manifest_of(version: u32, ota_sk: &SigningKey) -> OtaManifest {
        let image = image_of(version);
        OtaManifest::sign(
            OtaBoard::LilyGo,
            version,
            image.len() as u32,
            Sha256::digest(&image).into(),
            ota_sk,
        )
    }

    /// An update to version 2 over the relay, which has `image` for it. The first part is lost.
    async fn update_with_a_lost_part(image: Vec<u8>) -> SimVehicle {
        let (relay, _, mut veh, ios_sk, ota_sk) = setup_harness(AMPLE_TTL).await;
        let_car_sleep(&mut veh).await;
        relay.register_ota_image(2, image).await;
        let begin = sign(&ios_sk, &mut 0, Command::OtaBegin(manifest_of(2, &ota_sk)));
        let command = begin_command(&relay, &mut veh, begin).await;
        let begun = |veh: &SimVehicle| veh.ota_state() != OtaState::Idle;
        wait_for(&mut veh, 5_000, "the update", begun)
            .await
            .unwrap();
        veh.net.blackout.set(true);
        veh.take_answers().await;
        veh.net.blackout.set(false);
        let (outcome, _) = completed(command.await.unwrap()).unwrap();
        assert_eq!(outcome, CommandOutcome::Confirmed);
        veh.tick(20_000).await;
        relay.shutdown().await;
        veh
    }

    #[tokio::test]
    async fn a_part_of_an_image_that_did_not_come_is_asked_for_again() {
        let veh = update_with_a_lost_part(image_of(2)).await;
        assert_eq!(veh.version(), 2);
        assert_eq!(veh.slots().borrow().buf, image_of(2));
    }

    #[tokio::test]
    async fn a_damaged_image_from_the_relay_raises_an_alert_that_the_relay_gets() {
        let mut image = image_of(2);
        image[0] ^= 1;
        let veh = update_with_a_lost_part(image).await;
        assert_eq!((veh.version(), veh.ota_state()), (1, OtaState::Idle));
        let failed = AlertEvent::Fault(FaultCode::OtaVerifyFailed);
        assert_eq!(*veh.alert_log(), [failed]);
        assert_eq!(veh.log().alert_count(), 0, "acknowledged");
    }

    #[tokio::test]
    async fn no_update_over_the_relay_begins_above_the_data_cap() {
        let (relay, _, mut veh, ios_sk, ota_sk) = setup_harness(AMPLE_TTL).await;
        let mut store = veh.sec_store();
        let mut state = store.load().await.unwrap();
        state.budget_used_kb = u32::MAX;
        store.save(&state).await.unwrap();
        veh.reboot().await;
        let_car_sleep(&mut veh).await;

        relay.register_ota_image(2, image_of(2)).await;
        let begin = Command::OtaBegin(manifest_of(2, &ota_sk));
        let outcome = send_outcome(&relay, &mut veh, &ios_sk, &mut 0, begin).await;
        let refused = CommandOutcome::Refused(RefusalReason::OtaUnsafeState);
        assert_eq!(outcome, Ok(refused));
        relay.shutdown().await;
    }

    #[tokio::test]
    async fn a_start_waits_for_the_accepted_fob_presses() {
        let (relay, _, mut veh, ios_sk, _) = setup_harness(AMPLE_TTL).await;
        let mut counter = 0;
        let mut outcomes = Vec::new();
        for command in [Command::Unlock, Command::Start { run_s: 900 }] {
            let outcome = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, command).await;
            outcomes.push(outcome.unwrap());
        }
        assert_eq!(veh.plant().presses_of(FobButton::Unlock), 2);
        assert!(!veh.sup().fob_busy());
        // By then the presses have woken the car.
        let car_awake = CommandOutcome::Refused(RefusalReason::CarAwake);
        assert_eq!(outcomes, [CommandOutcome::Confirmed, car_awake]);
        relay.shutdown().await;
    }

    #[tokio::test]
    async fn a_command_to_a_car_without_a_session_times_out() {
        for resting_mv in [12_600, 12_100] {
            let (relay, _, mut veh, ios_sk, _) = setup_harness(Duration::from_millis(200)).await;
            veh.net.blackout.set(true);
            veh.plant_mut().open_circuit_vbat_mv = resting_mv;
            veh.tick(5 * HOUR_MS + 120_000).await;
            assert!(!veh.controller.link().is_up());
            assert_eq!(veh.is_asleep(), resting_mv == 12_100);

            let lock = Command::Lock;
            let result = run_signed_command(&relay, &mut veh, &ios_sk, &mut 0, lock).await;
            assert_eq!(result, RelayCommandResult::TimeoutUnknown);
            relay.shutdown().await;
        }
    }

    /// Proves that a non-default vehicle profile (`CanProfileConfig` with custom OBD request and
    /// response IDs `0x7E2`/`0x7EA` and a `60.0 L` tank, plus `IgnitionConfig` with
    /// `StartMode::HoldUntilRunning` against a PCM that only cranks while the wire is high)
    /// operates cleanly end-to-end without code changes.
    #[tokio::test]
    async fn custom_can_profile_and_ignition_config_end_to_end() {
        let mut can_profile = CanProfileConfig::default_config();
        can_profile.hs_id_uds_req = Some(0x7E2);
        can_profile.hs_id_uds_resp = Some(0x7EA);
        can_profile.tank_capacity_l_x10 = 600; // 60.0 L tank

        let mut plant_cfg = PlantConfig::default_config();
        plant_cfg.can_profile = can_profile;
        plant_cfg.tank_capacity_ml = 60_000.0;
        plant_cfg.initial_fuel_raw_u8 = 128; // ~50% of 60.0 L -> ~30 L -> ~384 km @ 7.8 L/100km
        plant_cfg.pcm_cranks_by_itself = false;

        let mut ign_cfg = IgnitionConfig::default_config();
        ign_cfg.start_mode = StartMode::HoldUntilRunning;

        let (relay, _, wall) = spawn_test_relay(AMPLE_TTL).await;
        let mut veh =
            SimVehicle::connect(relay.local_addr(), wall, plant_cfg, ign_cfg, false).await;
        let ios_sk = command_key();

        // Remote start over the real relay; the engine catches while the request is held.
        let mut counter = 0u64;
        start_and_run(&relay, &mut veh, &ios_sk, &mut counter, 900)
            .await
            .expect("start with a custom profile");
        assert!(
            veh.can().rpm >= 400,
            "PID replies on the custom 0x7EA ID must be decoded"
        );
        assert!(
            veh.plant().crank_attempts_seen == 1 && veh.plant().bypass_was_active_at_crank,
            "one attempt, bypass held while cranking"
        );

        // Verify 60.0 L tank capacity is reflected in estimated range (~384 km at 50% fuel).
        veh.tick(2_000).await;
        let snap = veh.snapshot();
        assert!(
            (360..=410).contains(&snap.range_km),
            "expected ~384 km range for 60.0 L tank at ~50% fuel, got {} km",
            snap.range_km
        );

        // Stop cleanly and verify every output releases.
        let stop_res =
            run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, Command::Stop).await;
        assert!(matches!(
            stop_res,
            RelayCommandResult::Completed {
                outcome: CommandOutcome::Confirmed,
                ..
            }
        ));
        veh.tick(100).await;
        assert_eq!(veh.plant().outputs, OutputMask::NONE);
        veh.tick(4_000).await;
        assert_eq!(veh.sup().state(), IgnitionState::Parked);

        relay.shutdown().await;
    }
}
