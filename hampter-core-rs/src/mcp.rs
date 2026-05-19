use crate::{
    projection::schema_to_object,
    state::{AppState, McpToolKind},
    virtual_tools::execute_virtual_tool,
};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::{borrow::Cow, sync::Arc};

#[derive(Clone)]
pub struct HampterMcp {
    state: Arc<AppState>,
}

impl HampterMcp {
    pub fn new(state: Arc<AppState>) -> Self {
        Self { state }
    }
}

impl ServerHandler for HampterMcp {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "hampter-core-rs",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions("HAMPTER Rust core exposes MQTT devices as MCP tools.".to_string())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let tools = self
            .state
            .mcp_tool_bindings()
            .await
            .into_iter()
            .map(|binding| {
                let schema = schema_to_object(&binding.schema);
                Tool::new(
                    binding.public_name,
                    binding.description,
                    std::sync::Arc::new(schema),
                )
            })
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let name = request.name.to_string();
        let args = Value::Object(request.arguments.unwrap_or_default());
        let binding = self
            .state
            .mcp_tool_bindings()
            .await
            .into_iter()
            .find(|binding| binding.public_name == name);

        let Some(binding) = binding else {
            return Ok(text_result(json!({
                "ok": false,
                "error": {
                    "code": "unknown_tool",
                    "message": format!("tool '{name}' is not registered")
                }
            })));
        };

        let result = match binding.kind {
            McpToolKind::Core => call_core_tool(&self.state, &name, args).await,
            McpToolKind::Device {
                device_id,
                original_tool,
            } => match self
                .state
                .run_device_tool(&device_id, &original_tool, args, None)
                .await
            {
                Ok((ok, response)) => json!({"ok": ok, "response": response}),
                Err(error) => json!({"ok": false, "error": error.to_string()}),
            },
            McpToolKind::Virtual { name } => execute_virtual_tool(&self.state, &name, args).await,
        };
        Ok(text_result(result))
    }
}

async fn call_core_tool(state: &AppState, name: &str, args: Value) -> Value {
    match name {
        "hampter_debug" => {
            let section = args
                .get("section")
                .and_then(Value::as_str)
                .unwrap_or("summary");
            match section {
                "health" => state.hub_status().await,
                "ports" => json!({
                    "ok": true,
                    "ports": {
                        "devices": state.ports.list_devices().await,
                        "outports": state.ports.all_outports().await,
                        "inports": state.ports.all_inports().await,
                    },
                }),
                "routes" => json!({
                    "ok": true,
                    "routing": state.routing.matrix_view(&state.ports).await,
                    "connections": state.routing.all_connections().await,
                }),
                "state" => json!({
                    "ok": true,
                    "devices": state.devices.list().await,
                    "snapshot": state.snapshot().await,
                }),
                _ => json!({
                    "ok": true,
                    "summary": state.snapshot().await,
                }),
            }
        }
        "hampter_devices" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("list")
                .to_ascii_lowercase();
            match action.as_str() {
                "inspect" => {
                    let Some(device_id) = args.get("device_id").and_then(Value::as_str) else {
                        return json!({"ok": false, "error": {"code": "missing_device_id"}});
                    };
                    json!({"ok": true, "device": state.devices.get(device_id).await})
                }
                "forget" => {
                    let Some(device_id) = args.get("device_id").and_then(Value::as_str) else {
                        return json!({"ok": false, "error": {"code": "missing_device_id"}});
                    };
                    match state.devices.forget(device_id).await {
                        Ok(forgotten) => json!({"ok": true, "forgotten": forgotten}),
                        Err(error) => json!({"ok": false, "error": error.to_string()}),
                    }
                }
                _ => {
                    let include_offline = args
                        .get("include_offline")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let devices = state.devices.list().await;
                    let mut filtered = Vec::new();
                    for device in devices {
                        if include_offline || device.online {
                            let alias = state
                                .projection
                                .device_alias(&device.device_id, device.name.as_deref())
                                .await;
                            let mut value =
                                serde_json::to_value(&device).unwrap_or_else(|_| json!({}));
                            value["alias"] = json!(alias);
                            filtered.push(value);
                        }
                    }
                    json!({"ok": true, "devices": filtered})
                }
            }
        }
        "hampter_signals" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("inspect")
                .to_ascii_lowercase();
            crate::http::handle_signal_action(state, &action, args).await
        }
        "hampter_ops" => {
            let flow = args.get("flow").and_then(Value::as_str).unwrap_or("");
            if args.get("payload").is_none() {
                json!({
                    "ok": true,
                    "flow": flow,
                    "payload_template": payload_template(flow),
                })
            } else {
                crate::http::handle_ops_flow(
                    state,
                    flow,
                    args.get("payload").cloned().unwrap_or(json!({})),
                )
                .await
            }
        }
        _ => json!({"ok": false, "error": format!("unsupported core tool '{name}'")}),
    }
}

fn payload_template(flow: &str) -> Value {
    match flow {
        "run_device_tool" => json!({"device_id": "", "tool": "", "args": {}}),
        "add_port_route" => {
            json!({"source": "device/out", "target": "device/in", "transform": {}, "enabled": true})
        }
        "remove_port_route" => json!({"connection_id": ""}),
        "save_tool_batch" => json!({"name": "", "description": "", "bindings": []}),
        "delete_tool_batch" => json!({"name": ""}),
        _ => json!({"flow": flow}),
    }
}

fn text_result(value: Value) -> CallToolResult {
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
    CallToolResult::success(vec![Content::text(text)])
}

#[allow(dead_code)]
fn cow(value: impl Into<String>) -> Cow<'static, str> {
    Cow::Owned(value.into())
}
