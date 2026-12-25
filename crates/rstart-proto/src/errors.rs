//! Error, refusal, fault, outcome, and alert types for the Remote Starter protocol.

use crate::trip::{GpsFix, ParkSource};

/// Protocol-level encoding, decoding, and cryptographic errors.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ProtoError {
    /// Output or input buffer is too small for the requested operation.
    BufferTooShort,
    /// Frame magic byte did not match [`crate::MAGIC`].
    InvalidMagic(u8),
    /// Frame protocol version is not supported.
    UnsupportedVersion(u8),
    /// Unknown or invalid discriminant tag.
    InvalidTag(u8),
    /// A length field exceeded its allowed bound or did not match the frame.
    InvalidLength,
    /// Unexpected trailing bytes remained after decoding a frame.
    TrailingBytes,
    /// Ed25519 signature verification failed.
    InvalidSignature,
    /// Key bytes were malformed or rejected.
    InvalidKey,
    /// Authenticated encryption, decryption, or key exchange failed.
    CryptoError,
    /// Packet counter was already seen or fell behind the replay window.
    ReplayDetected,
    /// Monotonic counter reached its maximum value.
    CounterOverflow,
    /// Handshake state machine was invoked out of order.
    HandshakeStateError,
    /// CRC32 checksum mismatch.
    CrcMismatch,
    /// Log record sequence numbers were not strictly increasing, did not follow
    /// `prev_last_seq`, or did not match the declared `first_seq`.
    InvalidSequence,
}

/// Reasons a vehicle controller may refuse an authenticated command.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RefusalReason {
    /// Service brake pedal is depressed, blocking remote start.
    BrakePressed = 0,
    /// Vehicle is already being driven with a key/ignition active.
    AlreadyDriving = 1,
    /// Remote start session is already active.
    AlreadyRemoteRunning = 2,
    /// Starter battery voltage is below the safe remote-start threshold.
    LowBatteryLockout = 3,
    /// Controller is in a post-fault cooldown period.
    CooldownActive = 4,
    /// Command monotonic counter was replayed or stale.
    ReplayOrStaleCounter = 5,
    /// Challenge nonce expired or did not match an active challenge.
    ExpiredOrUnknownNonce = 6,
    /// Command Ed25519 signature failed strict verification.
    InvalidSignature = 7,
    /// Vehicle state does not permit starting an OTA update.
    OtaUnsafeState = 8,
    /// OTA manifest version is not strictly newer than the running firmware.
    OtaDowngradeRejected = 9,
    /// Fuel level is below the safe remote-start threshold.
    LowFuelLockout = 10,
    // Number 11 (formerly `UnverifiedVehicleCommand`) is reserved and must never be reused.
    /// Remote run already at the maximum total run time; cannot extend further.
    RunLimitReached = 12,
    /// Vehicle is not parked (key in, moving, or gear not in Park).
    NotParked = 13,
    /// Command argument is outside its allowed range.
    InvalidArgument = 14,
    /// No remote run is active (for example, extending a run that isn't running).
    NotRunning = 15,
    /// The car is awake (key on, or still inside its key-off window), so no session is
    /// started. Not a fault.
    CarAwake = 16,
    /// A self-check found a hardware fault; sessions are refused until it is cleared.
    FaultLatched = 17,
    /// No fuel reading has ever been taken (for example right after install), so the
    /// start is refused.
    FuelUnknown = 18,
    /// The fob press queue is full.
    Busy = 19,
}

impl RefusalReason {
    /// Returns the canonical wire tag (`u8`) for this refusal reason.
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a refusal reason from its canonical wire tag.
    pub const fn from_u8(v: u8) -> Result<Self, ProtoError> {
        match v {
            0 => Ok(Self::BrakePressed),
            1 => Ok(Self::AlreadyDriving),
            2 => Ok(Self::AlreadyRemoteRunning),
            3 => Ok(Self::LowBatteryLockout),
            4 => Ok(Self::CooldownActive),
            5 => Ok(Self::ReplayOrStaleCounter),
            6 => Ok(Self::ExpiredOrUnknownNonce),
            7 => Ok(Self::InvalidSignature),
            8 => Ok(Self::OtaUnsafeState),
            9 => Ok(Self::OtaDowngradeRejected),
            10 => Ok(Self::LowFuelLockout),
            // 11 is reserved (falls through to the error arm).
            12 => Ok(Self::RunLimitReached),
            13 => Ok(Self::NotParked),
            14 => Ok(Self::InvalidArgument),
            15 => Ok(Self::NotRunning),
            16 => Ok(Self::CarAwake),
            17 => Ok(Self::FaultLatched),
            18 => Ok(Self::FuelUnknown),
            19 => Ok(Self::Busy),
            other => Err(ProtoError::InvalidTag(other)),
        }
    }
}

/// Fault codes reported on command abort or asynchronous alert.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FaultCode {
    /// Brake pedal was pressed during an active remote-start session without takeover.
    UnauthorizedBrakeAbort = 0,
    /// Engine stalled during a remote-start run.
    MidRunStall = 1,
    /// Cranking completed without detecting engine RPM.
    CrankFailedNoRpm = 2,
    /// I/O expander bus communication fault.
    ExpanderBusFault = 4,
    /// Vehicle CAN bus communication fault.
    CanBusFault = 5,
    // Reserved numbers, never reused: 3 (formerly `CrankBatterySag`), 6 (formerly
    // `WatchdogRecovered`), 12 (formerly `MasterSenseFault`), 13 (formerly
    // `RelayContactFault`), 15 (formerly `HornStuck`), 19 (formerly `HornSenseFault`).
    /// Downloaded OTA image failed SHA-256 or signature verification.
    OtaVerifyFailed = 7,
    /// Bootloader rolled back to the previous firmware slot.
    OtaRolledBack = 8,
    /// Remote-start run was terminated due to critically low fuel.
    LowFuelCutoff = 9,
    /// START wire high while the START output was off ("START stuck").
    StartStuck = 10,
    /// START wire did not read high during a commanded START request ("START sense fault").
    StartSenseFault = 11,
    /// The heartbeat or KILL self-test failed at session start.
    FailSafeSelfTestFailed = 14,
    /// The engine still reports RPM after KILL ("unplug the OBD connector, then pull F1").
    EngineStillRunning = 16,
    /// A key drive came to a stop with no brake edge seen ("brake sense fault").
    BrakeSenseFault = 17,
    /// Not a hardware fault and nothing is latched: an accepted start was abandoned because
    /// the car turned out to be awake (key on, or inside its key-off window).
    StartAbandonedCarAwake = 18,
}

impl FaultCode {
    /// Returns the canonical wire tag (`u8`) for this fault code.
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a fault code from its canonical wire tag.
    pub const fn from_u8(v: u8) -> Result<Self, ProtoError> {
        match v {
            0 => Ok(Self::UnauthorizedBrakeAbort),
            1 => Ok(Self::MidRunStall),
            2 => Ok(Self::CrankFailedNoRpm),
            4 => Ok(Self::ExpanderBusFault),
            5 => Ok(Self::CanBusFault),
            // 3, 6, 12, 13, 15 and 19 are reserved (fall through to the error arm).
            7 => Ok(Self::OtaVerifyFailed),
            8 => Ok(Self::OtaRolledBack),
            9 => Ok(Self::LowFuelCutoff),
            10 => Ok(Self::StartStuck),
            11 => Ok(Self::StartSenseFault),
            14 => Ok(Self::FailSafeSelfTestFailed),
            16 => Ok(Self::EngineStillRunning),
            17 => Ok(Self::BrakeSenseFault),
            18 => Ok(Self::StartAbandonedCarAwake),
            other => Err(ProtoError::InvalidTag(other)),
        }
    }
}

/// Outcome of executing an authenticated command on the vehicle controller.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    /// Command was accepted and executed successfully.
    Confirmed,
    /// Command was refused prior to execution for a policy or safety reason.
    Refused(RefusalReason),
    /// Command execution began but was aborted due to a hardware or runtime fault.
    FaultAborted(FaultCode),
}

/// Unsolicited alert events pushed from the vehicle controller to the relay.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AlertEvent {
    /// Asynchronous fault condition detected by the controller.
    Fault(FaultCode),
    /// Starter battery voltage dropped below the warning threshold.
    LowBatteryWarning {
        /// Measured battery voltage in millivolts.
        vbat_mv: u16,
    },
    /// Active remote-start timer reached zero and shut the engine down cleanly.
    RemoteStartExpired,
    /// Over-the-air firmware update finished. Sent to the relay once the new firmware has
    /// booted and confirmed itself (`firmware_version` is then the running version), and
    /// over Bluetooth to the Mac as soon as the image is verified and staged, before the
    /// reboot (`firmware_version` is then the staged version, not yet running).
    OtaCompleted {
        /// Firmware version that was booted (relay) or staged (Bluetooth).
        firmware_version: u32,
    },
    // Wire tag 4 (formerly `WatchdogReset`) is reserved and must never be reused.
    /// Engine coolant reached the target warm-up temperature.
    WarmupReady {
        /// Measured coolant temperature in degrees Celsius.
        coolant_c: i16,
    },
    // Wire tag 6: reserved, never reuse.
    /// Vehicle was parked (gear in Park, or key-off fallback). Sent immediately.
    Parked {
        /// What triggered the park event.
        source: ParkSource,
        /// Newest GNSS fix seen during the drive, if any.
        last_fix: Option<GpsFix>,
        /// Fuel level in 0.5% units (`0xFF` = unknown).
        fuel_pct_x2: u8,
        /// Odometer in km (`0` = unknown).
        odometer_km: u32,
    },
    /// A refuel was detected at the start of a drive.
    RefuelDetected {
        /// Averaged fuel level at the end of the previous drive (0.5% units).
        pct_before_x2: u8,
        /// Averaged fuel level at the start of this drive (0.5% units).
        pct_after_x2: u8,
        /// Last parked fix, if any.
        location: Option<GpsFix>,
    },
}

impl AlertEvent {
    /// The kind of alert, without its data: some alerts hold a location, which must not
    /// reach the USB log.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Fault(_) => "fault",
            Self::LowBatteryWarning { .. } => "low battery",
            Self::RemoteStartExpired => "remote start expired",
            Self::OtaCompleted { .. } => "update completed",
            Self::WarmupReady { .. } => "warm-up ready",
            Self::Parked { .. } => "parked",
            Self::RefuelDetected { .. } => "refuel detected",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alert_name_never_holds_a_location() {
        let fix = Some(GpsFix {
            lat_e7: 446_412_345,
            lon_e7: -635_854_321,
            accuracy_m: 5,
            age_s: 0,
        });
        for alert in [
            AlertEvent::Parked {
                source: ParkSource::GearPark,
                last_fix: fix,
                fuel_pct_x2: 100,
                odometer_km: 98_765,
            },
            AlertEvent::RefuelDetected {
                pct_before_x2: 20,
                pct_after_x2: 180,
                location: fix,
            },
        ] {
            assert!(!alert.name().is_empty());
            assert!(!alert.name().bytes().any(|b| b.is_ascii_digit()));
        }
    }

    #[test]
    fn refusal_reason_round_trips_every_tag() {
        for tag in (0..=19u8).filter(|t| *t != 11) {
            let reason = RefusalReason::from_u8(tag).expect("known tag");
            assert_eq!(reason.to_u8(), tag);
        }
        assert_eq!(RefusalReason::from_u8(18), Ok(RefusalReason::FuelUnknown));
        assert_eq!(RefusalReason::from_u8(19), Ok(RefusalReason::Busy));
        assert_eq!(RefusalReason::from_u8(11), Err(ProtoError::InvalidTag(11)));
        assert_eq!(RefusalReason::from_u8(20), Err(ProtoError::InvalidTag(20)));
    }
}
