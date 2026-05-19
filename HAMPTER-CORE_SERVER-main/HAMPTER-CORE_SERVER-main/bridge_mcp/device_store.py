import json
import threading
from datetime import datetime, timezone
from typing import Dict, Any, List, Optional
from .utils import log, now_iso
from .tool_registry import DynamicToolRegistry
from .config import DEVICE_STORE_PATH

class DeviceStore:
    def __init__(self, tool_registry: DynamicToolRegistry):
        self._by_id: Dict[str, Dict[str, Any]] = {}
        self._lock = threading.Lock()
        self.tool_registry = tool_registry
        self.on_announce_callbacks = []
        self.on_status_callbacks = []
        self.file_path = DEVICE_STORE_PATH
        self._load()

    def register_on_announce_callback(self, callback):
        self.on_announce_callbacks.append(callback)

    def register_on_status_callback(self, callback):
        self.on_status_callbacks.append(callback)

    def upsert_announce(self, device_id: str, msg: Dict[str, Any], protocol: str = "mqtt"):
        retained = bool(msg.get("_mqtt_retain") or msg.get("_retained"))
        with self._lock:
            d = self._by_id.setdefault(device_id, {"device_id": device_id})
            d["name"] = msg.get("name")
            d["version"] = msg.get("version")
            d["http_base"] = msg.get("http_base")
            d["tools"] = msg.get("tools", [])
            d["last_announce"] = msg
            d["last_announce_retained"] = retained
            if not retained:
                d["last_seen"] = now_iso()
                d["last_announce_seen"] = now_iso()
            d["protocol"] = protocol
        
        tools = msg.get("tools", [])
        device_name = msg.get("name")
        self.tool_registry.register_device_tools(device_id, tools, device_name)
        
        for callback in self.on_announce_callbacks:
            try:
                callback(device_id)
            except Exception as e:
                log(f"[DEVICE] Error in announce callback: {e}")

    def update_status(self, device_id: str, msg: Dict[str, Any]):
        retained = bool(msg.get("_mqtt_retain") or msg.get("_retained"))
        prev_online = None
        new_online = bool(msg.get("online", True))
        with self._lock:
            d = self._by_id.setdefault(device_id, {"device_id": device_id})
            prev_online = d.get("online")
            d["online"] = new_online
            d["uptime_ms"] = msg.get("uptime_ms")
            d["rssi"] = msg.get("rssi")
            d["last_status"] = msg
            d["last_status_retained"] = retained
            if not retained:
                d["last_seen"] = now_iso()
                d["last_status_seen"] = now_iso()

        for callback in self.on_status_callbacks:
            try:
                callback(device_id, prev_online, new_online, msg)
            except Exception as e:
                log(f"[DEVICE] Error in status callback: {e}")

    def touch(self, device_id: str, protocol: str = "mqtt", kind: str = "traffic", retained: bool = False):
        if retained:
            return
        with self._lock:
            d = self._by_id.setdefault(device_id, {"device_id": device_id})
            ts = now_iso()
            d["last_seen"] = ts
            d["last_traffic_seen"] = ts
            d["last_traffic_kind"] = kind
            d["protocol"] = protocol

    def get(self, device_id: str) -> Optional[Dict[str, Any]]:
        with self._lock:
            if device_id not in self._by_id:
                return None
            out = json.loads(json.dumps(self._by_id[device_id]))
            self._apply_liveness(out)
            return out

    def list(self) -> List[Dict[str, Any]]:
        with self._lock:
            out = []
            for d in self._by_id.values():
                dd = json.loads(json.dumps(d))
                self._apply_liveness(dd)
                out.append(dd)
            return out

    def forget(self, device_id: str) -> bool:
        with self._lock:
            existed = device_id in self._by_id
            self._by_id.pop(device_id, None)
            if existed:
                self._save()
            return existed

    def get_token(self, device_id: str) -> Optional[str]:
        with self._lock:
            return self._by_id.get(device_id, {}).get("secret_token")

    def set_token(self, device_id: str, token: str):
        with self._lock:
            if device_id in self._by_id:
                self._by_id[device_id]["secret_token"] = token
                self._save()
                log(f"[DEVICE_STORE] Token saved for {device_id}")

    def _load(self):
        try:
            with open(self.file_path, 'r', encoding='utf-8-sig') as f:
                self._by_id = json.load(f)
            log(f"[DEVICE_STORE] Loaded {len(self._by_id)} devices from disk")
        except FileNotFoundError:
            log("[DEVICE_STORE] No existing device store found, starting fresh")
        except Exception as e:
            log(f"[DEVICE_STORE] Failed to load device store: {e}")

    def _parse_ts(self, value: Optional[str]) -> Optional[datetime]:
        if not value:
            return None
        try:
            return datetime.strptime(value, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc)
        except Exception:
            return None

    def _age_sec(self, ts: Optional[str]) -> Optional[float]:
        dt = self._parse_ts(ts)
        if not dt:
            return None
        return (datetime.now(timezone.utc) - dt).total_seconds()

    def _apply_liveness(self, device: Dict[str, Any]):
        last_status = device.get("last_status") or {}
        # Device clocks can be wrong before NTP sync. Liveness is based on the
        # Hub arrival timestamp, with the device-provided ts kept as payload data.
        status_ts = device.get("last_status_seen") or last_status.get("ts")
        announce_ts = device.get("last_announce_seen")
        traffic_ts = device.get("last_traffic_seen")
        status_age = self._age_sec(status_ts)
        announce_age = self._age_sec(announce_ts)
        traffic_age = self._age_sec(traffic_ts)
        reported_online = bool(last_status.get("online", False))

        state = "retained-only"
        alive = False
        stale = False

        if traffic_age is not None and traffic_age <= 90:
            state = "online"
            alive = True
        elif status_age is not None and reported_online and status_age <= 90:
            state = "online"
            alive = True
        elif announce_age is not None and announce_age <= 45:
            state = "online"
            alive = True
        elif status_age is not None:
            if not reported_online:
                state = "offline"
            elif status_age <= 300 or (traffic_age is not None and traffic_age <= 300) or (announce_age is not None and announce_age <= 300):
                state = "stale"
                stale = True
            else:
                state = "offline"
        elif announce_age is not None:
            state = "retained-only" if announce_age > 90 else "stale"
            stale = announce_age <= 300
        elif not device.get("tools"):
            state = "provisioning-needed"

        device["online"] = alive
        device["alive"] = alive
        device["stale"] = stale
        device["online_state"] = state
        device["visible"] = bool(device.get("last_announce") or device.get("tools") or device.get("last_status"))
        device["retained_only"] = state == "retained-only"
        if status_age is not None:
            device["status_age_sec"] = int(max(0, status_age))
        if announce_age is not None:
            device["announce_age_sec"] = int(max(0, announce_age))
        if traffic_age is not None:
            device["traffic_age_sec"] = int(max(0, traffic_age))

    def _save(self):
        try:
            with open(self.file_path, 'w', encoding='utf-8') as f:
                json.dump(self._by_id, f, indent=2, ensure_ascii=False)
        except Exception as e:
            log(f"[DEVICE_STORE] Failed to save device store: {e}")
