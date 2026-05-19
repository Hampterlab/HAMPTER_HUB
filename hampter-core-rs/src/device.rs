use crate::{config::now_iso, models::DeviceRecord};
use anyhow::Context;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::{fs, sync::RwLock};

#[derive(Clone)]
pub struct DeviceStore {
    path: PathBuf,
    devices: Arc<RwLock<HashMap<String, DeviceRecord>>>,
}

impl DeviceStore {
    pub async fn load(path: PathBuf) -> Self {
        let devices = match fs::read_to_string(&path).await {
            Ok(raw) => {
                serde_json::from_str::<HashMap<String, DeviceRecord>>(&raw).unwrap_or_default()
            }
            Err(_) => HashMap::new(),
        };
        Self {
            path,
            devices: Arc::new(RwLock::new(devices)),
        }
    }

    pub async fn upsert_announce(
        &self,
        device_id: &str,
        payload: Value,
        protocol: &str,
        retained: bool,
    ) {
        let mut devices = self.devices.write().await;
        let now = now_iso();
        let record = devices
            .entry(device_id.to_string())
            .or_insert_with(|| DeviceRecord {
                device_id: device_id.to_string(),
                ..DeviceRecord::default()
            });
        record.name = payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string);
        record.version = payload
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_string);
        record.http_base = payload
            .get("http_base")
            .and_then(Value::as_str)
            .map(str::to_string);
        record.tools = payload
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        record.last_announce = Some(payload);
        record.protocol = protocol.to_string();
        if !retained {
            record.last_seen = Some(now.clone());
            record.last_announce_seen = Some(now);
        }
    }

    pub async fn update_status(&self, device_id: &str, payload: Value, retained: bool) {
        let mut devices = self.devices.write().await;
        let now = now_iso();
        let Some(record) = devices.get_mut(device_id) else {
            return;
        };
        record.online = payload
            .get("online")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        record.last_status = Some(payload.clone());
        record.extra.insert(
            "uptime_ms".to_string(),
            payload.get("uptime_ms").cloned().unwrap_or(Value::Null),
        );
        record.extra.insert(
            "rssi".to_string(),
            payload.get("rssi").cloned().unwrap_or(Value::Null),
        );
        if !retained {
            record.last_seen = Some(now.clone());
            record.last_status_seen = Some(now);
        }
    }

    pub async fn touch(&self, device_id: &str, protocol: &str, kind: &str, retained: bool) {
        if retained {
            return;
        }
        let mut devices = self.devices.write().await;
        let now = now_iso();
        let Some(record) = devices.get_mut(device_id) else {
            return;
        };
        record.last_seen = Some(now.clone());
        record.last_traffic_seen = Some(now);
        record.last_traffic_kind = Some(kind.to_string());
        record.protocol = protocol.to_string();
    }

    pub async fn get(&self, device_id: &str) -> Option<DeviceRecord> {
        let devices = self.devices.read().await;
        devices.get(device_id).cloned().map(apply_liveness)
    }

    pub async fn list(&self) -> Vec<DeviceRecord> {
        let devices = self.devices.read().await;
        let mut out: Vec<_> = devices.values().cloned().map(apply_liveness).collect();
        out.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        out
    }

    pub async fn forget(&self, device_id: &str) -> anyhow::Result<bool> {
        let mut devices = self.devices.write().await;
        let existed = devices.remove(device_id).is_some();
        drop(devices);
        if existed {
            self.save().await?;
        }
        Ok(existed)
    }

    pub async fn get_token(&self, device_id: &str) -> Option<String> {
        let devices = self.devices.read().await;
        devices.get(device_id).and_then(|d| d.secret_token.clone())
    }

    pub async fn set_token(&self, device_id: &str, token: String) -> anyhow::Result<()> {
        let mut devices = self.devices.write().await;
        if let Some(device) = devices.get_mut(device_id) {
            device.secret_token = Some(token);
        }
        drop(devices);
        self.save().await
    }

    pub async fn save(&self) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).await?;
        }
        let devices = self.devices.read().await;
        let raw = serde_json::to_string_pretty(&*devices)?;
        fs::write(&self.path, raw)
            .await
            .with_context(|| format!("write device store {}", self.path.display()))
    }
}

fn apply_liveness(mut device: DeviceRecord) -> DeviceRecord {
    let status_ts = device.last_status_seen.clone().or_else(|| {
        device
            .last_status
            .as_ref()
            .and_then(|v| v.get("ts"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    let status_age = age_sec(status_ts.as_deref());
    let announce_age = age_sec(device.last_announce_seen.as_deref());
    let traffic_age = age_sec(device.last_traffic_seen.as_deref());
    let reported_online = device
        .last_status
        .as_ref()
        .and_then(|v| v.get("online"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut state = "retained-only";
    let mut alive = false;
    let mut stale = false;

    if traffic_age.is_some_and(|age| age <= 90.0) {
        state = "online";
        alive = true;
    } else if status_age.is_some_and(|age| reported_online && age <= 90.0) {
        state = "online";
        alive = true;
    } else if announce_age.is_some_and(|age| age <= 45.0) {
        state = "online";
        alive = true;
    } else if let Some(age) = status_age {
        if !reported_online {
            state = "offline";
        } else if age <= 300.0
            || traffic_age.is_some_and(|traffic| traffic <= 300.0)
            || announce_age.is_some_and(|announce| announce <= 300.0)
        {
            state = "stale";
            stale = true;
        } else {
            state = "offline";
        }
    } else if let Some(age) = announce_age {
        if age > 90.0 {
            state = "retained-only";
        } else {
            state = "stale";
            stale = true;
        }
    } else if device.tools.is_empty() {
        state = "provisioning-needed";
    }

    device.online = alive;
    device.alive = alive;
    device.stale = stale;
    device.visible =
        device.last_announce.is_some() || !device.tools.is_empty() || device.last_status.is_some();
    device.retained_only = state == "retained-only";
    device.online_state = Some(state.to_string());
    if let Some(age) = status_age {
        device.extra.insert(
            "status_age_sec".to_string(),
            Value::from(age.max(0.0) as i64),
        );
    }
    if let Some(age) = announce_age {
        device.extra.insert(
            "announce_age_sec".to_string(),
            Value::from(age.max(0.0) as i64),
        );
    }
    if let Some(age) = traffic_age {
        device.extra.insert(
            "traffic_age_sec".to_string(),
            Value::from(age.max(0.0) as i64),
        );
    }
    device
}

fn age_sec(value: Option<&str>) -> Option<f64> {
    let raw = value?;
    let parsed = DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .or_else(|_| {
            DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%SZ").map(|dt| dt.with_timezone(&Utc))
        })
        .ok()?;
    Some((Utc::now() - parsed).num_milliseconds() as f64 / 1000.0)
}
