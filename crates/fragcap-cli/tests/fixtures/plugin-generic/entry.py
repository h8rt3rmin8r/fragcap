"""One finite synthetic v2 event, with no target process or packet access."""

from __future__ import annotations

import base64
import hashlib
import json
import os
from pathlib import Path
import sys
import time
import uuid


def frame(value: dict) -> None:
    raw = json.dumps(value, separators=(",", ":"), sort_keys=True).encode("utf-8")
    sys.stdout.buffer.write(len(raw).to_bytes(4, "big") + raw)
    sys.stdout.buffer.flush()


def run(config_path: Path) -> int:
    config = json.loads(config_path.read_text(encoding="utf-8"))
    root = Path(config["output_root"])
    run_id = "sample-" + uuid.uuid4().hex
    run_dir = root / run_id
    run_dir.mkdir()
    if config.get("write_process_ids"):
        (run_dir / "process-ids.json").write_text(json.dumps({
            "host": os.getppid(), "plugin": os.getpid(),
        }), encoding="utf-8")
    print(json.dumps({"contract_version": 2, "state": "ready", "ready": True,
                      "run_id": run_id, "run_dir": str(run_dir)},
                     separators=(",", ":")), flush=True)
    body = b"installed-fixture"
    frame({"version": 2, "type": "event", "run_id": run_id,
           "event": {
               "version": 2, "seq": 0, "kind": "frame", "scope": "connection",
               "source": "synthetic", "connection_id": "sample-flow",
               "feed": "sample", "direction": "inbound", "observed_at_ns": 1,
               "time_basis": "fixture_clock", "verification": "structural",
               "coverage": "complete", "body": {
                   "length": len(body),
                   "sha256": hashlib.sha256(body).hexdigest().upper(),
               },
           }, "body_base64": base64.b64encode(body).decode("ascii")})
    if config.get("wait_for_stop"):
        deadline = time.monotonic() + 20
        while not (run_dir / "stop.request").exists():
            if time.monotonic() >= deadline:
                return 1
            time.sleep(0.02)
    frame({"version": 2, "type": "terminal", "run_id": run_id,
           "next_seq": 1, "status": "complete"})
    return 0


def main() -> int:
    if sys.argv[1] == "run":
        return run(Path(sys.argv[2]))
    if sys.argv[1] == "stop":
        (Path(sys.argv[2]) / "stop.request").write_text("stop\n", encoding="utf-8")
        return 0
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
