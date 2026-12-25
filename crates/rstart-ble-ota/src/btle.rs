//! Real macOS CoreBluetooth transport backed by `btleplug`.
//!
//! Connects as a BLE GATT central to a peripheral advertising
//! [`BLE_OTA_SERVICE_UUID`], discovers the TX/RX characteristics, and streams
//! fragmented ATT payloads for [`crate::BleOtaClient`].

use std::pin::Pin;
use std::time::{Duration, Instant};

use btleplug::api::{
    Central, CharPropFlags, Characteristic, Manager as _, Peripheral as _, ScanFilter,
    ValueNotification, WriteType,
};
use btleplug::platform::{Manager, Peripheral};
use futures_util::{Stream, StreamExt};
use rstart_proto::{BLE_OTA_RX_CHAR_UUID, BLE_OTA_SERVICE_UUID, BLE_OTA_TX_CHAR_UUID};
use uuid::Uuid;

use crate::BleCentralTransport;

/// Poll interval while waiting for a matching BLE peripheral during scanning.
const SCAN_POLL_INTERVAL: Duration = Duration::from_millis(200);

type NotificationStream = Pin<Box<dyn Stream<Item = ValueNotification> + Send>>;

/// `btleplug` CoreBluetooth transport implementing [`BleCentralTransport`].
pub struct BtleplugTransport {
    peripheral: Peripheral,
    tx_char: Characteristic,
    rx_char: Characteristic,
    notifications: NotificationStream,
}

impl BtleplugTransport {
    /// Scans for a Remote Starter BLE OTA peripheral advertising [`BLE_OTA_SERVICE_UUID`],
    /// connects, discovers the TX ([`BLE_OTA_TX_CHAR_UUID`]) and RX ([`BLE_OTA_RX_CHAR_UUID`])
    /// characteristics, and subscribes to RX notifications.
    ///
    /// Returns an error if no matching peripheral is found within `scan_timeout` or if
    /// GATT discovery/subscription fails.
    pub async fn connect(scan_timeout: Duration) -> Result<Self, String> {
        let service_uuid = Uuid::from_bytes(BLE_OTA_SERVICE_UUID);
        let tx_uuid = Uuid::from_bytes(BLE_OTA_TX_CHAR_UUID);
        let rx_uuid = Uuid::from_bytes(BLE_OTA_RX_CHAR_UUID);

        let manager = Manager::new()
            .await
            .map_err(|e| format!("failed to initialize BLE manager: {e}"))?;
        let adapters = manager
            .adapters()
            .await
            .map_err(|e| format!("failed to list BLE adapters: {e}"))?;
        let adapter = adapters
            .into_iter()
            .next()
            .ok_or_else(|| "no Bluetooth adapter found".to_string())?;

        adapter
            .start_scan(ScanFilter {
                services: vec![service_uuid],
            })
            .await
            .map_err(|e| format!("failed to start BLE scan: {e}"))?;

        let deadline = Instant::now() + scan_timeout;
        let peripheral = loop {
            let peripherals = adapter
                .peripherals()
                .await
                .map_err(|e| format!("failed to query BLE peripherals: {e}"))?;
            let mut found = None;
            for p in peripherals {
                if let Ok(Some(props)) = p.properties().await {
                    if props.services.contains(&service_uuid) {
                        found = Some(p);
                        break;
                    }
                }
            }
            if let Some(p) = found {
                break p;
            }
            if Instant::now() >= deadline {
                let _ = adapter.stop_scan().await;
                return Err(format!(
                    "timed out after {}s scanning for Remote Starter BLE OTA service {service_uuid}",
                    scan_timeout.as_secs()
                ));
            }
            tokio::time::sleep(SCAN_POLL_INTERVAL).await;
        };

        let _ = adapter.stop_scan().await;

        peripheral
            .connect()
            .await
            .map_err(|e| format!("failed to connect to BLE peripheral: {e}"))?;
        peripheral
            .discover_services()
            .await
            .map_err(|e| format!("failed to discover GATT services: {e}"))?;

        let chars = peripheral.characteristics();
        let tx_char = chars
            .iter()
            .find(|c| c.uuid == tx_uuid)
            .cloned()
            .ok_or_else(|| format!("TX characteristic {tx_uuid} not found"))?;
        let rx_char = chars
            .iter()
            .find(|c| c.uuid == rx_uuid)
            .cloned()
            .ok_or_else(|| format!("RX characteristic {rx_uuid} not found"))?;

        peripheral
            .subscribe(&rx_char)
            .await
            .map_err(|e| format!("failed to subscribe to RX characteristic: {e}"))?;
        let notifications = peripheral
            .notifications()
            .await
            .map_err(|e| format!("failed to open notification stream: {e}"))?;

        Ok(Self {
            peripheral,
            tx_char,
            rx_char,
            notifications,
        })
    }
}

impl BleCentralTransport for BtleplugTransport {
    /// Writes a single BLE fragment to the peripheral's TX characteristic, preferring
    /// `WriteWithoutResponse` when advertised by the characteristic properties.
    async fn write_tx(&mut self, fragment: &[u8]) -> Result<(), String> {
        let write_type = if self
            .tx_char
            .properties
            .contains(CharPropFlags::WRITE_WITHOUT_RESPONSE)
        {
            WriteType::WithoutResponse
        } else {
            WriteType::WithResponse
        };
        self.peripheral
            .write(&self.tx_char, fragment, write_type)
            .await
            .map_err(|e| format!("GATT TX write failed: {e}"))
    }

    /// Awaits the next notification matching the RX characteristic UUID.
    async fn recv_rx(&mut self) -> Result<Vec<u8>, String> {
        while let Some(notification) = self.notifications.next().await {
            if notification.uuid == self.rx_char.uuid {
                return Ok(notification.value);
            }
        }
        Err("BLE notification stream closed unexpectedly".to_string())
    }
}
