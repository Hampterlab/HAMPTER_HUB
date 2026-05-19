use crate::{
    config::{Config, detect_lan_ipv4, now_iso, tcp_connects},
    device::DeviceStore,
    mock_ports::MockPortGenerator,
    models::{DeviceRecord, VirtualTool},
    projection::{ProjectionStore, sanitize_mcp_name},
    routing::{PortStore, RoutingMatrix, apply_transform},
    virtual_tools::VirtualToolStore,
};
use anyhow::Context;
use hmac::{Hmac, Mac};
use rumqttc::{AsyncClient, QoS};
use serde_json::{Value, json};
use sha2::Sha256;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Mutex, RwLock, oneshot},
    time,
};
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub devices: DeviceStore,
    pub projection: ProjectionStore,
    pub ports: PortStore,
    pub routing: RoutingMatrix,
    pub virtual_tools: VirtualToolStore,
    pub mock_ports: MockPortGenerator,
    mqtt_client: Arc<RwLock<Option<AsyncClient>>>,
    pending: Arc<Mutex<HashMap<String, PendingCommand>>>,
    forgotten_devices: Arc<RwLock<HashSet<String>>>,
}

struct PendingCommand {
    device_id: String,
    sender: oneshot::Sender<Value>,
}

#[derive(Clone, Debug)]
pub struct McpToolBinding {
    pub public_name: String,
    pub description: String,
    pub schema: Value,
    pub kind: McpToolKind,
}

#[derive(Clone, Debug)]
pub enum McpToolKind {
    Core,
    Device {
        device_id: String,
        original_tool: String,
    },
    Virtual {
        name: String,
    },
}

impl AppState {
    pub async fn new(config: Config) -> Self {
        let _ = tokio::fs::create_dir_all(&config.config_dir).await;
        let devices = DeviceStore::load(config.device_store_path.clone()).await;
        let projection = ProjectionStore::load(config.projection_config_path.clone()).await;
        let ports = PortStore::default();
        let routing = RoutingMatrix::load(config.routing_config_path.clone()).await;
        let virtual_tools = VirtualToolStore::load(config.virtual_tools_config_path.clone()).await;
        let mock_ports = MockPortGenerator::default();
        mock_ports.announce(&ports).await;
        Self {
            config,
            devices,
            projection,
            ports,
            routing,
            virtual_tools,
            mock_ports,
            mqtt_client: Arc::new(RwLock::new(None)),
            pending: Arc::new(Mutex::new(HashMap::new())),
            forgotten_devices: Arc::new(RwLock::new(HashSet::new())),
        }
    }

    pub async fn set_mqtt_client(&self, client: AsyncClient) {
        *self.mqtt_client.write().await = Some(client);
    }

    pub async fn publish_json(
        &self,
        topic: String,
        payload: Value,
        qos: QoS,
    ) -> anyhow::Result<()> {
        let Some(client) = self.mqtt_client.read().await.clone() else {
            anyhow::bail!("MQTT client is not connected");
        };
        client
            .publish(topic, qos, false, serde_json::to_vec(&payload)?)
            .await
            .context("publish MQTT message")
    }

    pub async fn forget_device(&self, device_id: &str) -> anyhow::Result<Value> {
        let registry_forgotten = self.devices.forget(device_id).await?;
        let port_cache_removed = self.ports.forget_device(device_id).await;
        let routes_removed = self.routing.remove_device_connections(device_id).await?;
        let projection_removed = self.projection.remove_device(device_id).await?;
        let retained = self.clear_retained_device_topics(device_id).await;

        self.pending
            .lock()
            .await
            .retain(|_, pending| pending.device_id != device_id);
        self.forgotten_devices
            .write()
            .await
            .insert(device_id.to_string());

        Ok(json!({
            "ok": true,
            "device_id": device_id,
            "registry_forgotten": registry_forgotten,
            "port_cache_removed": port_cache_removed,
            "routes_removed": routes_removed,
            "projection_removed": projection_removed,
            "retained": retained,
            "note": "If the physical device is still powered and publishing, it can announce again and reappear."
        }))
    }

    pub async fn note_device_announce(&self, device_id: &str) {
        self.forgotten_devices.write().await.remove(device_id);
    }

    pub async fn should_ignore_device_traffic(&self, device_id: &str) -> bool {
        self.forgotten_devices.read().await.contains(device_id)
    }

    async fn clear_retained_device_topics(&self, device_id: &str) -> Value {
        let Some(client) = self.mqtt_client.read().await.clone() else {
            return json!({
                "ok": false,
                "cleared": [],
                "errors": [{"topic": null, "error": "MQTT client is not connected"}],
            });
        };
        let topics = [
            "announce",
            "status",
            "ports/announce",
            "ports/data",
            "ports/state",
            "events",
            "claim",
        ];
        let mut cleared = Vec::new();
        let mut errors = Vec::new();
        for leaf in topics {
            let topic = format!("mcp/dev/{device_id}/{leaf}");
            match client
                .publish(topic.clone(), QoS::AtLeastOnce, true, Vec::<u8>::new())
                .await
            {
                Ok(()) => cleared.push(topic),
                Err(error) => errors.push(json!({"topic": topic, "error": error.to_string()})),
            }
        }
        json!({
            "ok": errors.is_empty(),
            "cleared": cleared,
            "errors": errors,
        })
    }

    pub async fn publish_claim_token(&self, device_id: &str, token: String) -> anyhow::Result<()> {
        self.publish_json(
            format!("mcp/dev/{device_id}/claim"),
            json!({ "token": token }),
            QoS::AtLeastOnce,
        )
        .await
    }

    pub async fn ensure_claim_token(&self, device_id: &str) {
        let token = if let Some(token) = self.devices.get_token(device_id).await {
            token
        } else {
            let token = Uuid::new_v4().simple().to_string();
            if let Err(error) = self.devices.set_token(device_id, token.clone()).await {
                tracing::warn!(%device_id, %error, "failed to save claim token");
            }
            token
        };
        if let Err(error) = self.publish_claim_token(device_id, token).await {
            tracing::debug!(%device_id, %error, "claim token publish skipped");
        }
    }

    pub async fn run_device_tool(
        &self,
        device_id: &str,
        tool: &str,
        args: Value,
        timeout_ms: Option<u64>,
    ) -> anyhow::Result<(bool, Value)> {
        if self.devices.get(device_id).await.is_none() {
            return Ok((
                false,
                json!({
                    "ok": false,
                    "error": {
                        "code": "unknown_device",
                        "message": format!("device_id '{device_id}' not found in announce cache")
                    }
                }),
            ));
        }

        let request_id = Uuid::new_v4().simple().to_string();
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().await.insert(
            request_id.clone(),
            PendingCommand {
                device_id: device_id.to_string(),
                sender,
            },
        );

        let payload = self
            .command_payload(device_id, tool, args, &request_id)
            .await?;
        let publish_result = self
            .publish_json(
                format!("mcp/dev/{device_id}/cmd"),
                payload,
                QoS::AtLeastOnce,
            )
            .await;
        if let Err(error) = publish_result {
            self.pending.lock().await.remove(&request_id);
            return Ok((
                false,
                json!({
                    "ok": false,
                    "error": {
                        "code": "mqtt_publish_failed",
                        "message": error.to_string(),
                    },
                    "request_id": request_id,
                }),
            ));
        }

        let timeout = Duration::from_millis(timeout_ms.unwrap_or(10_000));
        match time::timeout(timeout, receiver).await {
            Ok(Ok(value)) => Ok((true, value)),
            _ => {
                self.pending.lock().await.remove(&request_id);
                Ok((
                    false,
                    json!({
                        "ok": false,
                        "error": {
                            "code": "timeout",
                            "message": format!("no event for request_id={request_id} within {}ms", timeout.as_millis()),
                        },
                        "request_id": request_id,
                    }),
                ))
            }
        }
    }

    pub async fn resolve_command(&self, device_id: &str, request_id: &str, payload: Value) {
        let pending = self.pending.lock().await.remove(request_id);
        let Some(pending) = pending else {
            return;
        };
        if pending.device_id != device_id {
            return;
        }
        let _ = pending.sender.send(payload);
    }

    pub async fn publish_to_inport(
        &self,
        device_id: &str,
        port_name: &str,
        value: f64,
        source_port_id: Option<&str>,
    ) -> bool {
        let result = self
            .publish_json(
                format!("mcp/dev/{device_id}/ports/set"),
                json!({
                    "port": port_name,
                    "value": value,
                }),
                QoS::AtMostOnce,
            )
            .await;
        let success = result.is_ok();
        self.ports
            .record_inport_dispatch(device_id, port_name, value, "mqtt", success, source_port_id)
            .await;
        success
    }

    pub async fn route_outport_value(&self, device_id: &str, port_name: &str, value: f64) -> usize {
        let source = format!("{device_id}/{port_name}");
        let targets = self.routing.get_targets_for_source(&source).await;
        let mut routed = 0;
        for conn in targets {
            let output_value = apply_transform(value, &conn.transform);
            let Some((target_device_id, target_port_name)) = conn.target.split_once('/') else {
                continue;
            };
            let success = self
                .publish_to_inport(
                    target_device_id,
                    target_port_name,
                    output_value,
                    Some(&source),
                )
                .await;
            self.routing
                .record_delivery(&source, &conn.target, value, output_value, success, "")
                .await;
            self.ports
                .record_route_result(
                    &source,
                    &conn.target,
                    value,
                    output_value,
                    success,
                    &conn.transform,
                )
                .await;
            if success {
                routed += 1;
            }
        }
        routed
    }

    pub async fn mcp_tool_bindings(&self) -> Vec<McpToolBinding> {
        let mut bindings = core_tool_bindings();
        let mut used = bindings
            .iter()
            .map(|binding| binding.public_name.clone())
            .collect::<Vec<_>>();

        for (name, tool) in self.virtual_tools.all().await {
            let public_name = unique_name(&sanitize_mcp_name(&name), &mut used);
            let schema = crate::virtual_tools::build_virtual_tool_schema(self, &name).await;
            bindings.push(McpToolBinding {
                public_name,
                description: if tool.description.is_empty() {
                    format!("Virtual tool: {name}")
                } else {
                    tool.description
                },
                schema,
                kind: McpToolKind::Virtual { name },
            });
        }

        for device in self.devices.list().await {
            if !device.online || !self.projection.is_device_enabled(&device.device_id).await {
                continue;
            }
            for tool in &device.tools {
                let Some(original_name) = tool.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if !self
                    .projection
                    .is_tool_enabled(&device.device_id, original_name)
                    .await
                {
                    continue;
                }
                let projected = self
                    .projection
                    .project_tool(&device.device_id, original_name, tool)
                    .await;
                let public_name = unique_name(&sanitize_mcp_name(&projected.name), &mut used);
                bindings.push(McpToolBinding {
                    public_name,
                    description: projected.description,
                    schema: projected.schema,
                    kind: McpToolKind::Device {
                        device_id: device.device_id.clone(),
                        original_tool: original_name.to_string(),
                    },
                });
            }
        }
        bindings
    }

    pub async fn hub_status(&self) -> Value {
        let lan_ip = detect_lan_ipv4();
        let mqtt_loopback = tcp_connects("127.0.0.1", self.config.mqtt_port);
        let mqtt_lan = lan_ip
            .as_ref()
            .map(|ip| tcp_connects(ip, self.config.mqtt_port))
            .unwrap_or(false);
        json!({
            "mode": "rust-core",
            "lan_ipv4": lan_ip,
            "mqtt": {
                "host_for_devices": lan_ip,
                "port": self.config.mqtt_port,
                "lan_reachable": mqtt_lan,
            },
            "services": {
                "mqtt": {
                    "port": self.config.mqtt_port,
                    "healthy": mqtt_loopback || mqtt_lan,
                    "loopback": mqtt_loopback,
                    "lan": mqtt_lan,
                },
                "bridge": {
                    "port": self.config.port,
                    "healthy": true,
                    "url": format!("http://{}:{}", self.config.bind_host, self.config.port),
                },
                "app": {
                    "port": self.config.port,
                    "healthy": true,
                },
            },
        })
    }

    pub async fn snapshot(&self) -> Value {
        let devices = self.devices.list().await;
        let device_revision = stable_hash(&strip_device_revision_volatiles(&devices));
        let routing = self.routing.matrix_view(&self.ports).await;
        let connections = self.routing.all_connections().await;
        let virtual_tools = self.virtual_tools.all().await;
        let hub_status = self.hub_status().await;
        let mock_ports = self.mock_ports.status().await;
        let online = devices.iter().filter(|device| device.online).count();
        json!({
            "ts": now_iso(),
            "bridge_healthy": true,
            "hub_ready": true,
            "hub_status": hub_status,
            "counts": {
                "devices_total": devices.len(),
                "devices_online": online,
                "connections": connections.len(),
                "virtual_tools": virtual_tools.len(),
                "outports": routing.get("outports").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
                "inports": routing.get("inports").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
            },
            "revisions": {
                "devices": device_revision,
                "routing": stable_hash(&routing),
                "connections": stable_hash(&connections),
                "virtual_tools": stable_hash(&virtual_tools),
                "mock_ports": stable_hash(&mock_ports),
                "status": stable_hash(&hub_status),
            },
        })
    }

    async fn command_payload(
        &self,
        device_id: &str,
        tool: &str,
        args: Value,
        request_id: &str,
    ) -> anyhow::Result<Value> {
        let token = self.devices.get_token(device_id).await;
        let Some(token) = token else {
            return Ok(json!({
                "type": "device.command",
                "tool": tool,
                "args": args,
                "request_id": request_id,
            }));
        };

        let inner = json!({
            "type": "device.command",
            "tool": tool,
            "args": args,
            "request_id": request_id,
            "timestamp": chrono::Utc::now().timestamp(),
        });
        let inner_payload = serde_json::to_string(&inner)?;
        let mut mac = HmacSha256::new_from_slice(token.as_bytes())
            .map_err(|e| anyhow::anyhow!("invalid HMAC token: {e}"))?;
        mac.update(inner_payload.as_bytes());
        let signature = hex::encode(mac.finalize().into_bytes());
        Ok(json!({
            "data": inner_payload,
            "signature": signature,
        }))
    }
}

fn core_tool_bindings() -> Vec<McpToolBinding> {
    vec![
        McpToolBinding {
            public_name: "hampter_debug".to_string(),
            description: "Runtime diagnostics. section: summary|health|validate|state|ports|routes|logs".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "section": {"type": "string", "default": "summary"},
                    "include_details": {"type": "boolean", "default": false}
                },
                "required": []
            }),
            kind: McpToolKind::Core,
        },
        McpToolBinding {
            public_name: "hampter_devices".to_string(),
            description: "Device registry operations: list, inspect, rename, forget.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "default": "list"},
                    "device_id": {"type": "string"},
                    "alias": {"type": "string"},
                    "include_offline": {"type": "boolean", "default": false}
                },
                "required": []
            }),
            kind: McpToolKind::Core,
        },
        McpToolBinding {
            public_name: "hampter_signals".to_string(),
            description: "Signal and port routing operations: inspect, connect, disconnect, update, set_value, debug.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "default": "inspect"},
                    "source": {"type": "string"},
                    "target": {"type": "string"},
                    "connection_id": {"type": "string"},
                    "value": {"type": "number"},
                    "device_id": {"type": "string"},
                    "port_name": {"type": "string"},
                    "transform": {"type": "object"},
                    "enabled": {"type": "boolean", "default": true},
                    "description": {"type": "string"}
                },
                "required": []
            }),
            kind: McpToolKind::Core,
        },
        McpToolBinding {
            public_name: "hampter_ops".to_string(),
            description: "Step1: flow only returns a template. Step2: flow + payload executes.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "flow": {"type": "string"},
                    "payload": {"type": "object"}
                },
                "required": ["flow"]
            }),
            kind: McpToolKind::Core,
        },
    ]
}

fn unique_name(name: &str, used: &mut Vec<String>) -> String {
    if !used.iter().any(|existing| existing == name) {
        used.push(name.to_string());
        return name.to_string();
    }
    for index in 2.. {
        let candidate = format!("{name}_{index}");
        if !used.iter().any(|existing| existing == &candidate) {
            used.push(candidate.clone());
            return candidate;
        }
    }
    unreachable!()
}

fn stable_hash<T: serde::Serialize>(value: &T) -> String {
    let raw = serde_json::to_vec(value).unwrap_or_default();
    let digest = <Sha256 as sha2::Digest>::digest(raw);
    hex::encode(&digest[..8])
}

fn strip_device_revision_volatiles(devices: &[DeviceRecord]) -> Value {
    let mut value = serde_json::to_value(devices).unwrap_or_else(|_| json!([]));
    if let Some(items) = value.as_array_mut() {
        for item in items {
            if let Some(obj) = item.as_object_mut() {
                obj.remove("status_age_sec");
                obj.remove("announce_age_sec");
                obj.remove("traffic_age_sec");
            }
        }
    }
    value
}

pub fn parse_transform(value: Option<&Value>) -> HashMap<String, Value> {
    value
        .and_then(Value::as_object)
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

pub fn parse_virtual_tool_payload(value: Value) -> anyhow::Result<(String, VirtualTool)> {
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .context("name is required")?
        .to_string();
    let description = value
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let bindings = value.get("bindings").cloned().unwrap_or_else(|| json!([]));
    Ok((
        name,
        VirtualTool {
            description,
            bindings: serde_json::from_value(bindings)?,
        },
    ))
}
