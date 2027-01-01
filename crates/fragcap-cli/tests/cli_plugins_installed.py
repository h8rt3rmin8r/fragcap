# SPDX-License-Identifier: Apache-2.0
"""Opt-in, generic installed-host proof for the S214 and S218 public CLI.

Run with an already installed shared host wheel and an exact Fragcap binary.
Use the isolated Python environment containing the host wheel and websockets
for both this script and --host-python. The fixture uses synthetic data.
"""

from __future__ import annotations

import argparse
from contextlib import ExitStack
import ctypes
import importlib.util
import io
import json
import os
from pathlib import Path
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import venv
from unittest import mock

from websockets.exceptions import ConnectionClosed


FLAGS = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
PACKAGE = Path(__file__).resolve().parent / "fixtures" / "plugin-generic"
PLUGIN_ID = "generic.stream.sample"
EXAMPLE = Path(__file__).resolve().parents[3] / "examples" / "plugin_discovery.py"


def load_example():
    spec = importlib.util.spec_from_file_location("plugin_discovery", EXAMPLE)
    module = importlib.util.module_from_spec(spec)
    with mock.patch.object(sys, "dont_write_bytecode", True):
        spec.loader.exec_module(module)
    return module


def verify_anonymous_denial(*paths: Path) -> None:
    """Use the Windows anonymous logon principal for read-only file opens."""
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    security = ctypes.WinDLL("advapi32", use_last_error=True)
    kernel.GetCurrentThread.restype = ctypes.c_void_p
    kernel.CreateFileW.restype = ctypes.c_void_p
    for path in paths:
        with path.open("rb"):
            pass
    if not security.ImpersonateAnonymousToken(ctypes.c_void_p(kernel.GetCurrentThread())):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        for path in paths:
            handle = kernel.CreateFileW(str(path), 0x80000000, 7, None, 3, 0, None)
            if handle != ctypes.c_void_p(-1).value:
                kernel.CloseHandle(ctypes.c_void_p(handle))
                raise AssertionError("anonymous read allowed")
            assert ctypes.get_last_error() == 5, "expected ERROR_ACCESS_DENIED"
    finally:
        if not security.RevertToSelf():
            raise ctypes.WinError(ctypes.get_last_error())


def check_descriptor_refusals(example, root: Path, session: dict) -> None:
    """Feed the same reader bogus descriptors outside the live directory."""
    folder = root / "invalid-records"
    folder.mkdir()
    path = folder / (session["generation"] + ".json")
    encoded = json.dumps(session).encode("utf-8")
    invalid = [
        encoded[:len(encoded) // 2], b" " * 4097 + encoded, b"\xff",
        b'{"version":1,' + encoded[1:],
    ]
    for key, value in (
        ("version", True), ("stream_version", 3), ("plugin_id", "other"),
        ("host_session_id", ""), ("run_id", None), ("generation", "bad"),
        ("token_file", "../access.token"), ("token_file", str(root / "access.token")),
        ("consumer_url", "ws://localhost:80"), ("consumer_url", "ws://127.0.0.1:0"),
        ("consumer_url", "ws://127.0.0.1:65536"), ("consumer_url", "ws://127.0.0.1:80/?q=1"),
        ("nonce", "extra"), ("token", "extra"),
    ):
        invalid.append(json.dumps({**session, key: value}).encode("utf-8"))
    for index, data in enumerate(invalid):
        path.write_bytes(data)
        try:
            example.descriptor(path, PLUGIN_ID)
        except ValueError:
            continue
        raise AssertionError(f"malformed descriptor {index} accepted")


def verify_discovery(example, exe: Path, env: dict, root: Path, local: Path) -> None:
    """Start a watcher first. Both clients must succeed without the READY pipe."""
    with mock.patch.dict(os.environ, {"FRAGCAP_STORAGE_ROOT": env["FRAGCAP_STORAGE_ROOT"]}):
        assert example.plugin_directory(PLUGIN_ID) == local
    listing = local / "discovery"
    with example.notifications(local) as changed:
        assert example.scan(local) is None
        process = subprocess.Popen(command(exe, "run", PLUGIN_ID), env=env,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                   stderr=subprocess.PIPE, text=True, creationflags=FLAGS)
        try:
            if os.name == "nt":
                assert changed(5), "no directory notification"
            first = example.wait_for_session(local, changed, timeout=10)
            generation = first["generation"]
            descriptor = listing / f"{generation}.json"
            assert first.keys() == {"version", "stream_version", "plugin_id", "host_session_id",
                                    "run_id", "consumer_url", "token_file", "generation"}
            assert first["token_file"] == "runs/access.token"
            assert example._token(local) not in descriptor.read_text(encoding="utf-8")
            check_descriptor_refusals(example, root, first)
            if os.name == "nt":
                verify_anonymous_denial(descriptor, local / "runs" / "access.token")

            # A descriptor alone does not authenticate a client.
            with mock.patch.object(example, "_token", return_value="Z" * 32):
                try:
                    with example.subscribe(local, first):
                        raise AssertionError("invalid credential accepted")
                except ConnectionClosed as rejected:
                    assert rejected.rcvd and rejected.rcvd.reason == "consumer_unauthorized"

            with ExitStack() as stack:
                def join(record: dict):
                    client, reply = stack.enter_context(example.subscribe(local, record))
                    assert reply["seq"] == 0 and reply["event"]["source"] == "synthetic"
                    assert reply["event"]["kind"] == "frame"
                    assert all(reply[k] == first[k] for k in example.IDENTITY)
                    return client

                early = join(first)
                # An independent late subscriber only sees the current directory.
                late = join(example.scan(local))
                early.close()
                assert late.ping().wait(3), "early disconnect disturbed late client"
                replacement = join(example.scan(local))
                late.close()
                assert replacement.ping().wait(3), "late disconnect disturbed remaining client"
            assert process.poll() is None and example.scan(local) == first
            # Only the fixture owner controls the producer, separately from the readers.
            stopped = checked_run(command(
                exe, "stop", PLUGIN_ID, "--host-session-id", first["host_session_id"],
                "--run-id", first["run_id"]
            ), env)
            assert stopped.returncode == 0, stopped.stderr
            _, stderr = process.communicate(timeout=15)
            assert process.returncode == 0, stderr
            assert not descriptor.exists() and not descriptor.with_suffix(".lock").exists()
            assert example.scan(local) is None
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate(timeout=5)


def checked_run(argv: list[str], env: dict[str, str], *, timeout: int = 15) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        argv, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True,
        timeout=timeout, creationflags=FLAGS, check=False,
    )


def concurrent_install(argv: list[str], env: dict[str, str]) -> tuple[list[int], list[tuple[str, str]]]:
    children: list[subprocess.Popen[str]] = []
    try:
        for _ in range(2):
            children.append(subprocess.Popen(
                argv, env=env, stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                text=True, creationflags=FLAGS,
            ))
        outputs = [child.communicate(timeout=20) for child in children]
        return sorted(child.returncode for child in children), outputs
    finally:
        # A second spawn failure or either communication timeout must not leave
        # the other installer running inside the soon-to-be-removed fixture.
        cleanup_errors: list[str] = []
        for child in children:
            try:
                if child.poll() is None:
                    child.kill()
            except OSError as exc:
                cleanup_errors.append(f"kill {child.pid}: {exc}")
        for child in children:
            try:
                child.wait(timeout=5)
            except (OSError, subprocess.TimeoutExpired) as exc:
                cleanup_errors.append(f"wait {child.pid}: {exc}")
            finally:
                for pipe in (child.stdout, child.stderr):
                    if pipe is not None:
                        pipe.close()
        if cleanup_errors:
            detail = "installer cleanup failed: " + "; ".join(cleanup_errors)
            active = sys.exception()
            if active is None:
                raise RuntimeError(detail)
            active.add_note(detail)


def verify_concurrent_install_failure_cleanup() -> None:
    def child(pid: int) -> mock.Mock:
        process = mock.Mock(pid=pid, stdout=io.StringIO(), stderr=io.StringIO())
        process.poll.return_value = None
        return process

    first = child(1)
    with mock.patch.object(subprocess, "Popen", side_effect=[first, OSError("second spawn failed")]):
        try:
            concurrent_install(["fixture"], {})
        except OSError:
            pass
        else:
            raise AssertionError("second spawn failure was hidden")
    assert first.kill.call_count == first.wait.call_count == 1
    assert first.stdout.closed and first.stderr.closed

    first, second = child(1), child(2)
    first.communicate.side_effect = subprocess.TimeoutExpired("fixture", 20)
    with mock.patch.object(subprocess, "Popen", side_effect=[first, second]):
        try:
            concurrent_install(["fixture"], {})
        except subprocess.TimeoutExpired:
            pass
        else:
            raise AssertionError("installer timeout was hidden")
    for process in (first, second):
        assert process.kill.call_count == process.wait.call_count == 1
        assert process.stdout.closed and process.stderr.closed


def ready_line(process: subprocess.Popen[str]) -> dict:
    result: queue.Queue[str] = queue.Queue(maxsize=1)
    threading.Thread(target=lambda: result.put(process.stdout.readline()), daemon=True).start()
    try:
        line = result.get(timeout=15)
    except queue.Empty as exc:
        raise AssertionError("Fragcap did not announce READY within 15 seconds") from exc
    assert line, "Fragcap closed stdout before READY"
    value = json.loads(line)
    assert value["event"] == "plugins.ready", value
    assert value["plugin_id"] == PLUGIN_ID, value
    assert value["host_session_id"] and value["run_id"], value
    return value


def command(exe: Path, *args: str) -> list[str]:
    return [str(exe), "--json", "plugins", *args]


def make_nonfile_resource(package: Path) -> None:
    entry = package / "entry.py"
    entry.unlink()
    entry.mkdir()


def finish(process: subprocess.Popen[str], ready: dict) -> dict:
    stdout, stderr = process.communicate(timeout=20)
    assert process.returncode == 0, (process.returncode, stdout, stderr)
    records = [json.loads(line) for line in stdout.splitlines() if line]
    assert len(records) == 1 and records[0]["event"] == "plugins.result", (records, stderr)
    result = records[0]
    assert result["host_session_id"] == ready["host_session_id"], result
    assert result["run_id"] == ready["run_id"], result
    assert result["status"] == result["cleanup_status"] == "complete", result
    assert result["next_seq"] == 1, result
    assert "installed-fixture" not in stdout, "event body leaked into CLI result"
    return result


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--fragcap", type=Path, required=True)
    parser.add_argument("--host-python", type=Path, required=True)
    parser.add_argument("--scratch-root", type=Path, required=True)
    args = parser.parse_args()
    exe = args.fragcap.resolve(strict=True)
    python = args.host_python.resolve(strict=True)
    scratch = args.scratch_root.resolve(strict=True)
    example = load_example()
    verify_concurrent_install_failure_cleanup()
    with tempfile.TemporaryDirectory(prefix="s214-installed-", dir=scratch) as temp:
        root = Path(temp)
        package = root / "relocated generic fixture é"
        shutil.copytree(PACKAGE, package)
        storage = root / "storage"
        output = storage / "local" / "plugins" / PLUGIN_ID / "runs"
        config = root / "plugin-config.json"
        config.write_text(json.dumps({"output_root": str(output)}), encoding="utf-8")
        env = os.environ.copy()
        env["FRAGCAP_STORAGE_ROOT"] = str(storage)
        env["PYTHONNOUSERSITE"] = "1"
        env.pop("PYTHONPATH", None)
        if os.name == "nt":
            # The internal relay must wait for its parent's GO byte before
            # starting Python. An abandoned parent pipe must leave no child.
            marker = root / "gate-probe-started"
            probe = root / "gate_probe.py"
            probe.write_text(
                "import pathlib, sys\n"
                "pathlib.Path(sys.argv[1]).write_text('started', encoding='utf-8')\n"
                "print('gate_started', flush=True)\n"
                "raise SystemExit(7)\n",
                encoding="utf-8",
            )
            gated = [str(exe), "--fragcap-internal-host-gate-v1", str(python),
                     str(probe), str(marker)]
            waiting = subprocess.Popen(gated, env=env, stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                       creationflags=FLAGS)
            try:
                time.sleep(0.2)
                assert waiting.poll() is None and not marker.exists(), "host ran before GO"
                waiting.stdin.close()
                waiting.stdin = None
                out, error = waiting.communicate(timeout=5)
                assert waiting.returncode != 0 and not marker.exists(), (out, error)
            finally:
                if waiting.poll() is None:
                    waiting.kill()
                    waiting.communicate(timeout=5)
            started = subprocess.Popen(gated, env=env, stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                       creationflags=FLAGS)
            try:
                started.stdin.write(b"\xa5")
                started.stdin.flush()
                started.stdin.close()
                started.stdin = None
                out, error = started.communicate(timeout=5)
                assert started.returncode == 7 and out.strip() == b"gate_started", (out, error)
                assert marker.read_text(encoding="utf-8") == "started"
            finally:
                if started.poll() is None:
                    started.kill()
                    started.communicate(timeout=5)
        install = command(exe, "install", "--package-root", str(package),
                          "--plugin-config", str(config), "--host-python", str(python))
        for bad_name, corrupt in (
            ("escaping-resource", lambda path: (path / "package.json").write_text(
                json.dumps({"package_format_version": 1, "runtime_manifest": "plugin.json",
                            "resources": ["../escape.py"]}), encoding="utf-8")),
            ("nonfile-resource", make_nonfile_resource),
        ):
            bad_package = root / bad_name
            shutil.copytree(PACKAGE, bad_package)
            corrupt(bad_package)
            bad_storage = root / f"{bad_name}-storage"
            bad_env = env.copy()
            bad_env["FRAGCAP_STORAGE_ROOT"] = str(bad_storage)
            refused = checked_run(command(
                exe, "install", "--package-root", str(bad_package),
                "--plugin-config", str(config), "--host-python", str(python)
            ), bad_env)
            assert refused.returncode != 0, (bad_name, refused.stdout, refused.stderr)
            assert not list(bad_storage.rglob("installation.json")), bad_name
        absent_python = checked_run(command(
            exe, "install", "--package-root", str(package),
            "--plugin-config", str(config), "--host-python", str(root / "missing-python.exe")
        ), env)
        assert absent_python.returncode != 0, absent_python
        # Two competing installs exercise the atomic per-ID claim. The loser
        # must not remove the winning installation or its local output root.
        codes, outputs = concurrent_install(install, env)
        assert codes == [0, 2], (codes, outputs)
        assert any("plugin_id_already_present" in error for _, error in outputs), outputs
        # Every iteration starts with a fresh pair of storage ancestors, not
        # merely another per-ID claim inside an already initialized store.
        for index in range(4):
            race_storage = root / f"fresh-store-race-{index}"
            race_env = env.copy()
            race_env["FRAGCAP_STORAGE_ROOT"] = str(race_storage)
            race_config = root / f"fresh-store-race-{index}-config.json"
            race_config.write_text(json.dumps({
                "output_root": str(race_storage / "local" / "plugins" / PLUGIN_ID / "runs")
            }), encoding="utf-8")
            race_install = command(exe, "install", "--package-root", str(package),
                                   "--plugin-config", str(race_config),
                                   "--host-python", str(python))
            race_codes, race_outputs = concurrent_install(race_install, race_env)
            assert race_codes == [0, 2], (index, race_codes, race_outputs)
            assert any("plugin_id_already_present" in error
                       for _, error in race_outputs), (index, race_outputs)
            assert (race_storage / "roaming" / "plugins" / PLUGIN_ID /
                    "installation.json").is_file(), (index, race_outputs)
            assert (race_storage / "local" / "plugins" / PLUGIN_ID /
                    "runs").is_dir(), (index, race_outputs)
        listed = checked_run(command(exe, "list"), env)
        assert listed.returncode == 0, listed
        assert json.loads(listed.stdout)["plugin_ids"] == [PLUGIN_ID], listed.stdout
        doctor = checked_run(command(exe, "doctor", PLUGIN_ID), env)
        assert doctor.returncode == 0, (doctor.stdout, doctor.stderr)
        checked = json.loads(doctor.stdout)
        assert checked["status"] == "package_valid", checked
        assert checked["preflight"] == "not_available", checked

        # A real installed host exits one for a valid named `unready` result.
        # Doctor and run must retain its preflight stage and avoid a plugin run.
        unready_package = root / "named-unready-package"
        shutil.copytree(PACKAGE, unready_package)
        (unready_package / "check.py").write_text(
            "import json\n"
            "print(json.dumps({'version':1,'type':'preflight_result',"
            "'status':'unready','reason':'fixture_unready'}), flush=True)\n",
            encoding="utf-8",
        )
        descriptor_path = unready_package / "package.json"
        descriptor = json.loads(descriptor_path.read_text(encoding="utf-8"))
        descriptor["resources"] = ["check.py", "entry.py"]
        descriptor["preflight"] = [
            "{host_python}", "{manifest_dir}/check.py", "{host_config}",
        ]
        descriptor_path.write_text(json.dumps(descriptor), encoding="utf-8")
        unready_storage = root / "named-unready-storage"
        unready_env = env.copy()
        unready_env["FRAGCAP_STORAGE_ROOT"] = str(unready_storage)
        unready_config = root / "named-unready-config.json"
        unready_output = unready_storage / "local" / "plugins" / PLUGIN_ID / "runs"
        unready_config.write_text(
            json.dumps({"output_root": str(unready_output)}), encoding="utf-8"
        )
        unready_install = checked_run(command(
            exe, "install", "--package-root", str(unready_package),
            "--plugin-config", str(unready_config), "--host-python", str(python),
        ), unready_env, timeout=20)
        assert unready_install.returncode == 0, (unready_install.stdout, unready_install.stderr)
        for action in ("doctor", "run"):
            refused = checked_run(command(exe, action, PLUGIN_ID), unready_env, timeout=20)
            assert refused.returncode == 1, (action, refused.stdout, refused.stderr)
            assert "plugin_preflight_unready: fixture_unready" in refused.stderr, (
                action, refused.stdout, refused.stderr
            )
            assert "plugins.ready" not in refused.stdout, (action, refused.stdout)
        assert not list(unready_output.iterdir()), "unready preflight created a run"

        if os.name == "nt":
            # A Windows venv redirector retains stdout after its Python worker
            # closes the stream. Exercise the real installed host's integrity
            # watchdog with a test-only sitecustomize hook in another venv.
            closed_env_root = root / "closed-stdout-venv"
            venv.EnvBuilder(with_pip=False).create(closed_env_root)
            closed_python = closed_env_root / "Scripts" / "python.exe"
            closed_site = closed_env_root / "Lib" / "site-packages"
            installed_site = python.parent.parent / "Lib" / "site-packages"
            (closed_site / "shared-host.pth").write_text(
                str(installed_site) + "\n", encoding="utf-8"
            )
            (closed_site / "sitecustomize.py").write_text(
                """import builtins, ctypes, json, os, pathlib, sys
if os.environ.get('S214_CLOSE_HOST_STDOUT_AFTER_READY') == '1':
    original_print = builtins.print
    def close_after_ready(*args, **kwargs):
        original_print(*args, **kwargs)
        if len(args) != 1 or not isinstance(args[0], str):
            return
        try:
            record = json.loads(args[0])
        except ValueError:
            return
        if (record.get('version') != 2 or record.get('state') != 'ready'
                or not record.get('host_session_id') or not record.get('url')):
            return
        kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        kernel.GetStdHandle.argtypes = [ctypes.c_ulong]
        kernel.GetStdHandle.restype = ctypes.c_void_p
        kernel.CloseHandle.argtypes = [ctypes.c_void_p]
        kernel.CloseHandle.restype = ctypes.c_int
        handle = kernel.GetStdHandle(0xFFFFFFF5)
        sys.stdout.close()
        if not kernel.CloseHandle(handle):
            raise OSError(ctypes.get_last_error(), 'close native stdout failed')
        pathlib.Path(os.environ['S214_STDOUT_CLOSED_MARKER']).write_text(
            'closed', encoding='utf-8')
    builtins.print = close_after_ready
""", encoding="utf-8"
            )
            closed_storage = root / "closed-stdout-storage"
            closed_env = env.copy()
            closed_env["FRAGCAP_STORAGE_ROOT"] = str(closed_storage)
            closed_config = root / "closed-stdout-config.json"
            closed_config.write_text(json.dumps({
                "output_root": str(closed_storage / "local" / "plugins" / PLUGIN_ID / "runs")
            }), encoding="utf-8")
            closed_install = checked_run(command(
                exe, "install", "--package-root", str(package),
                "--plugin-config", str(closed_config), "--host-python", str(closed_python),
            ), closed_env, timeout=20)
            assert closed_install.returncode == 0, (
                closed_install.stdout, closed_install.stderr
            )
            closed_marker = root / "closed-host-stdout.marker"
            closed_env["S214_CLOSE_HOST_STDOUT_AFTER_READY"] = "1"
            closed_env["S214_STDOUT_CLOSED_MARKER"] = str(closed_marker)
            start = time.monotonic()
            closed_run = checked_run(command(exe, "run", PLUGIN_ID), closed_env, timeout=12)
            elapsed = time.monotonic() - start
            assert elapsed < 10 and closed_run.returncode != 0, (
                elapsed, closed_run.stdout, closed_run.stderr
            )
            assert "plugins.ready" in closed_run.stdout, closed_run.stdout
            assert "plugins.result" not in closed_run.stdout, closed_run.stdout
            assert "host_result_missing" in closed_run.stderr, closed_run.stderr
            assert closed_marker.read_text(encoding="utf-8") == "closed"

        process = subprocess.Popen(command(exe, "run", PLUGIN_ID), env=env,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True,
                                   creationflags=FLAGS)
        try:
            ready = ready_line(process)
            token = Path(ready["token_file"])
            assert token.is_file(), ready
            consumer = checked_run([
                str(python), "-I", "-m", "fragcap_plugins.consumer",
                "--url", ready["consumer_url"], "--run-id", ready["run_id"],
                "--token-file", str(token), "--contract-version", "2",
                "--host-session-id", ready["host_session_id"], "--until-terminal",
            ], env)
            assert consumer.returncode == 0, (consumer.stdout, consumer.stderr)
            consumed = json.loads(consumer.stdout)
            assert (consumed["events"], consumed["frames"], consumed["status"]) == (
                1, 1, "complete"
            ), consumed
            first_result = finish(process, ready)
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate(timeout=5)

        installed_config = storage / "roaming" / "plugins" / PLUGIN_ID / "plugin-config.json"
        installed_config.write_text(
            json.dumps({"output_root": str(output), "wait_for_stop": True}), encoding="utf-8"
        )
        local = output.parent
        verify_discovery(example, exe, env, root, local)
        process = subprocess.Popen(command(exe, "run", PLUGIN_ID), env=env,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True,
                                   creationflags=FLAGS)
        try:
            ready = ready_line(process)
            competing = checked_run(command(exe, "run", PLUGIN_ID), env)
            assert competing.returncode != 0 and "plugin_control_busy" in competing.stderr, (
                competing.stdout, competing.stderr
            )
            assert process.poll() is None, "competing run disturbed active owner"
            stale = checked_run(command(
                exe, "stop", PLUGIN_ID, "--host-session-id", first_result["host_session_id"],
                "--run-id", first_result["run_id"]
            ), env)
            assert stale.returncode != 0 and "plugin_stop_identity" in stale.stderr, (
                stale.stdout, stale.stderr
            )
            assert process.poll() is None, "stale stop affected new run"
            stop = checked_run(command(
                exe, "stop", PLUGIN_ID, "--host-session-id", ready["host_session_id"],
                "--run-id", ready["run_id"]
            ), env)
            assert stop.returncode == 0, (stop.stdout, stop.stderr)
            assert json.loads(stop.stdout)["event"] == "plugins.stop_requested"
            finish(process, ready)
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate(timeout=5)

        if os.name == "nt":
            # Hold real process handles before abruptly terminating the run
            # owner. Windows must close its Job handle and reap both descendants.
            installed_config.write_text(json.dumps({
                "output_root": str(output), "wait_for_stop": True,
                "write_process_ids": True,
            }), encoding="utf-8")
            before = set(output.rglob("process-ids.json"))
            process = subprocess.Popen(command(exe, "run", PLUGIN_ID), env=env,
                                       stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                       stderr=subprocess.PIPE, text=True, creationflags=FLAGS)
            handles = []
            try:
                abrupt_ready = ready_line(process)
                old = example.scan(local)
                assert old and all(abrupt_ready[k] == old[k] for k in example.IDENTITY)
                listing = local / "discovery"
                old_path = listing / (old["generation"] + ".json")
                new = set(output.rglob("process-ids.json")) - before
                assert len(new) == 1, new
                identities = json.loads(new.pop().read_text(encoding="utf-8"))
                kernel = ctypes.WinDLL("kernel32", use_last_error=True)
                kernel.OpenProcess.argtypes = [ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
                kernel.OpenProcess.restype = ctypes.c_void_p
                kernel.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
                kernel.WaitForSingleObject.restype = ctypes.c_ulong
                kernel.CloseHandle.argtypes = [ctypes.c_void_p]
                for pid in identities.values():
                    handle = kernel.OpenProcess(0x00101000, False, pid)
                    assert handle, (pid, ctypes.get_last_error())
                    handles.append(handle)
                process.kill()
                process.communicate(timeout=10)
                wait_results = [(pid, kernel.WaitForSingleObject(handle, 5000),
                                 ctypes.get_last_error())
                                for pid, handle in zip(identities.values(), handles)]
                assert all(result == 0 for _, result, _ in wait_results), (
                    identities, wait_results
                )
            finally:
                for handle in handles:
                    kernel.CloseHandle(handle)
                if process.poll() is None:
                    process.kill()
                    process.communicate(timeout=5)
            orphan_stop = checked_run(command(
                exe, "stop", PLUGIN_ID,
                "--host-session-id", abrupt_ready["host_session_id"],
                "--run-id", abrupt_ready["run_id"]
            ), env)
            assert orphan_stop.returncode != 0 and "plugin_not_running" in orphan_stop.stderr, (
                orphan_stop.stdout, orphan_stop.stderr
            )
            assert old_path.exists() and example.scan(local) is None
            # Simulate a second owner interrupted mid-publication. Reuse the
            # actual prior address so endpoint equality cannot establish identity.
            interrupted = listing / ("b" * 32 + ".tmp")
            interrupted.with_suffix(".lock").touch(exist_ok=False)
            interrupted.write_bytes(b'{"version":')
            assert example.scan(local) is None
            host_config = installed_config.parent / "host-config.json"
            previous_config = host_config.read_bytes()
            pinned = json.loads(previous_config)
            pinned["port"] = int(old["consumer_url"].rsplit(":", 1)[1])
            host_config.write_text(json.dumps(pinned), encoding="utf-8")
            restarted = None

            def missed_change(seconds: float) -> None:
                # Drop every notification. Only the timed rescan can find the replacement.
                nonlocal restarted
                if restarted is None:
                    restarted = subprocess.Popen(
                        command(exe, "run", PLUGIN_ID), env=env, stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, creationflags=FLAGS,
                    )
                time.sleep(seconds)

            try:
                current = example.wait_for_session(local, missed_change, timeout=10)
                restart_ready = ready_line(restarted)
                assert all(restart_ready[k] == current[k] for k in example.IDENTITY)
                assert current["consumer_url"] == old["consumer_url"]
                assert all(current[key] != old[key] for key in (
                    "host_session_id", "run_id", "generation"
                ))
                assert not any(path.exists() for path in (
                    old_path, old_path.with_suffix(".lock"), interrupted, interrupted.with_suffix(".lock")
                ))
                with mock.patch.object(example, "_token") as token_reader:
                    try:
                        with example.subscribe(local, old):
                            raise AssertionError("replaced descriptor accepted")
                    except ValueError:
                        pass
                    token_reader.assert_not_called()
                with example.subscribe(local, current) as (_, event):
                    assert event["seq"] == 0
                stale = checked_run(command(
                    exe, "stop", PLUGIN_ID,
                    "--host-session-id", abrupt_ready["host_session_id"],
                    "--run-id", abrupt_ready["run_id"]
                ), env)
                assert stale.returncode != 0 and "plugin_stop_identity" in stale.stderr, (
                    stale.stdout, stale.stderr
                )
                assert example.scan(local) == current
                stop = checked_run(command(
                    exe, "stop", PLUGIN_ID,
                    "--host-session-id", restart_ready["host_session_id"],
                    "--run-id", restart_ready["run_id"]
                ), env)
                assert stop.returncode == 0, (stop.stdout, stop.stderr)
                finish(restarted, restart_ready)
                assert example.scan(local) is None and not list(listing.iterdir())
            finally:
                if restarted is not None and restarted.poll() is None:
                    restarted.kill()
                    restarted.communicate(timeout=5)
                host_config.write_bytes(previous_config)

        assert not list(output.rglob("events.jsonl")), "default event archive exists"
        assert not list(output.rglob("frames.bin")), "default frame archive exists"
        assert not list(output.rglob("*.pcap*")), "default packet archive exists"
        installed_entry = storage / "roaming" / "plugins" / PLUGIN_ID / "package" / "entry.py"
        original_entry = installed_entry.read_bytes()
        prior_runs = set(output.iterdir())
        installed_entry.unlink()
        for action in ("doctor", "run"):
            missing = checked_run(command(exe, action, PLUGIN_ID), env)
            assert missing.returncode != 0 and "package_resource_missing" in missing.stderr, (
                action, missing.stdout, missing.stderr
            )
            assert "plugins.ready" not in missing.stdout, (action, missing.stdout)
        assert set(output.iterdir()) == prior_runs, "missing resource created a run"
        installed_entry.write_bytes(original_entry)
        installed_entry.write_text(
            installed_entry.read_text(encoding="utf-8") + "\n# drift\n", encoding="utf-8"
        )
        drift = checked_run(command(exe, "doctor", PLUGIN_ID), env)
        assert drift.returncode != 0 and "package_drift" in drift.stderr, (
            drift.stdout, drift.stderr
        )
        if os.name == "nt":
            # Exercise the public supervisor's own failure handling with a
            # disposable host command, without importing any private package.
            fault_env = root / "fault-venv"
            venv.EnvBuilder(with_pip=False).create(fault_env)
            fault_python = fault_env / "Scripts" / "python.exe"
            # The Windows venv redirector retains an extra stdout writer while
            # the Python process is alive. Use the base executable in this
            # isolated venv to exercise an observable host stdout EOF.
            shutil.copy2(sys._base_executable, fault_python)
            fault_site = fault_env / "Lib" / "site-packages" / "fragcap_plugins"
            fault_site.mkdir()
            (fault_site / "__init__.py").write_text("", encoding="utf-8")
            (fault_site / "host.py").write_text(
                """import ctypes, json, os, sys, time
command = sys.argv[1]
if command == 'inspect-package':
    print(json.dumps({'plugin_id':'generic.stream.sample','package_format_version':1,
                      'contract_version':2}), flush=True)
elif command == 'preflight':
    if os.environ.get('S214_FAULT_MODE') == 'preflight_malformed':
        print(json.dumps({'version':1,'type':'preflight_result','status':'unready'}), flush=True)
        raise SystemExit(1)
    print(json.dumps({'version':1,'type':'preflight_result','status':'ready'}), flush=True)
elif command == 'serve':
    mode = os.environ['S214_FAULT_MODE']
    if mode == 'early_exit':
        raise SystemExit(0)
    ready = {'version':2,'state':'ready','plugin_id':'generic.stream.sample',
             'host_session_id':'fault-host','run_id':'fault-run','url':'ws://127.0.0.1:9999'}
    if mode == 'bad_ready':
        ready['plugin_id'] = 'wrong.plugin'
    print(json.dumps(ready), flush=True)
    if mode == 'stdout_closed_alive':
        kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        kernel.GetStdHandle.argtypes = [ctypes.c_ulong]
        kernel.GetStdHandle.restype = ctypes.c_void_p
        kernel.CloseHandle.argtypes = [ctypes.c_void_p]
        kernel.CloseHandle.restype = ctypes.c_int
        handle = kernel.GetStdHandle(0xFFFFFFF5)
        sys.stdout.close()
        if not kernel.CloseHandle(handle):
            raise OSError(ctypes.get_last_error(), 'close native stdout failed')
        time.sleep(30)
    if mode != 'bad_ready':
        result = {'version':1,'type':'host_result','host_session_id':'fault-host',
                  'run_id':'fault-run','status':'complete','cleanup_status':'complete',
                  'next_seq':0}
        if mode == 'stop_failed':
            sys.stdin.readline()
            result['status'] = 'failed'
            result['reason'] = 'stop_failed'
            result['cleanup_status'] = 'partial'
            result['cleanup_reason'] = 'child_alive'
        if mode == 'wrong_result':
            result['run_id'] = 'other-run'
        if mode == 'cleanup_partial':
            result['cleanup_status'] = 'partial'
            result['cleanup_reason'] = 'stop_timeout'
        print(json.dumps(result), flush=True)
""", encoding="utf-8")
            metadata_path = storage / "roaming" / "plugins" / PLUGIN_ID / "installation.json"
            metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
            metadata["host_python"] = str(fault_python)
            metadata_path.write_text(json.dumps(metadata), encoding="utf-8")
            malformed_preflight_env = env.copy()
            malformed_preflight_env["S214_FAULT_MODE"] = "preflight_malformed"
            for action in ("doctor", "run"):
                observed = checked_run(command(exe, action, PLUGIN_ID), malformed_preflight_env)
                assert observed.returncode != 0, (action, observed.stdout, observed.stderr)
                assert "plugin_host_command_failed" in observed.stderr, (
                    action, observed.stdout, observed.stderr
                )
                assert "plugins.ready" not in observed.stdout, (action, observed.stdout)
            for mode, expected in (
                ("early_exit", "host_exited_before_ready"),
                ("bad_ready", "host_ready_identity"),
                ("wrong_result", "host_result_identity"),
                ("cleanup_partial", "cleanup_status"),
            ):
                fault_run_env = env.copy()
                fault_run_env["S214_FAULT_MODE"] = mode
                observed = checked_run(command(exe, "run", PLUGIN_ID), fault_run_env)
                assert observed.returncode != 0, (mode, observed.stdout, observed.stderr)
                if mode == "cleanup_partial":
                    records = [json.loads(line) for line in observed.stdout.splitlines()]
                    assert records[-1]["event"] == "plugins.result", records
                    assert records[-1]["cleanup_status"] == "partial", records
                else:
                    assert expected in observed.stderr, (mode, observed.stdout, observed.stderr)
            early_eof_env = env.copy()
            early_eof_env["S214_FAULT_MODE"] = "stdout_closed_alive"
            start = time.monotonic()
            try:
                early_eof = checked_run(command(exe, "run", PLUGIN_ID), early_eof_env, timeout=12)
            except subprocess.TimeoutExpired as exc:
                raise AssertionError(
                    f"early stdout EOF hung: stdout={exc.stdout!r}, stderr={exc.stderr!r}"
                ) from exc
            elapsed = time.monotonic() - start
            assert elapsed < 10 and early_eof.returncode != 0, (
                elapsed, early_eof.stdout, early_eof.stderr
            )
            assert "plugins.ready" in early_eof.stdout, early_eof.stdout
            assert "plugins.result" not in early_eof.stdout, early_eof.stdout
            assert "host_result_missing" in early_eof.stderr, early_eof.stderr
            stop_failed_env = env.copy()
            stop_failed_env["S214_FAULT_MODE"] = "stop_failed"
            fault_process = subprocess.Popen(command(exe, "run", PLUGIN_ID),
                                             env=stop_failed_env, stdin=subprocess.DEVNULL,
                                             stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                             text=True, creationflags=FLAGS)
            try:
                fault_ready = ready_line(fault_process)
                stop = checked_run(command(
                    exe, "stop", PLUGIN_ID,
                    "--host-session-id", fault_ready["host_session_id"],
                    "--run-id", fault_ready["run_id"]
                ), stop_failed_env)
                assert stop.returncode == 0, (stop.stdout, stop.stderr)
                fault_stdout, fault_stderr = fault_process.communicate(timeout=15)
                assert fault_process.returncode != 0, (fault_stdout, fault_stderr)
                terminal = [json.loads(line) for line in fault_stdout.splitlines()][-1]
                assert terminal["status"] == "failed" and terminal["cleanup_status"] == "partial", terminal
            finally:
                if fault_process.poll() is None:
                    fault_process.kill()
                    fault_process.communicate(timeout=5)
            # A short-lived fake host leaves a descendant holding both output
            # pipes. Install must remain bounded and must not relay the fake
            # host's secret-bearing stderr into operator diagnostics.
            fake_env = root / "held-pipe-venv"
            venv.EnvBuilder(with_pip=False).create(fake_env)
            fake_python = fake_env / "Scripts" / "python.exe"
            site = fake_env / "Lib" / "site-packages" / "fragcap_plugins"
            site.mkdir()
            (site / "__init__.py").write_text("", encoding="utf-8")
            (site / "host.py").write_text(
                "import json, subprocess, sys\n"
                "if sys.argv[1] == 'inspect-package':\n"
                "    subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)'], "
                "stdin=subprocess.DEVNULL, stdout=sys.stdout, stderr=sys.stderr, "
                "creationflags=subprocess.CREATE_NO_WINDOW)\n"
                "    print(json.dumps({'plugin_id':'generic.stream.sample',"
                "'package_format_version':1,'contract_version':2}), flush=True)\n"
                "else:\n"
                "    print('secret-token-value', file=sys.stderr, flush=True)\n"
                "    print(json.dumps({'reason':'intentional_prepare_failure'}), flush=True)\n"
                "    raise SystemExit(1)\n",
                encoding="utf-8",
            )
            bad_env = env.copy()
            bad_env["FRAGCAP_STORAGE_ROOT"] = str(root / "held-pipe-storage")
            start = time.monotonic()
            held = checked_run(command(
                exe, "install", "--package-root", str(package),
                "--plugin-config", str(config), "--host-python", str(fake_python)
            ), bad_env, timeout=12)
            elapsed = time.monotonic() - start
            assert elapsed < 10 and held.returncode != 0, (elapsed, held.stdout, held.stderr)
            assert "intentional_prepare_failure" in held.stderr, held.stderr
            assert "secret-token-value" not in held.stderr + held.stdout
            assert not (root / "held-pipe-storage" / "roaming" / "plugins" / PLUGIN_ID
                        / "installation.json").exists()
        summary = {
            "fixture": "s214_installed_host", "status": "passed",
            "consumer_events": consumed["events"], "consumer_frames": consumed["frames"],
            "first": first_result["status"], "stop": "complete",
            "stale_stop": "refused", "package_drift": "refused",
            "invalid_package_sources": 2, "supervisor_faults": 7,
            "parent_death_cleanup": "descendants_exited_and_restart_succeeded",
            "held_pipe_command": "bounded",
            "installer_failure_cleanup": "spawn_and_timeout_reaped",
            "pre_job_gate": "no_go_refused_and_child_exit_preserved",
            "venv_stdout_loss": "bounded_incomplete",
            "default_bulk_archives": 0,
            "discovery": "both_startup_orders_authenticated_independent_clients",
            **({"discovery_recovery": "interrupted_crashed_missed_change_same_address",
                "discovery_access": "anonymous_logon_denied"} if os.name == "nt" else {}),
        }
    assert not root.exists(), f"installed fixture cleanup left {root}"
    print(json.dumps(summary, sort_keys=True))


if __name__ == "__main__":
    main()
