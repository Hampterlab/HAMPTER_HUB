use crate::{
    config::{detect_lan_ipv4, now_iso, tcp_connects},
    error::ApiError,
    models::VirtualTool,
    state::{AppState, parse_transform, parse_virtual_tool_payload},
};
use anyhow::{Context, bail};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    response::{Sse, sse::Event},
    routing::{get, post, put},
};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    io::{Read, Write},
    net::TcpStream,
    process::Command,
    sync::Arc,
    time::Duration,
};
use tokio_stream::wrappers::IntervalStream;
use tower_http::{
    cors::{Any, CorsLayer},
    services::{ServeDir, ServeFile},
};

pub fn router(state: Arc<AppState>) -> Router {
    let index = state.config.static_index();
    let static_dir = state.config.static_dir.clone();
    let api = Router::new()
        .route("/healthz", get(healthz))
        .route("/devices", get(get_devices))
        .route(
            "/devices/{device_id}",
            get(get_device).delete(forget_device),
        )
        .route(
            "/devices/{device_id}/tools/{tool_name}/run",
            post(run_device_tool),
        )
        .route("/ports", get(get_ports))
        .route("/ports/{device_id}", get(get_device_ports))
        .route("/port-debug", get(get_port_debug))
        .route("/signals/set-value", post(set_signal_value))
        .route("/mock-ports", get(mock_ports_status))
        .route("/mock-ports/start", post(mock_ports_start))
        .route("/mock-ports/stop", post(mock_ports_stop))
        .route("/mock-ports/emit", post(mock_ports_emit))
        .route("/mock-ports/connect", post(mock_ports_connect))
        .route("/routing", get(get_routing))
        .route("/routing/connections", get(get_connections))
        .route("/routing/connect", post(connect_ports))
        .route("/routing/disconnect", post(disconnect_ports))
        .route(
            "/routing/connection/{connection_id}",
            put(update_connection),
        )
        .route("/routing/stats", get(get_routing_stats))
        .route(
            "/virtual-tools",
            get(get_virtual_tools).post(create_virtual_tool),
        )
        .route(
            "/virtual-tools/{name}",
            get(get_virtual_tool)
                .put(update_virtual_tool)
                .delete(delete_virtual_tool),
        )
        .route("/management/reload", post(reload_config))
        .route("/api/stream", get(stream_updates))
        .route("/api/bridge/health", get(api_bridge_health))
        .route("/api/bridge/reload", post(reload_config))
        .route("/api/hub/status", get(api_hub_status))
        .route(
            "/api/private-beta/readiness",
            get(api_private_beta_readiness),
        )
        .route("/api/hub/network", get(api_hub_network))
        .route("/api/hub/serial", get(api_hub_serial))
        .route("/api/provisioning/scan", get(api_provisioning_scan))
        .route("/api/provisioning/plan", post(api_provisioning_plan))
        .route("/api/provisioning/apply", post(api_provisioning_apply))
        .route("/api/mcp/connections", get(api_mcp_connections))
        .route(
            "/api/mcp/connections/{client_id}/install",
            post(api_mcp_install),
        )
        .route("/api/mcp/connections/test", post(api_mcp_test))
        .route("/api/devices", get(get_devices))
        .route(
            "/api/devices/{device_id}",
            get(get_device).delete(forget_device),
        )
        .route(
            "/api/devices/{device_id}/tools/{tool_name}/run",
            post(run_device_tool),
        )
        .route("/api/ports", get(get_ports))
        .route("/api/port-debug", get(get_port_debug))
        .route("/api/signals/set-value", post(set_signal_value))
        .route("/api/routing", get(get_routing))
        .route("/api/routing/connections", get(get_connections))
        .route("/api/routing/connect", post(connect_ports))
        .route("/api/routing/disconnect", post(disconnect_ports))
        .route(
            "/api/routing/connection/{connection_id}",
            put(update_connection),
        )
        .route(
            "/api/virtual-tools",
            get(get_virtual_tools).post(create_virtual_tool),
        )
        .route(
            "/api/virtual-tools/{name}",
            get(get_virtual_tool)
                .put(update_virtual_tool)
                .delete(delete_virtual_tool),
        )
        .route(
            "/api/projection/config",
            get(get_projection_config).post(save_projection_config),
        )
        .route("/api/mock-ports", get(mock_ports_status))
        .route("/api/mock-ports/start", post(mock_ports_start))
        .route("/api/mock-ports/stop", post(mock_ports_stop))
        .route("/api/mock-ports/emit", post(mock_ports_emit))
        .route("/api/mock-ports/connect", post(mock_ports_connect));

    Router::new()
        .merge(api)
        .nest_service("/static", ServeDir::new(static_dir.clone()))
        .route_service("/", ServeFile::new(index))
        .fallback_service(ServeDir::new(static_dir))
        .with_state(state)
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        )
}

async fn healthz(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "ts": now_iso(),
        "service": "hampter-core-rs",
        "port": state.config.port,
    }))
}

async fn get_devices(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!(state.devices.list().await))
}

async fn get_device(
    State(state): State<Arc<AppState>>,
    Path(device_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state
        .devices
        .get(&device_id)
        .await
        .map(|device| Json(json!(device)))
        .ok_or_else(|| ApiError::not_found("device not found"))
}

async fn forget_device(
    State(state): State<Arc<AppState>>,
    Path(device_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state
        .forget_device(&device_id)
        .await
        .map(Json)
        .map_err(|e| ApiError::internal(e.to_string()))
}

async fn run_device_tool(
    State(state): State<Arc<AppState>>,
    Path((device_id, tool_name)): Path<(String, String)>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let args = payload.get("args").cloned().unwrap_or(payload.clone());
    let timeout_ms = payload.get("timeout_ms").and_then(Value::as_u64);
    let (ok, response) = state
        .run_device_tool(&device_id, &tool_name, args, timeout_ms)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(json!({
        "ok": ok,
        "device_id": device_id,
        "tool": tool_name,
        "response": response,
    })))
}

async fn get_ports(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "devices": state.ports.list_devices().await,
        "outports": state.ports.all_outports().await,
        "inports": state.ports.all_inports().await,
    }))
}

async fn get_device_ports(
    State(state): State<Arc<AppState>>,
    Path(device_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state
        .ports
        .get_device_ports(&device_id)
        .await
        .map(Json)
        .ok_or_else(|| ApiError::not_found("device ports not found"))
}

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<usize>,
}

async fn get_port_debug(
    State(state): State<Arc<AppState>>,
    Query(query): Query<LimitQuery>,
) -> Json<Value> {
    Json(json!({
        "router_stats": routing_stats(&state).await,
        "snapshot": state.ports.debug_snapshot(query.limit.unwrap_or(50)).await,
    }))
}

async fn set_signal_value(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let (device_id, port_name) = parse_target(&payload)?;
    let value = payload
        .get("value")
        .and_then(Value::as_f64)
        .ok_or_else(|| ApiError::bad_request("numeric value required"))?;
    let success = state
        .publish_to_inport(
            &device_id,
            &port_name,
            value,
            payload.get("source").and_then(Value::as_str),
        )
        .await;
    Ok(Json(json!({
        "ok": success,
        "target": format!("{device_id}/{port_name}"),
        "value": value,
        "transport": "mqtt",
    })))
}

async fn get_routing(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.routing.matrix_view(&state.ports).await)
}

async fn get_connections(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!(state.routing.all_connections().await))
}

async fn connect_ports(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let source = payload
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("source required"))?;
    let target = payload
        .get("target")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("target required"))?;
    let transform = parse_transform(payload.get("transform"));
    let enabled = payload
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let description = payload
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let exclusive_target = payload
        .get("exclusive_target")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let conn = state
        .routing
        .connect(source, target, transform, enabled, description)
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let disabled_routes = if exclusive_target {
        state
            .routing
            .disable_other_target_routes(target, &conn.id)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?
    } else {
        0
    };
    Ok(Json(
        json!({"ok": true, "connection": conn, "disabled_routes": disabled_routes}),
    ))
}

async fn disconnect_ports(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let ok = if let Some(connection_id) = payload.get("connection_id").and_then(Value::as_str) {
        state
            .routing
            .disconnect_by_id(connection_id)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?
    } else {
        let source = payload
            .get("source")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad_request("source or connection_id required"))?;
        let target = payload
            .get("target")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad_request("target or connection_id required"))?;
        state
            .routing
            .disconnect(source, target)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?
    };
    Ok(Json(json!({"ok": ok})))
}

async fn update_connection(
    State(state): State<Arc<AppState>>,
    Path(connection_id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let conn = state
        .routing
        .update_connection(&connection_id, &payload)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::not_found("connection not found"))?;
    Ok(Json(json!({"ok": true, "connection": conn})))
}

async fn get_routing_stats(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(routing_stats(&state).await)
}

async fn get_virtual_tools(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!(state.virtual_tools.all().await))
}

async fn get_virtual_tool(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state
        .virtual_tools
        .get(&name)
        .await
        .map(|tool| Json(json!(tool)))
        .ok_or_else(|| ApiError::not_found("virtual tool not found"))
}

async fn create_virtual_tool(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let (name, tool) =
        parse_virtual_tool_payload(payload).map_err(|e| ApiError::bad_request(e.to_string()))?;
    state
        .virtual_tools
        .upsert(&name, tool)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(
        json!({"ok": true, "message": format!("Virtual tool '{name}' created")}),
    ))
}

async fn update_virtual_tool(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let description = payload
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let bindings = serde_json::from_value(
        payload
            .get("bindings")
            .cloned()
            .unwrap_or_else(|| json!([])),
    )
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    state
        .virtual_tools
        .upsert(
            &name,
            VirtualTool {
                description,
                bindings,
            },
        )
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(
        json!({"ok": true, "message": format!("Virtual tool '{name}' updated")}),
    ))
}

async fn delete_virtual_tool(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let ok = state
        .virtual_tools
        .delete(&name)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    if ok {
        Ok(Json(
            json!({"ok": true, "message": format!("Virtual tool '{name}' deleted")}),
        ))
    } else {
        Err(ApiError::not_found("virtual tool not found"))
    }
}

async fn reload_config(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.projection.reload().await;
    state.virtual_tools.reload().await;
    Json(json!({"ok": true, "message": "Configuration reloaded"}))
}

async fn stream_updates(
    State(state): State<Arc<AppState>>,
) -> Sse<impl futures::Stream<Item = Result<Event, Infallible>>> {
    let stream =
        IntervalStream::new(tokio::time::interval(Duration::from_secs(1))).then(move |_| {
            let state = state.clone();
            async move {
                let data = serde_json::to_string(&state.snapshot().await)
                    .unwrap_or_else(|_| "{}".to_string());
                Ok(Event::default().event("snapshot").data(data))
            }
        });
    Sse::new(stream)
}

async fn api_bridge_health() -> Json<Value> {
    Json(json!({"healthy": true}))
}

async fn api_hub_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.hub_status().await)
}

async fn api_private_beta_readiness(State(state): State<Arc<AppState>>) -> Json<Value> {
    let devices = state.devices.list().await;
    let ports = state.ports.all_outports().await.len() + state.ports.all_inports().await.len();
    let checks = vec![
        json!({
            "id": "services",
            "label": "Local services",
            "status": "pass",
            "blocking": true,
            "details": "rust-core:ok",
        }),
        json!({
            "id": "devices_live",
            "label": "Live device traffic",
            "status": if devices.iter().any(|d| d.online) { "pass" } else { "warn" },
            "blocking": false,
            "details": format!("{} known device(s)", devices.len()),
        }),
        json!({
            "id": "announced_ports",
            "label": "Announced ports",
            "status": if ports > 0 { "pass" } else { "warn" },
            "blocking": false,
            "details": format!("{ports} port(s)"),
        }),
    ];
    Json(json!({
        "ok": true,
        "grade": "rust-core-ready",
        "blocking_failures": 0,
        "warnings": checks.iter().filter(|c| c.get("status").and_then(Value::as_str) == Some("warn")).count(),
        "checks": checks,
        "ts": now_iso(),
    }))
}

async fn api_hub_network(State(state): State<Arc<AppState>>) -> Json<Value> {
    let lan_ip = detect_lan_ipv4();
    let mqtt_loopback_reachable = tcp_connects("127.0.0.1", state.config.mqtt_port);
    let mqtt_lan_reachable = lan_ip
        .as_ref()
        .map(|ip| tcp_connects(ip, state.config.mqtt_port))
        .unwrap_or(false);
    Json(json!({
        "lan_ipv4": lan_ip,
        "mqtt_host_for_devices": lan_ip,
        "mqtt_port": state.config.mqtt_port,
        "mqtt_loopback_reachable": mqtt_loopback_reachable,
        "mqtt_lan_reachable": mqtt_lan_reachable,
        "loopback_warning": lan_ip.is_none(),
    }))
}

async fn api_hub_serial() -> Json<Value> {
    Json(json!({ "ports": [] }))
}

#[derive(Clone, Debug, Serialize)]
struct WifiAp {
    ssid: String,
    bssid: Vec<String>,
    is_hampter: bool,
    signal: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct WifiProfile {
    ssid: String,
    current: bool,
    is_hampter: bool,
    recommended: bool,
}

async fn api_provisioning_scan(State(state): State<Arc<AppState>>) -> Json<Value> {
    let lan_ip = detect_lan_ipv4();
    let mqtt_lan_reachable = lan_ip
        .as_ref()
        .map(|ip| tcp_connects(ip, state.config.mqtt_port))
        .unwrap_or(false);
    let aps = scan_windows_wifi_aps();
    let hampter_aps = aps
        .iter()
        .filter(|ap| ap.is_hampter)
        .cloned()
        .collect::<Vec<_>>();
    let profiles = scan_windows_wifi_profiles();
    let recommended_wifi_profile = choose_recommended_wifi_profile(&profiles);
    let profiles = profiles
        .into_iter()
        .map(|mut profile| {
            profile.recommended = recommended_wifi_profile
                .as_ref()
                .is_some_and(|ssid| ssid.eq_ignore_ascii_case(&profile.ssid));
            profile
        })
        .collect::<Vec<_>>();
    Json(json!({
        "mqtt": {
            "host_for_devices": lan_ip,
            "port": state.config.mqtt_port,
            "lan_reachable": mqtt_lan_reachable,
        },
        "aps": aps,
        "hampter_aps": hampter_aps,
        "wifi_profiles": profiles,
        "recommended_wifi_profile": recommended_wifi_profile,
        "serial_ports": [],
    }))
}

async fn api_provisioning_plan(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let mqtt_host = detect_lan_ipv4().ok_or_else(|| {
        ApiError::bad_request("No LAN IPv4 detected. Connect this PC to the device network first.")
    })?;
    let ssid = payload
        .get("wifi_ssid")
        .or_else(|| payload.get("ssid"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if ssid.is_empty() {
        return Err(ApiError::bad_request("wifi_ssid is required"));
    }
    Ok(Json(json!({
        "ok": true,
        "device_ap": payload
            .get("device_ap")
            .or_else(|| payload.get("ap"))
            .and_then(Value::as_str)
            .unwrap_or(""),
        "payload": {
            "wifi_ssid": ssid,
            "wifi_password": payload
                .get("wifi_password")
                .or_else(|| payload.get("password"))
                .and_then(Value::as_str)
                .unwrap_or(""),
            "mqtt_host": mqtt_host,
            "mqtt_port": state.config.mqtt_port,
            "device_id": payload
                .get("device_id")
                .and_then(Value::as_str)
                .unwrap_or(""),
        },
        "device_url": payload
            .get("device_url")
            .and_then(Value::as_str)
            .unwrap_or("http://192.168.4.1"),
        "submit_path": "/save",
        "next_steps": [
            "Connect to the selected HAMPTER provisioning AP.",
            "Send the payload to the device provisioning endpoint.",
            "Wait for the device to reboot and announce on MQTT."
        ]
    })))
}

async fn api_provisioning_apply(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let device_url = payload
        .get("device_url")
        .and_then(Value::as_str)
        .unwrap_or("http://192.168.4.1")
        .trim()
        .to_string();
    let wifi_ssid = payload
        .get("wifi_ssid")
        .or_else(|| payload.get("wifi_profile_ssid"))
        .or_else(|| payload.get("ssid"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if wifi_ssid.is_empty() {
        return Err(ApiError::bad_request("wifi_ssid is required"));
    }

    let mut wifi_password = payload
        .get("wifi_password")
        .or_else(|| payload.get("wifi_pass"))
        .or_else(|| payload.get("password"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let use_saved_wifi_password = payload
        .get("use_saved_wifi_password")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if wifi_password.is_empty() && use_saved_wifi_password {
        if !is_default_provisioning_url(&device_url) {
            return Err(ApiError::bad_request(
                "Saved Wi-Fi password can only be sent to the default device portal.",
            ));
        }
        let profile_ssid = wifi_ssid.clone();
        wifi_password =
            tokio::task::spawn_blocking(move || resolve_windows_wifi_password(&profile_ssid))
                .await
                .map_err(|error| ApiError::internal(error.to_string()))?
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "Saved Wi-Fi password was not available for the selected profile.",
                    )
                })?;
    }
    let mqtt_host = payload
        .get("mqtt_host")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .or_else(detect_lan_ipv4)
        .ok_or_else(|| {
            ApiError::bad_request("No LAN IPv4 detected. Provide mqtt_host explicitly.")
        })?;
    let mqtt_port = payload
        .get("mqtt_port")
        .and_then(Value::as_u64)
        .and_then(|value| u16::try_from(value).ok())
        .unwrap_or(state.config.mqtt_port);

    let requested_device_id = payload
        .get("device_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);
    let device_url_for_probe = device_url.clone();
    let discovered = if requested_device_id.is_none() {
        tokio::task::spawn_blocking(move || discover_provisioning_device_id(&device_url_for_probe))
            .await
            .map_err(|error| ApiError::internal(error.to_string()))?
    } else {
        None
    };
    let device_id = requested_device_id.or(discovered).ok_or_else(|| {
        ApiError::bad_request("device_id is required; device portal did not expose one")
    })?;

    let form_fields = vec![
        ("wifi_ssid".to_string(), wifi_ssid.clone()),
        ("wifi_pass".to_string(), wifi_password.clone()),
        ("wifi_password".to_string(), wifi_password),
        ("mqtt_host".to_string(), mqtt_host.clone()),
        ("mqtt_port".to_string(), mqtt_port.to_string()),
        ("device_id".to_string(), device_id.clone()),
    ];
    if payload
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(Json(json!({
            "ok": true,
            "dry_run": true,
            "device_url": device_url,
            "device_id": device_id,
            "mqtt_host": mqtt_host,
            "mqtt_port": mqtt_port,
            "message": "Provisioning payload is valid; dry_run skipped device POST.",
        })));
    }

    let submit_url = device_url.clone();
    let response =
        tokio::task::spawn_blocking(move || post_device_form(&submit_url, "/save", &form_fields))
            .await
            .map_err(|error| ApiError::internal(error.to_string()))?
            .map_err(|error| ApiError::bad_request(error.to_string()))?;

    Ok(Json(json!({
        "ok": response.status_code >= 200 && response.status_code < 300,
        "device_url": device_url,
        "device_id": device_id,
        "mqtt_host": mqtt_host,
        "mqtt_port": mqtt_port,
        "device_response": {
            "status_code": response.status_code,
            "status_line": response.status_line,
            "body": response.body,
        },
        "message": "Provisioning payload sent. Device should reboot and announce on MQTT.",
    })))
}

async fn api_mcp_connections(State(state): State<Arc<AppState>>) -> Json<Value> {
    let base_http = format!("http://127.0.0.1:{}", state.config.port);
    let stdio_command =
        format!("npx -y mcp-remote {base_http}/mcp --allow-http --transport http-only");
    Json(json!({
        "cards": [
            {
                "id": "claude",
                "name": "Claude Desktop",
                "status": "template",
                "transport": "STDIO via mcp-remote",
                "description": "Use mcp-remote to bridge Claude Desktop to the local Rust core MCP endpoint.",
                "can_install": false,
                "configured": false,
                "templates": [
                    {"label": "Local MCP", "value": format!("{base_http}/mcp")},
                    {"label": "Command", "value": stdio_command}
                ]
            },
            {
                "id": "codex",
                "name": "Codex / local clients",
                "status": "template",
                "transport": "STDIO via mcp-remote",
                "description": "Add an mcp-remote stdio server entry that points at the Rust core.",
                "can_install": false,
                "configured": false,
                "templates": [
                    {"label": "Streamable HTTP", "value": format!("{base_http}/mcp")},
                    {"label": "Command", "value": format!(
                        "npx -y mcp-remote {base_http}/mcp --allow-http --transport http-only"
                    )}
                ]
            },
            {
                "id": "generic",
                "name": "Generic MCP client",
                "status": "template",
                "transport": "Streamable HTTP",
                "description": "Use the local Streamable HTTP endpoint from clients that can reach this machine.",
                "can_install": false,
                "configured": false,
                "templates": [
                    {"label": "Streamable HTTP", "value": format!("{base_http}/mcp")}
                ]
            },
            {
                "id": "chatgpt",
                "name": "ChatGPT",
                "status": "needs-public-https",
                "transport": "Streamable HTTP",
                "description": "ChatGPT cannot call localhost directly. Expose a public HTTPS /mcp endpoint.",
                "can_install": false,
                "configured": false,
                "templates": [
                    {"label": "Local endpoint", "value": format!("{base_http}/mcp")},
                    {"label": "Required endpoint shape", "value": "https://your-public-host.example/mcp"}
                ]
            }
        ]
    }))
}

async fn api_mcp_install(Path(client_id): Path<String>, Json(payload): Json<Value>) -> Json<Value> {
    if client_id == "chatgpt" {
        let endpoint = payload
            .get("public_url")
            .or_else(|| payload.get("endpoint"))
            .and_then(Value::as_str)
            .unwrap_or("");
        return Json(json!({
            "ok": endpoint.starts_with("https://") && endpoint.ends_with("/mcp"),
            "client": "chatgpt",
            "endpoint": endpoint,
            "message": "Use this HTTPS /mcp URL in ChatGPT connector setup."
        }));
    }
    Json(json!({
        "ok": false,
        "client": client_id,
        "message": "Automatic client config installation has not been ported to Rust yet."
    }))
}

async fn api_mcp_test(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "local_mcp": format!("http://127.0.0.1:{}/mcp", state.config.port),
        "health": format!("http://127.0.0.1:{}/healthz", state.config.port),
    }))
}

async fn get_projection_config(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.projection.get_config().await)
}

async fn save_projection_config(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    state
        .projection
        .save_config(payload)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(json!({"ok": true})))
}

async fn mock_ports_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.mock_ports.status().await)
}

async fn mock_ports_start(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let status = state
        .mock_ports
        .start(state.clone(), payload)
        .await
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(status))
}

async fn mock_ports_stop(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.mock_ports.stop().await)
}

async fn mock_ports_emit(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let status = state
        .mock_ports
        .emit_once(state.clone(), payload)
        .await
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(status))
}

async fn mock_ports_connect(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let target = payload
        .get("target")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("target required"))?;
    let status = state.mock_ports.status().await;
    let source = payload
        .get("source")
        .and_then(Value::as_str)
        .or_else(|| status.get("source").and_then(Value::as_str))
        .ok_or_else(|| ApiError::bad_request("source required"))?
        .to_string();
    let conn = state
        .routing
        .connect(
            &source,
            target,
            parse_transform(payload.get("transform")),
            payload
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            payload
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        )
        .await
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let disabled_routes = if payload
        .get("exclusive_target")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        state
            .routing
            .disable_other_target_routes(target, &conn.id)
            .await
            .map_err(|error| ApiError::internal(error.to_string()))?
    } else {
        0
    };
    Ok(Json(json!({
        "ok": true,
        "source": source,
        "target": target,
        "connection": conn,
        "disabled_routes": disabled_routes,
    })))
}

pub async fn handle_signal_action(state: &AppState, action: &str, args: Value) -> Value {
    match action {
        "inspect" | "list" => json!({
            "ok": true,
            "ports": {
                "devices": state.ports.list_devices().await,
                "outports": state.ports.all_outports().await,
                "inports": state.ports.all_inports().await,
            },
            "routing": state.routing.matrix_view(&state.ports).await,
            "connections": state.routing.all_connections().await,
        }),
        "connect" => {
            let Some(source) = args.get("source").and_then(Value::as_str) else {
                return json!({"ok": false, "error": {"code": "missing_fields", "message": "source and target are required"}});
            };
            let Some(target) = args.get("target").and_then(Value::as_str) else {
                return json!({"ok": false, "error": {"code": "missing_fields", "message": "source and target are required"}});
            };
            match state
                .routing
                .connect(
                    source,
                    target,
                    parse_transform(args.get("transform")),
                    args.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    args.get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                )
                .await
            {
                Ok(conn) => json!({"ok": true, "connection": conn}),
                Err(error) => {
                    json!({"ok": false, "error": {"code": "invalid_route", "message": error.to_string()}})
                }
            }
        }
        "disconnect" => {
            if let Some(connection_id) = args.get("connection_id").and_then(Value::as_str) {
                json!({"ok": state.routing.disconnect_by_id(connection_id).await.unwrap_or(false)})
            } else if let (Some(source), Some(target)) = (
                args.get("source").and_then(Value::as_str),
                args.get("target").and_then(Value::as_str),
            ) {
                json!({"ok": state.routing.disconnect(source, target).await.unwrap_or(false)})
            } else {
                json!({"ok": false, "error": {"code": "missing_fields"}})
            }
        }
        "set_value" => match parse_target(&args) {
            Ok((device_id, port_name)) => {
                let Some(value) = args.get("value").and_then(Value::as_f64) else {
                    return json!({"ok": false, "error": {"code": "missing_value"}});
                };
                let ok = state
                    .publish_to_inport(
                        &device_id,
                        &port_name,
                        value,
                        Some("hampter_signals.set_value"),
                    )
                    .await;
                json!({"ok": ok, "target": format!("{device_id}/{port_name}"), "value": value})
            }
            Err(error) => json!({"ok": false, "error": error.message}),
        },
        "debug" => json!({
            "ok": true,
            "router_stats": routing_stats(state).await,
            "snapshot": state.ports.debug_snapshot(200).await,
        }),
        _ => {
            json!({"ok": false, "error": {"code": "invalid_action", "message": format!("unsupported action '{action}'")}})
        }
    }
}

pub async fn handle_ops_flow(state: &AppState, flow: &str, payload: Value) -> Value {
    match flow {
        "run_device_tool" => {
            let Some(device_id) = payload.get("device_id").and_then(Value::as_str) else {
                return json!({"ok": false, "error": "device_id is required"});
            };
            let Some(tool) = payload.get("tool").and_then(Value::as_str) else {
                return json!({"ok": false, "error": "tool is required"});
            };
            match state
                .run_device_tool(
                    device_id,
                    tool,
                    payload.get("args").cloned().unwrap_or_else(|| json!({})),
                    None,
                )
                .await
            {
                Ok((ok, response)) => json!({"ok": ok, "response": response}),
                Err(error) => json!({"ok": false, "error": error.to_string()}),
            }
        }
        "add_port_route" => handle_signal_action(state, "connect", payload).await,
        "remove_port_route" => handle_signal_action(state, "disconnect", payload).await,
        "save_tool_batch" => {
            let (name, tool) = match parse_virtual_tool_payload(payload) {
                Ok(parsed) => parsed,
                Err(error) => return json!({"ok": false, "error": error.to_string()}),
            };
            match state.virtual_tools.upsert(&name, tool).await {
                Ok(()) => json!({"ok": true, "name": name}),
                Err(error) => json!({"ok": false, "error": error.to_string()}),
            }
        }
        "delete_tool_batch" => {
            let Some(name) = payload.get("name").and_then(Value::as_str) else {
                return json!({"ok": false, "error": "name is required"});
            };
            json!({"ok": state.virtual_tools.delete(name).await.unwrap_or(false)})
        }
        _ => json!({"ok": false, "error": format!("unsupported flow '{flow}'")}),
    }
}

#[derive(Debug)]
struct DeviceHttpResponse {
    status_code: u16,
    status_line: String,
    body: String,
}

#[derive(Debug)]
struct HttpTarget {
    host: String,
    port: u16,
    base_path: String,
}

fn scan_windows_wifi_aps() -> Vec<WifiAp> {
    if !cfg!(windows) {
        return Vec::new();
    }

    let Some(raw) = [
        command_text(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "[Console]::OutputEncoding=[Text.UTF8Encoding]::UTF8; netsh wlan show networks mode=bssid",
            ],
        ),
        command_text("cmd", &["/C", "netsh wlan show networks mode=bssid"]),
        command_text("netsh", &["wlan", "show", "networks", "mode=bssid"]),
    ]
    .into_iter()
    .flatten()
    .next() else {
        return Vec::new();
    };
    let mut aps = Vec::new();
    let mut current: Option<WifiAp> = None;

    for line in raw.lines() {
        let stripped = line.trim();
        if stripped.starts_with("SSID ") && stripped.contains(':') {
            if let Some(ap) = current.take().filter(|ap| !ap.ssid.is_empty()) {
                aps.push(ap);
            }
            let ssid = stripped
                .split_once(':')
                .map(|(_, value)| value.trim().to_string())
                .unwrap_or_default();
            current = Some(WifiAp {
                is_hampter: is_hampter_ap(&ssid),
                ssid,
                bssid: Vec::new(),
                signal: None,
            });
        } else if let Some(ap) = current.as_mut() {
            if stripped.starts_with("BSSID ") && stripped.contains(':') {
                if let Some((_, value)) = stripped.split_once(':') {
                    ap.bssid.push(value.trim().to_string());
                }
            } else if stripped.starts_with("Signal") && stripped.contains(':') {
                ap.signal = stripped
                    .split_once(':')
                    .map(|(_, value)| value.trim().to_string());
            }
        }
    }
    if let Some(ap) = current.filter(|ap| !ap.ssid.is_empty()) {
        aps.push(ap);
    }
    aps
}

fn scan_windows_wifi_profiles() -> Vec<WifiProfile> {
    if !cfg!(windows) {
        return Vec::new();
    }

    let current_ssid = current_windows_wifi_ssid();
    for raw in [
        command_text(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "[Console]::OutputEncoding=[Text.UTF8Encoding]::UTF8; netsh wlan show profiles",
            ],
        ),
        command_text("cmd", &["/C", "netsh wlan show profiles"]),
        command_text("netsh", &["wlan", "show", "profiles"]),
    ]
    .into_iter()
    .flatten()
    {
        let profiles = parse_windows_wifi_profiles(&raw, current_ssid.as_deref());
        if !profiles.is_empty() {
            return profiles;
        }
    }
    Vec::new()
}

fn parse_windows_wifi_profiles(raw: &str, current_ssid: Option<&str>) -> Vec<WifiProfile> {
    let mut profiles = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in raw.lines() {
        let stripped = line.trim();
        if !(stripped.contains("All User Profile") || stripped.contains("Current User Profile")) {
            continue;
        }
        let Some((_, ssid)) = stripped.split_once(':') else {
            continue;
        };
        let ssid = ssid.trim();
        if ssid.is_empty() || !seen.insert(ssid.to_ascii_lowercase()) {
            continue;
        }
        profiles.push(WifiProfile {
            ssid: ssid.to_string(),
            current: current_ssid.is_some_and(|current| current.eq_ignore_ascii_case(ssid)),
            is_hampter: is_hampter_ap(ssid),
            recommended: false,
        });
    }
    profiles
}

fn current_windows_wifi_ssid() -> Option<String> {
    let raw = [
        command_text(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "[Console]::OutputEncoding=[Text.UTF8Encoding]::UTF8; netsh wlan show interfaces",
            ],
        ),
        command_text("cmd", &["/C", "netsh wlan show interfaces"]),
        command_text("netsh", &["wlan", "show", "interfaces"]),
    ]
    .into_iter()
    .flatten()
    .next()?;
    raw.lines().find_map(|line| {
        let stripped = line.trim();
        if stripped.starts_with("SSID") && !stripped.starts_with("BSSID") {
            stripped
                .split_once(':')
                .map(|(_, value)| value.trim().to_string())
                .filter(|value| !value.is_empty())
        } else {
            None
        }
    })
}

fn choose_recommended_wifi_profile(profiles: &[WifiProfile]) -> Option<String> {
    if let Ok(ssid) = std::env::var("HAMPTER_HOME_WIFI_SSID") {
        if profiles
            .iter()
            .any(|profile| profile.ssid.eq_ignore_ascii_case(&ssid))
        {
            return Some(ssid);
        }
    }

    if let Some(profile) = profiles
        .iter()
        .find(|profile| profile.ssid.eq_ignore_ascii_case("hamsterwifi"))
    {
        return Some(profile.ssid.clone());
    }

    if let Some(profile) = profiles
        .iter()
        .find(|profile| profile.current && !profile.is_hampter)
    {
        return Some(profile.ssid.clone());
    }

    profiles
        .iter()
        .find(|profile| !profile.is_hampter)
        .map(|profile| profile.ssid.clone())
}

fn resolve_windows_wifi_password(ssid: &str) -> Option<String> {
    if ssid.trim().is_empty() {
        return None;
    }
    let name_arg = format!("name={ssid}");
    let escaped = ssid.replace('`', "``").replace('"', "`\"");
    let cmd_line = format!("netsh wlan show profile name=\"{escaped}\" key=clear");
    for raw in [
        command_text(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                &format!("[Console]::OutputEncoding=[Text.UTF8Encoding]::UTF8; {cmd_line}"),
            ],
        ),
        command_text("cmd", &["/C", &cmd_line]),
        command_text(
            "netsh",
            &["wlan", "show", "profile", &name_arg, "key=clear"],
        ),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(password) = parse_windows_wifi_password(&raw) {
            return Some(password);
        }
    }
    None
}

fn parse_windows_wifi_password(raw: &str) -> Option<String> {
    raw.lines().find_map(|line| {
        let stripped = line.trim();
        if stripped.contains("Key Content") {
            stripped
                .split_once(':')
                .map(|(_, value)| value.trim().to_string())
                .filter(|value| !value.is_empty())
        } else {
            None
        }
    })
}

fn command_text(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).to_string())
}

fn is_hampter_ap(ssid: &str) -> bool {
    let lower = ssid.to_ascii_lowercase();
    lower.starts_with("hampter_")
        || lower.starts_with("hampter-")
        || lower.starts_with("mcp-setup-")
}

fn discover_provisioning_device_id(device_url: &str) -> Option<String> {
    if let Ok(info) = request_device_raw(device_url, "GET", "/provisioning/info", None, Vec::new())
    {
        if let Ok(parsed) = serde_json::from_str::<Value>(&info.body) {
            if let Some(device_id) = parsed
                .get("device_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                return Some(device_id.to_string());
            }
        }
    }

    let page = request_device_raw(device_url, "GET", "/", None, Vec::new()).ok()?;
    extract_input_value(&page.body, "device_id")
}

fn post_device_form(
    device_url: &str,
    path: &str,
    fields: &[(String, String)],
) -> anyhow::Result<DeviceHttpResponse> {
    let body = fields
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    request_device_raw(
        device_url,
        "POST",
        path,
        Some("application/x-www-form-urlencoded"),
        body.into_bytes(),
    )
}

fn request_device_raw(
    base_url: &str,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> anyhow::Result<DeviceHttpResponse> {
    let target = parse_http_target(base_url)?;
    let request_path = join_paths(&target.base_path, path);
    let mut stream = TcpStream::connect((&*target.host, target.port))
        .with_context(|| format!("connect to {}:{}", target.host, target.port))?;
    stream.set_read_timeout(Some(Duration::from_secs(6)))?;
    stream.set_write_timeout(Some(Duration::from_secs(4)))?;

    let mut request = format!(
        "{method} {request_path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nContent-Length: {}\r\n",
        target.host,
        target.port,
        body.len()
    );
    if let Some(content_type) = content_type {
        request.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(&body)?;
    }

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let response = String::from_utf8_lossy(&raw);
    let Some((headers, body)) = response.split_once("\r\n\r\n") else {
        bail!("invalid HTTP response from device");
    };
    let status_line = headers.lines().next().unwrap_or("").to_string();
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status_code) {
        bail!("device returned {status_line}: {body}");
    }
    Ok(DeviceHttpResponse {
        status_code,
        status_line,
        body: body.trim().to_string(),
    })
}

fn parse_http_target(raw: &str) -> anyhow::Result<HttpTarget> {
    let trimmed = raw.trim().trim_end_matches('/');
    let Some(rest) = trimmed.strip_prefix("http://") else {
        bail!("only http:// device URLs are supported");
    };
    let (host_port, base_path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = if let Some((host, port)) = host_port.rsplit_once(':') {
        (
            host.to_string(),
            port.parse::<u16>().context("invalid device URL port")?,
        )
    } else {
        (host_port.to_string(), 80)
    };
    if host.is_empty() {
        bail!("device URL host is empty");
    }
    Ok(HttpTarget {
        host,
        port,
        base_path: if base_path.is_empty() {
            "/".to_string()
        } else {
            format!("/{base_path}")
        },
    })
}

fn is_default_provisioning_url(raw: &str) -> bool {
    parse_http_target(raw)
        .map(|target| target.host == "192.168.4.1" && target.port == 80)
        .unwrap_or(false)
}

fn join_paths(base: &str, suffix: &str) -> String {
    let base = base.trim_end_matches('/');
    let suffix = suffix.trim_start_matches('/');
    if base.is_empty() {
        format!("/{suffix}")
    } else if suffix.is_empty() {
        base.to_string()
    } else {
        format!("{base}/{suffix}")
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn extract_input_value(html: &str, field: &str) -> Option<String> {
    let patterns = [
        format!("name='{field}' value='"),
        format!("name=\"{field}\" value=\""),
    ];
    for pattern in patterns {
        if let Some(found) = html.find(&pattern) {
            let start = found + pattern.len();
            let quote = pattern.chars().last()?;
            let end = html[start..].find(quote)? + start;
            let value = html[start..end].trim();
            if !value.is_empty() {
                return Some(html_unescape_basic(value));
            }
        }
    }
    None
}

fn html_unescape_basic(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn parse_target(payload: &Value) -> Result<(String, String), ApiError> {
    if let Some(target) = payload
        .get("target")
        .or_else(|| payload.get("port_id"))
        .and_then(Value::as_str)
    {
        if let Some((device_id, port_name)) = target.split_once('/') {
            return Ok((device_id.to_string(), port_name.to_string()));
        }
    }
    let device_id = payload
        .get("device_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("target or device_id+port required"))?;
    let port_name = payload
        .get("port")
        .or_else(|| payload.get("port_name"))
        .or_else(|| payload.get("name"))
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("target or device_id+port required"))?;
    Ok((device_id.to_string(), port_name.to_string()))
}

async fn routing_stats(state: &AppState) -> Value {
    let connections = state.routing.all_connections().await;
    json!({
        "connections": connections.len(),
        "total_routed": connections.iter().filter(|c| c.get("last_delivery_status").and_then(Value::as_str) == Some("delivered")).count(),
        "total_dropped": connections.iter().filter(|c| c.get("last_delivery_status").and_then(Value::as_str) == Some("failed")).count(),
        "last_routed_at": connections.iter().filter_map(|c| c.get("last_routed_at").and_then(Value::as_str)).max(),
        "queued": 0,
        "processed": 0,
        "enqueue_dropped": 0,
        "queue_size": 0,
    })
}
