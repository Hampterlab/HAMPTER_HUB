import os
import sys
import socket
from contextlib import asynccontextmanager
import uvicorn
from fastapi import FastAPI, HTTPException
from http import HTTPStatus

from .config import PROJECTION_CONFIG_PATH, ROUTING_CONFIG_PATH, API_PORT, MQTT_HOST, MQTT_PORT, KEEPALIVE
from .utils import log, now_iso
from bridge_v2 import build_runtime_context
from .mqtt import publish_to_inport

def pick_free_port(base: int, tries: int) -> int | None:
    for p in range(base, base + tries):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                s.bind(("0.0.0.0", p))
            except OSError:
                continue
            return p
    return None

def main():
    ctx = build_runtime_context()
    server = ctx.bridge_server
    port_store = ctx.port_store
    routing_service = ctx.routing_service
    device_sessions = ctx.device_sessions
    
    @asynccontextmanager
    async def lifespan(app: FastAPI):
        if hasattr(server.mcp, "streamable_http_app"):
            # Ensure the session manager exists before startup.
            server.mcp.streamable_http_app()
            async with server.mcp.session_manager.run():
                yield
        else:
            yield

    # 5. Initialize FastAPI App
    app = FastAPI(title="Bridge MCP (SSE + Port Routing API)", lifespan=lifespan)
    
    @app.get("/healthz")
    def healthz():
        return {"ok": True, "ts": now_iso(), "service": "mcp-bridge", "port": API_PORT}

    @app.get("/")
    def root():
        return {
            "ok": True,
            "service": "mcp-bridge",
            "transports": {
                "streamable_http": "/mcp",
                "sse": "/sse",
            },
            "note": "Use a public HTTPS URL for ChatGPT remote MCP connections.",
        }

    # ========= API Endpoints for Devices =========
    @app.get("/devices")
    def get_devices_api():
        """Get devices list"""
        return device_sessions.list_devices()

    @app.get("/devices/{device_id}")
    def get_device_api(device_id: str):
        """Get specific device"""
        d = device_sessions.get_device(device_id)
        if not d:
            raise HTTPException(HTTPStatus.NOT_FOUND, "device not found")
        return d

    @app.post("/devices/{device_id}/tools/{tool_name}/run")
    def run_device_tool_api(device_id: str, tool_name: str, data: dict | None = None):
        """Run any announced device tool through the common command path."""
        payload = data or {}
        args = payload.get("args", payload)
        timeout_ms = payload.get("timeout_ms")
        try:
            ok, response = ctx.command_service.execute(
                device_id,
                tool_name,
                args,
                timeout_ms=timeout_ms,
            )
        except Exception as e:
            log(f"[API] Device tool failed {device_id}/{tool_name}: {e}")
            raise HTTPException(HTTPStatus.INTERNAL_SERVER_ERROR, str(e))
        return {
            "ok": bool(ok),
            "device_id": device_id,
            "tool": tool_name,
            "response": response,
        }

    # ========= API Endpoints for Ports =========
    @app.get("/ports")
    def get_ports_api():
        """Get all ports"""
        return {
            "devices": port_store.list_devices(),
            "outports": port_store.get_all_outports(),
            "inports": port_store.get_all_inports()
        }

    @app.get("/ports/{device_id}")
    def get_device_ports_api(device_id: str):
        """Get ports for a specific device"""
        ports = port_store.get_device_ports(device_id)
        if not ports:
            raise HTTPException(HTTPStatus.NOT_FOUND, "device ports not found")
        return ports

    @app.get("/port-debug")
    def get_ports_debug_api(limit: int = 50):
        """Get recent port telemetry for debugging."""
        return {
            "router_stats": ctx.port_router.get_stats(),
            "snapshot": port_store.get_debug_snapshot(limit=limit),
        }

    @app.post("/signals/set-value")
    def set_signal_value_api(data: dict):
        """Publish a manual value to any inport using the common ports/set contract."""
        target = data.get("target") or data.get("port_id")
        device_id = data.get("device_id")
        port_name = data.get("port") or data.get("port_name") or data.get("name")

        if target and "/" in target:
            device_id, port_name = target.split("/", 1)
        if not device_id or not port_name:
            raise HTTPException(HTTPStatus.BAD_REQUEST, "target or device_id+port required")

        try:
            value = float(data.get("value"))
        except (TypeError, ValueError):
            raise HTTPException(HTTPStatus.BAD_REQUEST, "numeric value required")

        device = ctx.device_store.get(device_id)
        transport = "mqtt"
        if device and device.get("protocol") == "ipc":
            transport = "ipc"
            success = ctx.ipc_agent.send_port_set(device_id, port_name, value)
        else:
            success = publish_to_inport(device_id, port_name, value)

        port_store.record_inport_dispatch(
            device_id,
            port_name,
            value,
            transport=transport,
            success=success,
            source_port_id=data.get("source") or "manual",
        )
        return {
            "ok": bool(success),
            "target": f"{device_id}/{port_name}",
            "value": value,
            "transport": transport,
        }

    # ========= API Endpoints for synthetic/mock OutPorts =========
    @app.get("/mock-ports")
    def get_mock_ports_api():
        """Get synthetic outport generator state."""
        return ctx.mock_ports.status()

    @app.post("/mock-ports/start")
    def start_mock_port_api(data: dict):
        """Start a synthetic outport stream."""
        try:
            return ctx.mock_ports.start(data)
        except (TypeError, ValueError) as e:
            raise HTTPException(HTTPStatus.BAD_REQUEST, str(e))

    @app.post("/mock-ports/stop")
    def stop_mock_port_api():
        """Stop the synthetic outport stream."""
        return ctx.mock_ports.stop()

    @app.post("/mock-ports/emit")
    def emit_mock_port_api(data: dict):
        """Emit one synthetic outport value through the routing path."""
        try:
            return ctx.mock_ports.emit_once(data)
        except (TypeError, ValueError) as e:
            raise HTTPException(HTTPStatus.BAD_REQUEST, str(e))

    @app.post("/mock-ports/connect")
    def connect_mock_port_api(data: dict):
        """Connect the current synthetic outport to an inport."""
        target = data.get("target")
        if not target:
            raise HTTPException(HTTPStatus.BAD_REQUEST, "target required")
        try:
            state = ctx.mock_ports.status()
            source = data.get("source") or state["source"]
            conn = routing_service.connect(
                source,
                target,
                data.get("transform", {}),
                data.get("enabled", True),
                data.get("description", f"Mock port {source} -> {target}"),
            )
            disabled_routes = 0
            if data.get("exclusive_target"):
                disabled_routes = ctx.routing_matrix.disable_other_target_routes(target, conn["id"])
            return {
                "ok": True,
                "source": source,
                "target": target,
                "connection": conn,
                "disabled_routes": disabled_routes,
            }
        except ValueError as e:
            raise HTTPException(HTTPStatus.BAD_REQUEST, str(e))

    # ========= API Endpoints for Routing Matrix =========
    @app.get("/routing")
    def get_routing_api():
        """Get routing matrix"""
        return routing_service.get_matrix()

    @app.get("/routing/connections")
    def get_connections_api():
        """Get all connections"""
        return routing_service.get_connections()

    @app.post("/routing/connect")
    def connect_api(data: dict):
        """Create a connection"""
        source = data.get("source")
        target = data.get("target")
        transform = data.get("transform", {})
        enabled = data.get("enabled", True)
        description = data.get("description", "")
        
        if not source or not target:
            raise HTTPException(HTTPStatus.BAD_REQUEST, "source and target required")
        
        try:
            conn = routing_service.connect(source, target, transform, enabled, description)
            disabled_routes = 0
            if data.get("exclusive_target"):
                disabled_routes = ctx.routing_matrix.disable_other_target_routes(target, conn["id"])
        except ValueError as e:
            raise HTTPException(HTTPStatus.BAD_REQUEST, str(e))
        return {"ok": True, "connection": conn, "disabled_routes": disabled_routes}

    @app.post("/routing/disconnect")
    def disconnect_api(data: dict):
        """Remove a connection"""
        source = data.get("source")
        target = data.get("target")
        connection_id = data.get("connection_id")
        
        try:
            success = routing_service.disconnect(source, target, connection_id)
        except ValueError:
            raise HTTPException(HTTPStatus.BAD_REQUEST, "source/target or connection_id required")
        
        return {"ok": success}

    @app.put("/routing/connection/{connection_id}")
    def update_connection_api(connection_id: str, data: dict):
        """Update a connection"""
        conn = routing_service.update_connection(connection_id, data)
        if not conn:
            raise HTTPException(HTTPStatus.NOT_FOUND, "connection not found")
        return {"ok": True, "connection": conn}

    @app.post("/management/reload")
    def reload_config_api():
        """Reload configuration and refresh tool definitions"""
        try:
            # 1. Reload raw config from disk
            server.projection_store.reload_config()
            ctx.virtual_tool_store.reload_config()
            
            # 2. Reset and Re-register tools
            server.reload_all_tools()
            
            # 3. Notify MCP clients (optional, if supported)
            # server.mcp.send_notification("notifications/tools/list_changed")
            
            log("[API] Hot reload triggered via /management/reload")
            return {"ok": True, "message": "Configuration reloaded and tools refreshed"}
        except Exception as e:
            log(f"[API] Hot reload failed: {e}")
            raise HTTPException(HTTPStatus.INTERNAL_SERVER_ERROR, f"Reload failed: {e}")

    # ========= Virtual Tools API Endpoints =========
    @app.get("/virtual-tools")
    def get_virtual_tools_api():
        """Get all virtual tools"""
        return ctx.virtual_tool_store.get_all_virtual_tools()

    @app.get("/virtual-tools/{name}")
    def get_virtual_tool_api(name: str):
        """Get a specific virtual tool"""
        vt = ctx.virtual_tool_store.get_virtual_tool(name)
        if not vt:
            raise HTTPException(HTTPStatus.NOT_FOUND, "virtual tool not found")
        return vt

    @app.post("/virtual-tools")
    def create_virtual_tool_api(data: dict):
        """Create a new virtual tool"""
        name = data.get("name")
        if not name:
            raise HTTPException(HTTPStatus.BAD_REQUEST, "name is required")
        
        tool_def = {
            "description": data.get("description", ""),
            "bindings": data.get("bindings", [])
        }
        success = ctx.virtual_tool_store.create_virtual_tool(name, tool_def)
        if success:
            # Re-register virtual tools after creation
            server.register_virtual_tools()
            return {"ok": True, "message": f"Virtual tool '{name}' created"}
        raise HTTPException(HTTPStatus.INTERNAL_SERVER_ERROR, "Failed to create virtual tool")

    @app.put("/virtual-tools/{name}")
    def update_virtual_tool_api(name: str, data: dict):
        """Update a virtual tool"""
        tool_def = {
            "description": data.get("description", ""),
            "bindings": data.get("bindings", [])
        }
        success = ctx.virtual_tool_store.update_virtual_tool(name, tool_def)
        if success:
            server.register_virtual_tools()
            return {"ok": True, "message": f"Virtual tool '{name}' updated"}
        raise HTTPException(HTTPStatus.NOT_FOUND, "virtual tool not found")

    @app.delete("/virtual-tools/{name}")
    def delete_virtual_tool_api(name: str):
        """Delete a virtual tool"""
        success = ctx.virtual_tool_store.delete_virtual_tool(name)
        if success:
            server.register_virtual_tools()
            return {"ok": True, "message": f"Virtual tool '{name}' deleted"}
        raise HTTPException(HTTPStatus.NOT_FOUND, "virtual tool not found")

    @app.get("/routing/stats")
    def get_routing_stats_api():
        """Get routing statistics"""
        return routing_service.get_stats()
    
    # Mount the FastMCP streamable app at root because the sub-app already serves
    # its own /mcp route internally.
    try:
        if hasattr(server.mcp, "streamable_http_app"):
            streamable_app = server.mcp.streamable_http_app()
            app.mount("/", streamable_app)
            log("[MCP] Streamable HTTP endpoint mounted successfully at /mcp")
        elif hasattr(server.mcp, "http_app"):
            streamable_app = server.mcp.http_app(transport="streamable-http")
            app.mount("/", streamable_app)
            log("[MCP] Streamable HTTP endpoint mounted successfully at /mcp via http_app")
        else:
            log("[MCP] Streamable HTTP endpoint is not available in this FastMCP version")
    except Exception as e:
        log(f"[MCP] Failed to mount Streamable HTTP endpoint: {e}")

    # Mount MCP SSE endpoint for existing Claude Desktop compatibility.
    try:
        sse_app = server.mcp.sse_app()
        app.mount("/sse", sse_app)
        log("[MCP] SSE endpoint mounted successfully at /sse")
    except Exception as e:
        log(f"[MCP] Failed to mount SSE endpoint: {e}")
        @app.get("/sse")
        def sse_fallback():
            return {"error": "MCP SSE not available", "details": str(e)}

    # 6. Run Server
    ACTIVE_API_PORT = API_PORT
    if os.getenv("AUTO_PORT_FALLBACK", "1") == "1":
        pf = pick_free_port(API_PORT, 10)
        if pf:
            ACTIVE_API_PORT = pf
            
    log(f"[boot] python={sys.version}")
    log(f"[boot] MQTT_HOST={MQTT_HOST} MQTT_PORT={MQTT_PORT} KEEPALIVE={KEEPALIVE} API_PORT={ACTIVE_API_PORT}")
    log(f"[boot] PROJECTION_CONFIG_PATH={PROJECTION_CONFIG_PATH}")
    log(f"[boot] ROUTING_CONFIG_PATH={ROUTING_CONFIG_PATH}")
    log(f"[boot] MCP Streamable HTTP endpoint: http://0.0.0.0:{ACTIVE_API_PORT}/mcp")
    log(f"[boot] MCP SSE endpoint: http://0.0.0.0:{ACTIVE_API_PORT}/sse")
    
    uvicorn.run(app, host="0.0.0.0", port=int(ACTIVE_API_PORT), log_level="warning", access_log=False)

if __name__ == "__main__":
    main()
