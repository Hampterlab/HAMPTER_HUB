use anyhow::{Context, bail};
use std::{
    collections::{HashMap, HashSet},
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

#[derive(Clone)]
struct OutboundPublish {
    topic: String,
    payload: Vec<u8>,
    retain: bool,
}

#[derive(Clone)]
struct Subscription {
    connection_id: u64,
    filter: String,
    tx: mpsc::Sender<OutboundPublish>,
}

#[derive(Default)]
struct BrokerState {
    subscriptions: Vec<Subscription>,
    retained: HashMap<String, Vec<u8>>,
}

#[derive(Debug)]
struct Packet {
    kind: u8,
    flags: u8,
    payload: Vec<u8>,
}

fn main() -> anyhow::Result<()> {
    let bind = std::env::var("MQTT_BIND").unwrap_or_else(|_| "0.0.0.0".to_string());
    let port = std::env::var("MQTT_PORT")
        .ok()
        .and_then(|raw| raw.parse::<u16>().ok())
        .unwrap_or(1884);
    let listener = TcpListener::bind((bind.as_str(), port))
        .with_context(|| format!("bind MQTT broker to {bind}:{port}"))?;
    let state = Arc::new(Mutex::new(BrokerState::default()));
    let next_id = Arc::new(AtomicU64::new(1));

    eprintln!("[hampter-mqtt-broker] listening on {bind}:{port}");
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let state = state.clone();
                let connection_id = next_id.fetch_add(1, Ordering::Relaxed);
                thread::spawn(move || {
                    if let Err(error) = handle_client(connection_id, stream, state.clone()) {
                        eprintln!("[hampter-mqtt-broker] client {connection_id}: {error}");
                    }
                    if let Ok(mut state) = state.lock() {
                        state
                            .subscriptions
                            .retain(|sub| sub.connection_id != connection_id);
                    }
                });
            }
            Err(error) => eprintln!("[hampter-mqtt-broker] accept failed: {error}"),
        }
    }
    Ok(())
}

fn handle_client(
    connection_id: u64,
    mut stream: TcpStream,
    state: Arc<Mutex<BrokerState>>,
) -> anyhow::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(90))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(10))).ok();
    let writer = Arc::new(Mutex::new(
        stream.try_clone().context("clone MQTT TCP stream")?,
    ));
    let (tx, rx) = mpsc::channel::<OutboundPublish>();
    thread::spawn({
        let writer = writer.clone();
        move || writer_loop(writer, rx)
    });

    let mut connected = false;
    loop {
        let packet = match read_packet(&mut stream) {
            Ok(packet) => packet,
            Err(error) if connected => return Err(error),
            Err(error) => bail!("read initial MQTT packet: {error}"),
        };
        match packet.kind {
            1 => {
                let client_id = parse_connect_client_id(&packet.payload)
                    .unwrap_or_else(|| format!("hampter-client-{connection_id}"));
                eprintln!("[hampter-mqtt-broker] connected {connection_id} {client_id}");
                write_locked_packet(&writer, 0x20, &[0x00, 0x00])?;
                connected = true;
            }
            3 => {
                let publish = parse_publish(packet.flags, &packet.payload)?;
                if publish.retain {
                    let mut state = state.lock().map_err(|_| anyhow::anyhow!("broker lock"))?;
                    if publish.payload.is_empty() {
                        state.retained.remove(&publish.topic);
                    } else {
                        state
                            .retained
                            .insert(publish.topic.clone(), publish.payload.clone());
                    }
                }
                forward_publish(&state, &publish.topic, &publish.payload, false);
                if let Some(packet_id) = publish.packet_id {
                    write_puback(&writer, packet_id)?;
                }
            }
            8 => {
                let (packet_id, filters) = parse_subscribe(&packet.payload)?;
                let retained = {
                    let mut state = state.lock().map_err(|_| anyhow::anyhow!("broker lock"))?;
                    let mut seen = HashSet::new();
                    for filter in &filters {
                        if seen.insert(filter.clone()) {
                            state.subscriptions.push(Subscription {
                                connection_id,
                                filter: filter.clone(),
                                tx: tx.clone(),
                            });
                        }
                    }
                    state
                        .retained
                        .iter()
                        .filter(|(topic, _)| {
                            filters.iter().any(|filter| topic_matches(filter, topic))
                        })
                        .map(|(topic, payload)| OutboundPublish {
                            topic: topic.clone(),
                            payload: payload.clone(),
                            retain: true,
                        })
                        .collect::<Vec<_>>()
                };
                write_suback(&writer, packet_id, filters.len())?;
                for item in retained {
                    let _ = tx.send(item);
                }
            }
            10 => write_locked_packet(&writer, 0xB0, &[])?,
            12 => write_locked_packet(&writer, 0xD0, &[])?,
            14 => return Ok(()),
            _ => {}
        }
    }
}

struct ParsedPublish {
    topic: String,
    payload: Vec<u8>,
    retain: bool,
    packet_id: Option<u16>,
}

fn parse_publish(flags: u8, payload: &[u8]) -> anyhow::Result<ParsedPublish> {
    let (topic, mut index) = read_utf8(payload, 0).context("parse publish topic")?;
    let qos = (flags & 0b0110) >> 1;
    let packet_id = if qos > 0 {
        if payload.len() < index + 2 {
            bail!("publish packet id is truncated");
        }
        let id = u16::from_be_bytes([payload[index], payload[index + 1]]);
        index += 2;
        Some(id)
    } else {
        None
    };
    Ok(ParsedPublish {
        topic,
        payload: payload[index..].to_vec(),
        retain: flags & 0x01 != 0,
        packet_id,
    })
}

fn parse_subscribe(payload: &[u8]) -> anyhow::Result<(u16, Vec<String>)> {
    if payload.len() < 2 {
        bail!("subscribe payload is truncated");
    }
    let packet_id = u16::from_be_bytes([payload[0], payload[1]]);
    let mut index = 2;
    let mut filters = Vec::new();
    while index < payload.len() {
        let (filter, next) = read_utf8(payload, index).context("parse subscribe filter")?;
        index = next;
        if index >= payload.len() {
            bail!("subscribe qos is missing");
        }
        index += 1;
        filters.push(filter);
    }
    if filters.is_empty() {
        bail!("subscribe contains no filters");
    }
    Ok((packet_id, filters))
}

fn parse_connect_client_id(payload: &[u8]) -> Option<String> {
    let (_, mut index) = read_utf8(payload, 0).ok()?;
    if payload.len() < index + 4 {
        return None;
    }
    index += 4;
    read_utf8(payload, index)
        .ok()
        .map(|(client_id, _)| client_id)
        .filter(|client_id| !client_id.is_empty())
}

fn read_utf8(payload: &[u8], index: usize) -> anyhow::Result<(String, usize)> {
    if payload.len() < index + 2 {
        bail!("string length is truncated");
    }
    let len = u16::from_be_bytes([payload[index], payload[index + 1]]) as usize;
    let start = index + 2;
    let end = start + len;
    if payload.len() < end {
        bail!("string body is truncated");
    }
    Ok((
        String::from_utf8_lossy(&payload[start..end]).to_string(),
        end,
    ))
}

fn forward_publish(state: &Arc<Mutex<BrokerState>>, topic: &str, payload: &[u8], retain: bool) {
    let subscriptions = state
        .lock()
        .map(|state| state.subscriptions.clone())
        .unwrap_or_default();
    for sub in subscriptions {
        if topic_matches(&sub.filter, topic) {
            let _ = sub.tx.send(OutboundPublish {
                topic: topic.to_string(),
                payload: payload.to_vec(),
                retain,
            });
        }
    }
}

fn writer_loop(writer: Arc<Mutex<TcpStream>>, rx: mpsc::Receiver<OutboundPublish>) {
    for publish in rx {
        if write_publish(&writer, &publish).is_err() {
            break;
        }
    }
}

fn write_publish(writer: &Arc<Mutex<TcpStream>>, publish: &OutboundPublish) -> anyhow::Result<()> {
    let topic = publish.topic.as_bytes();
    let mut payload = Vec::with_capacity(2 + topic.len() + publish.payload.len());
    payload.extend_from_slice(&(topic.len() as u16).to_be_bytes());
    payload.extend_from_slice(topic);
    payload.extend_from_slice(&publish.payload);
    let header = if publish.retain { 0x31 } else { 0x30 };
    write_locked_packet(writer, header, &payload)
}

fn write_suback(
    writer: &Arc<Mutex<TcpStream>>,
    packet_id: u16,
    count: usize,
) -> anyhow::Result<()> {
    let mut payload = Vec::with_capacity(2 + count);
    payload.extend_from_slice(&packet_id.to_be_bytes());
    payload.extend(std::iter::repeat_n(0x00, count));
    write_locked_packet(writer, 0x90, &payload)
}

fn write_puback(writer: &Arc<Mutex<TcpStream>>, packet_id: u16) -> anyhow::Result<()> {
    write_locked_packet(writer, 0x40, &packet_id.to_be_bytes())
}

fn write_locked_packet(
    writer: &Arc<Mutex<TcpStream>>,
    header: u8,
    payload: &[u8],
) -> anyhow::Result<()> {
    let mut stream = writer
        .lock()
        .map_err(|_| anyhow::anyhow!("MQTT writer lock poisoned"))?;
    write_raw_packet(&mut stream, header, payload)
}

fn write_raw_packet(stream: &mut TcpStream, header: u8, payload: &[u8]) -> anyhow::Result<()> {
    stream.write_all(&[header])?;
    write_remaining_length(stream, payload.len())?;
    stream.write_all(payload)?;
    stream.flush()?;
    Ok(())
}

fn read_packet(stream: &mut TcpStream) -> anyhow::Result<Packet> {
    let mut header = [0_u8; 1];
    stream.read_exact(&mut header)?;
    let remaining = read_remaining_length(stream)?;
    let mut payload = vec![0_u8; remaining];
    stream.read_exact(&mut payload)?;
    Ok(Packet {
        kind: header[0] >> 4,
        flags: header[0] & 0x0F,
        payload,
    })
}

fn read_remaining_length(stream: &mut TcpStream) -> anyhow::Result<usize> {
    let mut multiplier = 1_usize;
    let mut value = 0_usize;
    for _ in 0..4 {
        let mut encoded = [0_u8; 1];
        stream.read_exact(&mut encoded)?;
        value += ((encoded[0] & 127) as usize) * multiplier;
        if encoded[0] & 128 == 0 {
            return Ok(value);
        }
        multiplier *= 128;
    }
    bail!("malformed MQTT remaining length")
}

fn write_remaining_length(stream: &mut TcpStream, mut len: usize) -> anyhow::Result<()> {
    loop {
        let mut encoded = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            encoded |= 128;
        }
        stream.write_all(&[encoded])?;
        if len == 0 {
            return Ok(());
        }
    }
}

fn topic_matches(filter: &str, topic: &str) -> bool {
    let filter_parts = filter.split('/').collect::<Vec<_>>();
    let topic_parts = topic.split('/').collect::<Vec<_>>();
    let mut topic_index = 0;
    for part in filter_parts {
        if part == "#" {
            return true;
        }
        if topic_index >= topic_parts.len() {
            return false;
        }
        if part != "+" && part != topic_parts[topic_index] {
            return false;
        }
        topic_index += 1;
    }
    topic_index == topic_parts.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matching_supports_core_filters() {
        assert!(topic_matches("mcp/#", "mcp/dev/dev-1/announce"));
        assert!(topic_matches("mcp/dev/+/events", "mcp/dev/dev-1/events"));
        assert!(!topic_matches(
            "mcp/dev/+/events",
            "mcp/dev/dev-1/ports/data"
        ));
    }
}
