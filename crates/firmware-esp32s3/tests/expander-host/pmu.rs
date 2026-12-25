//! The AXP2101 driver against a fake chip, in simulated time.
#![allow(dead_code)]

#[path = "../../src/axp2101.rs"]
mod axp2101;
mod clock;

use embedded_hal_async::i2c::{ErrorKind, ErrorType, I2c, Operation};

use axp2101::{reg, Axp2101, AXP2101_ADDR, EXPECTED_CHIP_ID};
use clock::{run, CLOCK};

const DC3_ON: u8 = 1 << 2;
const ALDO2_ON: u8 = 1 << 1;

struct FakeChip {
    registers: [u8; 256],
    transactions: usize,
    /// The transactions, counted from 0, that fail.
    failing: std::ops::Range<usize>,
}

impl FakeChip {
    /// As a module finds it after the low-battery sleep: the modem supply is off.
    fn after_sleep(failing: std::ops::Range<usize>) -> Self {
        let mut registers = [0; 256];
        registers[usize::from(reg::CHIP_ID)] = EXPECTED_CHIP_ID;
        Self {
            registers,
            transactions: 0,
            failing,
        }
    }

    fn holds(&self, register: u8, bit: u8) -> bool {
        self.registers[usize::from(register)] & bit != 0
    }
}

impl ErrorType for &mut FakeChip {
    type Error = ErrorKind;
}

impl I2c for &mut FakeChip {
    async fn transaction(
        &mut self,
        _address: u8,
        operations: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind> {
        let index = self.transactions;
        self.transactions += 1;
        if self.failing.contains(&index) {
            return Err(ErrorKind::Other);
        }
        match operations {
            [Operation::Write([register, value])] => {
                self.registers[usize::from(*register)] = *value;
            }
            [Operation::Write([register]), Operation::Read(value)] => {
                value[0] = self.registers[usize::from(*register)];
            }
            _ => panic!("not a transfer of one register"),
        }
        Ok(())
    }
}

#[test]
fn setup_powers_the_modem_and_the_pull_ups_after_a_few_failed_transfers() {
    let _clock = CLOCK.lock().unwrap();
    let mut chip = FakeChip::after_sleep(0..0);
    run(Axp2101::new_with_addr(&mut chip, AXP2101_ADDR).init()).unwrap();
    for first in 0..chip.transactions {
        let mut chip = FakeChip::after_sleep(first..first + 3);
        let result = run(Axp2101::new_with_addr(&mut chip, AXP2101_ADDR).init());
        assert_eq!(result, Ok(()), "failing from transfer {first}");
        assert!(chip.holds(reg::DCDC_ONOFF, DC3_ON));
        assert!(chip.holds(reg::LDO_ONOFF_0, ALDO2_ON));
    }
}

#[test]
fn modem_supply_goes_off_despite_a_few_failed_transfers_or_is_reported_on() {
    let _clock = CLOCK.lock().unwrap();
    for (failing, goes_off) in [
        (0..0, true),
        (0..1, true),
        (1..4, true),
        (0..usize::MAX, false),
    ] {
        let mut chip = FakeChip::after_sleep(failing);
        chip.registers[usize::from(reg::DCDC_ONOFF)] = 0xFF;
        let result = run(Axp2101::new_with_addr(&mut chip, AXP2101_ADDR).switch_dc3_off());
        assert_eq!(result.is_ok(), goes_off);
        assert_eq!(chip.holds(reg::DCDC_ONOFF, DC3_ON), !goes_off);
    }
}
