# Relay HTTP and WebSocket API

All `/v1/*` routes need `Authorization: Bearer <ios_bearer_token>`. `{id}` is the 16-hex-character device id. Errors are `{"error": "message"}` with 400 (bad input), 401, 404 (unknown device, or unknown fill-up on the fill-up PATCH and DELETE), 500 (`Storage failed`: the change could not be written to disk and was not made. Every route that stores something can answer it, although `openapi.json` names it only for the fill-ups) or 504 (`timeout_unknown`, challenge and command only; an unknown device on those two also gives 504, and `ota` and `ws` do not check the device). 409 is never sent.

`openapi.json` next to this file is the machine-readable contract (OpenAPI 3.1, written by utoipa and adjusted for Apple's swift-openapi-generator; see `src/api/openapi.rs`). It covers every `/v1` route and, as the `WsEventDto` schema, every WebSocket frame. `cargo test -p relay-server --test openapi` fails when it is stale; rerun it with `UPDATE_OPENAPI=1` to rewrite it. Some fields stay plain strings so a newer value never breaks an older app; their current values are published as schemas: `lock_state` (`LockStateName`), command `reason` (`RefusalReasonName`), `fault` (`FaultCodeName`) and the parked alert's `source` (`ParkSourceName`).

Units: money is an integer. Prices are **tenths of a cent per litre** (`1546` is 154.6 c/L). Costs and totals are **millicents** (1/1000 of a cent; `$48.10` is `4_810_000`). Volumes are millilitres. Times are Unix seconds. Fuel levels are 0.5 % units (`160` is 80 %). Coordinates are degrees times 1e7 (`lat_e7`, `lon_e7`) except settings, which use plain degrees.

Other routes: `GET /healthz` (no token; 200 with no body, a health check), `GET /v1/devices/{id}/status`, `POST /v1/devices/{id}/challenge`, `POST /v1/devices/{id}/command`, `POST /v1/devices/{id}/ota` (an image of 1 byte to 1.5 MiB, the car's firmware slot; the relay keeps the two newest) and `POST /v1/devices/{id}/maintenance/log-oil-change`. Full shapes are in `openapi.json`.

The `status` body has these fields beyond the shadow itself. `online` uses a 1,300 s window, over twice the longest parked keepalive (600 s over the data cap, else 180 s); `last_seen_ms_ago` is null until the car has been heard. `last_keepalive_state` (the keepalive's compact state byte), `last_keepalive_vbat_mv` and the batch counters come from the car's keepalive and telemetry datagrams, and `maintenance` embeds the maintenance object. `latest_snapshot` is held in memory only, so it is null until the car next speaks after a relay restart. Each keepalive copies its battery voltage into `latest_snapshot.vbat_mv`, so the voltage stays fresh while parked. `latest_snapshot.lock_live` is `true` when `lock_state` was read from the bus this session and `false` when it is the last known value. `latest_snapshot.needs_repair` is `true` when a fault has latched and remote start stays off until someone checks the car. `latest_snapshot.cabin_c_x10` is the cabin temperature in tenths of a degree Celsius, null when unknown (there is no humidity field). The module cannot tell whether the panic alarm is sounding, so the snapshot has no panic state: the app only reports that the panic button was pressed. Every snapshot object (in `status`, command responses and WebSocket frames) has the same fields.

## Challenge and command timing

`POST /v1/devices/{id}/challenge` waits for the car when it is briefly off LTE (modem starting, parked GPS fix). With no session it waits for the car's next handshake. Either datagram of a challenge can get lost, so the relay sends a new one after a third of `command_ttl_secs` (default 15, so 5 s) and then every `command_ttl_secs` until the car answers. After such a repeat it also sends one as soon as it hears from the car again, unless that is only the late answer to an earlier challenge. The whole wait is capped at `challenge_hold_secs` (default 90), then the route returns 504 `timeout_unknown`. Set the client's HTTP timeout above `challenge_hold_secs`. The car keeps one nonce, so only one challenge per car waits at a time: a newer challenge request ends the older one with 504 `timeout_unknown`.

`POST /v1/devices/{id}/command` is never held. It waits `command_ttl_secs` for the result, and repeats the signed command within that time until the result comes. The car runs it only once and answers a repeat with its first outcome. It remembers only its last command, so a newer command ends the repeats of an older one, which then gets 504 if its result was lost. A car with no session gets 504 at once. Signed commands are never stored.

## GET /v1/devices/{device_id}/distance-history?from=&to=

Returns one row per trip id, oldest first, with ties ordered by trip id. Optional inclusive Unix-second bounds apply to the returned start. A missing start uses end minus duration, falling back to end if the start remains zero. A missing end uses receipt time.

```json
{"trips":[{"trip_id":1,"start_unix":123,"distance_m":500,"distance_quality":"estimated"}]}
```

Distance history, full trips and `trip_recorded` events use `legacy`, `odometer`, `estimated`, `incomplete` or `unavailable` for `distance_quality`. Older records without this field read as `legacy`.

## GET /v1/devices/{id}/trips?from=&to=

`from` and `to` are optional inclusive Unix seconds, matched against trip start. Oldest first.

```json
{"trips": [{
  "device_id": "0102030405060708", "trip_id": 5, "received_unix": 1796573000,
  "start_unix": 1796428800, "end_unix": 1796429700, "duration_s": 900,
  "start_fix": {"lat_e7": 446476000, "lon_e7": -635806000, "accuracy_m": 5, "age_s": 4},
  "end_fix": null,
  "odo_start_km": 1000, "odo_end_km": 1012, "distance_m": 11800, "distance_quality": "estimated",
  "fuel_used_ml": 1000, "fuel_method": "Maf",
  "fuel_start_pct_x2": 150, "fuel_end_pct_x2": null, "max_speed_kmh": 100,
  "zone": 1, "price_source": "zone", "price_tenths_cent_per_l": 1540,
  "price_effective_date": "2026-12-04", "cost_millicents": 154000
}]}
```

`trip_id` is the car's number for the trip. After its storage is erased the car starts at a random number. When a number was used before for another trip, the relay stores the new trip under the next free number. A trip that is sent again is stored once.

`distance_m` is the driven distance: a validated odometer delta or distance integrated from fresh speed readings. An incomplete value includes only the recorded portion. Exclude unavailable values from totals, even when the numeric field is zero. It is never the straight line between the two fixes. The firmware sets its wall clock from the relay's `TimeSync` (after each handshake and in answer to each keepalive) or from a GNSS fix. Until the clock is set, for example after a power cut with no network, it sends `0` for both times. The relay then uses its receipt time as `end_unix` and `end_unix - duration_s` as `start_unix`, so a trip recorded in that state shows a late time. `end_fix` is the parked fix taken after the trip.

`fuel_method` is `Unknown`, `Maf`, `LevelDelta` or `Estimate`. Cost is `fuel_used_ml/1000 x` the **minimum** Regular Unleaded Self-Service price of the zone of the **start** fix, in effect at the trip start. The relay looks that price up again whenever it returns a trip or an uncorrected fill-up, so a weekly price that is scraped late still counts from its own day. `price_source` is `"zone"` or `"manual"`; with no zone price (out of province, no start fix, or no price yet) the manual price from settings is used, and if that is unset all four price and cost fields are `null` (cost unknown). `zone` is null outside Nova Scotia. These fields retain the historical market estimate for compatibility. For tank-based driving costs use `inventory_cost_millicents` and `average_price_tenths_cent_per_l`. An explicit null means the cost is unavailable. Purchase edits and delayed uploads can change both fields on subsequent trips.

## GET /v1/devices/{id}/fuel-inventory

The authenticated device endpoint returns `tank_litres` (the tank size from the relay config, default 51.1), `litres_ml`, `value_millicents` (100000 per CAD), `average_price_tenths_cent_per_l`, `current_price_tenths_cent_per_l`, `confidence` and optional `active` remote-start telemetry. The balance covers completed events. The active estimate uses the purchase mix at engine start. It expires after 90 seconds without an update.

The first usable gauge reading seeds an estimated opening balance. Partial purchases add volume and cost. Driving and remote starts draw proportionally from that mix. A market price change alone cannot alter the balance, but a weekly price that is scraped late or corrected can: it counts from its own day, so it changes the cost of an uncorrected fill-up made since then. Fuel that came when no price was known has no value until the next fill-up with a known price, and then takes that price. Confidence can be `unknown`, `initial`, `estimated` or `uncertain`. It is `uncertain` after a drive, fill-up or correction with an unknown amount or price, until the gauge has been read again and a fill-up with a known price adds more than was left in the tank.

## GET /v1/devices/{id}/fuel-inventory/history

Returns chronological `entries` with kind, source ID, Unix time, signed volume and value changes, resulting balance and blended price. Replay derives adjustments for impossible overfills and recovery after gaps. Ordinary gauge noise does not generate transactions. Small purchase detection and sustained drift thresholds await additional vehicle measurements. Adjustments are excluded from spending and usage reports.

## GET /v1/devices/{id}/idle-sessions

Returns completed `sessions` with duration in milliseconds, airflow coverage, outcome, fuel in ml and inventory cost. Measurement stops at starter release. The RPM confirmation window only determines the outcome. A run that the car no longer mentions once it is heard again (its module reset during the run) is stored as `aborted` with the last values it sent, unless the car sends its own record later. Missing fuel measurements and unresolved costs are null. A record with no recoverable start time has `start_unix` zero and `timestamp_estimated` true. It remains in history outside dated totals.

## POST /v1/devices/{id}/refuels

Supply a stable UUID `request_id`, purchase time `detected_unix` and either or both of `actual_total_millicents` and `actual_litres_ml`. Retry the same payload with the same UUID. A dollar-only purchase uses the purchase-time price to infer volume when possible. Measured volume is retained when pricing is missing. A manual entry with no resolved volume has `litres_ml` zero until resolved. No receipt is required.

## DELETE /v1/devices/{id}/refuels/{refuel_id}

Removes a purchase from replay and calibration using a durable deletion record. Repeating the deletion succeeds. The original events remain in append-only storage.

## GET /v1/devices/{id}/refuels

```json
{"refuels": [{
  "device_id": "0102030405060708", "refuel_id": 1, "detected_unix": 1796573100,
  "pct_before_x2": 40, "pct_after_x2": 160,
  "location": {"lat_e7": 446476000, "lon_e7": -635806000, "accuracy_m": 5, "age_s": 30},
  "raw_litres_ml": 30660, "est_litres_ml": 31980,
  "zone": 1, "price_source": "zone", "price_tenths_cent_per_l": 1540,
  "price_effective_date": "2026-12-04", "cost_millicents": 4924920,
  "actual_litres_ml": null, "actual_total_millicents": null, "edited_unix": null,
  "estimated": true, "litres_ml": 31980, "total_millicents": 4924920
}], "calibration_factor": 1.04305284, "calibration_samples": 0}
```

Estimated litres are `(pct_after - pct_before)/2 % x tank_litres x calibration_factor`. `raw_litres_ml` is the same with factor 1.0. `litres_ml` and `total_millicents` are the actual values when corrected, else the estimates (`total_millicents` is null when the price is unknown). `calibration_factor` is the median ratio of directly entered litres to raw litres for detected purchases (initially `gauge_full_litres / tank_litres`; a median is clamped to 0.5 to 2.0) and applies to later fill-ups.

## PATCH /v1/devices/{id}/refuels/{refuel_id}

```json
{"actual_litres_ml": 33000, "actual_total_millicents": 5100000}
```

Both fields are optional but at least one is required. A field you omit keeps its earlier correction, and `null` clears it back to the estimate. With `"replace": true` (default `false`) both fields are replaced instead: a field that is omitted or `null` is cleared, so a client that cannot send an explicit `null` can still clear one (`{"actual_litres_ml": 33000, "replace": true}` sets the litres and clears the total). `actual_litres_ml` is 1 to 300000; `actual_total_millicents` is 1 to 100000000. Returns the updated refuel object (as in the list). 400 for bad values, 404 for an unknown fill-up.

## GET /v1/devices/{id}/fuel-prices

```json
{"current": [{"effective_date": "2026-12-04", "effective_unix": 1796356860, "zone": 1,
              "min_tenths_cent": 1540, "max_tenths_cent": 1570, "fetched_unix": 1796572771}],
 "history": [ /* every stored (effective_date, zone) record, oldest first */ ],
 "stale": false, "last_success_unix": 1796572771, "last_error": null}
```

`current` has the latest price per zone (zones 1 to 6, ordered by zone). The relay scrapes NSERB hourly. A price that NSERB corrects under the same date replaces the first one. After a failed scrape (page changed, newest prices more than 10 days old, effective date more than two weeks ahead, network down) `stale` is true and `last_error` says why; `current` keeps the last known prices.

## GET and PUT /v1/devices/{id}/settings

PUT replaces the whole document and returns it. Omitted fields take their defaults, except `unlocked_reminder_min`, which is off (null) when omitted. GET returns the defaults below for a device that never saved, with the reminder at 5.

```json
{"climate": {"enabled": false, "heat_below_c": -5, "ac_above_c": 25, "notify_mild_days": false,
             "home": null, "home_radius_m": 150},
 "unlocked_reminder_min": 5,
 "manual_price_tenths_cent": null}
```

Run time is not a relay setting: the app signs it into each start command (`run_s`, 60 to 1800). Bounds (400 otherwise): `heat_below_c` -40 to 20; `ac_above_c` 10 to 45 and above `heat_below_c`; `home` null or `{"lat", "lon"}` with lat -90..90 and lon -180..180; `home_radius_m` 50 to 1000; `unlocked_reminder_min` 3, 5, 10 or null (off); `manual_price_tenths_cent` null or 500 to 5000.

Behaviour: when parking inside `home_radius_m + fix accuracy` of `home`, with `enabled`, the relay pushes heat or A/C advice (low below `heat_below_c`, high above `ac_above_c`; mild days only if `notify_mild_days`), at most once per local calendar day per device (kept in memory, so a relay restart can allow one more). Before 15:00 local time (see `utc_offset_minutes` under Storage and config) the text says "Tonight's low" (the coming night's low) and "Tonight and tomorrow look mild"; from 15:00 it says "Tomorrow's low". The high is always tomorrow's. The forecast is for `home` (else the last parked fix) and is fetched only for devices with `enabled` true: with the reminder off the relay makes no weather request about the car. With no fresh fix (older than 60 s) the decision waits until 3 minutes after the key-off (or after the `parked` alert, if that arrives later) for the parked fix, which arrives either as a `ParkedFix` snapshot or as the `end_fix` of the trip that led to this park. `unlocked_reminder_min` minutes after the key-off (or after the `parked` alert, if that arrives later), if the latest telemetry shows unlocked, doors closed and still parked, the relay pushes "Your car is unlocked" once per park. A relay restart drops a reminder that is still waiting, of either kind: that park gets none.

## GET /v1/devices/{id}/maintenance

Same shape as the `maintenance` object in `status`:
`{"last_oil_change_km": 123456, "oil_interval_km": 8000, "km_since_oil_change": 1200, "oil_change_due": false}`. It is persisted across restarts.

`POST /v1/devices/{id}/maintenance/log-oil-change` takes an `interval_km` of 1 to 100000 and an `odometer_km` of at most 1,000 km more than the car's last reading, and never more than 2000000. Anything else is 400, because it would leave the reminder always on or silent for years.

## PUT /v1/devices/{id}/push-token

```json
{"token_hex": "<APNs token>", "kind": "alert"}
```

Registers one of the phone's APNs tokens for the device. `kind` is `alert` (the app's own token, the default when left out), `live_activity` (one running Live Activity), `widgets` or `controls`; any other value is rejected. The token is 64 to 512 hex digits in any case (stored lower case); anything else is 400. The device does not have to be known yet. Returns 204 with no body. Sending a token again makes it the newest; each device keeps its newest 8 of each kind. Alert and background pushes go to the `alert` tokens plus the config's `apns.device_tokens`; the other pushes go only to tokens of their own kind. A registered token is removed when APNs answers 410 or `BadDeviceToken` or `Unregistered`; config tokens are never removed. `live_activity` tokens are also removed once their run has ended. A `live_activity` token registered while a run is on gets the current state at once (or its end, see below).

## WebSocket /v1/devices/{id}/ws

The relay sends a ping every 30 s. It ends the connection when nothing has come from the client since the last one, when the client does not take a frame within 30 s, or when it fell so far behind that it missed events. Then connect again and read the `status`.

Text frames, JSON with a snake_case `type`. Existing: `telemetry`, `alert`. New:

- `trip_recorded`: `{"type":"trip_recorded","device_id":"...","trip": <trip object as above>}`
- `refuel_detected`: `{"type":"refuel_detected","device_id":"...","refuel": <refuel object>}`. The `alert` frame for the same detection (kind `refuel_detected`) follows it, because the fill-up is stored first.
- `prices_updated`: `{"type":"prices_updated","prices": <fuel-prices object with history []>}`, sent to every connected socket when new prices are stored.
- `operator_alert`: `{"type":"operator_alert","message":"..."}`, sent to every socket, for example when the price scrape fails.

Every `alert` frame has `raised_unix`: when the car raised the alert, in Unix seconds, or `null` when the relay cannot place it in time. See "Device offline log ingest" below.

`alert` frames with `kind` `fault` carry `fault`, the fault code name (for example `"StartStuck"`; reserved codes 3, 6, 12, 13, 15 and 19 are never sent). `alert` frames carry `kind` `parked` (`source`, `last_fix`, `fuel_pct_x2`, `odometer_km`) and `refuel_detected` (`pct_before_x2`, `pct_after_x2`, `location`).

## Push notifications (APNs)

Every notification (car alerts and relay-composed pushes) carries `aps.alert` (`title`, `body`), `aps.category`, `aps.thread-id` (`vehicle.<device id>`), `aps.interruption-level` (`passive`, `active` or `time-sensitive`), `aps.sound` `default` unless passive, the `apns-collapse-id` header and a structured `alert` object with a `type`. `apns-priority` is 5 for passive, else 10.

When APNs cannot be reached, is busy or broken (429 or 5xx) or refuses the relay's own provider token, the relay sends the push again after 1, 4, 15 and 40 s, and then gives up. It stops earlier when a newer push has the same collapse id. Any other refusal is final.

**Car alerts.** A push for a car alert reads and behaves exactly like the app's local notification for it: the same title, body, category and interruption level (`src/notification_copy.rs`, pinned with the app by `tests/fixtures/alert_notifications.json`). `apns-collapse-id` is the app's request identifier for that kind, `rstart.<device id>.<kind>` (for example `rstart.a1b2c3d4e5f60718.engineWarm` or `rstart.a1b2c3d4e5f60718.fault.startStuck`); iOS uses it as the push's request identifier, so the push and the app's own notification for the alert are one notification. A low battery alert has the category `rstart.category.batteryLow`, for which the app offers Start Car, only when the car would take a start: parked, 10% fuel or more, no latched fault and no lockout. Below 12.20 V the alert is the car's last notice: its module switches off about an hour later, and the text says so. APNs keeps a push with this category for a day, and the last notice for an hour. `parked` and `refuel_detected` alerts are never pushed raw (the app only logs them). The `alert` object has `type` (`Fault`, `LowBatteryWarning`, `RemoteStartExpired`, `OtaCompleted`, `WarmupReady`), `device_id` and the alert's fields.

Relay-composed pushes (collapse id `rstart.<device id>.climate`, `.walkAwayUnlocked` and `.refuel`, the same as the app's own reminders). Titles are the app's; the fill-up body is the app's too, while the climate and walk-away bodies are the relay's own because the app's sentences describe a different trigger. All are pinned in `tests/fixtures/alert_notifications.json` (`app_notifications`), checked from both sides:

| type | category | when |
|---|---|---|
| `ClimateReminder` | `rstart.category.climateReminder` | parked at home, forecast beyond the thresholds; title "It's cold out", "It's hot out" or "It's mild out"; `data` adds `need` (`heat`, `cool` or `none`) and `forecast_c` (tomorrow's low for heat, high for cool, else null) |
| `WalkAwayUnlocked` | `rstart.category.walkAwayUnlocked` | parked, unlocked, doors closed after `unlocked_reminder_min` (app offers Lock); "Your car is unlocked", "The car is parked and unlocked. Lock it from here." When the lock state is `Unknown`: "Check your car is locked", "The car is parked. Lock it from here." |
| `RefuelDetected` | `rstart.category.refuelDetected` | fill-up detected; "Fill-up detected", body like "About 31.4 L for $48.54." (no price: "About 31.4 L.") |

### Lock Screen and background pushes

These follow the snapshots the car sends live: command results, telemetry, alerts, and offline-log records no more than 10 minutes old (which is how the car's telemetry normally arrives). The state behind them is kept in memory, so a relay restart forgets it.

| push | `apns-push-type` | `apns-topic` | `apns-priority` | `apns-expiration` | tokens |
|---|---|---|---|---|---|
| Live Activity | `liveactivity` | `<bundle_id>.push-type.liveactivity` | 10, or 5 for coolant | the stale date, or for an end the dismissal date | `live_activity` |
| Widget reload | `widgets` | `<bundle_id>.push-type.widgets` | 10 | none | `widgets` |
| Control reload | `controls` | `<bundle_id>.push-type.controls` | 10 | 0 | `controls` |
| Park refresh | `background` | `<bundle_id>` | 5 | now + 300 s | `alert` and config |

**Live Activity.** `aps` holds `timestamp`, `event` (`update` or `end`), `content-state` (the app's `RunActivityState`; dates count from 2001-01-01 UTC, see `tests/fixtures/live_activity.json`) and `stale-date` (starting: 30 s ahead; running: 60 s after the end) or, for an end, `dismissal-date` (15 minutes ahead). Pushed when cranking begins (`starting`), when the engine is running (`running`), when the end moves by more than 30 s, when the coolant first becomes known, changes by 5 °C or first reaches 55 °C, and when the run ends. The end reason is `stalled` when the snapshot came with a `MidRunStall` alert and `failedToStart` when any fault alert came while still cranking (the car reports itself parked while it hands a killed engine off); else `drivingWithKey` when the car is being driven, `failedToStart` or `stalled` on a fault cooldown (from cranking or from running), otherwise `expired` when the run was within 5 s of its end, else `stopped`. A run is also taken to be over, and its tokens ended, when nothing has arrived 60 s after its end (or 5 minutes into cranking), or when cranking begins again while it was running. An end that had no token to go to is kept for 60 s: a `live_activity` token registered then, with no run going, gets it and is not stored. Tokens stored before a relay restart are ended (`stopped`) and removed at the first live snapshot with no run going. None of these pushes carries `aps.alert` or a sound: a failed start alerts through its ordinary car alert. The car logs telemetry only on a material change, so coolant alone reaches the relay with command results, alerts and other changes.

**Reloads.** Payload `{"aps":{"content-changed":true}}`. Widgets reload when the lock state, the vehicle state, the run's end (by more than 30 s), the doors or the fuel (2 % or more) differ from what was last pushed; controls when the engine changes between off, cranking and running remotely. The first snapshot after a restart pushes nothing. Each surface gets at most one push per device per 60 s; a change inside that time is pushed when it is up, if it still holds.

**Park refresh.** Payload `{"aps":{"content-available":1},"refresh":"parked"}`, with no alert, sound or position: it wakes the app so it can fetch where the car parked. Sent once per park (a live `parked` alert), at the first position no more than 3 minutes old, from the alert, a snapshot or the trip record. Independent of the climate reminder setting.

## Storage and config

Append-only JSON-lines files (`.jsonl`) in `data_dir` (default `./relay-data`). A backup needs the whole folder:

- Trips: `trips`.
- Fill-ups: `refuels` (detected), `manual_refuels` (entered in the app), `refuel_edits` (corrections) and `removed_refuels` (deletions).
- Remote runs: `idle` (ended runs) and `idle_anchors` (start times of runs in progress).
- The fuel balance: `fuel_openings` (the first gauge reading of each car).
- `prices`, `settings`, `maintenance`, `weather` and `push_tokens`.
- `handshakes`: the car's handshakes accepted so far, which are never accepted again. Without this file, someone who recorded them could cut the car off from the relay.
- The device log (see the last section): `log_records`, `log_alerts`, `log_cursors` and `log_anchors`.

Each append is fsynced. The directory and files are created for the relay's user only (0700 and 0600); ones that already exist keep their permissions, so run `chmod -R go= <data_dir>` once on an older one. Settings, maintenance and weather are last-write-wins; `push_tokens` is replayed in order (add and remove records, each with the token's kind; a line without one is an `alert` token). Optional config keys: `challenge_hold_secs` (default 90), `data_dir`, `zones_path`, `nserb_url`, `weather_url`, `fetch_interval_secs` (60 or more, default 3600), `external_fetch_enabled` (default true), `allow_dev_secrets` (default false). An empty `nserb_url` or `weather_url` switches off that download only; fuel prices are Nova Scotia only, forecasts Canada only, and dates on the price page are Halifax time. `utc_offset_minutes` (standard time, default -240, -720 to 840) and `daylight_saving` (default true, North American rules) set the local day and hour of the climate reminder.

**Secrets.** The relay refuses to start with the built-in development static key, the development bearer token (`dev-insecure-token`), the one in `relay.example.json` or an empty one when `udp_bind` or `http_bind` is anything but a loopback address, unless `allow_dev_secrets` (env `RELAY_ALLOW_DEV_SECRETS=1`) is true. On loopback the dev values still run with no extra configuration. `require_prod_secrets` (env `RELAY_REQUIRE_PROD_SECRETS=1`) refuses them on any address and cannot be overridden. Put the relay behind TLS: the bearer token is sent in clear over plain HTTP.

## Device offline log ingest

Not an HTTP surface: this is how the relay stores what the car uploads over the UDP tunnel, and what it means for the fields above.

- **Records (`LogPush` / `LogAck`).** The relay keeps one acked-through cursor per car (0 = nothing; record seq 0 is reserved). A chunk whose `prev_last_seq` equals the cursor is stored durably, the cursor moves to the chunk's last seq, and only then is `LogAck` sent. A chunk with `prev_last_seq` below the cursor (retransmit or stale) stores nothing and re-acks the cursor. A chunk with `prev_last_seq` above the cursor means the relay lost acked data; it is accepted, the cursor moves to its last seq and the ack has `gap_hint = true`. An empty chunk is a cursor probe. Gaps in seq are normal (the car evicts its oldest records when flash is full). If a write fails, nothing is acked and the car retries.
- **Record times.** Each record keeps its raw `boot_id` and `mono_s` plus a derived Unix time: same boot as the chunk, receipt time minus the monotonic distance; an older boot, from that boot's latest `Anchor` record; otherwise unsynced (no time). The newest placed telemetry snapshot and GPS fix update the current status only when newer than what the relay holds, so `latest_snapshot` never goes backwards.
- **Late alerts.** Alerts are deduplicated durably by `alert_seq` and content: `alert_seq` is unique across car reboots, but starts at a random number after the car's storage is erased, which may have been used before, so a known number with other content is a new alert. Every copy is acked once stored; the push notification, the WebSocket `alert` frame and the fill-up and park handling happen once per alert, also across a relay restart. An alert raised more than 10 minutes before the relay got it, or of unknown age, is a replay: it is stored and sent as a WebSocket `alert` frame, but not pushed through APNs, and a replayed `parked` alert keeps its position but starts no climate reminder or walk-away timer, and ends both for the park before it. An alert whose number the relay does not know is stored unread and acked, with no push and no WebSocket frame.
- **`raised_unix`.** Receipt time minus the car's `age_s` (0 for a live alert), or `null` when the car does not know the age. A replayed alert's snapshot becomes `latest_snapshot` only when it is newer than the one held.
- **Files.** `log_records`, `log_alerts`, `log_cursors` and `log_anchors` (`.jsonl`) in `data_dir`. The newest 50 000 records and 10 000 alerts per car are kept; the files are compacted (atomic rewrite) when that much extra has built up. Cursors and anchors are last-write-wins and compacted at start-up and every 1024 lines.
