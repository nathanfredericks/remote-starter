//! Hardware abstraction traits and bitflag types for `rstart-core`.
//!
//! All board- and MCU-specific peripherals (relay/output drivers, discrete/analog inputs,
//! CAN transceivers, BLE radio, cellular modem, flash storage, and hardware watchdog) are
//! abstracted behind zero-allocation traits so `rstart-core` remains fully portable and
//! deterministically testable on host targets.

#![allow(async_fn_in_trait)]

use core::ops::{BitAnd, BitOr};

/// Errors returned by hardware abstraction implementations.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HalError {
    /// I2C, SPI, or peripheral bus communication fault.
    BusFault,
    /// The output expander was reset, or lost the set-up of an output pin: outputs that should
    /// be on may be off.
    OutputsReset,
    /// Peripheral operation exceeded its deadline.
    Timeout,
    /// Generic peripheral or transport I/O error.
    IoError,
    /// Requested [`OutputMask`] violated a hardware safety invariant.
    InvalidOutputMask,
    /// Persistent flash or OTA storage read/write/erase failure.
    StorageError,
    /// Cellular modem or GNSS subsystem error.
    ModemError,
    /// Operation is not supported by the current board or driver.
    Unsupported,
}

/// 9-channel vehicle output bitmask.
///
/// Bit order is the MCP23017 pin order in docs/build.md, "Pins": bits `0..=6` are
/// `GPA0..=GPA6`, bit `7` is `GPB0` and bit `9` is `GPB4`. Bit `8` is not an output and is
/// rejected by [`OutputMask::validate_invariants`]. The board support implementation of
/// [`RelayOutputs`] maps bits to pins.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputMask(pub u16);

impl OutputMask {
    /// All outputs de-asserted.
    pub const NONE: Self = Self(0);
    /// Master relay `M` (`GPA0`). Nothing reaches the car unless `M` and one branch relay
    /// are both on.
    pub const M: Self = Self(1 << 0);
    /// Ignition `RUN` relay (`GPA1`).
    pub const RUN: Self = Self(1 << 1);
    /// Accessory `ACC` relay (`GPA2`).
    pub const ACC: Self = Self(1 << 2);
    /// Starter request `START` relay (`GPA3`).
    pub const START: Self = Self(1 << 3);
    /// Immobilizer bypass box trigger (`GPA4`).
    pub const BYPASS: Self = Self(1 << 4);
    /// Fob LOCK button (`GPA5`).
    pub const LOCK: Self = Self(1 << 5);
    /// Fob UNLOCK button (`GPA6`).
    pub const UNLOCK: Self = Self(1 << 6);
    /// Fob TRUNK button (`GPB0`).
    pub const TRUNK: Self = Self(1 << 7);
    /// Fob PANIC button (`GPB4`).
    pub const HORN: Self = Self(1 << 9);

    /// The session outputs fed from, or switching, the `M 87` bus.
    pub const SESSION: Self =
        Self(Self::M.0 | Self::RUN.0 | Self::ACC.0 | Self::START.0 | Self::BYPASS.0);
    /// The four fob button outputs. At most one is on at a time.
    pub const FOB: Self = Self(Self::LOCK.0 | Self::UNLOCK.0 | Self::TRUNK.0 | Self::HORN.0);
    /// Every defined output bit.
    pub const ALL: Self = Self(Self::SESSION.0 | Self::FOB.0);

    /// Returns the raw `u16` bitmask representation.
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// Returns `true` if all bits in `other` are set in `self`.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` if any bit in `other` is set in `self`.
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    /// Returns the bitwise union of `self` and `other`.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns `self` with all bits in `other` cleared.
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Sets all bits in `other` on `self`.
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Enforces hardware safety invariants before writing to the output driver:
    /// - No bit outside [`Self::ALL`].
    /// - `START` requires `M` and `RUN` (the request is only ever made in a session).
    /// - `RUN`, `ACC` and `BYPASS` require `M`.
    /// - At most one of the fob outputs (`LOCK`, `UNLOCK`, `TRUNK`, `HORN`).
    /// - No fob output together with `START`.
    pub const fn validate_invariants(&self) -> Result<(), HalError> {
        if self.0 & !Self::ALL.0 != 0 {
            return Err(HalError::InvalidOutputMask);
        }
        if self.contains(Self::START) && !self.contains(Self::M.union(Self::RUN)) {
            return Err(HalError::InvalidOutputMask);
        }
        if self.intersects(Self::RUN.union(Self::ACC).union(Self::BYPASS))
            && !self.contains(Self::M)
        {
            return Err(HalError::InvalidOutputMask);
        }
        let fob = self.0 & Self::FOB.0;
        if fob.count_ones() > 1 {
            return Err(HalError::InvalidOutputMask);
        }
        if fob != 0 && self.contains(Self::START) {
            return Err(HalError::InvalidOutputMask);
        }
        Ok(())
    }
}

impl BitOr for OutputMask {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitAnd for OutputMask {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

/// One reading of the sense inputs: the voltage at each pin in millivolts.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RawInputs {
    /// `START_SENSE`.
    pub start_mv: u16,
    /// `BRAKE_SENSE`.
    pub brake_mv: u16,
    /// `VBAT_SENSE`, behind its divider.
    pub vbat_mv: u16,
}

/// Snapshot of the safety-critical sense inputs (docs/build.md, "Sense inputs (brake and START)").
///
/// There is no key-sense input.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct InputSnapshot {
    /// `true` when the brake pedal is pressed. A failed or invalid read counts as pressed.
    pub brake: bool,
    /// `true` when the car's START wire is high (`START_SENSE`).
    pub start_sense: bool,
    /// `true` when the latest MCP23017 probe ([`RelayOutputs::probe`]) was answered. Used
    /// only while `M` is on in the master check: an expander that stops answering there
    /// abandons the start. No input pin of the expander is read. `Default` gives `false`.
    pub expander_ok: bool,
    /// Measured vehicle 12 V battery voltage in millivolts.
    pub vbat_mv: u16,
}

/// Engine and bus readings taken from HS-CAN, with staleness already applied.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineView {
    /// Engine speed from a fresh Mode 01 PID `0x0C` reply; `None` if there is no fresh reply.
    pub rpm: Option<u16>,
    /// Road speed (km/h) from a fresh Mode 01 PID `0x0D` reply; `None` if there is none.
    pub speed_kmh: Option<u16>,
    /// Monotonic time (ms) of the newest HS-CAN frame of any ID, if one was ever seen.
    pub last_hs_rx_ms: Option<u64>,
    /// Monotonic time (ms) up to which the CAN receivers were last on and listening. A bus
    /// that nothing listened to is not known to be quiet.
    pub last_listen_ms: Option<u64>,
    /// `Some(true)` in Park, `Some(false)` in another gear, `None` when the gear signal is
    /// not configured or there is no fresh frame.
    pub gear_is_park: Option<bool>,
    /// Proof that the key is off: HS-CAN carries frames, but not the one the PCM sends
    /// while the key is on. `false` also when the bus is silent, which proves nothing.
    pub key_off: bool,
}

/// Which part of the session-start fail-safe self-test failed.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SelfTestFailure {
    /// The expander still answered after the longest stop of the heartbeat.
    HeartbeatDidNotReset,
    /// The expander did not answer again after the heartbeat resumed.
    HeartbeatDidNotRecover,
    /// The expander lost its direction registers while the heartbeat was running (open C2).
    ResetWhilePumping,
    /// The expander still answered while KILL was held low.
    KillDidNotReset,
    /// The expander did not answer again after KILL was released.
    KillDidNotRecover,
}

/// Standard 11-bit CAN frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CanFrame {
    /// 11-bit standard CAN arbitration ID.
    pub id: u16,
    /// Data Length Code (`0..=8`).
    pub dlc: u8,
    /// Frame payload bytes (valid up to `dlc`).
    pub data: [u8; 8],
}

/// Vehicle CAN bus selector.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CanBusId {
    /// High-speed powertrain CAN bus (HS-CAN).
    Hs,
    /// Medium-speed body/comfort CAN bus (MS-CAN).
    Ms,
}

/// GNSS position fix returned by [`CellularModem::acquire_gnss_fix`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct GnssFix {
    /// Latitude in `1e-7` degrees.
    pub lat_e7: i32,
    /// Longitude in `1e-7` degrees.
    pub lon_e7: i32,
    /// Horizontal accuracy estimate in meters.
    pub acc_m: u16,
    /// UTC of the fix as Unix seconds, when the receiver reported a valid time.
    pub utc_unix_s: Option<u32>,
}

/// Monotonic millisecond clock (injectable for isolated deterministic unit tests).
pub trait Clock {
    /// Returns the current monotonic timestamp in milliseconds.
    fn now_ms(&self) -> u64;
    /// Suspends the current task for at least `ms` milliseconds.
    async fn sleep_ms(&self, ms: u64);
}

/// Cryptographically secure pseudorandom number generator.
pub trait Csprng {
    /// Fills `dest` with cryptographically secure random bytes.
    fn fill_bytes(&mut self, dest: &mut [u8]);
}

/// Relay and discrete control output driver interface.
pub trait RelayOutputs {
    /// Atomically applies `mask` to the hardware relay outputs.
    async fn set_outputs(&mut self, mask: OutputMask) -> Result<(), HalError>;
    /// KILL: immediately de-asserts all outputs through the hardware `/RESET` path, without
    /// relying on I2C. The driver re-initialises with every output off on its next use.
    async fn force_hardware_reset(&mut self);
    /// While the module rests (`true`), and until its outputs are needed again (`false`): the
    /// heartbeat stops and KILL holds the expander in reset, so that no output can come on. After
    /// that the expander takes a while to answer, and [`Self::probe`] sets it up with every output
    /// off.
    fn hold_reset(&mut self, hold: bool);
    /// Reads the pin directions of the expander back, to confirm that it answers
    /// ([`InputSnapshot::expander_ok`]) and still has its outputs set up
    /// ([`HalError::OutputsReset`], reported once).
    async fn probe(&mut self) -> Result<(), HalError>;
    /// Runs the session-start heartbeat and KILL self-tests. Called only
    /// with every output off; takes several seconds and leaves every output off.
    async fn fail_safe_self_test(&mut self) -> Result<(), SelfTestFailure>;
    /// `true` while the cabin sensor's supply is on.
    fn is_aux_on(&self) -> bool;
    /// Switches the cabin sensor's supply. After an error it may be on or off:
    /// [`Self::is_aux_on`] is right again from the next [`Self::probe`].
    async fn set_aux_power(&mut self, on: bool) -> Result<(), HalError>;
}

/// Analog inputs of the module.
pub trait SafetyInputs {
    /// Reads brake, `START_SENSE` and battery voltage now.
    fn read_raw(&mut self) -> RawInputs;
    /// Reads the cabin sensor's pin (mV), while its supply is on
    /// ([`RelayOutputs::set_aux_power`]); `None` if there is no reading.
    fn cabin_mv(&mut self) -> Option<u16>;
}

/// Dual-bus CAN interface. HS-CAN can transmit OBD requests; MS-CAN is receive only, in
/// this interface as in the hardware.
pub trait CanBus {
    /// Enables (`true`) or gates off (`false`) CAN transceiver power.
    async fn set_power(&mut self, on: bool) -> Result<(), HalError>;
    /// Returns one waiting frame from either bus, or `None` at once.
    async fn try_recv(&mut self) -> Option<(CanBusId, CanFrame)>;
    /// Transmits an 8-byte UDS/OBD-II diagnostic frame on HS-CAN.
    async fn send_hs_uds(&mut self, id: u16, data: [u8; 8]) -> Result<(), HalError>;
}

/// BLE link-layer change reported by [`BleRadio::take_link_event`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BleLinkEvent {
    /// A central connected (or the ATT MTU exchange finished). `att_mtu` is the negotiated
    /// ATT MTU; the usable write/notify payload is `att_mtu - 3`. Between two centrals there is
    /// always a [`Self::Disconnected`].
    Connected {
        /// Negotiated ATT MTU in bytes (23 when no exchange happened).
        att_mtu: u16,
    },
    /// The central disconnected or the link was lost.
    Disconnected,
}

/// Local BLE GATT peripheral transport for armed OTA updates.
pub trait BleRadio {
    /// Powers on the BLE peripheral and begins advertising the OTA service.
    async fn enable_advertising(&mut self) -> Result<(), HalError>;
    /// Disconnects any active client and powers down the BLE radio.
    async fn disable(&mut self) -> Result<(), HalError>;
    /// Returns `true` if the BLE radio is currently enabled.
    fn is_enabled(&self) -> bool;
    /// Receives one incoming ATT fragment into `buf`, returning `Ok(Some(len))` if available.
    async fn recv_fragment(&mut self, buf: &mut [u8]) -> Result<Option<usize>, HalError>;
    /// Transmits one outgoing ATT fragment.
    async fn send_fragment(&mut self, data: &[u8]) -> Result<(), HalError>;
    /// `true` while sent fragments still wait to leave the radio. Switching it off loses them.
    fn tx_pending(&self) -> bool;
    /// Asks for the connected central, if any, to be disconnected. Its link event follows.
    fn disconnect(&mut self);
    /// Returns the oldest pending link event, if any, without blocking. Events must be
    /// reported in order, before any fragment received on the new link. The default reports
    /// nothing, which keeps the default fragment payload and never resets on disconnect.
    fn take_link_event(&mut self) -> Option<BleLinkEvent> {
        None
    }
}

/// Cellular modem and GNSS interface.
pub trait CellularModem {
    /// Powers on the cellular modem and attaches to the network.
    async fn power_on(&mut self) -> Result<(), HalError>;
    /// Powers off the cellular modem to minimize quiescent current.
    async fn power_off(&mut self) -> Result<(), HalError>;
    /// Takes away the modem's supply until the next power-on. Ends a hang, which nothing else
    /// does, and is the one sure way to have it off.
    async fn cut_supply(&mut self) -> Result<(), HalError>;
    /// Brings the modem to a clean stop before a planned restart of the module, for a board on
    /// which that restart also cuts the modem's supply. The restart may still be called off: then
    /// the modem is used again as after [`Self::power_off`]. The future may be dropped at any
    /// await, because the restart does not wait for ever.
    async fn before_restart(&mut self) {}
    /// Sends a single UDP datagram.
    async fn udp_send(&mut self, data: &[u8]) -> Result<(), HalError>;
    /// Receives a single UDP datagram into `buf`, returning its byte length.
    async fn udp_recv(&mut self, buf: &mut [u8]) -> Result<usize, HalError>;
    /// The processor has slept with the modem on. The first bytes of what the modem said meanwhile
    /// are lost, and they may have said that the connection is gone.
    fn note_wake(&mut self) {}
    /// Attempts to acquire a one-shot GNSS fix within `timeout_ms` milliseconds.
    async fn acquire_gnss_fix(&mut self, timeout_ms: u32) -> Result<Option<GnssFix>, HalError>;
    /// `true` when the last [`Self::power_on`] failed because no SIM is inserted.
    fn no_sim(&self) -> bool {
        false
    }
    /// Whether traffic on the current link counts against the cellular data budget.
    fn metered(&self) -> bool {
        true
    }
    /// Switches the radio of a second link over Wi-Fi on or off, and returns once that is done.
    /// It does not wait for the network. The caller sees to it that no output is on or comes on
    /// meanwhile: the switching can hold the CPU for longer than a tick. For a modem with a
    /// second link, like the five below.
    async fn set_wifi(&mut self, _on: bool) {}
    /// `true` once for every time that the second link has come up, so that a session can be
    /// tried at once.
    fn take_link_up(&mut self) -> bool {
        false
    }
    /// Hears whether the handshake after [`Self::power_on`] succeeded.
    fn note_session(&mut self, _ok: bool) {}
    /// `true` when a better link than the current one is up again.
    fn should_switch(&self) -> bool {
        false
    }
    /// Ends the cellular data session before such a switch. GNSS keeps working.
    async fn release_cellular_data(&mut self) {}
    /// The longest time between two keepalives that the current link allows, if it has a limit.
    fn max_keepalive_ms(&self) -> Option<u64> {
        None
    }
}

/// The running image according to the saved slot selection.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BootRecord {
    /// Selected, and confirmed earlier or never in need of it.
    Confirmed,
    /// Selected, and waiting for its confirmation.
    Unconfirmed {
        /// Boots of this image so far, this one included.
        boots: u8,
    },
    /// Not selected: the bootloader could not start the selected image and took this one.
    FellBack,
}

/// Dual-slot OTA flash storage interface.
pub trait OtaStorage {
    /// Prepares the inactive OTA slot for an image of `image_size` bytes. The implementation
    /// may erase the slot here or lazily, sector by sector, as [`Self::write_chunk`] reaches
    /// each sector.
    async fn begin(&mut self, image_size: u32) -> Result<(), HalError>;
    /// Writes `data` at byte `offset` within the inactive OTA slot.
    async fn write_chunk(&mut self, offset: u32, data: &[u8]) -> Result<(), HalError>;
    /// Reads `out.len()` bytes, at most one chunk, back from `offset` in the inactive OTA slot.
    async fn read_back(&mut self, offset: u32, out: &mut [u8]) -> Result<(), HalError>;
    /// Finalizes the inactive OTA slot and marks it pending verification on next boot.
    async fn finalize_and_stage(&mut self) -> Result<(), HalError>;
    /// Makes the currently running slot the one that boots, for good: confirms it after an
    /// update, or takes back a staged image.
    async fn mark_boot_valid(&mut self) -> Result<(), HalError>;
    /// Reads what the saved slot selection says about the running image, and counts this boot
    /// if the image is unconfirmed. Call it once per boot.
    async fn note_boot(&mut self) -> Result<BootRecord, HalError>;
    /// Triggers rollback to the previously confirmed firmware slot.
    async fn rollback(&mut self) -> Result<(), HalError>;
}

/// Hardware watchdog timer.
pub trait HardwareWatchdog {
    /// Feeds (resets) the hardware watchdog timer.
    fn feed(&mut self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_mask_invariants() {
        let ok = |m: OutputMask| m.validate_invariants() == Ok(());
        let bad = |m: OutputMask| m.validate_invariants() == Err(HalError::InvalidOutputMask);

        assert!(ok(OutputMask::NONE));

        // START needs both M and RUN.
        assert!(bad(OutputMask::START));
        assert!(bad(OutputMask::M | OutputMask::START));
        assert!(bad(OutputMask::RUN | OutputMask::START));
        assert!(ok(OutputMask::M | OutputMask::RUN | OutputMask::START));

        // RUN, ACC and BYPASS each need M.
        for dependent in [OutputMask::RUN, OutputMask::ACC, OutputMask::BYPASS] {
            assert!(bad(dependent), "{dependent:?} without M");
            assert!(ok(OutputMask::M | dependent), "{dependent:?} with M");
        }

        // No fob output with START.
        let fobs = [
            OutputMask::LOCK,
            OutputMask::UNLOCK,
            OutputMask::TRUNK,
            OutputMask::HORN,
        ];
        for f in fobs {
            assert!(
                bad(OutputMask::M | OutputMask::RUN | OutputMask::START | f),
                "{f:?}"
            );
            assert!(
                ok(OutputMask::M | OutputMask::RUN | OutputMask::ACC | f),
                "{f:?}"
            );
            // Fob outputs need no session.
            assert!(ok(f), "{f:?}");
        }

        // At most one fob output, in every pair.
        for a in fobs {
            for b in fobs {
                if a != b {
                    assert!(bad(a | b), "{a:?} with {b:?}");
                    assert!(
                        bad(OutputMask::M | OutputMask::RUN | a | b),
                        "{a:?} with {b:?}"
                    );
                }
            }
        }
        assert_eq!(OutputMask::FOB.bits().count_ones(), 4);

        // Unknown bits are rejected, bit 8 (no output) included.
        assert!(bad(OutputMask(1 << 8)));
        assert!(bad(OutputMask(1 << 10)));
        assert!(bad(OutputMask(0x8000)));
        assert!(bad(OutputMask(OutputMask::M.0 | 0x0400)));
        assert_eq!(OutputMask::ALL.bits(), 0x02FF);

        // Legal full-session masks.
        assert!(ok(OutputMask::SESSION));
        assert!(ok(OutputMask::M
            | OutputMask::RUN
            | OutputMask::ACC
            | OutputMask::BYPASS));
        // ALL cannot be written: it has START with fob outputs, and several fob outputs.
        assert!(bad(OutputMask::ALL));
    }
}
