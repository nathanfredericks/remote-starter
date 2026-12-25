//! The three sense inputs read by `ADC1` (docs/build.md, "Sense inputs (brake and
//! START)").
//!
//! | Input | Pin | Circuit | Reading |
//! |---|---|---|---|
//! | `START_SENSE` | `GPIO 8` (`ADC1_CH7`) | 100 kΩ at the tap, 100 kΩ on the board, 10 kΩ to GND | a voltage at the pin |
//! | `BRAKE_SENSE` | `GPIO 9` (`ADC1_CH8`) | the same | a voltage at the pin |
//! | `VBAT_SENSE` | `GPIO 10` (`ADC1_CH9`) | 470 kΩ on top, 51 kΩ to GND | battery mV = pin mV × 521 / 51 |
//!
//! The brake and START inputs are read as voltages, not as logic levels: 12 V through
//! 200 kΩ into 10 kΩ gives only about 0.57 V at the pin, which is below the logic-high
//! threshold of a GPIO.
//!
//! There is no key-sense input.
//!
//! The cabin temperature sensor (KY-028) is read on `ADC2` ([`CabinInput`]): its analogue
//! output reaches `GPIO 16` (`ADC2_CH5`) through 1 kΩ with 100 nF to GND. `ADC2` cannot be
//! read while Wi-Fi is on, so the `wifi-dev` build has no cabin reading.

use esp_hal::analog::adc::{Adc, AdcCalCurve, AdcConfig, AdcPin, Attenuation};
use esp_hal::peripherals::{ADC1, ADC2, GPIO10, GPIO16, GPIO8, GPIO9};
use rstart_core::{RawInputs, SafetyInputs};

/// Upper resistor of the `VBAT_SENSE` divider (kΩ).
pub const VBAT_R_TOP_KOHM: u32 = 470;
/// Lower leg of the `VBAT_SENSE` divider (kΩ): one 51 kΩ.
pub const VBAT_R_BOT_KOHM: u32 = 51;
/// Samples averaged for one `VBAT_SENSE` reading.
pub const VBAT_SAMPLES: u32 = 16;

/// Calibrated `ADC1` pin type: readings come back in millivolts at the pin.
type CalPin<P> = AdcPin<P, ADC1<'static>, AdcCalCurve<ADC1<'static>>>;

/// `START_SENSE`, `BRAKE_SENSE` and `VBAT_SENSE` on `ADC1`, and the cabin sensor.
pub struct EspSafetyInputs {
    adc: Adc<'static, ADC1<'static>, esp_hal::Blocking>,
    start_pin: CalPin<GPIO8<'static>>,
    brake_pin: CalPin<GPIO9<'static>>,
    vbat_pin: CalPin<GPIO10<'static>>,
    /// Newest reading, for the bench printout.
    pub last_raw: RawInputs,
    /// Newest reading of the cabin sensor (mV), for the same.
    pub last_cabin_mv: Option<u16>,
    cabin: Option<CabinInput>,
}

impl EspSafetyInputs {
    /// Takes `ADC1` with its three pins, and the cabin sensor if this build reads it.
    ///
    /// The brake and START inputs use 0 dB attenuation (about 0 to 0.95 V, the best
    /// resolution around their 0.57 V signal). The battery input uses 11 dB (about 0 to
    /// 3.1 V; 16 V on the battery is 1.81 V at the pin).
    pub fn new(
        adc1: ADC1<'static>,
        gpio8: GPIO8<'static>,
        gpio9: GPIO9<'static>,
        gpio10: GPIO10<'static>,
        cabin: Option<CabinInput>,
    ) -> Self {
        let mut cfg = AdcConfig::new();
        let start_pin =
            cfg.enable_pin_with_cal::<_, AdcCalCurve<ADC1<'static>>>(gpio8, Attenuation::_0dB);
        let brake_pin =
            cfg.enable_pin_with_cal::<_, AdcCalCurve<ADC1<'static>>>(gpio9, Attenuation::_0dB);
        let vbat_pin =
            cfg.enable_pin_with_cal::<_, AdcCalCurve<ADC1<'static>>>(gpio10, Attenuation::_11dB);
        Self {
            adc: Adc::new(adc1, cfg),
            start_pin,
            brake_pin,
            vbat_pin,
            last_raw: RawInputs::default(),
            last_cabin_mv: None,
            cabin,
        }
    }
}

impl SafetyInputs for EspSafetyInputs {
    fn read_raw(&mut self) -> RawInputs {
        let start_mv = self.adc.read_blocking(&mut self.start_pin);
        let brake_mv = self.adc.read_blocking(&mut self.brake_pin);
        let mut sum = 0u32;
        for _ in 0..VBAT_SAMPLES {
            sum += u32::from(self.adc.read_blocking(&mut self.vbat_pin));
        }
        self.last_raw = RawInputs {
            start_mv,
            brake_mv,
            vbat_mv: ((sum + VBAT_SAMPLES / 2) / VBAT_SAMPLES) as u16,
        };
        self.last_raw
    }

    fn cabin_mv(&mut self) -> Option<u16> {
        self.last_cabin_mv = self.cabin.as_mut()?.read_mv();
        self.last_cabin_mv
    }
}

/// Samples averaged for one cabin reading.
pub const CABIN_SAMPLES: u32 = 8;
/// Polls of the conversion-done flag allowed per sample before the reading is given up
/// (each poll is a few register reads; a conversion takes tens of microseconds).
const CABIN_MAX_POLLS: u32 = 10_000;

/// The KY-028 cabin sensor output on `GPIO 16` (`ADC2_CH5`), 11 dB attenuation (about 0 to
/// 3.1 V). Read only while the sensor supply (`MCP23017 GPB3`) is on.
pub struct CabinInput {
    adc: Adc<'static, ADC2<'static>, esp_hal::Blocking>,
    pin: AdcPin<GPIO16<'static>, ADC2<'static>, AdcCalCurve<ADC2<'static>>>,
}

impl CabinInput {
    /// Takes `ADC2` and `GPIO 16`. The pin is never driven.
    pub fn new(adc2: ADC2<'static>, gpio16: GPIO16<'static>) -> Self {
        let mut cfg = AdcConfig::new();
        let pin =
            cfg.enable_pin_with_cal::<_, AdcCalCurve<ADC2<'static>>>(gpio16, Attenuation::_11dB);
        Self {
            adc: Adc::new(adc2, cfg),
            pin,
        }
    }

    /// The pin voltage in mV, averaged over [`CABIN_SAMPLES`]; `None` if a conversion did not
    /// finish (the wait is bounded, so it can never stall the supervisory loop).
    pub fn read_mv(&mut self) -> Option<u16> {
        let mut sum = 0u32;
        for _ in 0..CABIN_SAMPLES {
            let mut polls = 0u32;
            let mv = loop {
                match self.adc.read_oneshot(&mut self.pin) {
                    Ok(mv) => break mv,
                    // Not finished yet (`WouldBlock`); the driver has no other error.
                    Err(_) if polls < CABIN_MAX_POLLS => polls += 1,
                    Err(_) => return None,
                }
            };
            sum += u32::from(mv);
        }
        Some(((sum + CABIN_SAMPLES / 2) / CABIN_SAMPLES) as u16)
    }
}
