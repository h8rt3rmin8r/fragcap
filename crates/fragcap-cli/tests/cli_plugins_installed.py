# SPDX-License-Identifier: Apache-2.0
"""Opt-in, generic installed-host proof for the S214 public CLI.

Run with an already installed shared host wheel and an exact Fragcap binary.
The isolated Python interpreter must import fragcap_plugins and websockets
under -I. This fixture uses only a temporary storage root and synthetic data.
"""

from __future__ import annotations

import argparse
import ctypes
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


FLAGS = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
PACKAGE = Path(__file__).resolve().parent / "fixtures" / "plugin-generic"
PLUGIN_ID = "generic.stream.sample"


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
            restarted = subprocess.Popen(command(exe, "run", PLUGIN_ID), env=env,
                                         stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                         stderr=subprocess.PIPE, text=True, creationflags=FLAGS)
            try:
                restart_ready = ready_line(restarted)
                stale = checked_run(command(
                    exe, "stop", PLUGIN_ID,
                    "--host-session-id", abrupt_ready["host_session_id"],
                    "--run-id", abrupt_ready["run_id"]
                ), env)
                assert stale.returncode != 0 and "plugin_stop_identity" in stale.stderr, (
                    stale.stdout, stale.stderr
                )
                stop = checked_run(command(
                    exe, "stop", PLUGIN_ID,
                    "--host-session-id", restart_ready["host_session_id"],
                    "--run-id", restart_ready["run_id"]
                ), env)
                assert stop.returncode == 0, (stop.stdout, stop.stderr)
                finish(restarted, restart_ready)
            finally:
                if restarted.poll() is None:
                    restarted.kill()
                    restarted.communicate(timeout=5)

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
            fault_site = fault_env / "Lib" / "site-packages" / "fragcap_plugins"
            fault_site.mkdir()
            (fault_site / "__init__.py").write_text("", encoding="utf-8")
            (fault_site / "host.py").write_text(
                """import json, os, sys
command = sys.argv[1]
if command == 'inspect-package':
    print(json.dumps({'plugin_id':'generic.stream.sample','package_format_version':1,
                      'contract_version':2}), flush=True)
elif command == 'preflight':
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
        print(json.dumps({
            "fixture": "s214_installed_host", "status": "passed",
            "consumer_events": consumed["events"], "consumer_frames": consumed["frames"],
            "first": first_result["status"], "stop": "complete",
            "stale_stop": "refused", "package_drift": "refused",
            "invalid_package_sources": 2, "supervisor_faults": 5,
            "parent_death_cleanup": "descendants_exited_and_restart_succeeded",
            "held_pipe_command": "bounded",
            "installer_failure_cleanup": "spawn_and_timeout_reaped",
            "pre_job_gate": "no_go_refused_and_child_exit_preserved",
            "default_bulk_archives": 0,
        }, sort_keys=True))


if __name__ == "__main__":
    main()
