use crate::{models::VirtualTool, state::AppState};
use anyhow::Context;
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::{fs, sync::RwLock};

#[derive(Clone)]
pub struct VirtualToolStore {
    path: PathBuf,
    config: Arc<RwLock<Value>>,
}

impl VirtualToolStore {
    pub async fn load(path: PathBuf) -> Self {
        let config = match fs::read_to_string(&path).await {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_else(|_| default_config()),
            Err(_) => default_config(),
        };
        Self {
            path,
            config: Arc::new(RwLock::new(config)),
        }
    }

    pub async fn all(&self) -> HashMap<String, VirtualTool> {
        let config = self.config.read().await;
        let raw = config
            .get("virtual_tools")
            .cloned()
            .unwrap_or_else(|| json!({}));
        serde_json::from_value(raw).unwrap_or_default()
    }

    pub async fn get(&self, name: &str) -> Option<VirtualTool> {
        self.all().await.remove(name)
    }

    pub async fn upsert(&self, name: &str, tool: VirtualTool) -> anyhow::Result<()> {
        let mut config = self.config.write().await;
        if !config.get("virtual_tools").is_some_and(Value::is_object) {
            config["virtual_tools"] = json!({});
        }
        config["virtual_tools"][name] = serde_json::to_value(tool)?;
        let snapshot = config.clone();
        drop(config);
        self.save_snapshot(snapshot).await
    }

    pub async fn delete(&self, name: &str) -> anyhow::Result<bool> {
        let mut config = self.config.write().await;
        let existed = config
            .get_mut("virtual_tools")
            .and_then(Value::as_object_mut)
            .and_then(|obj| obj.remove(name))
            .is_some();
        let snapshot = config.clone();
        drop(config);
        if existed {
            self.save_snapshot(snapshot).await?;
        }
        Ok(existed)
    }

    pub async fn reload(&self) {
        if let Ok(raw) = fs::read_to_string(&self.path).await {
            if let Ok(value) = serde_json::from_str(&raw) {
                *self.config.write().await = value;
            }
        }
    }

    async fn save_snapshot(&self, snapshot: Value) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).await?;
        }
        fs::write(&self.path, serde_json::to_string_pretty(&snapshot)?)
            .await
            .with_context(|| format!("write virtual tools config {}", self.path.display()))?;
        *self.config.write().await = snapshot;
        Ok(())
    }
}

pub async fn execute_virtual_tool(state: &AppState, name: &str, args: Value) -> Value {
    let Some(tool) = state.virtual_tools.get(name).await else {
        return json!({"ok": false, "error": format!("Virtual tool '{name}' not found")});
    };
    if tool.bindings.is_empty() {
        return json!({"ok": true, "results": [], "message": "No bindings configured for this virtual tool"});
    }

    let mut results = Vec::new();
    for binding in &tool.bindings {
        let device = state.devices.get(&binding.device_id).await;
        if !device.as_ref().is_some_and(|d| d.online) {
            results.push(json!({
                "device_id": binding.device_id,
                "tool": binding.tool,
                "ok": false,
                "error": "Device is offline",
                "skipped": true,
            }));
            continue;
        }
        let mapped_args = map_args(&args, &binding.args_map);
        let result = state
            .run_device_tool(&binding.device_id, &binding.tool, mapped_args, None)
            .await;
        match result {
            Ok((ok, response)) => results.push(json!({
                "device_id": binding.device_id,
                "tool": binding.tool,
                "ok": ok,
                "response": response,
            })),
            Err(error) => results.push(json!({
                "device_id": binding.device_id,
                "tool": binding.tool,
                "ok": false,
                "error": error.to_string(),
            })),
        }
    }
    let success = results
        .iter()
        .filter(|item| item.get("ok").and_then(Value::as_bool).unwrap_or(false))
        .count();
    let skipped = results
        .iter()
        .filter(|item| {
            item.get("skipped")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
        .count();
    json!({
        "ok": success == results.len().saturating_sub(skipped),
        "virtual_tool": name,
        "total": results.len(),
        "success": success,
        "failed": results.len().saturating_sub(success).saturating_sub(skipped),
        "skipped": skipped,
        "results": results,
    })
}

pub async fn build_virtual_tool_schema(state: &AppState, name: &str) -> Value {
    let Some(tool) = state.virtual_tools.get(name).await else {
        return json!({"type": "object", "properties": {}, "required": []});
    };
    let mut properties = serde_json::Map::new();
    for binding in tool.bindings {
        let Some(device) = state.devices.get(&binding.device_id).await else {
            continue;
        };
        for tool_info in device.tools {
            if tool_info.get("name").and_then(Value::as_str) != Some(binding.tool.as_str()) {
                continue;
            }
            let Some(params) = tool_info.get("parameters").and_then(Value::as_object) else {
                continue;
            };
            let Some(props) = params.get("properties").and_then(Value::as_object) else {
                continue;
            };
            for (key, value) in props {
                properties
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
        }
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": [],
    })
}

fn map_args(args: &Value, args_map: &HashMap<String, String>) -> Value {
    if args_map.is_empty() {
        return args.clone();
    }
    let mut mapped = serde_json::Map::new();
    for (target, source) in args_map {
        if let Some(value) = args.get(source) {
            mapped.insert(target.clone(), value.clone());
        }
    }
    Value::Object(mapped)
}

fn default_config() -> Value {
    json!({
        "virtual_tools": {},
        "global": {
            "default_timeout_ms": 10000
        }
    })
}
