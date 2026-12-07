# SPDX-License-Identifier: Apache-2.0
"""Exercise an MSI-installed Fragcap CLI against a generic test-only host peer.

This proves the installed CLI's plugin lifecycle and WebSocket handoff. The
separately maintained shared host wheel has its own independent smoke test.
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
import shutil
import socket
import subprocess
import sys
import tempfile
import threading


PLUGIN_ID = "generic.stream.sample"
FLAGS = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
HERE = Path(__file__).resolve().parent
PACKAGE = HERE.parents[1] / "crates" / "fragcap-cli" / "tests" / "fixtures" / "plugin-generic"
HOST = HERE / "installed_plugin_host" / "fragcap_plugins"


def checked(argv: list[str], env: dict[str, str], timeout: int = 20) -> dict:
    result = subprocess.run(argv, env=env, stdin=subprocess.DEVNULL,
                            capture_output=True, text=True, timeout=timeout,
                            creationflags=FLAGS)
    if result.returncode != 0:
        raise AssertionError(f"CLI exited {result.returncode}: {result.stderr[:300]}")
    records = [json.loads(row) for row in result.stdout.splitlines() if row]
    if len(records) != 1:
        raise AssertionError("CLI did not return one JSON record")
    return records[0]


def read_ready(process: subprocess.Popen[str]) -> dict:
    rows: queue.Queue[str] = queue.Queue(maxsize=1)
    assert process.stdout is not None
    threading.Thread(target=lambda: rows.put(process.stdout.readline()), daemon=True).start()
    try:
        raw = rows.get(timeout=15)
    except queue.Empty as exc:
        raise AssertionError("installed CLI did not announce READY") from exc
    if not raw:
        raise AssertionError("installed CLI exited before READY")
    ready = json.loads(raw)
    if (ready.get("event") != "plugins.ready" or ready.get("plugin_id") != PLUGIN_ID
            or not ready.get("host_session_id") or not ready.get("run_id")):
        raise AssertionError("installed CLI READY identity is invalid")
    return ready


def recv_exact(peer: socket.socket, size: int) -> bytes:
    data = bytearray()
    while len(data) < size:
        chunk = peer.recv(size - len(data))
        if not chunk:
            raise AssertionError("WebSocket closed early")
        data.extend(chunk)
    return bytes(data)


def websocket(ready: dict) -> socket.socket:
    prefix = "ws://127.0.0.1:"
    url = ready["consumer_url"]
    if not url.startswith(prefix) or not url[len(prefix):].isdigit():
        raise AssertionError("READY did not name an exact loopback WebSocket")
    peer = socket.create_connection(("127.0.0.1", int(url[len(prefix):])), timeout=10)
    peer.settimeout(15)
    key = base64.b64encode(secrets.token_bytes(16)).decode("ascii")
    peer.sendall((f"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\n"
                  f"Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
                  f"Sec-WebSocket-Key: {key}\r\n\r\n").encode("ascii"))
    answer = bytearray()
    while not answer.endswith(b"\r\n\r\n"):
        answer.extend(recv_exact(peer, 1))
        if len(answer) > 4096:
            raise AssertionError("WebSocket handshake exceeded bound")
    expected = base64.b64encode(hashlib.sha1(
        (key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode("ascii")
    ).digest())
    if not answer.startswith(b"HTTP/1.1 101 ") or b"Sec-WebSocket-Accept: " + expected not in answer:
        raise AssertionError("WebSocket handshake was invalid")
    return peer


def send(peer: socket.socket, value: dict) -> None:
    raw = json.dumps(value, separators=(",", ":")).encode("utf-8")
    if len(raw) > 4096:
        raise AssertionError("fixture subscription exceeded bound")
    mask = secrets.token_bytes(4)
    head = (bytes((0x81, 0x80 | len(raw))) if len(raw) < 126
            else bytes((0x81, 0x80 | 126)) + len(raw).to_bytes(2, "big"))
    peer.sendall(head + mask
                 + bytes(byte ^ mask[i % 4] for i, byte in enumerate(raw)))


def receive(peer: socket.socket) -> dict:
    first, second = recv_exact(peer, 2)
    if first != 0x81 or second & 0x80:
        raise AssertionError("expected one unmasked server text frame")
    size = second & 0x7F
    if size == 126:
        size = int.from_bytes(recv_exact(peer, 2), "big")
    if size == 127 or size > 65535:
        raise AssertionError("server frame exceeded bound")
    return json.loads(recv_exact(peer, size))


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--fragcap", type=Path, required=True)
    parser.add_argument("--python", type=Path, required=True)
    parser.add_argument("--scratch-root", type=Path, required=True)
    parser.add_argument("--expected-sha256", required=True)
    args = parser.parse_args()
    exe = args.fragcap.resolve(strict=True)
    base_python = args.python.resolve(strict=True)
    scratch = args.scratch_root.resolve(strict=True)
    if hashlib.sha256(exe.read_bytes()).hexdigest() != args.expected_sha256.lower():
        raise AssertionError("installed executable differs from candidate bytes")
    with tempfile.TemporaryDirectory(prefix="installed-plugin-smoke-", dir=scratch) as temp:
        root = Path(temp)
        venv = root / "python"
        subprocess.run([str(base_python), "-m", "venv", "--without-pip", str(venv)],
                       check=True, stdin=subprocess.DEVNULL, capture_output=True,
                       timeout=45, creationflags=FLAGS)
        python = venv / "Scripts" / "python.exe"
        site = venv / "Lib" / "site-packages" / "fragcap_plugins"
        shutil.copytree(HOST, site, ignore=shutil.ignore_patterns("__pycache__"))
        output = root / "output"
        output.mkdir()
        config = root / "plugin-config.json"
        config.write_text(json.dumps({"output_root": str(output), "wait_for_stop": True}),
                          encoding="utf-8")
        env = os.environ.copy()
        env["FRAGCAP_STORAGE_ROOT"] = str(root / "storage")
        env["PYTHONNOUSERSITE"] = "1"
        env.pop("PYTHONPATH", None)
        command = [str(exe), "--json", "plugins"]
        install = checked(command + ["install", "--package-root", str(PACKAGE),
                                     "--plugin-config", str(config),
                                     "--host-python", str(python)], env)
        if install.get("event") != "plugins.install" or install.get("plugin_id") != PLUGIN_ID:
            raise AssertionError("installed CLI did not install generic package")
        doctor = checked(command + ["doctor", PLUGIN_ID], env)
        if doctor.get("status") != "ready" or doctor.get("preflight") != "ready":
            raise AssertionError("generic package preflight was not ready")
        process = subprocess.Popen(command + ["run", PLUGIN_ID], env=env,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True, creationflags=FLAGS)
        try:
            ready = read_ready(process)
            token = Path(ready["token_file"])
            if not token.is_file() or not token.is_relative_to(root):
                raise AssertionError("READY token file is absent or outside fixture")
            with websocket(ready) as peer:
                send(peer, {"version": 2, "type": "subscribe", "run_id": ready["run_id"],
                            "host_session_id": ready["host_session_id"],
                            "token": token.read_text(encoding="utf-8"), "from_seq": 0})
                event = receive(peer)
                body = base64.b64decode(event["body_base64"], validate=True)
                if (event.get("type") != "event" or event.get("seq") != 0
                        or event.get("host_session_id") != ready["host_session_id"]
                        or event.get("run_id") != ready["run_id"]
                        or body != b"installed-fixture"
                        or event["event"]["body"]["sha256"] != hashlib.sha256(body).hexdigest().upper()):
                    raise AssertionError("generic event did not reconcile")
                wrong_stop = subprocess.run(command + ["stop", PLUGIN_ID,
                                                      "--host-session-id", ready["host_session_id"],
                                                      "--run-id", ready["run_id"] + "-wrong"],
                                            env=env, stdin=subprocess.DEVNULL,
                                            capture_output=True, text=True, timeout=10,
                                            creationflags=FLAGS)
                if (wrong_stop.returncode == 0 or "plugin_stop_identity" not in wrong_stop.stderr
                        or process.poll() is not None):
                    raise AssertionError("wrong-run stop affected active fixture")
                stop = checked(command + ["stop", PLUGIN_ID,
                                          "--host-session-id", ready["host_session_id"],
                                          "--run-id", ready["run_id"]], env)
                if stop.get("event") != "plugins.stop_requested":
                    raise AssertionError("exact stop was not accepted")
                state = receive(peer)
                if state.get("type") != "state" or state.get("status") != "complete":
                    raise AssertionError("consumer did not receive terminal state")
            stdout, stderr = process.communicate(timeout=20)
            result_rows = [json.loads(row) for row in stdout.splitlines() if row]
            if (process.returncode != 0 or len(result_rows) != 1
                    or result_rows[0].get("event") != "plugins.result"
                    or result_rows[0].get("status") != "complete"
                    or result_rows[0].get("cleanup_status") != "complete"
                    or result_rows[0].get("next_seq") != 1
                    or result_rows[0].get("run_id") != ready["run_id"]):
                raise AssertionError(f"installed CLI result failed: {stderr[:300]}")
            if token.exists():
                raise AssertionError("host left its consumer token after completion")
            if list((root / "storage").rglob("events.jsonl")) or list((root / "storage").rglob("*.pcap*")):
                raise AssertionError("default plugin run retained a bulk archive")
        finally:
            if process.poll() is None:
                # The CLI owns its host and producer in a Windows kill-on-close
                # job. Reaping this exact CLI owner closes that job on failure.
                process.kill()
                process.communicate(timeout=5)
        print(json.dumps({"fixture": "installed_plugin_cli", "status": "passed",
                          "candidate_sha256": args.expected_sha256.lower(),
                          "ready": True, "events": 1, "wrong_stop_refused": True,
                          "exact_stop": True,
                          "terminal": "complete", "bulk_archives": 0}, sort_keys=True))


if __name__ == "__main__":
    main()
