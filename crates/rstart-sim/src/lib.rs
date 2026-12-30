//! `rstart-sim`: Deterministic vehicle plant simulator, Cat-M1 UDP network
//! simulator, and end-to-end verification suite.

/// The module's Bluetooth radio, with the owner's Mac at its other end.
mod ble_sim;
/// What a parked module takes from the car's battery.
pub mod energy;
/// The module's modem and the mobile network over a local UDP socket.
pub mod net_sim;
/// Deterministic vehicle electrical and mechanical plant model.
pub mod plant;
/// End-to-end automated verification scenarios.
pub mod scenarios;
/// The module's drivers, which act on the simulated car.
mod sim_board;
/// Traces of what the car did, to compare two versions of the code.
mod trace;
/// The simulated car with the real main loop of the module in it.
mod vehicle;

pub use net_sim::NetSim;
pub use plant::{FobButton, FobPressRecord, PlantConfig, SimulatedVehiclePlant};
pub use scenarios::{
    run_all_scenarios, run_scenario, run_signed_command, setup_harness, ALL_SCENARIO_IDS,
};
pub use vehicle::SimVehicle;
