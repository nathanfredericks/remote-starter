//! The three sense inputs read by `ADC1` (docs/build.md, "Sense inputs (brake and
//! START)").
//!
//! | Input | Circuit | Reading |
//! |---|---|---|
//! | `START_SENSE` | 100 kΩ at the tap, 100 kΩ on the board, 10 kΩ to GND | a voltage at the pin |
//! | `BRAKE_SENSE` | the same | a voltage at the pin |
//! | `VBAT_SENSE` | 470 kΩ on top, 51 kΩ to GND | battery mV = pin mV × 521 / 51 |
//!
//! The brake and START inputs are read as voltages, not as logic levels: 12 V through
//! 200 kΩ into 10 kΩ gives only about 0.57 V at the pin, which is below the logic-high
//! threshold of a GPIO.
//!
//! There is no key-sense input.
//!
//! The cabin temperature sensor (KY-028) is read through [`Cabin`], which differs between the
//! boards: its analogue output reaches the pin through 1 kΩ with 100 nF to GND.

use esp_hal::analog::adc::{Adc, AdcCalCurve, AdcConfig, AdcPin, Attenuation};
use esp_hal::peripherals::ADC1;
use rstart_core::{RawInputs, SafetyInputs};

use crate::boards::{
    BrakeSenseGpio, Cabin, CabinParts, StartSenseGpio, VbatSenseGpio, HAS_CABIN_SENSOR,
};

/// Upper resistor of the `VBAT_SENSE` divider (kΩ).
pub const VBAT_R_TOP_KOHM: u32 = 470;
/// Lower leg of the `VBAT_SENSE` divider (kΩ): one 51 kΩ.
pub const VBAT_R_BOT_KOHM: u32 = 51;
/// Samples averaged for one `VBAT_SENSE` reading.
pub const VBAT_SAMPLES: u32 = 16;
/// Samples averaged for one cabin reading.
pub const CABIN_SAMPLES: u32 = 8;

/// Calibrated `ADC1` pin type: readings come back in millivolts at the pin.
type CalPin<P> = AdcPin<P, ADC1<'static>, AdcCalCurve<ADC1<'static>>>;

/// `START_SENSE`, `BRAKE_SENSE` and `VBAT_SENSE` on `ADC1`, and the cabin sensor.
pub struct EspSafetyInputs {
    adc: Adc<'static, ADC1<'static>, esp_hal::Blocking>,
    start_pin: CalPin<StartSenseGpio>,
    brake_pin: CalPin<BrakeSenseGpio>,
    vbat_pin: CalPin<VbatSenseGpio>,
    /// Newest reading, for the bench printout.
    pub last_raw: RawInputs,
    /// Newest reading of the cabin sensor (mV), for the same.
    pub last_cabin_mv: Option<u16>,
    /// Read only while the sensor supply (`MCP23017 GPB3`) is on.
    cabin: Option<Cabin>,
}

impl EspSafetyInputs {
    /// Takes `ADC1` with its three pins, and the cabin sensor if this build reads it.
    ///
    /// The brake and START inputs use 0 dB attenuation (about 0 to 0.95 V, the best
    /// resolution around their 0.57 V signal). The battery input uses 11 dB (about 0 to
    /// 3.1 V; 16 V on the battery is 1.81 V at the pin).
    pub fn new(
        adc1: ADC1<'static>,
        start: StartSenseGpio,
        brake: BrakeSenseGpio,
        vbat: VbatSenseGpio,
        cabin: CabinParts,
    ) -> Self {
        let mut cfg = AdcConfig::new();
        let cabin = HAS_CABIN_SENSOR.then(|| Cabin::new(cabin, &mut cfg));
        let start_pin =
            cfg.enable_pin_with_cal::<_, AdcCalCurve<ADC1<'static>>>(start, Attenuation::_0dB);
        let brake_pin =
            cfg.enable_pin_with_cal::<_, AdcCalCurve<ADC1<'static>>>(brake, Attenuation::_0dB);
        let vbat_pin =
            cfg.enable_pin_with_cal::<_, AdcCalCurve<ADC1<'static>>>(vbat, Attenuation::_11dB);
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
        self.last_cabin_mv = self.cabin.as_mut()?.read_mv(&mut self.adc);
        self.last_cabin_mv
    }
}
