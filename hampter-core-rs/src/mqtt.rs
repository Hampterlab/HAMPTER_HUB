use crate::state::AppState;
use anyhow::Context;
use rumqttc::{AsyncClient, Event, EventLoop, MqttOptions, Packet, Publish, QoS};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::time;
use uuid::Uuid;

pub async fn start_mqtt_listener(state: Arc<AppState>) -> anyhow::Result<()> {
    if !state.config.mqtt_enabled {
        tracing::info!("MQTT listener disabled by --no-mqtt or HAMPTER_MQTT_DISABLED");
        return Ok(());
    }

    let client_id = format!("hampter-core-rs-{}", Uuid::new_v4().simple());
    let mut options = MqttOptions::new(
        client_id,
        state.config.mqtt_host.clone(),
        state.config.mqtt_port,
    );
    options.set_keep_alive(Duration::from_secs(30));
    let (client, eventloop) = AsyncClient::new(options, 100);
    state.set_mqtt_client(client.clone()).await;

    tokio::spawn(run_event_loop(state, client, eventloop));
    Ok(())
}

async fn run_event_loop(state: Arc<AppState>, client: AsyncClient, mut eventloop: EventLoop) {
    let mut subscribed = false;
    loop {
        match eventloop.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(_))) => {
                tracing::info!(
                    host = %state.config.mqtt_host,
                    port = state.config.mqtt_port,
                    "MQTT connected"
                );
                if let Err(error) = client.subscribe("mcp/#", QoS::AtMostOnce).await {
                    tracing::warn!(%error, "MQTT subscribe failed");
                } else {
                    subscribed = true;
                }
            }
            Ok(Event::Incoming(Packet::Publish(publish))) => {
                if let Err(error) = handle_publish(state.clone(), publish).await {
                    tracing::warn!(%error, "MQTT message handling failed");
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, subscribed, "MQTT poll failed; retrying");
                subscribed = false;
                time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

async fn handle_publish(state: Arc<AppState>, publish: Publish) -> anyhow::Result<()> {
    let topic = publish.topic.clone();
    let retained = publish.retain;
    if publish.payload.is_empty() {
        return Ok(());
    }
    let mut payload = serde_json::from_slice::<Value>(&publish.payload)
        .with_context(|| format!("parse MQTT JSON payload from {topic}"))?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("_mqtt_retain".to_string(), Value::Bool(retained));
    }
    let Some((device_id, leaf)) = parse_topic(&topic) else {
        return Ok(());
    };
    if leaf != "announce" && state.should_ignore_device_traffic(&device_id).await {
        return Ok(());
    }

    match leaf.as_str() {
        "announce" => {
            state.note_device_announce(&device_id).await;
            state
                .devices
                .upsert_announce(&device_id, payload, "mqtt", retained)
                .await;
            state.ensure_claim_token(&device_id).await;
        }
        "status" => {
            state
                .devices
                .update_status(&device_id, payload, retained)
                .await;
        }
        "events" => {
            state
                .devices
                .touch(&device_id, "mqtt", "events", retained)
                .await;
            if let Some(request_id) = payload.get("request_id").and_then(Value::as_str) {
                state
                    .resolve_command(&device_id, request_id, payload.clone())
                    .await;
            }
            if payload
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                == Some("wrong_token")
            {
                let token = Uuid::new_v4().simple().to_string();
                let _ = state.devices.set_token(&device_id, token.clone()).await;
                let _ = state.publish_claim_token(&device_id, token).await;
            }
        }
        "ports/announce" => {
            state
                .devices
                .touch(&device_id, "mqtt", "ports/announce", retained)
                .await;
            state
                .ports
                .upsert_ports_announce(&device_id, &payload)
                .await;
        }
        "ports/data" => {
            if let (Some(port), Some(value)) = (
                payload.get("port").and_then(Value::as_str),
                payload.get("value").and_then(Value::as_f64),
            ) {
                state
                    .ports
                    .record_outport_value(
                        &device_id,
                        port,
                        value,
                        if retained { "mqtt.retained" } else { "mqtt" },
                        payload
                            .get("timestamp")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    )
                    .await;
                state
                    .devices
                    .touch(&device_id, "mqtt", "ports/data", retained)
                    .await;
                if !retained {
                    state.route_outport_value(&device_id, port, value).await;
                }
            }
        }
        "ports/state" => {
            if let (Some(port), Some(value)) = (
                payload.get("port").and_then(Value::as_str),
                payload.get("value").and_then(Value::as_f64),
            ) {
                state
                    .ports
                    .record_inport_ack(
                        &device_id,
                        port,
                        value,
                        payload
                            .get("accepted")
                            .and_then(Value::as_bool)
                            .unwrap_or(true),
                        if retained { "mqtt.retained" } else { "mqtt" },
                        payload.get("source").and_then(Value::as_str),
                        payload
                            .get("timestamp")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    )
                    .await;
                state
                    .devices
                    .touch(&device_id, "mqtt", "ports/state", retained)
                    .await;
            }
        }
        _ => {}
    }
    Ok(())
}

fn parse_topic(topic: &str) -> Option<(String, String)> {
    let mut parts = topic.split('/');
    if parts.next()? != "mcp" || parts.next()? != "dev" {
        return None;
    }
    let device_id = parts.next()?.to_string();
    let leaf = parts.collect::<Vec<_>>().join("/");
    (!leaf.is_empty()).then_some((device_id, leaf))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_topic() {
        assert_eq!(
            parse_topic("mcp/dev/dev-1/ports/data"),
            Some(("dev-1".to_string(), "ports/data".to_string()))
        );
    }
}
