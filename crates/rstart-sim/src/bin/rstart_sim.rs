//! CLI for `rstart-sim`: run automated scenarios (`scenario all` / `scenario <id>`),
//! the average current of a parked module (`energy`), or interactive vehicle simulation (`interactive`).

use std::io::{self, Write};
use std::time::Duration;

use rstart_proto::Command;
use rstart_sim::energy::{meter_hibernation, meter_park};
use rstart_sim::{run_all_scenarios, run_scenario, run_signed_command, setup_harness};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("scenario") => {
            let target = args.get(1).map(|s| s.as_str()).unwrap_or("all");
            for (parked_rest, module) in [(false, "never rests"), (true, "rests while parked")] {
                if target == "all" {
                    let results = run_all_scenarios(parked_rest).await?;
                    for (id, summary) in &results {
                        println!("[PASS] Scenario {id:02}: {summary}");
                    }
                    println!("\nAll {} scenarios passed ({module}).\n", results.len());
                } else {
                    let id: u8 = target.parse()?;
                    let summary = run_scenario(id, parked_rest).await?;
                    println!("[PASS] Scenario {id:02} ({module}): {summary}");
                }
            }
        }
        Some("energy") => print_energy().await,
        Some("list") => {
            println!("Scenarios: {:?}", rstart_sim::ALL_SCENARIO_IDS);
        }
        Some("interactive") => {
            run_interactive().await?;
        }
        _ => {
            eprintln!("Usage:");
            eprintln!("  rstart_sim scenario all");
            eprintln!("  rstart_sim scenario <id>");
            eprintln!("  rstart_sim energy");
            eprintln!("  rstart_sim list");
            eprintln!("  rstart_sim interactive");
            eprintln!("RSTART_SIM_TRACE=<folder> writes there what the car did in each scenario.");
            std::process::exit(1);
        }
    }
    Ok(())
}

/// The average current of a parked module, for a day and for a week, and of one that hibernates.
/// Calculated, not measured.
async fn print_energy() {
    println!("Average from the battery at 12.6 V, parked with good coverage, calculated:");
    for (parked_rest, module) in [(false, "never rests"), (true, "rests")] {
        for (hours, park) in [(24, "day"), (7 * 24, "week")] {
            let meter = meter_park(parked_rest, hours).await;
            println!(
                "{module}, {park}: {:.1} mA ({:.1} % asleep, CAN on {:.1} %)",
                meter.average_ma(),
                meter.asleep_pct(),
                meter.can_pct()
            );
        }
    }
    let meter = meter_hibernation(24).await;
    println!(
        "hibernates, day: {:.1} mA ({:.1} % awake)",
        meter.average_ma(),
        meter.awake_pct()
    );
}

/// Runs an interactive REPL with a car connected to a local `relay-server`.
async fn run_interactive() -> Result<(), Box<dyn std::error::Error>> {
    let (relay, _, mut veh, ios_sk, _) = setup_harness(Duration::from_secs(15)).await;
    let mut counter = 0u64;

    println!("Remote Starter Interactive Simulator");
    println!("Commands: start, stop, unlock, lock, trunk, panic, drive, park, brake, key, blackout, status, quit");

    let stdin = io::stdin();
    let mut line = String::new();
    loop {
        print!("rstart-sim> ");
        io::stdout().flush()?;
        line.clear();
        if stdin.read_line(&mut line)? == 0 {
            break;
        }
        let cmd = line.trim();
        match cmd {
            "start" => {
                let res = run_signed_command(
                    &relay,
                    &mut veh,
                    &ios_sk,
                    &mut counter,
                    Command::Start { run_s: 900 },
                )
                .await;
                // The start sequence takes about 12 s (self-test, two 3 s listens, bypass lead,
                // PCM wake, crank, 3 s post-crank); step through it.
                veh.tick(15_000).await;
                println!("start -> {res:?} (state {:?})", veh.sup().state());
            }
            "stop" => {
                let res =
                    run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, Command::Stop)
                        .await;
                veh.tick(100).await;
                println!("stop -> {res:?}");
            }
            "unlock" => {
                let res =
                    run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, Command::Unlock)
                        .await;
                // Two 500 ms presses with a 500 ms gap.
                veh.tick(1_600).await;
                println!("unlock -> {res:?}");
            }
            "lock" => {
                let res =
                    run_signed_command(&relay, &mut veh, &ios_sk, &mut counter, Command::Lock)
                        .await;
                veh.tick(500).await;
                println!("lock -> {res:?}");
            }
            "trunk" => {
                let res = run_signed_command(
                    &relay,
                    &mut veh,
                    &ios_sk,
                    &mut counter,
                    Command::TrunkRelease,
                )
                .await;
                veh.tick(1_600).await;
                println!("trunk -> {res:?}");
            }
            "panic" => {
                let res = run_signed_command(
                    &relay,
                    &mut veh,
                    &ios_sk,
                    &mut counter,
                    Command::PanicPress,
                )
                .await;
                veh.tick(600).await;
                println!("panic -> {res:?}");
            }
            "drive" => {
                veh.plant_mut().key_run = true;
                veh.plant_mut().rpm = 2_000;
                veh.plant_mut().speed_kmh = 50;
                veh.tick(3_000).await;
                println!("driving at 50 km/h (state {:?})", veh.sup().state());
            }
            "park" => {
                veh.plant_mut().speed_kmh = 0;
                veh.plant_mut().rpm = 0;
                veh.plant_mut().key_run = false;
                veh.tick(4_000).await;
                println!("parked (state {:?})", veh.sup().state());
            }
            "brake" => {
                let brake_pressed = !veh.plant().brake_pressed;
                veh.plant_mut().brake_pressed = brake_pressed;
                veh.tick(50).await;
                println!("brake_pressed = {brake_pressed}");
            }
            "key" => {
                let key_run = !veh.plant().key_run;
                veh.plant_mut().key_run = key_run;
                veh.tick(10).await;
                println!("key_run = {key_run}");
            }
            "blackout" => {
                veh.net.blackout.set(!veh.net.blackout.get());
                println!("blackout = {}", veh.net.blackout.get());
            }
            "status" => {
                let snap = veh.snapshot();
                println!(
                    "state={:?} rpm={} speed={}km/h vbat={}mV lock={:?} alarm={} blackout={}",
                    snap.vehicle_state,
                    veh.plant().rpm,
                    veh.plant().speed_kmh,
                    snap.vbat_mv,
                    snap.lock_state,
                    veh.plant().alarm_sounding,
                    veh.net.blackout.get()
                );
            }
            "quit" | "exit" => break,
            "" => {}
            other => println!("unknown command: {other}"),
        }
    }

    relay.shutdown().await;
    Ok(())
}
