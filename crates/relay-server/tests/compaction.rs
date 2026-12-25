//! The files of the drive log only grow while the relay runs. At the start it drops the rows that
//! nothing needs any more.

mod common;

use std::path::Path;

use common::{data_dir, start, CAR};
use relay_server::config::encode_hex;
use relay_server::RelayConfig;
use serde_json::{json, Value};

/// A car that the relay's settings do not name now. It may come back, so its rows stay.
const GONE: [u8; 8] = [0x52; 8];
const ALERTS_KEPT: u32 = 10_000;

fn record(car: [u8; 8], seq: u32, received_unix: i64) -> Value {
    json!({
        "device_id": encode_hex(&car), "seq": seq, "boot_id": 1, "mono_s": seq, "kind": "event",
        "event": "ignition_on", "raw": "", "received_unix": received_unix, "chunk_boot_id": 1,
        "chunk_mono_now_s": 100, "unix": null, "time_source": "unsynced",
    })
}

fn alert(car: [u8; 8], alert_seq: u32) -> Value {
    json!({
        "device_id": encode_hex(&car), "alert_seq": alert_seq, "boot_id": 1, "age_s": 0,
        "received_unix": 1_700_000_000, "raised_unix": 1_700_000_000, "raw": "",
    })
}

fn cursor(car: [u8; 8], acked_through: u32) -> Value {
    json!({
        "device_id": encode_hex(&car), "records_acked_through": acked_through,
        "updated_unix": 1_700_000_000,
    })
}

fn anchor(car: [u8; 8], boot_id: u16, utc_unix: u32) -> Value {
    json!({
        "device_id": encode_hex(&car), "boot_id": boot_id, "mono_s": 10, "utc_unix": utc_unix,
    })
}

/// The rows of `car` in `file`, in order.
fn rows_of(car: [u8; 8], file: &Path) -> Vec<Value> {
    let rows = std::fs::read_to_string(file).unwrap();
    let rows = rows.lines().map(|row| serde_json::from_str(row).unwrap());
    rows.filter(|row: &Value| row["device_id"] == encode_hex(&car))
        .collect()
}

#[tokio::test]
async fn the_start_keeps_the_newest_of_each_row_that_counts() {
    let dir = data_dir("compaction");
    let files = ["records", "alerts", "cursors", "anchors"]
        .map(|name| dir.join(format!("log_{name}.jsonl")));
    let too_many_alerts = (0..=ALERTS_KEPT).map(|seq| alert(CAR, seq));
    let before = [
        vec![
            record(CAR, 2, 100),
            record(GONE, 1, 100),
            record(CAR, 1, 100),
            record(CAR, 2, 200),
        ],
        too_many_alerts.chain([alert(GONE, 1)]).collect(),
        vec![cursor(CAR, 1), cursor(GONE, 1), cursor(CAR, 2)],
        vec![
            anchor(CAR, 1, 1_000),
            anchor(CAR, 2, 1_000),
            anchor(GONE, 1, 1_000),
            anchor(CAR, 1, 2_000),
        ],
    ];
    for (file, rows) in files.iter().zip(before) {
        let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
        std::fs::write(file, lines).unwrap();
    }

    let cfg = || RelayConfig::new([0x11; 32]).with_data_dir(&dir);
    let (relay, _) = start(cfg()).await;
    assert_eq!(relay.log_entries(CAR).await.len(), 2);
    assert_eq!(relay.log_alerts(CAR).await[0].alert_seq, 1);
    assert_eq!(relay.log_cursor(CAR).await, 2);
    relay.shutdown().await;

    let [records, alerts, cursors, mut anchors] = files.each_ref().map(|file| rows_of(CAR, file));
    assert_eq!(records, [record(CAR, 1, 100), record(CAR, 2, 100)]);
    let newest: Vec<_> = (1..=ALERTS_KEPT).map(|seq| alert(CAR, seq)).collect();
    let (kept, first) = (alerts.len(), alerts.first());
    assert!(alerts == newest, "{kept} alerts, the first {first:?}");
    assert_eq!(cursors.len(), 1);
    assert_eq!(cursors[0]["records_acked_through"], 2);
    anchors.sort_by_key(|row| row["boot_id"].as_u64());
    assert_eq!(anchors, [anchor(CAR, 1, 2_000), anchor(CAR, 2, 1_000)]);
    for file in &files {
        assert_eq!(rows_of(GONE, file).len(), 1, "{file:?}");
    }

    let contents = || files.each_ref().map(|file| std::fs::read(file).unwrap());
    let compacted = contents();
    let (relay, _) = start(cfg()).await;
    relay.shutdown().await;
    assert!(contents() == compacted, "nothing was left to drop");
    std::fs::remove_dir_all(dir).unwrap();
}
