use anyhow::Context;
use serde_json::{Map, Value, json};
use std::{path::PathBuf, sync::Arc};
use tokio::{fs, sync::RwLock};

#[derive(Clone)]
pub struct ProjectionStore {
    path: PathBuf,
    config: Arc<RwLock<Value>>,
}

impl ProjectionStore {
    pub async fn load(path: PathBuf) -> Self {
        let config = match fs::read_to_string(&path).await {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_else(|_| default_projection()),
            Err(_) => default_projection(),
        };
        Self {
            path,
            config: Arc::new(RwLock::new(config)),
        }
    }

    pub async fn get_config(&self) -> Value {
        self.config.read().await.clone()
    }

    pub async fn save_config(&self, config: Value) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).await?;
        }
        fs::write(&self.path, serde_json::to_string_pretty(&config)?)
            .await
            .with_context(|| format!("write projection config {}", self.path.display()))?;
        *self.config.write().await = config;
        Ok(())
    }

    pub async fn reload(&self) {
        if let Ok(raw) = fs::read_to_string(&self.path).await {
            if let Ok(value) = serde_json::from_str(&raw) {
                *self.config.write().await = value;
            }
        }
    }

    pub async fn remove_device(&self, device_id: &str) -> anyhow::Result<bool> {
        let mut config = self.config.write().await;
        let removed = config
            .get_mut("devices")
            .and_then(Value::as_object_mut)
            .and_then(|devices| devices.remove(device_id))
            .is_some();
        let next = config.clone();
        drop(config);
        if removed {
            self.save_config(next).await?;
        }
        Ok(removed)
    }

    pub async fn is_device_enabled(&self, device_id: &str) -> bool {
        let config = self.config.read().await;
        config
            .pointer(&format!("/devices/{device_id}/enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    pub async fn is_tool_enabled(&self, device_id: &str, tool_name: &str) -> bool {
        let config = self.config.read().await;
        config
            .pointer(&format!("/devices/{device_id}/tools/{tool_name}/enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    pub async fn device_alias(&self, device_id: &str, fallback: Option<&str>) -> String {
        let config = self.config.read().await;
        config
            .pointer(&format!("/devices/{device_id}/device_alias"))
            .and_then(Value::as_str)
            .or(fallback)
            .unwrap_or(device_id)
            .to_string()
    }

    pub async fn project_tool(
        &self,
        device_id: &str,
        original_name: &str,
        original_tool: &Value,
    ) -> ProjectedTool {
        let config = self.config.read().await;
        let path = format!("/devices/{device_id}/tools/{original_name}");
        let node = config.pointer(&path);
        let name = node
            .and_then(|v| v.get("alias"))
            .and_then(Value::as_str)
            .unwrap_or(original_name)
            .to_string();
        let description = node
            .and_then(|v| v.get("description"))
            .and_then(Value::as_str)
            .or_else(|| original_tool.get("description").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let schema = original_tool
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object", "properties": {}, "required": []}));
        ProjectedTool {
            name,
            description,
            schema,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProjectedTool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

fn default_projection() -> Value {
    json!({
        "devices": {},
        "global": {
            "dynamic_tools_enabled": true
        }
    })
}

pub fn sanitize_mcp_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "hampter_tool".to_string()
    } else {
        out
    }
}

pub fn schema_to_object(schema: &Value) -> Map<String, Value> {
    match schema {
        Value::Object(map) => map.clone(),
        _ => {
            let mut map = Map::new();
            map.insert("type".to_string(), Value::String("object".to_string()));
            map.insert("properties".to_string(), Value::Object(Default::default()));
            map.insert("required".to_string(), Value::Array(vec![]));
            map
        }
    }
}
