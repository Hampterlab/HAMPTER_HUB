use crate::{config::now_iso, models::Connection};
use anyhow::Context;
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::{fs, sync::RwLock};

#[derive(Clone, Default)]
pub struct PortStore {
    devices: Arc<RwLock<HashMap<String, DevicePorts>>>,
    latest_outports: Arc<RwLock<HashMap<String, Value>>>,
    latest_inports: Arc<RwLock<HashMap<String, Value>>>,
    recent_events: Arc<RwLock<Vec<Value>>>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct DevicePorts {
    pub device_id: String,
    #[serde(default)]
    pub outports: Vec<Value>,
    #[serde(default)]
    pub inports: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    pub last_seen: String,
}

impl PortStore {
    pub async fn upsert_ports_announce(&self, device_id: &str, payload: &Value) {
        let now = now_iso();
        let ports = DevicePorts {
            device_id: device_id.to_string(),
            outports: payload
                .get("outports")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            inports: payload
                .get("inports")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            timestamp: payload
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_string),
            last_seen: now,
        };
        let out_count = ports.outports.len();
        let in_count = ports.inports.len();
        self.devices
            .write()
            .await
            .insert(device_id.to_string(), ports);
        self.push_event(json!({
            "type": "ports_announce",
            "timestamp": now_iso(),
            "device_id": device_id,
            "outports": out_count,
            "inports": in_count,
        }))
        .await;
    }

    pub async fn record_outport_value(
        &self,
        device_id: &str,
        port_name: &str,
        value: f64,
        protocol: &str,
        timestamp: Option<String>,
    ) {
        let port_id = format!("{device_id}/{port_name}");
        let ts = timestamp.unwrap_or_else(now_iso);
        let entry = json!({
            "port_id": port_id,
            "device_id": device_id,
            "port_name": port_name,
            "value": value,
            "protocol": protocol,
            "last_seen": ts,
        });
        self.latest_outports
            .write()
            .await
            .insert(port_id.clone(), entry);
        self.push_event(json!({
            "type": "outport_value",
            "timestamp": ts,
            "device_id": device_id,
            "port_id": port_id,
            "port_name": port_name,
            "value": value,
            "protocol": protocol,
        }))
        .await;
    }

    pub async fn record_inport_dispatch(
        &self,
        device_id: &str,
        port_name: &str,
        value: f64,
        transport: &str,
        success: bool,
        source_port_id: Option<&str>,
    ) {
        let port_id = format!("{device_id}/{port_name}");
        let ts = now_iso();
        let mut entry = self
            .latest_inports
            .read()
            .await
            .get(&port_id)
            .cloned()
            .unwrap_or_else(|| json!({}));
        merge_object(
            &mut entry,
            json!({
                "port_id": port_id,
                "device_id": device_id,
                "port_name": port_name,
                "last_bridge_value": value,
                "last_bridge_transport": transport,
                "last_bridge_success": success,
                "last_bridge_at": ts,
            }),
        );
        if let Some(source) = source_port_id {
            entry["last_source_port_id"] = Value::String(source.to_string());
        }
        self.latest_inports
            .write()
            .await
            .insert(port_id.clone(), entry);
        self.push_event(json!({
            "type": "inport_dispatch",
            "timestamp": ts,
            "device_id": device_id,
            "port_id": port_id,
            "port_name": port_name,
            "value": value,
            "transport": transport,
            "success": success,
            "source_port_id": source_port_id,
        }))
        .await;
    }

    pub async fn record_inport_ack(
        &self,
        device_id: &str,
        port_name: &str,
        value: f64,
        accepted: bool,
        protocol: &str,
        source: Option<&str>,
        timestamp: Option<String>,
    ) {
        let port_id = format!("{device_id}/{port_name}");
        let ts = timestamp.unwrap_or_else(now_iso);
        let mut entry = self
            .latest_inports
            .read()
            .await
            .get(&port_id)
            .cloned()
            .unwrap_or_else(|| json!({}));
        merge_object(
            &mut entry,
            json!({
                "port_id": port_id,
                "device_id": device_id,
                "port_name": port_name,
                "last_device_value": value,
                "last_device_accepted": accepted,
                "last_device_protocol": protocol,
                "last_device_source": source.unwrap_or("ports.state"),
                "last_device_at": ts,
            }),
        );
        self.latest_inports
            .write()
            .await
            .insert(port_id.clone(), entry);
        self.push_event(json!({
            "type": "inport_ack",
            "timestamp": ts,
            "device_id": device_id,
            "port_id": port_id,
            "port_name": port_name,
            "value": value,
            "accepted": accepted,
            "protocol": protocol,
            "source": source.unwrap_or("ports.state"),
        }))
        .await;
    }

    pub async fn record_route_result(
        &self,
        source_port_id: &str,
        target_port_id: &str,
        input_value: f64,
        output_value: f64,
        success: bool,
        transform: &HashMap<String, Value>,
    ) {
        self.push_event(json!({
            "type": "route_result",
            "timestamp": now_iso(),
            "source_port_id": source_port_id,
            "target_port_id": target_port_id,
            "input_value": input_value,
            "output_value": output_value,
            "success": success,
            "transform": transform,
        }))
        .await;
    }

    pub async fn get_device_ports(&self, device_id: &str) -> Option<Value> {
        self.devices
            .read()
            .await
            .get(device_id)
            .and_then(|ports| serde_json::to_value(ports).ok())
    }

    pub async fn list_devices(&self) -> Vec<Value> {
        self.devices
            .read()
            .await
            .values()
            .map(|data| {
                json!({
                    "device_id": data.device_id,
                    "outport_count": data.outports.len(),
                    "inport_count": data.inports.len(),
                    "last_seen": data.last_seen,
                })
            })
            .collect()
    }

    pub async fn all_outports(&self) -> Vec<Value> {
        let devices = self.devices.read().await;
        let mut out = Vec::new();
        for (device_id, data) in devices.iter() {
            for port in &data.outports {
                out.push(with_port_id(device_id, port));
            }
        }
        out
    }

    pub async fn all_inports(&self) -> Vec<Value> {
        let devices = self.devices.read().await;
        let mut out = Vec::new();
        for (device_id, data) in devices.iter() {
            for port in &data.inports {
                out.push(with_port_id(device_id, port));
            }
        }
        out
    }

    pub async fn debug_snapshot(&self, limit: usize) -> Value {
        let latest_outports = self
            .latest_outports
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let latest_inports = self
            .latest_inports
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let events = self.recent_events.read().await;
        let take = limit.max(1).min(events.len());
        let recent_events = events[events.len().saturating_sub(take)..].to_vec();
        let devices = self
            .devices
            .read()
            .await
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        json!({
            "devices": devices,
            "latest_outports": latest_outports,
            "latest_inports": latest_inports,
            "recent_events": recent_events,
            "event_buffer_size": recent_events.len(),
        })
    }

    pub async fn forget_device(&self, device_id: &str) -> usize {
        let prefix = format!("{device_id}/");
        let removed_device = self.devices.write().await.remove(device_id).is_some() as usize;
        let mut removed_values = 0;
        {
            let mut latest_outports = self.latest_outports.write().await;
            removed_values += retain_without_prefix(&mut latest_outports, &prefix);
        }
        {
            let mut latest_inports = self.latest_inports.write().await;
            removed_values += retain_without_prefix(&mut latest_inports, &prefix);
        }
        self.push_event(json!({
            "type": "device_forget",
            "timestamp": now_iso(),
            "device_id": device_id,
            "removed_device": removed_device > 0,
            "removed_values": removed_values,
        }))
        .await;
        removed_device + removed_values
    }

    async fn push_event(&self, value: Value) {
        let mut events = self.recent_events.write().await;
        events.push(value);
        if events.len() > 500 {
            let overflow = events.len() - 500;
            events.drain(0..overflow);
        }
    }
}

#[derive(Clone)]
pub struct RoutingMatrix {
    path: PathBuf,
    connections: Arc<RwLock<Vec<Connection>>>,
}

impl RoutingMatrix {
    pub async fn load(path: PathBuf) -> Self {
        let connections = match fs::read_to_string(&path).await {
            Ok(raw) => serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|v| serde_json::from_value(v.get("connections")?.clone()).ok())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        Self {
            path,
            connections: Arc::new(RwLock::new(connections)),
        }
    }

    pub async fn connect(
        &self,
        source: &str,
        target: &str,
        transform: HashMap<String, Value>,
        enabled: bool,
        description: String,
    ) -> anyhow::Result<Connection> {
        if !source.contains('/') || !target.contains('/') {
            anyhow::bail!("source/target must be in 'device_id/port_name' format");
        }
        if source == target {
            anyhow::bail!("source and target cannot be identical");
        }
        let mut connections = self.connections.write().await;
        if has_path(&connections, target, source) {
            anyhow::bail!("connection would create a routing cycle");
        }
        if let Some(existing) = connections
            .iter()
            .find(|conn| conn.source == source && conn.target == target)
            .cloned()
        {
            return Ok(existing);
        }
        let conn = Connection {
            id: format!("{source}->{target}"),
            source: source.to_string(),
            target: target.to_string(),
            transform,
            enabled,
            description,
            created_at: Some(now_iso()),
            ..Connection::default()
        };
        connections.push(conn.clone());
        drop(connections);
        self.save().await?;
        Ok(conn)
    }

    pub async fn disconnect(&self, source: &str, target: &str) -> anyhow::Result<bool> {
        let mut connections = self.connections.write().await;
        let before = connections.len();
        connections.retain(|conn| !(conn.source == source && conn.target == target));
        let changed = connections.len() != before;
        drop(connections);
        if changed {
            self.save().await?;
        }
        Ok(changed)
    }

    pub async fn disconnect_by_id(&self, connection_id: &str) -> anyhow::Result<bool> {
        let mut connections = self.connections.write().await;
        let before = connections.len();
        connections.retain(|conn| conn.id != connection_id);
        let changed = connections.len() != before;
        drop(connections);
        if changed {
            self.save().await?;
        }
        Ok(changed)
    }

    pub async fn remove_device_connections(&self, device_id: &str) -> anyhow::Result<usize> {
        let mut connections = self.connections.write().await;
        let before = connections.len();
        connections.retain(|conn| {
            port_device(&conn.source) != Some(device_id)
                && port_device(&conn.target) != Some(device_id)
        });
        let removed = before.saturating_sub(connections.len());
        drop(connections);
        if removed > 0 {
            self.save().await?;
        }
        Ok(removed)
    }

    pub async fn update_connection(
        &self,
        connection_id: &str,
        updates: &Value,
    ) -> anyhow::Result<Option<Connection>> {
        let mut connections = self.connections.write().await;
        let mut updated = None;
        for conn in connections.iter_mut() {
            if conn.id == connection_id {
                if let Some(transform) = updates.get("transform").and_then(Value::as_object) {
                    conn.transform = transform
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                }
                if let Some(enabled) = updates.get("enabled").and_then(Value::as_bool) {
                    conn.enabled = enabled;
                }
                if let Some(description) = updates.get("description").and_then(Value::as_str) {
                    conn.description = description.to_string();
                }
                conn.updated_at = Some(now_iso());
                updated = Some(conn.clone());
                break;
            }
        }
        drop(connections);
        if updated.is_some() {
            self.save().await?;
        }
        Ok(updated)
    }

    pub async fn disable_other_target_routes(
        &self,
        target: &str,
        keep_connection_id: &str,
    ) -> anyhow::Result<usize> {
        let mut disabled = 0;
        let mut connections = self.connections.write().await;
        for conn in connections.iter_mut() {
            if conn.target == target && conn.id != keep_connection_id && conn.enabled {
                conn.enabled = false;
                conn.updated_at = Some(now_iso());
                conn.last_error = "disabled by exclusive target route".to_string();
                disabled += 1;
            }
        }
        drop(connections);
        if disabled > 0 {
            self.save().await?;
        }
        Ok(disabled)
    }

    pub async fn get_targets_for_source(&self, source: &str) -> Vec<Connection> {
        self.connections
            .read()
            .await
            .iter()
            .filter(|conn| conn.source == source && conn.enabled)
            .cloned()
            .collect()
    }

    pub async fn record_delivery(
        &self,
        source: &str,
        target: &str,
        input_value: f64,
        output_value: f64,
        success: bool,
        error: &str,
    ) {
        let mut connections = self.connections.write().await;
        for conn in connections.iter_mut() {
            if conn.source == source && conn.target == target {
                conn.last_input_value = Some(input_value);
                conn.last_routed_value = Some(output_value);
                conn.last_delivery_status =
                    Some(if success { "delivered" } else { "failed" }.to_string());
                conn.last_error = if success {
                    String::new()
                } else if error.is_empty() {
                    "publish failed".to_string()
                } else {
                    error.to_string()
                };
                conn.last_routed_at = Some(now_iso());
            }
        }
    }

    pub async fn all_connections(&self) -> Vec<Value> {
        let connections = self.connections.read().await.clone();
        let mut enabled_by_target: HashMap<String, Vec<String>> = HashMap::new();
        for conn in &connections {
            if conn.enabled {
                enabled_by_target
                    .entry(conn.target.clone())
                    .or_default()
                    .push(conn.id.clone());
            }
        }
        connections
            .into_iter()
            .map(|conn| {
                let mut value = serde_json::to_value(&conn).unwrap_or_else(|_| json!({}));
                let siblings = enabled_by_target
                    .get(&conn.target)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|id| id != &conn.id)
                    .collect::<Vec<_>>();
                value["target_conflicts"] = json!(siblings);
                value["has_target_conflict"] = json!(!siblings.is_empty());
                value
            })
            .collect()
    }

    pub async fn matrix_view(&self, port_store: &PortStore) -> Value {
        let outports = port_store.all_outports().await;
        let inports = port_store.all_inports().await;
        let connections = self.all_connections().await;
        let mut matrix = serde_json::Map::new();
        for outport in &outports {
            let Some(source_id) = outport.get("port_id").and_then(Value::as_str) else {
                continue;
            };
            let mut row = serde_json::Map::new();
            for inport in &inports {
                if let Some(target_id) = inport.get("port_id").and_then(Value::as_str) {
                    row.insert(target_id.to_string(), json!({"connected": false}));
                }
            }
            matrix.insert(source_id.to_string(), Value::Object(row));
        }
        for conn in &connections {
            let Some(source) = conn.get("source").and_then(Value::as_str) else {
                continue;
            };
            let Some(target) = conn.get("target").and_then(Value::as_str) else {
                continue;
            };
            if let Some(row) = matrix.get_mut(source).and_then(Value::as_object_mut) {
                row.insert(
                    target.to_string(),
                    json!({
                        "connected": true,
                        "enabled": conn.get("enabled").cloned().unwrap_or(json!(true)),
                        "transform": conn.get("transform").cloned().unwrap_or(json!({})),
                        "description": conn.get("description").cloned().unwrap_or(json!("")),
                        "connection_id": conn.get("id").cloned().unwrap_or(json!("")),
                        "last_routed_value": conn.get("last_routed_value").cloned().unwrap_or(Value::Null),
                        "last_delivery_status": conn.get("last_delivery_status").cloned().unwrap_or(Value::Null),
                        "last_error": conn.get("last_error").cloned().unwrap_or(json!("")),
                        "last_routed_at": conn.get("last_routed_at").cloned().unwrap_or(Value::Null),
                        "has_target_conflict": conn.get("has_target_conflict").cloned().unwrap_or(json!(false)),
                        "target_conflicts": conn.get("target_conflicts").cloned().unwrap_or(json!([])),
                    }),
                );
            }
        }
        json!({
            "outports": outports,
            "inports": inports,
            "matrix": matrix,
            "connection_count": connections.len(),
        })
    }

    pub async fn save(&self) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).await?;
        }
        let connections = self.connections.read().await;
        let raw = serde_json::to_string_pretty(&json!({
            "connections": *connections,
            "updated_at": now_iso(),
        }))?;
        fs::write(&self.path, raw)
            .await
            .with_context(|| format!("write routing config {}", self.path.display()))
    }
}

pub fn apply_transform(mut value: f64, transform: &HashMap<String, Value>) -> f64 {
    if let Some(scale) = transform.get("scale").and_then(Value::as_f64) {
        value *= scale;
    }
    if let Some(offset) = transform.get("offset").and_then(Value::as_f64) {
        value += offset;
    }
    if let Some(min) = transform.get("min").and_then(Value::as_f64) {
        value = value.max(min);
    }
    if let Some(max) = transform.get("max").and_then(Value::as_f64) {
        value = value.min(max);
    }
    if let Some(threshold) = transform.get("threshold").and_then(Value::as_f64) {
        let mode = transform
            .get("threshold_mode")
            .and_then(Value::as_str)
            .unwrap_or("above");
        value = match mode {
            "below" => (value < threshold) as i32 as f64,
            "equal" => ((value - threshold).abs() < 0.001) as i32 as f64,
            _ => (value > threshold) as i32 as f64,
        };
    }
    if transform
        .get("invert")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        value = -value;
    }
    if let (Some(from), Some(to)) = (
        transform.get("map_from").and_then(Value::as_array),
        transform.get("map_to").and_then(Value::as_array),
    ) {
        if from.len() == 2 && to.len() == 2 {
            if let (Some(from_min), Some(from_max), Some(to_min), Some(to_max)) = (
                from[0].as_f64(),
                from[1].as_f64(),
                to[0].as_f64(),
                to[1].as_f64(),
            ) {
                if (from_max - from_min).abs() > f64::EPSILON {
                    let normalized = (value - from_min) / (from_max - from_min);
                    value = to_min + normalized * (to_max - to_min);
                }
            }
        }
    }
    value
}

fn with_port_id(device_id: &str, port: &Value) -> Value {
    let name = port
        .get("name")
        .or_else(|| port.get("port_name"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let mut out = port.clone();
    merge_object(
        &mut out,
        json!({
            "device_id": device_id,
            "port_id": format!("{device_id}/{name}"),
        }),
    );
    out
}

fn merge_object(target: &mut Value, source: Value) {
    if let (Some(target), Some(source)) = (target.as_object_mut(), source.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
}

fn retain_without_prefix(values: &mut HashMap<String, Value>, prefix: &str) -> usize {
    let before = values.len();
    values.retain(|key, _| !key.starts_with(prefix));
    before.saturating_sub(values.len())
}

fn port_device(port_id: &str) -> Option<&str> {
    port_id.split_once('/').map(|(device_id, _)| device_id)
}

fn has_path(connections: &[Connection], start: &str, goal: &str) -> bool {
    fn dfs(
        connections: &[Connection],
        current: &str,
        goal: &str,
        visited: &mut Vec<String>,
    ) -> bool {
        if current == goal {
            return true;
        }
        if visited.iter().any(|item| item == current) {
            return false;
        }
        visited.push(current.to_string());
        connections
            .iter()
            .filter(|conn| conn.source == current && conn.enabled)
            .any(|conn| dfs(connections, &conn.target, goal, visited))
    }
    dfs(connections, start, goal, &mut Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_matches_python_order() {
        let transform = HashMap::from([
            ("scale".to_string(), json!(2.0)),
            ("offset".to_string(), json!(1.0)),
            ("threshold".to_string(), json!(10.0)),
        ]);
        assert_eq!(apply_transform(4.0, &transform), 0.0);
        assert_eq!(apply_transform(5.0, &transform), 1.0);
    }
}
