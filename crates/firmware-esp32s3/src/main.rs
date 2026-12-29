//! `firmware-esp32s3`: Embassy async firmware entrypoint for the remote start controller on
//! the LilyGo T-SIM7080G-S3 (ESP32-S3, 16 MB Flash / 8 MB PSRAM).
//!
//! # Pins (docs/build.md, "Pins")
//! | GPIO | Function |
//! |---|---|
//! | 1 / 2 | I2C SCL / SDA to the `MCP23017` |
//! | 8 / 9 / 10 | `START_SENSE` / `BRAKE_SENSE` / `VBAT_SENSE` (`ADC1`) |
//! | 11 / 13 | `TWAI` TX / RX (engine bus) |
//! | 14 / 17 / 18 / 47 | `MCP2515` SCK / MOSI / MISO / CS (body bus, receive only) |
//! | 16 | KY-028 cabin sensor output (`ADC2_CH5`), never driven |
//! | 21 | Heartbeat, a 20 Hz software toggle |
//! | 44 | `CAN_PWR_EN` (active low) |
//! | 48 | KILL: an input normally, output-low to kill, never driven high |
//!
//! Board-internal pins: PMU I2C on 15 / 7, modem UART on 4 / 5, PWRKEY 41, DTR 42, RI 3.
//!
//! # Supervision
//! - **Heartbeat and KILL** ([`failsafe`]): the `MCP23017` `/RESET` pin is held high only
//!   while the firmware keeps toggling `GPIO 21`, and is pulled low at once by `GPIO 48`.
//!   With `/RESET` low every output is off and every relay opens.
//! - **Safety tick** ([`Car::tick`](rstart_core::control::Car::tick)): sense inputs, the
//!   ignition supervisor, the CAN buses and the trip in progress are serviced every 5 ms, also
//!   while the main loop waits for the modem. The brake is a KILL.
//! - **Hardware watchdog (`MWDT0`)**: 15 s, fed by the safety tick.
//! - **Crashes** ([`crash`]): a KILL at once, then a restart.
//! - **No flash operation while an output may be on**: while
//!   [`Car::outputs_busy`](rstart_core::control::Car::outputs_busy) (a session, a fob press
//!   running or queued, a bench output) nothing touches flash: no state or trip save, no
//!   offline-log write (it stages in RAM), no OTA write, no `otadata` change. The command
//!   counter is saved before a start is acted on; anything changed meanwhile is saved once the
//!   outputs are idle.
//! - **Offline log** ([`Journal`](rstart_core::control::Journal)): alerts and records go to
//!   `trk_log` and stay there until the relay acknowledges them. Alerts are sent
//!   first and never budget-gated.
//! - **Transport**: Noise-IK X25519 + XChaCha20Poly1305 UDP tunnel, Ed25519 single-use-nonce
//!   command authentication, A/B signed OTA updates.

#![no_std]
#![no_main]

mod at;
mod axp2101;
#[cfg(feature = "bench")]
mod bench;
#[cfg(feature = "bench")]
mod bench_console;
#[cfg(feature = "bench")]
mod bench_outputs;
#[cfg(feature = "bench")]
mod bench_sense;
mod ble_driver;
mod board;
mod can_drivers;
mod config;
mod crash;
mod failsafe;
mod flash_ota;
mod inputs_adc;
#[cfg(feature = "wifi-dev")]
mod link;
mod mcp23017;
mod modem_uart;
mod ota_storage;
mod partitions;
mod restarts;
mod sim7080g;
#[cfg(feature = "bench")]
mod stop_tests;
mod testbuild;
mod timed_i2c;
#[cfg(feature = "wifi-dev")]
mod wifi_link;

use ed25519_dalek::VerifyingKey;
use embassy_executor::Spawner;
use embassy_time::{Duration, Timer};

// The ESP-IDF second-stage bootloader that espflash writes needs this app descriptor.
esp_bootloader_esp_idf::esp_app_desc!();
use esp_hal::gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull};
use esp_hal::i2c::master::{Config as I2cConfig, I2c};
use esp_hal::rng::Rng;
use esp_hal::rtc_cntl::sleep::{LowPower, RtcSleepConfig};
use esp_hal::spi::master::{Config as SpiConfig, Spi};
use esp_hal::time::Rate;
use esp_hal::timer::timg::TimerGroup;
use esp_hal::twai::{BaudRate, TwaiConfiguration, TwaiMode};
use esp_hal::uart::{Config as UartConfig, Uart};
#[cfg(feature = "bench")]
use esp_hal::usb::usb_serial_jtag::{UsbSerialJtag, UsbSerialJtagRx};
#[cfg(feature = "bench")]
use esp_hal::Async;
use esp_println::println;
use esp_storage::FlashStorage;
use rstart_core::control::{BootParts, CarDrivers, Controller, LinkKeys, Next, Settings};
use rstart_core::inputs::InputFilter;
use rstart_core::restarts::{is_reduced, GOOD_RUN_MS};
use rstart_core::{CanBus, CanProfileConfig, HardwareWatchdog, RelayOutputs};
#[cfg(feature = "bench")]
use rstart_proto::UNKNOWN_CABIN_C_X10;

use crate::at::{ModemConfig, ModemTimingConfig};
use crate::axp2101::Axp2101;
#[cfg(feature = "bench")]
use crate::bench::BenchCommand;
#[cfg(feature = "bench")]
use crate::bench_console::BenchConsole;
use crate::ble_driver::EspBleRadio;
use crate::board::{EmbassyClock, EspAlive, EspBoard, EspCsprng};
use crate::can_drivers::{CsSpiDevice, DualCanBus, EspTwai, Mcp2515};
use crate::config::{
    BoardHardwareConfig, FIRMWARE_VERSION, RSTART_APN, RSTART_BLE_CLIENT_STATIC_PUB,
    RSTART_CLIENT_VERIFYING_PUB, RSTART_DEVICE_ID, RSTART_DEVICE_STATIC_PRIV,
    RSTART_OTA_VERIFYING_PUB, RSTART_RELAY_HOST, RSTART_RELAY_PORT, RSTART_SERVER_STATIC_PUB,
};
use crate::failsafe::KillPin;
use crate::flash_ota::{AsyncFlashAdapter, EspWatchdog, RawFlash};
use crate::inputs_adc::{CabinInput, EspSafetyInputs};
use crate::mcp23017::Mcp23017;
use crate::modem_uart::ModemUart;
use crate::ota_storage::{EspOtaStorage, OtaSlot};
use crate::sim7080g::Sim7080g;
use crate::timed_i2c::TimedI2c;

/// How long the engine runs after a start sent from the bench (s).
#[cfg(feature = "bench")]
const BENCH_START_RUN_S: u16 = 900;

/// Reads the bench console's USB port.
#[cfg(feature = "bench")]
#[embassy_executor::task]
async fn bench_task(usb: UsbSerialJtagRx<'static, Async>) {
    bench::read_commands(usb).await
}

/// After a pass of the main loop, which began at `began_ms`: runs the bench commands that switch
/// something on, and keeps what `sense` tells of the main loop. The ticks do the rest.
#[cfg(feature = "bench")]
async fn serve_bench(controller: &mut Controller<EspBoard>, began_ms: u64) {
    while let Some(cmd) = controller.car.bench_parts().0.take_waiting() {
        match cmd {
            BenchCommand::Output(channel, true) => {
                let (console, state, relays) = controller.car.bench_parts();
                console.switch_on(channel, state, relays).await;
            }
            BenchCommand::Start => match controller.bench_start(BENCH_START_RUN_S).await {
                Ok(outcome) => println!("start: {:?}", outcome),
                Err(why) => println!("start: {}", why),
            },
            _ => {}
        }
    }

    let cabin_c_x10 = controller.snapshot().cabin_c_x10;
    let edrx_failed = controller.link().modem().edrx_disable_failed();
    let report = &mut controller.car.bench_parts().0.main_loop;
    report.cabin_c_x10 = (cabin_c_x10 != UNKNOWN_CABIN_C_X10).then_some(cabin_c_x10);
    report.edrx_failed = edrx_failed;
    let pass_ms = config::mono_now_ms().saturating_sub(began_ms);
    report.longest_pass_ms = report.longest_pass_ms.max(pass_ms);
}

#[esp_rtos::main]
async fn main(spawner: Spawner) {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    let hw_cfg = BoardHardwareConfig::default_config();
    // A timer wake from deep sleep can only be the end of the hibernate sleep (the only deep
    // sleep this firmware takes): the wall time saved before it, plus its length, is usable.
    // Empty on a cold boot or any other reset.
    let woke_from_hibernate_timer =
        esp_hal::rtc_cntl::wakeup_cause().contains(esp_hal::rtc_cntl::WakeupSource::Timer);

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0, peripherals.FROM_CPU_INTR0);

    // 1. Hardware watchdog (MWDT0, 15 s timeout).
    let mut watchdog = EspWatchdog::new(timg0.wdt, hw_cfg.watchdog_timeout_ms);
    watchdog.feed();

    println!(
        "rstart firmware v{} boot, {}",
        FIRMWARE_VERSION,
        config::BUILD_MARKER
    );

    // 2. KILL before anything else can energise an output.
    let kill = KillPin::at_boot(peripherals.GPIO48).await;

    //    Heartbeat on GPIO21 (20 Hz software toggle) and, in a bench build, the USB console.
    failsafe::kick();
    match failsafe::heartbeat_task(failsafe::heartbeat_pin(peripherals.GPIO21, &kill)) {
        Ok(token) => spawner.spawn(token),
        Err(_) => println!("heartbeat: task did not start"),
    }
    #[cfg(feature = "bench")]
    {
        let (usb_rx, _usb_tx) = UsbSerialJtag::new(peripherals.USB_DEVICE)
            .into_async()
            .split();
        match bench_task(usb_rx) {
            Ok(token) => spawner.spawn(token),
            Err(_) => println!("bench: task did not start"),
        }
    }
    let reduced = is_reduced(restarts::count_start());
    if reduced {
        println!("*** REDUCED MODE: no outputs, CAN or offline log; link and updates work ***");
    }
    // Bluetooth: the task holds `BT` and brings the radio up only while the update window
    // is open. Without it the window simply never advertises.
    ble_driver::init_heap();
    match ble_driver::ble_task(peripherals.BT) {
        Ok(token) => spawner.spawn(token),
        Err(_) => println!("bluetooth: task did not start"),
    }
    // Dev Wi-Fi uplink: needs the heap above.
    #[cfg(feature = "wifi-dev")]
    let wifi = wifi_link::init(&spawner, peripherals.WIFI);

    // 3. AXP2101 PMU on I2C0 (SDA=GPIO15, SCL=GPIO7). It must be set up before the
    //    MCP23017 is used: ALDO2 feeds the I2C pull-ups of GPIO1 / GPIO2.
    let i2c0 = I2c::new(peripherals.I2C0, I2cConfig::default())
        .expect("I2C0 init")
        .with_sda(peripherals.GPIO15)
        .with_scl(peripherals.GPIO7)
        .into_async();
    let mut pmu = Axp2101::new_with_addr(TimedI2c(i2c0), hw_cfg.axp2101_addr);
    let pmu_ok = pmu.init().await.is_ok();
    println!("pmu: {}", if pmu_ok { "ok" } else { "setup failed" });

    // 4. MCP23017 on I2C1 (SCL=GPIO1, SDA=GPIO2); KILL on GPIO48. /RESET rises once the
    //    heartbeat has pumped for a moment, so the first answer can take a few hundred ms.
    let i2c1 = I2c::new(peripherals.I2C1, I2cConfig::default())
        .expect("I2C1 init")
        .with_sda(peripherals.GPIO2)
        .with_scl(peripherals.GPIO1)
        .into_async();
    let mut relays = Mcp23017::new_with_addr(TimedI2c(i2c1), kill, hw_cfg.mcp23017_addr);
    let mut expander_answers = false;
    for _ in 0..100 {
        failsafe::kick();
        watchdog.feed();
        if relays.init().await.is_ok() {
            expander_answers = true;
            break;
        }
        Timer::after(Duration::from_millis(20)).await;
    }
    if !expander_answers {
        // Never answered: pulse KILL again so nothing it may still hold stays on.
        relays.force_hardware_reset().await;
    }
    println!(
        "expander: {}",
        if expander_answers {
            "answers"
        } else {
            "no answer"
        }
    );

    // 5. Sense inputs on ADC1: START_SENSE (GPIO8), BRAKE_SENSE (GPIO9), VBAT_SENSE (GPIO10).
    //    Cabin sensor (KY-028) on ADC2, GPIO16; not read in the Wi-Fi build (ADC2 and Wi-Fi
    //    cannot work together).
    let has_cabin_sensor = !cfg!(feature = "wifi-dev");
    let safety_inputs = EspSafetyInputs::new(
        peripherals.ADC1,
        peripherals.GPIO8,
        peripherals.GPIO9,
        peripherals.GPIO10,
        has_cabin_sensor.then(|| CabinInput::new(peripherals.ADC2, peripherals.GPIO16)),
    );

    // 6. CAN. The rail is switched on first (CAN_PWR_EN = GPIO44, active low; its 10 kΩ
    //    gate pull-up keeps the rail off until here) so that no pin is ever set up against
    //    an unpowered chip; the proper power-down sequence then runs before the main loop
    //    starts.
    //    Engine bus: TWAI 500 kbit/s, TX=GPIO11, RX=GPIO13.
    //    Body bus: MCP2515 on SPI2, SCK=GPIO14, MOSI=GPIO17, MISO=GPIO18, CS=GPIO47, no INT.
    let can_pwr_en = Output::new(peripherals.GPIO44, Level::Low, OutputConfig::default());
    Timer::after(Duration::from_millis(10)).await;
    let twai_cfg = TwaiConfiguration::new(
        peripherals.TWAI0,
        peripherals.GPIO13,
        peripherals.GPIO11,
        BaudRate::B500K,
        if config::HS_CAN_LISTEN_ONLY {
            TwaiMode::ListenOnly
        } else {
            TwaiMode::Normal
        },
    )
    .into_async();
    // Pulled down, so that the pin does not float with the MCP2515 off or not fitted. The input
    // signal of a configured pin is frozen, so the SPI driver leaves the pull-down on.
    let mcp2515_so = Input::new(
        peripherals.GPIO18,
        InputConfig::default().with_pull(Pull::Down),
    );
    let spi2 = Spi::new(
        peripherals.SPI2,
        SpiConfig::default().with_frequency(Rate::from_mhz(4)),
    )
    .expect("SPI2 init")
    .with_sck(peripherals.GPIO14)
    .with_miso(mcp2515_so.peripheral_input())
    .with_mosi(peripherals.GPIO17)
    .into_async();
    let mcp2515_cs = Output::new(peripherals.GPIO47, Level::High, OutputConfig::default());
    let mcp2515 = Mcp2515::new(
        CsSpiDevice::new(spi2, mcp2515_cs),
        hw_cfg.mcp2515_crystal_hz,
        hw_cfg.ms_can_bitrate,
    )
    .expect("MCP2515 bit timing");
    let mut can = DualCanBus::new_powered(EspTwai::new(twai_cfg), mcp2515, can_pwr_en);
    let _ = can.set_power(false).await;

    // 7. SIM7080G modem on UART1 (RX=GPIO4, TX=GPIO5, 115200 baud, PWRKEY=GPIO41, DTR=GPIO42; RI on GPIO3 is not used).
    let (modem_rx, modem_tx) = Uart::new(
        peripherals.UART1,
        UartConfig::default().with_baudrate(115_200),
    )
    .expect("UART1 init")
    .with_rx(peripherals.GPIO4)
    .with_tx(peripherals.GPIO5)
    .into_async()
    .split();
    match modem_uart::modem_rx_task(modem_rx) {
        Ok(token) => spawner.spawn(token),
        Err(_) => println!("modem: receive task did not start"),
    }
    // GPIO41 drives PWRKEY through an inverting NPN stage: it must rest LOW (released).
    let pwrkey = Output::new(peripherals.GPIO41, Level::Low, OutputConfig::default());
    let dtr = Output::new(peripherals.GPIO42, Level::Low, OutputConfig::default());
    let modem = Sim7080g::new(
        ModemUart(modem_tx),
        pwrkey,
        dtr,
        pmu,
        ModemConfig {
            apn: RSTART_APN,
            relay_host: RSTART_RELAY_HOST,
            relay_port: RSTART_RELAY_PORT,
            timing: ModemTimingConfig::default_config(),
        },
    );
    // Under `wifi-dev` the modem is wrapped: Wi-Fi first, cellular as fallback and for GNSS.
    #[cfg(feature = "wifi-dev")]
    let modem = link::DualLink::new(modem, wifi, config::HAS_CELLULAR);

    // 8. Flash, with what the last boot saved and the two update slots.
    let flash = RawFlash::new(FlashStorage::new(peripherals.FLASH));
    #[cfg(feature = "bench")]
    println!(
        "flash: esp-storage detected {} KiB; firmware uses {} KiB",
        flash.detected_capacity() / 1024,
        flash_ota::FLASH_SIZE / 1024
    );
    let running_slot = OtaSlot::containing(flash_ota::running_image_addr());
    println!("update: running from {:?}", running_slot);

    // 9. The controller, which loads what was saved. Every output is still off.
    #[cfg(feature = "bench")]
    let hooks = BenchConsole::new();
    #[cfg(not(feature = "bench"))]
    let hooks = rstart_core::control::NoHooks;
    let verifying_key = |key| VerifyingKey::from_bytes(key).expect("checked by build.rs");
    let boot_ms = config::mono_now_ms();
    let mut controller = Controller::<EspBoard>::boot(BootParts {
        drivers: CarDrivers {
            outputs: relays,
            inputs: safety_inputs,
            filter: InputFilter::new(
                (hw_cfg.vbat_r_top_kohm, hw_cfg.vbat_r_bot_kohm),
                hw_cfg.vbat_cal,
            ),
            can,
            alive: EspAlive(watchdog),
            clock: EmbassyClock,
            hooks,
            tick_ms: hw_cfg.safety_tick_ms,
        },
        modem,
        keys: LinkKeys {
            device_id: RSTART_DEVICE_ID,
            device_priv: RSTART_DEVICE_STATIC_PRIV,
            relay_pub: RSTART_SERVER_STATIC_PUB,
        },
        radio: EspBleRadio::new(),
        slots: EspOtaStorage::new(flash.clone(), running_slot),
        flash: AsyncFlashAdapter::new(flash),
        rng: EspCsprng(Rng::new()),
        settings: Settings {
            version: FIRMWARE_VERSION,
            ota_key: verifying_key(&RSTART_OTA_VERIFYING_PUB),
            client_key: verifying_key(&RSTART_CLIENT_VERIFYING_PUB),
            ble_client_pub: RSTART_BLE_CLIENT_STATIC_PUB,
            ignition: testbuild::ignition_config(),
            can: if config::HS_CAN_LISTEN_ONLY {
                CanProfileConfig::default_config().listen_only()
            } else {
                CanProfileConfig::default_config()
            },
            ntc: config::CABIN_NTC,
            state_range: partitions::SEC_STORE,
            log_ranges: [partitions::LOG_ALERTS, partitions::LOG_RECORDS],
            gnss_timeout_ms: hw_cfg.gnss_acquire_timeout_ms,
            keepalive_active_ms: hw_cfg.keepalive_active_ms,
            slept_s: woke_from_hibernate_timer.then_some(hw_cfg.hibernate_sleep_secs),
            reduced,
            has_cabin_sensor,
        },
    })
    .await;
    let mut lpwr = LowPower::new(peripherals.LPWR);

    if testbuild::ACTIVE {
        println!("*** TEST BUILD {:?}: never ship ***", testbuild::NAMES);
    }
    #[cfg(feature = "wifi-dev")]
    println!("*** WIFI-DEV BUILD: Wi-Fi uplink enabled (never ship) ***");
    config::print_settings();
    #[cfg(feature = "bench")]
    println!("ready; type 'help' for the bench commands");
    #[cfg(not(feature = "bench"))]
    println!("ready");

    loop {
        let began_ms = config::mono_now_ms();
        if began_ms.saturating_sub(boot_ms) >= GOOD_RUN_MS {
            restarts::forget_crashes();
        }
        match controller.pass().await {
            Next::Again => controller.car.idle().await,
            Next::Restart(why) => {
                println!("restart: {}", why);
                restarts::forget_crashes();
                esp_hal::system::software_reset();
            }
            Next::Sleep => {
                lpwr.set_wakeup_deadline(
                    esp_hal::time::Instant::now()
                        + esp_hal::time::Duration::from_secs(hw_cfg.hibernate_sleep_secs.into()),
                );
                lpwr.sleep_deep(RtcSleepConfig::deep());
            }
        }
        #[cfg(feature = "bench")]
        serve_bench(&mut controller, began_ms).await;
    }
}
