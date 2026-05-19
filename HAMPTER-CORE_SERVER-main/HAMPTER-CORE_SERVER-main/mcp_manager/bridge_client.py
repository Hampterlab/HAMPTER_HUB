import requests
from typing import Dict, Any, List
from .config import log

class BridgeAPIClient:
    def __init__(self, base_url: str):
        self.base_url = base_url.rstrip('/')
    
    def get_devices(self) -> List[Dict[str, Any]]:
        try:
            response = requests.get(f"{self.base_url}/devices", timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error getting devices: {e}")
            return []
    
    def get_ports(self) -> Dict[str, Any]:
        try:
            response = requests.get(f"{self.base_url}/ports", timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error getting ports: {e}")
            return {"devices": [], "outports": [], "inports": []}

    def get_port_debug(self, limit: int = 50) -> Dict[str, Any]:
        try:
            response = requests.get(f"{self.base_url}/port-debug", params={"limit": limit}, timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error getting port debug: {e}")
            return {"router_stats": {}, "snapshot": {"latest_outports": [], "latest_inports": [], "recent_events": []}}

    def run_device_tool(self, device_id: str, tool_name: str, args: dict = None, timeout_ms: int = None) -> Dict[str, Any]:
        try:
            payload: Dict[str, Any] = {"args": args or {}}
            if timeout_ms is not None:
                payload["timeout_ms"] = timeout_ms
            response = requests.post(
                f"{self.base_url}/devices/{device_id}/tools/{tool_name}/run",
                json=payload,
                timeout=max(10, int((timeout_ms or 10000) / 1000) + 2),
            )
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error running device tool {device_id}/{tool_name}: {e}")
            return {"ok": False, "error": str(e)}

    def set_signal_value(self, data: dict) -> Dict[str, Any]:
        try:
            response = requests.post(f"{self.base_url}/signals/set-value", json=data or {}, timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error setting signal value: {e}")
            return {"ok": False, "error": str(e)}

    def get_mock_ports(self) -> Dict[str, Any]:
        try:
            response = requests.get(f"{self.base_url}/mock-ports", timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error getting mock ports: {e}")
            return {"ok": False, "running": False, "source": "mock/wave", "error": str(e)}

    def start_mock_port(self, data: dict) -> Dict[str, Any]:
        try:
            response = requests.post(f"{self.base_url}/mock-ports/start", json=data or {}, timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error starting mock port: {e}")
            return {"ok": False, "error": str(e)}

    def stop_mock_port(self) -> Dict[str, Any]:
        try:
            response = requests.post(f"{self.base_url}/mock-ports/stop", json={}, timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error stopping mock port: {e}")
            return {"ok": False, "error": str(e)}

    def emit_mock_port(self, data: dict) -> Dict[str, Any]:
        try:
            response = requests.post(f"{self.base_url}/mock-ports/emit", json=data or {}, timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error emitting mock port: {e}")
            return {"ok": False, "error": str(e)}

    def connect_mock_port(self, data: dict) -> Dict[str, Any]:
        try:
            response = requests.post(f"{self.base_url}/mock-ports/connect", json=data or {}, timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error connecting mock port: {e}")
            return {"ok": False, "error": str(e)}
    
    def get_routing(self) -> Dict[str, Any]:
        try:
            response = requests.get(f"{self.base_url}/routing", timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error getting routing: {e}")
            return {"outports": [], "inports": [], "matrix": {}, "connection_count": 0}

    def get_connections(self) -> List[Dict[str, Any]]:
        try:
            response = requests.get(f"{self.base_url}/routing/connections", timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error getting connections: {e}")
            return []

    def get_virtual_tools(self) -> Dict[str, Any]:
        try:
            response = requests.get(f"{self.base_url}/virtual-tools", timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error getting virtual tools: {e}")
            return {}
    
    def connect_ports(
        self,
        source: str,
        target: str,
        transform: dict = None,
        description: str = "",
        enabled: bool = True,
        exclusive_target: bool = False,
    ) -> Dict[str, Any]:
        try:
            response = requests.post(f"{self.base_url}/routing/connect", json={
                "source": source,
                "target": target,
                "transform": transform or {},
                "description": description,
                "enabled": enabled,
                "exclusive_target": exclusive_target,
            }, timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error connecting ports: {e}")
            return {"ok": False, "error": str(e)}
    
    def disconnect_ports(self, source: str = None, target: str = None, connection_id: str = None) -> Dict[str, Any]:
        try:
            data = {}
            if connection_id:
                data["connection_id"] = connection_id
            else:
                data["source"] = source
                data["target"] = target
            response = requests.post(f"{self.base_url}/routing/disconnect", json=data, timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error disconnecting ports: {e}")
            return {"ok": False, "error": str(e)}
    
    def update_connection(self, connection_id: str, updates: dict) -> Dict[str, Any]:
        try:
            response = requests.put(f"{self.base_url}/routing/connection/{connection_id}", json=updates, timeout=10)
            response.raise_for_status()
            return response.json()
        except Exception as e:
            log(f"[BRIDGE_API] Error updating connection: {e}")
            return {"ok": False, "error": str(e)}
    
    def health_check(self) -> bool:
        try:
            response = requests.get(f"{self.base_url}/healthz", timeout=5)
            return response.status_code == 200
        except Exception:
            return False
