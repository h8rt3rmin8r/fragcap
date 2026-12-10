#!/usr/bin/env python3
"""No-elevation process tests for the bounded S217 Administrator worker."""
from __future__ import annotations

import hashlib
import json
import os
import queue
import secrets
import shutil
import subprocess
import sys
import threading
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import s217_persistent_worker as broker_module


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
TARGET = ROOT / "target"
BROKER = HERE / "s217_persistent_worker.py"
WRAPPER = HERE / "Invoke-S217PersistentWindow.ps1"
LAUNCHER = HERE / "launch_s217_combined_window.py"
ADMISSION = HERE / "run_s217_native_window.py"
MANAGED = HERE / "s217_managed_load.py"
RECOVERY_HELPER = HERE / "Invoke-S217ProductTraceOwner.ps1"
TRACE_STATUS_HELPER = HERE / "Invoke-S217ProductTraceStatus.ps1"
TRACE_RECOVERY_MODULE = HERE.parent / "InstalledFieldOrphan.psm1"
PWSH = Path(r"C:\Program Files\PowerShell\7\pwsh.exe")


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def hidden(command: list[str], *, timeout: float = 10) -> subprocess.CompletedProcess[str]:
    return subprocess.run(command, stdin=subprocess.DEVNULL,
                          capture_output=True, text=True, timeout=timeout,
                          creationflags=subprocess.CREATE_NO_WINDOW)


def write_request(path: Path, value: dict) -> None:
    temporary = path.with_suffix(".part")
    temporary.write_text(json.dumps(value), encoding="utf-8")
    os.replace(temporary, path)


@unittest.skipUnless(os.name == "nt", "Windows hidden worker fixture")
class PersistentWorkerProcessTests(unittest.TestCase):
    def setUp(self) -> None:
        self.assertTrue(BROKER.is_file())
        self.assertTrue(TARGET.is_dir())
        self.spool_root = TARGET / "s217-persistent-window"
        self.spool_root.mkdir(exist_ok=True)
        self.spool = self.spool_root / secrets.token_hex(16)
        self.spool.mkdir()
        (self.spool / "requests").mkdir()
        (self.spool / "results").mkdir()
        self.process: subprocess.Popen[str] | None = None

    def tearDown(self) -> None:
        if self.process is not None:
            if self.process.poll() is None:
                try:
                    hidden([sys.executable, "-B", str(BROKER), "stop",
                            "--spool", str(self.spool)], timeout=5)
                    self.process.communicate(timeout=5)
                except (OSError, subprocess.TimeoutExpired):
                    self.process.kill()
                    self.process.communicate(timeout=5)
            else:
                self.process.communicate(timeout=5)
        # The fixture only removes its own randomly named scratch directory.
        self.assertEqual(self.spool.resolve().parent, self.spool_root.resolve())
        self.assertEqual(self.spool_root.resolve().parent, TARGET.resolve())
        if self.spool.exists():
            shutil.rmtree(self.spool)
        for root_name in ("s217-native-window", "s217-managed-window"):
            fixture = TARGET / root_name / "attempt-92"
            self.assertEqual(fixture.resolve().parent,
                             (TARGET / root_name).resolve())
            if fixture.exists():
                shutil.rmtree(fixture)

    def serve_command(self, *, own_hash: str | None = None,
                      ttl: int = 30, jobs: int = 3) -> list[str]:
        return [sys.executable, "-B", str(BROKER), "serve",
                "--spool", str(self.spool),
                "--python", str(Path(sys.executable).with_name("python.exe")),
                "--expected-self", own_hash or sha(BROKER),
                "--expected-launcher", sha(LAUNCHER),
                "--expected-admission", sha(ADMISSION),
                "--expected-managed", sha(MANAGED),
                "--expected-recovery-helper", sha(RECOVERY_HELPER),
                "--expected-trace-status-helper", sha(TRACE_STATUS_HELPER),
                "--expected-trace-recovery-module", sha(TRACE_RECOVERY_MODULE),
                "--candidate-sha", "0" * 64,
                "--probe", "--ttl-seconds", str(ttl),
                "--max-jobs", str(jobs)]

    def start_server(self, *, ttl: int = 30, jobs: int = 3) -> None:
        self.process = subprocess.Popen(self.serve_command(ttl=ttl, jobs=jobs),
                                        stdin=subprocess.DEVNULL,
                                        stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE, text=True,
                                        creationflags=subprocess.CREATE_NO_WINDOW)
        deadline = time.monotonic() + 8
        ready = self.spool / "ready.json"
        while not ready.is_file() and time.monotonic() < deadline:
            if self.process.poll() is not None:
                stdout, stderr = self.process.communicate(timeout=3)
                self.fail("worker exited before ready: " + stdout + stderr)
            time.sleep(0.05)
        self.assertTrue(ready.is_file(), "worker did not arm")
        self.assertIsNone(self.process.poll())
        self.assertEqual(json.loads(ready.read_text(encoding="utf-8"))
                         .get("status"), "ready")

    def submit(self, attempt: int,
               spool: Path | None = None) -> subprocess.CompletedProcess[str]:
        suffix = f"attempt-{attempt:02d}"
        admission = (TARGET / "s217-native-window" / suffix /
                     "s217-native-window")
        managed = (TARGET / "s217-managed-window" / suffix /
                   "s217-managed-window")
        combined = managed.parent / "s217-combined-report.json"
        return hidden([sys.executable, "-B", str(BROKER), "submit",
                       "--spool", str(spool or self.spool),
                       "--admission-run-dir", str(admission),
                       "--managed-run-dir", str(managed),
                       "--combined-report", str(combined),
                       "--wait-seconds", "8"], timeout=12)

    def held_start(self, command: list[str]) -> tuple[subprocess.Popen[str], dict]:
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True,
                                   creationflags=subprocess.CREATE_NO_WINDOW)
        lines: queue.Queue[str] = queue.Queue()
        threading.Thread(target=lambda: lines.put(process.stdout.readline()),
                         daemon=True).start()
        try:
            line = lines.get(timeout=12)
            self.assertTrue(line.strip(), "held starter gave no READY line")
            response = json.loads(line)
            self.assertEqual(response["status"], "ready")
            self.assertIsNone(process.poll(), "held starter exited after READY")
            return process, response
        except BaseException:
            process.kill()
            process.communicate(timeout=5)
            raise

    def wrapper_command(self, *extra: str) -> list[str]:
        return [str(PWSH), "-NoLogo", "-NoProfile", "-NonInteractive",
                "-File", str(WRAPPER), "-Action", "Start",
                "-Spool", str(self.spool), "-PythonExe",
                str(Path(sys.executable).with_name("python.exe")),
                "-ExpectedWrapper", sha(WRAPPER),
                "-ExpectedBroker", sha(BROKER),
                "-ExpectedLauncher", sha(LAUNCHER),
                "-ExpectedAdmission", sha(ADMISSION),
                "-ExpectedManaged", sha(MANAGED),
                "-ExpectedRecoveryHelper", sha(RECOVERY_HELPER),
                "-ExpectedTraceStatusHelper", sha(TRACE_STATUS_HELPER),
                "-ExpectedTraceRecoveryModule", sha(TRACE_RECOVERY_MODULE),
                "-CandidateSha", "0" * 64,
                "-MaxJobs", "2", "-TtlSeconds", "20", "-DryRun", *extra]

    def test_one_hidden_process_accepts_two_distinct_probe_jobs(self) -> None:
        self.start_server()
        pid = self.process.pid
        first = self.submit(90)
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        self.assertIsNone(self.process.poll())
        second = self.submit(91)
        self.assertEqual(second.returncode, 0, second.stdout + second.stderr)
        self.assertEqual(self.process.pid, pid)
        self.assertIsNone(self.process.poll())
        stop = hidden([sys.executable, "-B", str(BROKER), "stop",
                       "--spool", str(self.spool)], timeout=5)
        self.assertEqual(stop.returncode, 0, stop.stdout + stop.stderr)
        self.process.communicate(timeout=5)
        self.assertEqual(self.process.returncode, 0)
        results = sorted((self.spool / "results").glob("*.json"))
        self.assertEqual(len(results), 2)
        for result in results:
            self.assertEqual(json.loads(result.read_text(encoding="utf-8"))
                             .get("status"), "probe_verified")

    def test_source_mismatch_never_arms(self) -> None:
        result = hidden(self.serve_command(own_hash="0" * 64), timeout=5)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.spool / "ready.json").exists())
        self.assertFalse(list((self.spool / "results").glob("*.json")))

    def test_duplicate_attempt_is_refused_without_stopping_worker(self) -> None:
        self.start_server()
        first = self.submit(90)
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        duplicate = self.submit(90)
        self.assertNotEqual(duplicate.returncode, 0)
        self.assertIsNone(self.process.poll())
        second = self.submit(91)
        self.assertEqual(second.returncode, 0, second.stdout + second.stderr)

    def test_forged_request_is_refused_and_next_valid_job_runs(self) -> None:
        self.start_server()
        nonce = secrets.token_hex(16)
        request = self.spool / "requests" / (nonce + ".json")
        write_request(request, {"token": "0" * 32,
                                "nonce": nonce,
                                "admission_run_dir": "outside",
                                "managed_run_dir": "outside",
                                "combined_report": "outside"})
        result = self.spool / "results" / (nonce + ".json")
        deadline = time.monotonic() + 5
        while not result.is_file() and time.monotonic() < deadline:
            self.assertIsNone(self.process.poll())
            time.sleep(0.05)
        self.assertTrue(result.is_file())
        self.assertEqual(json.loads(result.read_text(encoding="utf-8"))
                         .get("status"), "refused")
        good = self.submit(90)
        self.assertEqual(good.returncode, 0, good.stdout + good.stderr)

    def test_expiry_stops_idle_worker(self) -> None:
        self.start_server(ttl=2)
        self.process.communicate(timeout=7)
        self.assertIsNotNone(self.process.returncode)

    def test_hidden_powershell_wrapper_starts_and_stops_without_elevation(self) -> None:
        if not PWSH.is_file():
            self.skipTest("PowerShell 7 is unavailable")
        process, response = self.held_start(self.wrapper_command())
        try:
            self.assertTrue((self.spool / "ready.json").is_file())
        finally:
            if (self.spool / "ready.json").is_file():
                stopped = hidden([sys.executable, "-B", str(BROKER), "stop",
                                  "--spool", str(self.spool),
                                  "--wait-seconds", "5"], timeout=7)
                self.assertEqual(stopped.returncode, 0,
                                 stopped.stdout + stopped.stderr)
            stdout, stderr = process.communicate(timeout=5)
            self.assertEqual(process.returncode, 0, stdout + stderr)
        closed = json.loads((self.spool / "closed.json")
                            .read_text(encoding="utf-8"))
        self.assertEqual(closed["reason"], "operator_stop")

    def test_worker_failure_is_reported_before_ready_without_elevation(self) -> None:
        if not PWSH.is_file():
            self.skipTest("PowerShell 7 is unavailable")
        failed = hidden(self.wrapper_command("-ProbeWorkerFailure"), timeout=10)
        self.assertNotEqual(failed.returncode, 0)
        expected = "S217 persistent source changed: s217_persistent_worker.py"
        self.assertIn(expected, failed.stderr)
        self.assertFalse((self.spool / "ready.json").exists())
        error = json.loads((self.spool / "worker-error.json")
                           .read_text(encoding="utf-8"))
        self.assertEqual(error["status"], "worker_error")
        self.assertIn(expected, error["reason"])
        self.assertEqual(error["script"], WRAPPER.name)
        self.assertIsInstance(error["line"], int)
        self.assertGreater(error["line"], 0)
        self.assertIsInstance(error["column"], int)
        self.assertIsInstance(error["command"], str)

    def test_one_command_probe_starts_and_stops_hidden_window(self) -> None:
        if not PWSH.is_file():
            self.skipTest("PowerShell 7 is unavailable")
        process, response = self.held_start(
            [sys.executable, "-B", str(BROKER), "start",
             "--attempt", "90", "--probe"])
        spool = Path(response["spool"])
        spool_root = TARGET / "s217-persistent-window"
        self.assertEqual(spool.resolve().parent, spool_root.resolve())
        try:
            self.assertTrue((spool / "ready.json").is_file())
            submitted = self.submit(90, spool)
            self.assertEqual(submitted.returncode, 0,
                             submitted.stdout + submitted.stderr)
            self.assertEqual(json.loads(submitted.stdout)["status"],
                             "probe_verified")
            stopped = hidden([sys.executable, "-B", str(BROKER), "stop",
                              "--spool", str(spool),
                              "--wait-seconds", "5"], timeout=7)
            self.assertEqual(stopped.returncode, 0,
                             stopped.stdout + stopped.stderr)
            stdout, stderr = process.communicate(timeout=5)
            self.assertEqual(process.returncode, 0, stdout + stderr)
            closed = json.loads((spool / "closed.json")
                                .read_text(encoding="utf-8"))
            self.assertEqual(closed["reason"], "operator_stop")
        finally:
            if (spool / "ready.json").is_file():
                hidden([sys.executable, "-B", str(BROKER), "stop",
                        "--spool", str(spool),
                        "--wait-seconds", "5"], timeout=7)
            if process.poll() is None:
                process.kill()
            process.communicate(timeout=5)
            self.assertEqual(spool.resolve().parent, spool_root.resolve())
            if spool.exists():
                shutil.rmtree(spool)

    def test_unverified_cleanup_ends_window_before_another_job(self) -> None:
        args = SimpleNamespace(spool=self.spool, max_jobs=3, ttl_seconds=5,
                               dry_run=False, probe=True,
                               expected_self=sha(BROKER),
                               candidate_sha="0" * 64)
        outcome: list[int] = []
        with (patch.object(broker_module, "source_binding"),
              patch.object(broker_module, "run_job", return_value={
                  "status": "job_complete", "attempt": 90,
                  "verdict": "inconclusive", "cleanup_proven": False})):
            worker = threading.Thread(target=lambda: outcome.append(
                broker_module.serve(args)), daemon=True)
            worker.start()
            ready = self.spool / "ready.json"
            deadline = time.monotonic() + 3
            while not ready.exists() and time.monotonic() < deadline:
                time.sleep(0.02)
            self.assertTrue(ready.exists())
            token = json.loads(ready.read_text(encoding="utf-8"))["token"]
            for _ in range(2):
                nonce = secrets.token_hex(16)
                request = self.spool / "requests" / (nonce + ".json")
                write_request(request, {"token": token, "nonce": nonce})
            worker.join(timeout=3)
            self.assertFalse(worker.is_alive())
        self.assertEqual(outcome, [1])
        closed = json.loads((self.spool / "closed.json")
                            .read_text(encoding="utf-8"))
        self.assertEqual(closed["reason"], "cleanup_unverified")
        self.assertEqual(closed["jobs"], 1)
        self.assertEqual(len(list((self.spool / "results").glob("*.json"))), 1)

    def test_proven_recovery_allows_next_job_in_same_window(self) -> None:
        args = SimpleNamespace(spool=self.spool, max_jobs=2, ttl_seconds=5,
                               dry_run=False, probe=True,
                               expected_self=sha(BROKER),
                               candidate_sha="0" * 64)
        outcome: list[int] = []
        first_nonce = secrets.token_hex(16)
        with (patch.object(broker_module, "source_binding"),
              patch.object(broker_module, "run_job", side_effect=[
                  {"status": "job_complete", "attempt": 90,
                   "verdict": "inconclusive", "cleanup_proven": False},
                  {"status": "probe_verified", "attempt": 91,
                   "effects": "none"}]),
              patch.object(broker_module, "recover_first_stop_stall",
                           return_value={"status": "recovered",
                                         "post_status": "absent"}) as recover):
            worker = threading.Thread(target=lambda: outcome.append(
                broker_module.serve(args)), daemon=True)
            worker.start()
            ready = self.spool / "ready.json"
            deadline = time.monotonic() + 3
            while not ready.exists() and time.monotonic() < deadline:
                time.sleep(0.02)
            self.assertTrue(ready.exists())
            token = json.loads(ready.read_text(encoding="utf-8"))["token"]
            for nonce in (first_nonce, secrets.token_hex(16)):
                write_request(self.spool / "requests" / (nonce + ".json"),
                              {"token": token, "nonce": nonce})
                time.sleep(0.02)
            worker.join(timeout=3)
            self.assertFalse(worker.is_alive())
        self.assertEqual(outcome, [0])
        recover.assert_called_once()
        first = json.loads((self.spool / "results" /
                            (first_nonce + ".json")).read_text(encoding="utf-8"))
        self.assertTrue(first["cleanup_proven"])
        self.assertEqual(first["trace_recovery"]["status"], "recovered")
        closed = json.loads((self.spool / "closed.json")
                            .read_text(encoding="utf-8"))
        self.assertEqual(closed["reason"], "job_limit")
        self.assertEqual(closed["jobs"], 2)

    def first_stop_fixture(self) -> tuple[dict, dict, Path]:
        native = (TARGET / "s217-native-window" / "attempt-92" /
                  "s217-native-window")
        managed = (TARGET / "s217-managed-window" / "attempt-92" /
                   "s217-managed-window")
        self.assertFalse(native.parent.exists())
        self.assertFalse(managed.parent.exists())
        case = native / "ipv4-tcp-idle"
        case.mkdir(parents=True)
        managed.mkdir(parents=True)
        journal = case / "product-etw-owner.journal"
        journal.write_text("synthetic exact journal\n", encoding="utf-8")
        diagnostic = case / "failure-diagnostic.json"
        cleanup = {name: "stopped" for name in (
            "etw", "npcap", "owner_helper", "peer", "product",
            "product_handle", "target", "target_events", "unrelated",
            "unrelated_events")}
        cleanup.update({"event_reader": "stopped_partial_after_forced_exit",
                        "product_etw": "unverified: fixed-name trace present",
                        "product_processes": "present"})
        diagnostic.write_text(json.dumps({
            "case_id": "ipv4-tcp-idle",
            "reason": "TimeoutExpired: synthetic STOP fixture",
            "cleanup": cleanup, "product_pid": 1234,
            "product_at_failure": {"pid": 1234},
            "product_trace_journal": {"status": "recorded",
                                      "journal_path": str(journal)}}),
            encoding="utf-8")
        combined = managed.parent / "s217-combined-report.json"
        combined.write_text(json.dumps({
            "admission": {"cleanup_unverified": True, "exit_code": 1,
                          "case_diagnostics": [str(diagnostic)]},
            "managed_load": {"verdict": "not_run"}}), encoding="utf-8")
        request = {"admission_run_dir": str(native),
                   "managed_run_dir": str(managed),
                   "combined_report": str(combined)}
        result = {"status": "job_complete", "cleanup_proven": False}
        return request, result, diagnostic

    def test_exact_first_stop_recovery_proves_process_and_trace_absent(self) -> None:
        request, result, _ = self.first_stop_fixture()
        with (patch.object(broker_module, "source_binding"),
              patch.object(broker_module, "wait_pid_absent",
                           return_value=True) as pid_check,
              patch.object(broker_module, "invoke_recovery_helper",
                           side_effect=[{"status": "recovered", "helper_exit": 0},
                                        {"status": "absent", "helper_exit": 0}])
              as helper):
            recovered = broker_module.recover_first_stop_stall(
                SimpleNamespace(), request, result, self.spool,
                secrets.token_hex(16))
        self.assertEqual(recovered["status"], "recovered")
        self.assertEqual(recovered["post_status"], "absent")
        self.assertEqual(pid_check.call_count, 2)
        self.assertEqual(helper.call_count, 2)
        self.assertEqual(helper.call_args_list[0].args[1][0:2],
                         ["-Action", "Recover"])

    def test_missing_proof_or_failed_helper_refuses_first_stop_recovery(self) -> None:
        request, result, diagnostic_path = self.first_stop_fixture()
        value = json.loads(diagnostic_path.read_text(encoding="utf-8"))
        value["cleanup"]["npcap"] = "unverified"
        diagnostic_path.write_text(json.dumps(value), encoding="utf-8")
        with (patch.object(broker_module, "source_binding"),
              patch.object(broker_module, "wait_pid_absent",
                           return_value=True),
              patch.object(broker_module, "invoke_recovery_helper") as helper,
              self.assertRaisesRegex(broker_module.CombinedError,
                                     "not the exact ETW STOP stall")):
            broker_module.recover_first_stop_stall(
                SimpleNamespace(), request, result, self.spool,
                secrets.token_hex(16))
        helper.assert_not_called()
        value["cleanup"]["npcap"] = "stopped"
        diagnostic_path.write_text(json.dumps(value), encoding="utf-8")
        with (patch.object(broker_module, "source_binding"),
              patch.object(broker_module, "wait_pid_absent",
                           return_value=True),
              patch.object(broker_module, "invoke_recovery_helper",
                           return_value={"status": "error", "helper_exit": 1})
              as helper,
              self.assertRaisesRegex(broker_module.CombinedError,
                                     "did not prove absence")):
            broker_module.recover_first_stop_stall(
                SimpleNamespace(), request, result, self.spool,
                secrets.token_hex(16))
        helper.assert_called_once()


if __name__ == "__main__":
    unittest.main()
