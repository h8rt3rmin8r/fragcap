# SPDX-License-Identifier: Apache-2.0
"""Small protocol peer for the installed-MSI CLI smoke, not the shared host.

This test-only peer deliberately implements one generic event and one exact
stop. It cannot qualify the separately maintained Python host distribution.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import queue
import secrets
import socket
import subprocess
import sys
import threading


PLUGIN_ID = "generic.stream.sample"
FLAGS = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
MAGIC = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def fail(message: str) -> None:
    raise RuntimeError(message)


def line(value: dict) -> None:
    print(json.dumps(value, separators=(",", ":"), sort_keys=True), flush=True)


def package(root: Path) -> dict:
    descriptor = json.loads((root / "package.json").read_text(encoding="utf-8"))
    manifest = json.loads((root / "plugin.json").read_text(encoding="utf-8"))
    if descriptor != {"package_format_version": 1, "runtime_manifest": "plugin.json",
                      "resources": ["entry.py"]}:
        fail("fixture descriptor changed")
    if manifest.get("plugin_id") != PLUGIN_ID or manifest.get("contract_version") != 2:
        fail("fixture manifest changed")
    if not (root / "entry.py").is_file():
        fail("fixture entry is absent")
    return manifest


def digest(root: Path) -> str:
    check = hashlib.sha256()
    for name in ("package.json", "plugin.json", "entry.py"):
        check.update((root / name).read_bytes())
    return check.hexdigest()


def recv_exact(stream, size: int) -> bytes:
    data = bytearray()
    while len(data) < size:
        chunk = stream.read(size - len(data)) if hasattr(stream, "read") else stream.recv(size - len(data))
        if not chunk:
            fail("fixture stream ended early")
        data.extend(chunk)
    return bytes(data)


def producer_frame(stream) -> dict:
    size = int.from_bytes(recv_exact(stream, 4), "big")
    if size < 1 or size > 4096:
        fail("fixture producer frame is unbounded")
    return json.loads(recv_exact(stream, size))


def ws_handshake(peer: socket.socket) -> None:
    request = bytearray()
    while not request.endswith(b"\r\n\r\n"):
        request.extend(recv_exact(peer, 1))
        if len(request) > 4096:
            fail("fixture WebSocket request is unbounded")
    headers = request.decode("ascii").split("\r\n")
    if headers[0] != "GET / HTTP/1.1":
        fail("fixture WebSocket request path changed")
    fields = dict(item.split(":", 1) for item in headers[1:] if ":" in item)
    key = next((value.strip() for name, value in fields.items()
                if name.lower() == "sec-websocket-key"), None)
    if key is None:
        fail("fixture WebSocket key is absent")
    accept = base64.b64encode(hashlib.sha1((key + MAGIC).encode("ascii")).digest())
    peer.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                 b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n")


def ws_recv(peer: socket.socket) -> dict:
    first, second = recv_exact(peer, 2)
    if first != 0x81 or second & 0x80 == 0:
        fail("fixture expected one masked text frame")
    size = second & 0x7F
    if size == 126:
        size = int.from_bytes(recv_exact(peer, 2), "big")
    if size == 127 or size > 4096:
        fail("fixture client frame is unbounded")
    mask = recv_exact(peer, 4)
    raw = recv_exact(peer, size)
    return json.loads(bytes(byte ^ mask[i % 4] for i, byte in enumerate(raw)))


def ws_send(peer: socket.socket, value: dict) -> None:
    raw = json.dumps(value, separators=(",", ":"), sort_keys=True).encode("utf-8")
    if len(raw) > 65535:
        fail("fixture server frame is unbounded")
    head = bytes((0x81, len(raw))) if len(raw) < 126 else bytes((0x81, 126)) + len(raw).to_bytes(2, "big")
    peer.sendall(head + raw)


def stdin_line() -> str:
    result: queue.Queue[str] = queue.Queue(maxsize=1)
    threading.Thread(target=lambda: result.put(sys.stdin.readline()), daemon=True).start()
    try:
        return result.get(timeout=15)
    except queue.Empty:
        fail("fixture stop was not relayed")


def serve(config_path: Path, lock_path: Path) -> None:
    config = json.loads(config_path.read_text(encoding="utf-8"))
    lock = json.loads(lock_path.read_text(encoding="utf-8"))
    root = Path(config["package_root"])
    package(root)
    if lock != {"plugin_id": PLUGIN_ID, "package_digest": digest(root)}:
        fail("fixture package lock changed")
    output_root = Path(config["output_root"])
    token = secrets.token_hex(24)
    token_file = output_root / "access.token"
    token_file.write_text(token, encoding="utf-8")
    producer = subprocess.Popen([sys.executable, str(root / "entry.py"), "run",
                                 config["plugin_config"]], stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                creationflags=FLAGS)
    listener = socket.socket()
    try:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        listener.settimeout(15)
        assert producer.stdout is not None
        producer_ready = json.loads(producer.stdout.readline())
        if producer_ready.get("state") != "ready" or producer_ready.get("run_id") is None:
            fail("fixture producer did not announce READY")
        event = producer_frame(producer.stdout)
        body = base64.b64decode(event["body_base64"], validate=True)
        if (event.get("type") != "event" or event["event"].get("seq") != 0
                or hashlib.sha256(body).hexdigest().upper() != event["event"]["body"]["sha256"]):
            fail("fixture event bytes do not reconcile")
        host_id = "fixture-" + secrets.token_hex(12)
        run_id = producer_ready["run_id"]
        line({"version": 2, "state": "ready", "plugin_id": PLUGIN_ID,
              "host_session_id": host_id, "run_id": run_id,
              "url": f"ws://127.0.0.1:{listener.getsockname()[1]}"})
        peer, _ = listener.accept()
        with peer:
            peer.settimeout(15)
            ws_handshake(peer)
            subscribe = ws_recv(peer)
            if subscribe != {"version": 2, "type": "subscribe", "run_id": run_id,
                             "host_session_id": host_id, "token": token, "from_seq": 0}:
                fail("fixture subscription identity changed")
            base = {"version": 2, "host_session_id": host_id, "run_id": run_id,
                    "plugin_id": PLUGIN_ID}
            ws_send(peer, {**base, "type": "event", "seq": 0, "next_cursor": 1,
                           "event": event["event"], "body_base64": event["body_base64"]})
            stop = json.loads(stdin_line())
            if stop != {"version": 1, "type": "stop", "host_session_id": host_id,
                        "run_id": run_id}:
                fail("fixture stop identity changed")
            done = subprocess.run([sys.executable, str(root / "entry.py"), "stop",
                                   producer_ready["run_dir"]], stdin=subprocess.DEVNULL,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  timeout=5, creationflags=FLAGS)
            if done.returncode != 0 or producer_frame(producer.stdout) != {
                    "version": 2, "type": "terminal", "run_id": run_id,
                    "next_seq": 1, "status": "complete"}:
                fail("fixture producer terminal changed")
            if producer.wait(timeout=5) != 0:
                fail("fixture producer failed")
            ws_send(peer, {**base, "type": "state", "next_cursor": 1,
                           "status": "complete"})
        line({"version": 1, "type": "host_result", "host_session_id": host_id,
              "run_id": run_id, "status": "complete", "next_seq": 1,
              "cleanup_status": "complete"})
    finally:
        listener.close()
        if producer.poll() is None:
            producer.kill()
        producer.communicate(timeout=5)
        token_file.unlink(missing_ok=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=("inspect-package", "prepare", "preflight", "serve"))
    for name in ("package-root", "plugin-config", "output-root", "config-out", "config",
                 "package-lock", "delivery-grace-seconds"):
        parser.add_argument("--" + name)
    args = parser.parse_args()
    try:
        if args.action == "inspect-package":
            root = Path(args.package_root)
            manifest = package(root)
            line({"package_format_version": 1, "plugin_id": manifest["plugin_id"],
                  "contract_version": 2, "resource_count": 1, "preflight": "available"})
        elif args.action == "prepare":
            root = Path(args.package_root)
            package(root)
            config = Path(args.config_out)
            config.write_text(json.dumps({"package_root": str(root),
                                          "plugin_config": args.plugin_config,
                                          "output_root": args.output_root}), encoding="utf-8")
            lock = Path(str(config) + ".package-lock.json")
            lock.write_text(json.dumps({"plugin_id": PLUGIN_ID,
                                        "package_digest": digest(root)}), encoding="utf-8")
            line({"plugin_id": PLUGIN_ID, "config_path": str(config),
                  "package_lock_path": str(lock)})
        elif args.action == "preflight":
            config = json.loads(Path(args.config).read_text(encoding="utf-8"))
            root = Path(config["package_root"])
            package(root)
            if json.loads(Path(args.package_lock).read_text(encoding="utf-8"))[
                    "package_digest"] != digest(root):
                fail("fixture package drift")
            line({"version": 1, "type": "preflight_result", "status": "ready"})
        else:
            serve(Path(args.config), Path(args.package_lock))
    except (OSError, ValueError, KeyError, RuntimeError) as exc:
        print("fixture_host_failed: " + str(exc), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
