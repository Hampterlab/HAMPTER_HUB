use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub device_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_base: Option<String>,
    #[serde(default)]
    pub tools: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_announce: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_status: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_announce_seen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_status_seen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_traffic_seen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_traffic_kind: Option<String>,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_token: Option<String>,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub alive: bool,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub visible: bool,
    #[serde(default)]
    pub retained_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub online_state: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

fn default_protocol() -> String {
    "mqtt".to_string()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub transform: HashMap<String, Value>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_input_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_routed_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_delivery_status: Option<String>,
    #[serde(default)]
    pub last_error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_routed_at: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VirtualTool {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub bindings: Vec<VirtualToolBinding>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VirtualToolBinding {
    pub device_id: String,
    pub tool: String,
    #[serde(default)]
    pub args_map: HashMap<String, String>,
}
