import asyncio
import os
import signal


async def main() -> None:
    try:
        from amqtt.broker import Broker
    except ImportError as exc:
        raise SystemExit(
            "amqtt is required for the Python MQTT broker fallback. "
            "Install it with: python -m pip install amqtt"
        ) from exc

    host = os.getenv("MQTT_BIND", "0.0.0.0")
    port = int(os.getenv("MQTT_PORT", "1883"))
    config = {
        "listeners": {
            "default": {
                "type": "tcp",
                "bind": f"{host}:{port}",
            }
        },
        "sys_interval": 0,
        "auth": {"allow-anonymous": True},
        "topic-check": {"enabled": False},
    }

    broker = Broker(config)
    stop_event = asyncio.Event()

    def stop() -> None:
        stop_event.set()

    loop = asyncio.get_running_loop()
    for sig in (signal.SIGINT, signal.SIGTERM):
        try:
            loop.add_signal_handler(sig, stop)
        except NotImplementedError:
            pass

    print(f"[broker] starting amqtt on {host}:{port}", flush=True)
    await broker.start()
    try:
        await stop_event.wait()
    finally:
        print("[broker] stopping", flush=True)
        await broker.shutdown()


if __name__ == "__main__":
    asyncio.run(main())
