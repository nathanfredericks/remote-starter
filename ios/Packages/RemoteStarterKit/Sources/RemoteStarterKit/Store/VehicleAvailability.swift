import Foundation

/// Whether, and why not, a control can be used. A pure function of the observed state, so the store, `HomePresentation`
/// and the Lock Screen's `GlanceState` share one set of rules.
enum VehicleAvailability {
    /// The car reports a location as hidden while it moves. Without the key that is a tow or a theft.
    static func isMovingWithoutKey(_ snapshot: Snapshot?) -> Bool {
        guard let snapshot else { return false }
        return snapshot.location == .movingHidden && !snapshot.vehicleState.isDriving
    }

    /// What about the car itself rules out a start: a fault, the battery or the fuel. nil when nothing does.
    static func startBlock(in snapshot: Snapshot, lastFault: FaultCode?) -> BlockReason? {
        if snapshot.needsRepair { return .needsRepair }
        switch snapshot.vehicleState {
        case .faultCooldown(let endsAt): return .startPaused(endsAt: endsAt, lastFault: lastFault)
        case .lowBatteryLockout: return .batteryTooLow
        default: break
        }
        if snapshot.startLockout { return .batteryTooLow }
        if let fuel = snapshot.fuel, fuel.percent < FuelReading.startMinimum { return .fuelTooLow }
        return nil
    }

    /// An offline car disables nothing: the relay waits for its next contact, so trying is worthwhile. Without an answer
    /// the command ends as unconfirmed.
    static func evaluate(
        _ kind: VehicleCommand.Kind,
        snapshot: Snapshot?,
        connection: ConnectionState,
        phase: CommandPhase,
        lastFault: FaultCode?,
        runTotalMinutes: Double? = nil
    ) -> Availability {
        let state = snapshot?.vehicleState
        let moving = isMovingWithoutKey(snapshot)

        // State driven visibility.
        switch kind {
        case .start:
            if state?.isEngineActive == true || state?.isDriving == true { return .hidden }
        case .stop:
            if state?.isEngineActive != true { return .hidden }
        case .extendRun:
            if case .remoteRunning = state {} else { return .hidden }
        case .lock, .unlock, .panicPress, .trunkRelease, .requestStatus, .otaBegin, .otaAbort, .enableBleOta:
            // Lock, unlock and panic are presses of the fob and are offered in every state the car can be reached in.
            break
        }

        // The app cannot talk to the relay.
        if connection.isRelayBlocked || connection == .loading && snapshot == nil {
            return .disabled(.relay(connection))
        }
        if phase.isBusy { return .disabled(.busy) }
        if state?.isHibernating == true { return .disabled(.hibernating) }

        switch kind {
        case .trunkRelease:
            // The firmware opens the trunk only when parked with the engine off, and refuses with `NotParked` otherwise.
            if state?.isEngineActive == true || state?.isDriving == true || moving {
                return .disabled(.notParked)
            }
        case .start:
            guard let snapshot else { return .disabled(.statusUnknown) }
            if moving { return .disabled(.movingWithoutKey) }
            if let reason = startBlock(in: snapshot, lastFault: lastFault) { return .disabled(reason) }
        case .extendRun:
            if let total = runTotalMinutes, RunSettings.extensionRoom(totalMinutes: total) <= 0 { return .disabled(.runLimit) }
        case .otaBegin, .enableBleOta:
            guard let snapshot, snapshot.vehicleState.isParked, snapshot.batteryVolts >= BatteryStatus.otaMinimum else {
                return .disabled(.otaUnsafe)
            }
        default:
            break
        }
        return .available
    }
}
