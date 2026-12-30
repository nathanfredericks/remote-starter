//! What a parked module takes from the car's battery: the time in each state times [`LOADS`].
//!
//! No current of the board has been measured. Every figure is calculated from data sheets, at the
//! battery (12.6 V) and behind the converter, whose efficiency falls with the load. That is why
//! what is always on takes more from the battery while the processor sleeps.

use rstart_proto::Packet;

use crate::scenarios::{setup_resting_harness, AMPLE_TTL};
use crate::vehicle::SimVehicle;

const HOUR_MS: u64 = 60 * 60_000;

struct Load {
    /// While the processor is awake, while it sleeps, and in the deep sleep (mA).
    awake_ma: f64,
    asleep_ma: f64,
    hibernating_ma: f64,
}

const fn load(awake_ma: f64, asleep_ma: f64) -> Load {
    Load {
        awake_ma,
        asleep_ma,
        hibernating_ma: asleep_ma,
    }
}

/// The deep sleep switches it off, to a few hundredths of a mA.
const fn off_in_hibernation(awake_ma: f64, asleep_ma: f64) -> Load {
    Load {
        hibernating_ma: 0.0,
        ..load(awake_ma, asleep_ma)
    }
}

/// What is always on, with the modem registered and idle.
const LOADS: [Load; 8] = [
    // ESP32. Asleep: 1.6 mA at 3.3 V, with the converter as good as for the antenna below.
    off_in_hibernation(12.9, 1.0),
    // GPS antenna, fed all the time by the unmodified board.
    load(4.8, 6.1),
    // Modem.
    off_in_hibernation(2.0, 2.3),
    // Modem's USB supply through R88.
    load(1.9, 2.2),
    // Charger chip.
    load(0.5, 0.6),
    // LEDs and microphone.
    load(0.4, 0.5),
    // R30.
    load(0.4, 0.4),
    // USB hub, serial chip and R62.
    load(0.2, 0.3),
];

/// The CAN boards, while they have power (mA): 1.0 mA on average in 7.7 % of the time.
const CAN_MA: f64 = 13.0;

/// One keepalive and its answer, with the time that the radio stays on after it (mA s): 0.7 mA on
/// average with one every 180 s.
const KEEPALIVE_MAS: f64 = 126.0;

/// How long the module was in each state (ms), and how many keepalives it sent.
#[derive(Clone, Copy, Default)]
pub struct Meter {
    awake_ms: u64,
    asleep_ms: u64,
    hibernating_ms: u64,
    can_ms: u64,
    keepalives: usize,
}

impl Meter {
    pub(crate) fn add_awake(&mut self, ms: u64, can_on: bool) {
        self.awake_ms += ms;
        self.can_ms += if can_on { ms } else { 0 };
    }

    pub(crate) fn add_asleep(&mut self, ms: u64) {
        self.asleep_ms += ms;
    }

    pub(crate) fn add_hibernating(&mut self, ms: u64) {
        self.hibernating_ms += ms;
    }

    fn total_ms(&self) -> u64 {
        self.awake_ms + self.asleep_ms + self.hibernating_ms
    }

    /// The share of the time asleep (%).
    pub fn asleep_pct(&self) -> f64 {
        100.0 * self.asleep_ms as f64 / self.total_ms() as f64
    }

    /// The share of the time awake (%).
    pub fn awake_pct(&self) -> f64 {
        100.0 * self.awake_ms as f64 / self.total_ms() as f64
    }

    /// The share of the time with the CAN boards on (%).
    pub fn can_pct(&self) -> f64 {
        100.0 * self.can_ms as f64 / self.total_ms() as f64
    }

    /// Average from the battery (mA).
    pub fn average_ma(&self) -> f64 {
        let sum = |current: fn(&Load) -> f64| LOADS.iter().map(current).sum::<f64>();
        let ms = |ms: u64| ms as f64;
        let charge = ms(self.awake_ms) * sum(|load| load.awake_ma)
            + ms(self.asleep_ms) * sum(|load| load.asleep_ma)
            + ms(self.hibernating_ms) * sum(|load| load.hibernating_ma)
            + ms(self.can_ms) * CAN_MA
            + self.keepalives as f64 * KEEPALIVE_MAS * 1_000.0;
        charge / ms(self.total_ms())
    }
}

fn keepalives(vehicle: &SimVehicle) -> usize {
    let sent = vehicle.net.sent.borrow();
    let keepalives = sent
        .iter()
        .filter(|(_, packet)| matches!(packet, Packet::Keepalive { .. }));
    keepalives.count()
}

/// Leaves the car alone for `hours`, with good coverage, and meters the module.
pub async fn meter_park(parked_rest: bool, hours: u64) -> Meter {
    let (relay, _, mut vehicle, ..) = setup_resting_harness(AMPLE_TTL, parked_rest).await;
    // What follows a boot is no part of a long park.
    vehicle.tick(HOUR_MS / 2).await;
    let before = keepalives(&vehicle);
    vehicle.meter = Meter::default();
    vehicle.tick(hours * HOUR_MS).await;
    let meter = Meter {
        keepalives: keepalives(&vehicle) - before,
        ..vehicle.meter
    };
    relay.shutdown().await;
    meter
}

/// Lets the battery get low, and meters the module for `hours` once it hibernates.
pub async fn meter_hibernation(hours: u64) -> Meter {
    let (relay, _, mut vehicle, ..) = setup_resting_harness(AMPLE_TTL, false).await;
    vehicle.plant_mut().open_circuit_vbat_mv = 12_100;
    while !vehicle.is_asleep() {
        vehicle.tick(HOUR_MS / 60).await;
    }
    vehicle.meter = Meter::default();
    vehicle.tick(hours * HOUR_MS).await;
    let meter = vehicle.meter;
    relay.shutdown().await;
    meter
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Today's shares, from which the table was taken: 24.7 mA in all.
    #[test]
    fn the_table_adds_up_to_what_it_was_taken_from() {
        let day = Meter {
            awake_ms: 24 * HOUR_MS,
            asleep_ms: 0,
            hibernating_ms: 0,
            can_ms: 24 * HOUR_MS * 77 / 1_000,
            keepalives: 480,
        };
        let ma = day.average_ma();
        assert!((24.6..=24.9).contains(&ma), "{ma}");
    }

    #[tokio::test]
    async fn a_parked_module_takes_much_less_when_it_rests() {
        let awake = meter_park(false, 2).await;
        let resting = meter_park(true, 2).await;
        assert_eq!(awake.asleep_ms, 0);
        assert_eq!(awake.keepalives, resting.keepalives);
        assert!(resting.asleep_pct() > 90.0);
        let saved_ma = awake.average_ma() - resting.average_ma();
        assert!(saved_ma > 7.0, "{saved_ma}");
    }

    #[tokio::test]
    async fn a_hibernating_module_is_awake_for_30_s_in_15_minutes() {
        let resting = meter_park(true, 2).await;
        let hibernating = meter_hibernation(6).await;
        let awake_pct = hibernating.awake_pct();
        assert!((3.0..4.0).contains(&awake_pct), "{awake_pct}");
        assert!(hibernating.average_ma() < resting.average_ma() - 3.0);
    }
}
