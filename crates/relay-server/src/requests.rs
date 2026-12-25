//! What the app reads and changes: trips, fill-ups, runs, settings and prices.

use crate::edit_error::EditError;
use crate::fuel::{self, InventoryResponse};
use crate::inventory::{BalanceEntry, EntryKind};
use crate::prices::PriceSnapshot;
use crate::records::{RefuelView, TripEntry};
use crate::refuels::{check_edit, ManualRequest};
use crate::runs::IdleSession;
use crate::settings::{MaintenanceRecord, Settings};
use crate::trips::cost_now;
use crate::RelayHandle;
use rstart_proto::TripRecord;

impl RelayHandle {
    // ---------------------------------------------------------------- trips

    /// Trips for `device_id` whose start (or end when unknown) lies in `[from, to]`, oldest first.
    pub(crate) async fn trip_entries(
        &self,
        device_id: [u8; 8],
        from: Option<i64>,
        to: Option<i64>,
    ) -> Vec<TripEntry> {
        let st = self.state.read().await;
        let trips = st.trips.between(&device_id, from, to);
        let mut v: Vec<_> = trips.into_iter().cloned().collect();
        let costs = fuel::costs(&st.ledger(&device_id, None), EntryKind::Trip);
        for t in &mut v {
            t.cost = cost_now(t, &st.prices);
            if let Some(&(cost, price)) = costs.get(&t.trip_id.into()) {
                t.inventory_cost_millicents = cost;
                t.average_price_tenths_cent_per_l = price;
            }
        }
        v
    }

    /// Returns all trip records received for `device_id`, each once.
    pub async fn trips(&self, device_id: [u8; 8]) -> Vec<TripRecord> {
        let st = self.state.read().await;
        let trips = st.trips.of(&device_id).iter();
        trips.map(|t| t.to_record()).collect()
    }

    // -------------------------------------------------------------- refuels

    /// All fill-ups for `device_id` (oldest first) merged with corrections, plus the current
    /// calibration factor and its sample count.
    pub async fn refuel_views(&self, device_id: [u8; 8]) -> (Vec<RefuelView>, f64, usize) {
        let st = self.state.read().await;
        let mut views: Vec<_> = st.refuels.views(&device_id, &st.prices).collect();
        st.add_ledger_costs(&device_id, &mut views);
        let (factor, n) = st.refuels.calibration(&device_id);
        (views, factor, n)
    }

    /// Stores a purchase entered in the app, once per request.
    pub(crate) async fn add_refuel(
        &self,
        device_id: [u8; 8],
        request: ManualRequest,
    ) -> Result<RefuelView, EditError> {
        let mut st = self.state.write().await;
        let st = &mut *st;
        if !st.cars.contains(&device_id) {
            return Err(EditError::UnknownDevice);
        }
        let place = st.place_at(&device_id, request.detected_unix);
        let pricing = st.prices.for_car(&st.settings.of(&device_id));
        let mut view = st
            .refuels
            .add_manual(device_id, request, place, self.now(), pricing)?;
        st.add_ledger_costs(&device_id, std::slice::from_mut(&mut view));
        Ok(view)
    }

    /// Stores a correction for fill-up `refuel_id`. Each field is `None` to keep the previous
    /// correction, `Some(None)` to clear it back to the estimate, or `Some(Some(v))` to set it.
    /// At least one field must be given.
    pub async fn edit_refuel(
        &self,
        device_id: [u8; 8],
        refuel_id: u64,
        actual_litres_ml: Option<Option<u32>>,
        actual_total_millicents: Option<Option<i64>>,
    ) -> Result<RefuelView, EditError> {
        check_edit(actual_litres_ml, actual_total_millicents).map_err(EditError::Invalid)?;
        let mut st = self.state.write().await;
        let st = &mut *st;
        if !st.cars.contains(&device_id) {
            return Err(EditError::UnknownDevice);
        }
        let mut view = st.refuels.edit(
            device_id,
            refuel_id,
            actual_litres_ml,
            actual_total_millicents,
            self.now(),
            &st.prices,
        )?;
        st.add_ledger_costs(&device_id, std::slice::from_mut(&mut view));
        Ok(view)
    }

    pub(crate) async fn remove_refuel(
        &self,
        device_id: [u8; 8],
        refuel_id: u64,
    ) -> Result<(), EditError> {
        let mut st = self.state.write().await;
        if !st.cars.contains(&device_id) {
            return Err(EditError::UnknownDevice);
        }
        st.refuels.remove(device_id, refuel_id)
    }

    // ------------------------------------------------------- fuel and runs

    /// What is in the tank and what it is worth, before the run in progress.
    pub(crate) async fn fuel_inventory(&self, device_id: [u8; 8]) -> InventoryResponse {
        let st = self.state.read().await;
        let now = self.now();
        let active = st.runs.live(&device_id, now).map(|run| {
            // In the ledger as if it ended now, so its cost does not jump when it does.
            let ledger = st.ledger(&device_id, Some(run));
            let costs = fuel::costs(&ledger, EntryKind::Idle);
            run.session.clone().with_cost(&costs)
        });
        let ledger = st.ledger(&device_id, None);
        InventoryResponse {
            tank_litres: self.config.tank_ml as f64 / 1000.0,
            litres_ml: ledger.litres_ml,
            value_millicents: ledger.value_millicents,
            average_price_tenths_cent_per_l: ledger.average_price_tenths_cent_per_l,
            current_price_tenths_cent_per_l: st.price_now(&device_id, now),
            confidence: ledger.confidence,
            active,
        }
    }

    /// Each change of the fuel in the tank, oldest first.
    pub(crate) async fn fuel_history(&self, device_id: [u8; 8]) -> Vec<BalanceEntry> {
        let st = self.state.read().await;
        st.ledger(&device_id, None).entries
    }

    /// The remote runs that have ended, oldest first.
    pub(crate) async fn idle_sessions(&self, device_id: [u8; 8]) -> Vec<IdleSession> {
        let st = self.state.read().await;
        let costs = fuel::costs(&st.ledger(&device_id, None), EntryKind::Idle);
        let ended = st.runs.ended(&device_id);
        let mut sessions: Vec<_> = ended
            .map(|run| run.session.clone().with_cost(&costs))
            .collect();
        sessions.sort_by_key(|s| s.start_unix);
        sessions
    }

    // ------------------------------------------------------------- settings

    /// Settings for `device_id` (defaults when never saved); `None` for unknown devices.
    pub async fn settings(&self, device_id: [u8; 8]) -> Option<Settings> {
        let st = self.state.read().await;
        st.cars
            .contains(&device_id)
            .then(|| st.settings.of(&device_id))
    }

    /// Validates and stores settings.
    pub async fn put_settings(
        &self,
        device_id: [u8; 8],
        settings: Settings,
    ) -> Result<Settings, EditError> {
        settings.validate().map_err(EditError::Invalid)?;
        let mut st = self.state.write().await;
        if !st.cars.contains(&device_id) {
            return Err(EditError::UnknownDevice);
        }
        st.settings
            .put(device_id, settings.clone(), self.now().unix)?;
        Ok(settings)
    }

    /// Maintenance record and the latest odometer reading, `None` for unknown devices.
    pub async fn maintenance(
        &self,
        device_id: [u8; 8],
    ) -> Option<(MaintenanceRecord, Option<u32>)> {
        let st = self.state.read().await;
        let car = st.cars.get(&device_id)?;
        let record = st.settings.maintenance(&device_id)?;
        Some((record, car.live.shadow.odometer_km()))
    }

    /// Logs an oil-change service event at `odometer_km` (optionally updating `oil_interval_km`).
    pub async fn log_oil_change(
        &self,
        device_id: [u8; 8],
        odometer_km: u32,
        interval_km: Option<u32>,
    ) -> Result<(), EditError> {
        let mut st = self.state.write().await;
        let car = st.cars.get(&device_id).ok_or(EditError::UnknownDevice)?;
        let car_km = car.live.shadow.odometer_km();
        st.settings
            .log_oil_change(device_id, odometer_km, interval_km, car_km, self.now().unix)
    }

    // --------------------------------------------------------------- prices

    /// Current prices, history and scraper health.
    pub(crate) async fn price_snapshot(&self) -> PriceSnapshot {
        self.state.read().await.prices.snapshot()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notification_copy::NotificationLevel;
    use crate::prices::{cost_millicents, date_to_unix, parse_nserb};
    use crate::records::RefuelEntry;
    use crate::test_support::*;
    use crate::weather::Weather;
    use crate::{RecordingAlertNotifier, RelayConfig};
    use rstart_proto::{AlertEvent, GpsFix, IdleRecord, Packet};
    use std::sync::Arc;

    /// The fuel gauge rises now. Returns the newest fill-up that the relay then has.
    async fn fill_up(
        relay: &RelayHandle,
        pct_before_x2: u8,
        pct_after_x2: u8,
        location: Option<GpsFix>,
    ) -> RefuelEntry {
        let alert = AlertEvent::RefuelDetected {
            pct_before_x2,
            pct_after_x2,
            location,
        };
        raise(relay, 0, alert).await;
        relay.refuel_views(DEV).await.0.pop().unwrap().entry
    }

    #[tokio::test]
    async fn trip_cost_uses_start_zone_price_in_effect() {
        let relay = relay_with(RelayConfig::new([0x11; 32])).await;
        load_prices(&relay).await;
        let after = date_to_unix("2026-12-05").unwrap() as u32;
        let before = date_to_unix("2026-12-01").unwrap() as u32;

        for sent in [
            // Zone 1 minimum 162.4 c/L: 650 mL costs 105_560 millicents ($1.0556).
            trip(1, after, Some(fix(HALIFAX, 3)), 650),
            // Zone 2 minimum 163.1 c/L.
            trip(2, after, Some(fix(BRIDGEWATER, 3)), 1000),
            // Before the price took effect and no manual price: unknown.
            trip(3, before, Some(fix(HALIFAX, 3)), 650),
            // Out of province, no manual price: unknown, zone None.
            trip(4, after, Some(fix(MONCTON, 3)), 650),
            // A trip sent again is ignored.
            trip(1, after, Some(fix(HALIFAX, 3)), 650),
        ] {
            drive(&relay, sent).await;
        }
        let unknown = [9; 8];
        let sent = Packet::TripPush(trip(1, after, None, 1));
        relay.receive(unknown, sent).await;
        assert!(relay.trips(unknown).await.is_empty());

        let t = relay.trip_entries(DEV, None, None).await;
        assert_eq!(t.len(), 4);
        let by = |id: u32| t.iter().find(|x| x.trip_id == id).unwrap();
        assert_eq!(by(1).cost.zone, Some(1));
        assert_eq!(by(1).cost.cost_millicents, Some(105_560));
        assert_eq!(by(1).cost.price_source.as_deref(), Some("zone"));
        assert_eq!(
            by(1).cost.price_effective_date.as_deref(),
            Some("2026-12-04")
        );
        assert_eq!(by(2).cost.cost_millicents, Some(163_100));
        assert_eq!(by(3).cost.cost_millicents, None);
        assert_eq!(by(4).cost.zone, None);
        assert_eq!(by(4).cost.cost_millicents, None);

        // With a manual price, out of province and pre-price trips use it.
        let mut s = relay.settings(DEV).await.unwrap();
        s.manual_price_tenths_cent = Some(1600);
        relay.put_settings(DEV, s).await.unwrap();
        drive(&relay, trip(5, after, Some(fix(MONCTON, 3)), 1000)).await;
        drive(&relay, trip(6, after, None, 1000)).await;
        let t = relay.trip_entries(DEV, None, None).await;
        let by = |id: u32| t.iter().find(|x| x.trip_id == id).unwrap();
        assert_eq!(by(5).cost.cost_millicents, Some(160_000));
        assert_eq!(by(5).cost.price_source.as_deref(), Some("manual"));
        assert_eq!(
            by(6).cost.cost_millicents,
            Some(160_000),
            "no start fix uses the manual price"
        );

        // Range filter.
        let only = relay
            .trip_entries(
                DEV,
                Some(i64::from(before) - 1),
                Some(i64::from(before) + 1),
            )
            .await;
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].trip_id, 3);
    }

    #[tokio::test]
    async fn a_weekly_price_that_comes_late_counts_from_its_own_day() {
        let friday = date_to_unix("2026-12-11").unwrap() + 15 * 3600;
        let relay = relay_with(RelayConfig::new([0x11; 32]).with_clock(move || friday)).await;
        load_prices(&relay).await;
        let place = Some(fix(HALIFAX, 3));
        let days = [(1, friday - 86_400), (2, friday)];
        for (id, at) in days {
            drive(&relay, trip(id, at as u32, place, 1000)).await;
        }
        let filled = fill_up(&relay, 40, 160, place).await;
        assert_eq!(filled.cost.price_tenths_cent_per_l, Some(1624));

        let new_page = NSERB_HTML
            .replace("2026-12-04", "2026-12-11")
            .replace(">162.4<", ">163.8<");
        relay.ingest_prices(parse_nserb(&new_page).unwrap()).await;

        let costs: Vec<_> = relay
            .trip_entries(DEV, None, None)
            .await
            .into_iter()
            .map(|t| (t.cost.price_effective_date.unwrap(), t.cost.cost_millicents))
            .collect();
        assert_eq!(
            costs,
            [
                ("2026-12-04".into(), Some(162_400)),
                ("2026-12-11".into(), Some(163_800)),
            ]
        );
        let total = Some(cost_millicents(filled.est_litres_ml.into(), 1638));
        let shown = relay.refuel_views(DEV).await.0.remove(0);
        assert_eq!(shown.total_millicents, total);
        let history = relay.fuel_history(DEV).await;
        let bought = history.iter().find(|e| e.kind == EntryKind::Refuel);
        assert_eq!(bought.unwrap().delta_millicents, total);
        // The fill-up itself says the same.
        assert_eq!(shown.inventory_cost_millicents, total);
        assert_eq!(
            shown.average_price_tenths_cent_per_l,
            bought.unwrap().average_price_tenths_cent_per_l
        );
    }

    #[tokio::test]
    async fn refuels_and_inventory_use_the_configured_tank() {
        let mut cfg = cfg_with(Arc::new(RecordingAlertNotifier::new()));
        cfg.tank_ml = 40_000;
        cfg.gauge_full_ml = 44_000;
        let relay = relay_with(cfg).await;

        let e = fill_up(&relay, 40, 160, None).await;
        assert_eq!(e.raw_litres_ml, 24_000);
        assert_eq!(e.est_litres_ml, 26_400);
        let tank = relay.fuel_inventory(DEV).await;
        assert_eq!(tank.tank_litres, 40.0);
        // 20% of 40 L was there before.
        assert_eq!(tank.litres_ml, Some(34_400));

        fill_up(&relay, 20, 120, None).await;
        assert_eq!(relay.fuel_inventory(DEV).await.litres_ml, Some(40_000));
    }

    #[tokio::test]
    async fn refuel_push_cost_and_calibration() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = relay_with(cfg_with(notifier.clone())).await;
        load_prices(&relay).await;

        let e = fill_up(&relay, 40, 160, Some(fix(HALIFAX, 10))).await;
        assert_eq!(e.raw_litres_ml, 30_660);
        assert_eq!(e.est_litres_ml, 31_980);
        assert_eq!(e.cost.cost_millicents, Some(5_193_552));
        let pushes = notifier.pushes().await;
        assert_eq!(pushes.len(), 1);
        assert_eq!(pushes[0].1.body, "About 32.0 L for $51.94.");
        assert_eq!(pushes[0].1.category, Some("rstart.category.refuelDetected"));
        assert_eq!(pushes[0].1.kind, "refuel", "the app's fill-up identifier");
        assert_eq!(pushes[0].1.level, NotificationLevel::Passive);

        // Near-duplicate (same gauge change) is ignored.
        fill_up(&relay, 40, 160, Some(fix(HALIFAX, 10))).await;
        assert_eq!(relay.refuel_views(DEV).await.0.len(), 1);

        // Out of province without a manual price: litres only.
        let e2 = fill_up(&relay, 20, 120, Some(fix(MONCTON, 10))).await;
        assert_eq!(e2.cost.cost_millicents, None);
        assert_eq!(notifier.pushes().await[1].1.body, "About 26.6 L.");

        // Correct the first fill-up: pump said 33.726 L (ratio 1.1) and $52.00.
        let v = relay
            .edit_refuel(DEV, e.refuel_id, Some(Some(33_726)), Some(Some(5_200_000)))
            .await
            .unwrap();
        assert!(!v.estimated);
        assert_eq!(v.litres_ml, 33_726);
        assert_eq!(v.total_millicents, Some(5_200_000));
        // Partial edits merge with the previous correction.
        let v = relay
            .edit_refuel(DEV, e.refuel_id, None, Some(Some(5_300_000)))
            .await
            .unwrap();
        assert_eq!(v.actual_litres_ml, Some(33_726));
        assert_eq!(v.actual_total_millicents, Some(5_300_000));
        // An explicit clear drops that correction and keeps the other.
        let v = relay
            .edit_refuel(DEV, e.refuel_id, None, Some(None))
            .await
            .unwrap();
        assert_eq!(v.actual_litres_ml, Some(33_726));
        assert_eq!(v.actual_total_millicents, None);
        // Validation and not-found.
        assert!(matches!(
            relay.edit_refuel(DEV, e.refuel_id, None, None).await,
            Err(EditError::Invalid(_))
        ));
        assert!(matches!(
            relay
                .edit_refuel(DEV, e.refuel_id, Some(Some(0)), None)
                .await,
            Err(EditError::Invalid(_))
        ));
        // The largest fill-up is 300 L and $1000.
        for (litres, total) in [(300_001, 100_000_000), (300_000, 100_000_001)] {
            assert!(matches!(
                relay
                    .edit_refuel(DEV, e.refuel_id, Some(Some(litres)), Some(Some(total)))
                    .await,
                Err(EditError::Invalid(_))
            ));
        }
        assert_eq!(
            relay.edit_refuel(DEV, 999, Some(Some(1)), None).await,
            Err(EditError::UnknownRefuel)
        );
        assert_eq!(
            relay.edit_refuel([7; 8], 1, Some(Some(1)), None).await,
            Err(EditError::UnknownDevice)
        );

        let (views, factor, n) = relay.refuel_views(DEV).await;
        assert_eq!(views.len(), 2);
        assert_eq!(n, 1);
        assert!((factor - 1.1).abs() < 1e-6);

        // The next fill-up uses the calibrated litres: 30_660 * 1.1 = 33_726 mL.
        let e3 = fill_up(&relay, 10, 130, Some(fix(BRIDGEWATER, 10))).await;
        assert_eq!(e3.raw_litres_ml, 30_660);
        assert_eq!(e3.est_litres_ml, 33_726);
    }

    /// The car reports no place after a drive that ended without a fix. The last position the
    /// relay knows is then from an earlier park.
    #[tokio::test]
    async fn an_unknown_place_is_not_replaced_by_an_earlier_park() {
        let relay = relay_with(RelayConfig::new([0x11; 32])).await;
        load_prices(&relay).await;
        let settings = Settings {
            manual_price_tenths_cent: Some(1800),
            ..Settings::default()
        };
        relay.put_settings(DEV, settings).await.unwrap();
        report(&relay, parked_fix_snapshot(HALIFAX, 0)).await;

        let filled = fill_up(&relay, 40, 160, None).await;
        assert_eq!(filled.location, None);
        assert_eq!(filled.cost.zone, None);
        assert_eq!(filled.cost.price_tenths_cent_per_l, Some(1800));

        // The first gauge reading comes with this remote start, so its price values the tank.
        let run = IdleRecord {
            session_id: 1,
            start_unix: date_to_unix("2026-12-05").unwrap() as u32,
            duration_ms: 60_000,
            fuel_used_ml: Some(20),
            coverage_pct: 100,
            fuel_start_pct_x2: Some(40),
            start_fix: None,
            outcome: rstart_proto::IdleOutcome::Stopped,
        };
        relay.receive(DEV, Packet::IdlePush(run)).await;
        assert_eq!(relay.idle_sessions(DEV).await.len(), 1);
        let opening = &relay.fuel_history(DEV).await[0];
        assert_eq!(opening.average_price_tenths_cent_per_l, Some(1800));
    }

    #[tokio::test]
    async fn persistence_survives_restart() {
        let dir = temp_dir("restart");
        let after = date_to_unix("2026-12-05").unwrap() as u32;
        {
            let relay = relay_with(RelayConfig::new([0x11; 32]).with_data_dir(&dir)).await;
            load_prices(&relay).await;
            let mut s = Settings {
                manual_price_tenths_cent: Some(1600),
                ..Settings::default()
            };
            relay.put_settings(DEV, s.clone()).await.unwrap();
            s.manual_price_tenths_cent = Some(1700);
            relay.put_settings(DEV, s).await.unwrap(); // last write wins
            let mut first = trip(11, after, Some(fix(HALIFAX, 3)), 650);
            first.distance_quality = rstart_proto::DistanceQuality::Estimated;
            drive(&relay, first).await;
            let e = fill_up(&relay, 40, 160, Some(fix(HALIFAX, 10))).await;
            relay
                .edit_refuel(DEV, e.refuel_id, Some(Some(33_726)), None)
                .await
                .unwrap();
            relay
                .log_oil_change(DEV, 123_456, Some(6_000))
                .await
                .unwrap();
            relay.log_oil_change(DEV, 130_000, None).await.unwrap(); // last write wins
            relay
                .set_weather(
                    DEV,
                    Weather {
                        city: "Halifax".into(),
                        city_lat: 44.65,
                        city_lon: -63.57,
                        target_lat_e7: 0,
                        target_lon_e7: 0,
                        low_c: Some(-4),
                        high_c: Some(12),
                        issued: None,
                        fetched_unix: 5,
                    },
                )
                .await;
            relay.shutdown().await;
        }
        let relay = relay_with(RelayConfig::new([0x11; 32]).with_data_dir(&dir)).await;
        let trips = relay.trip_entries(DEV, None, None).await;
        assert_eq!(trips.len(), 1);
        assert_eq!(trips[0].distance_quality, "estimated");
        assert_eq!(trips[0].cost.cost_millicents, Some(105_560));
        assert_eq!(relay.trips(DEV).await[0].trip_id, 11);
        let (views, factor, n) = relay.refuel_views(DEV).await;
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].actual_litres_ml, Some(33_726));
        assert_eq!(n, 1);
        assert!((factor - 1.1).abs() < 1e-6);
        let s = relay.settings(DEV).await.unwrap();
        assert_eq!(s.manual_price_tenths_cent, Some(1700));
        let snap = relay.price_snapshot().await;
        assert_eq!(snap.current.len(), 6);
        assert_eq!(snap.history.len(), 6);
        let (m, _) = relay.maintenance(DEV).await.unwrap();
        assert_eq!(m.last_oil_change_km, Some(130_000));
        assert_eq!(m.oil_interval_km, 6_000);
        assert_eq!(forecast(&relay).await.unwrap().low_c, Some(-4));
        // New fill-up ids continue after the loaded ones.
        let e2 = fill_up(&relay, 10, 100, Some(fix(BRIDGEWATER, 1))).await;
        assert_eq!(e2.refuel_id, 2);
        // Re-ingesting the same prices stores nothing new.
        assert_eq!(
            relay.ingest_prices(parse_nserb(NSERB_HTML).unwrap()).await,
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn trip_without_wall_clock_gets_start_from_end_minus_duration() {
        let relay = relay_with(RelayConfig::new([0x11; 32])).await;
        let mut t = trip(2, 0, None, 500);
        t.end_unix = 0;
        drive(&relay, t).await;
        let e = &relay.trip_entries(DEV, None, None).await[0];
        assert_eq!(i64::from(e.end_unix), e.received_unix);
        assert_eq!(e.start_unix, e.end_unix - 600);
    }
}
