#!/usr/bin/env python3
"""Bounded, hash-pinned S217 test worker for one Administrator window.

This is a private synthetic test helper, not a product service. It accepts only
the two fixed S217 suites and exact prepared attempt directories. One worker
can run several fresh attempts using the same source and candidate hashes.
"""
from __future__ import annotations

import argparse
import ctypes
import json
import os
import secrets
import stat
import subprocess
import sys
import time
from pathlib import Path

from launch_s217_combined_window import (
    ADMISSION, MANAGED, PWSH, RECOVERY_HELPER, ROOT, TRACE_RECOVERY_MODULE,
    TRACE_STATUS_HELPER, CombinedError, digest, exact_paths, prepared,
    recovery_binding, report_atomic,
)

HERE = Path(__file__).resolve().parent
LAUNCHER = HERE / "launch_s217_combined_window.py"
WRAPPER = HERE / "Invoke-S217PersistentWindow.ps1"
SPOOL_ROOT = ROOT / "target" / "s217-persistent-window"
MAX_JOBS = 6
TTL_SECONDS = 7200
POLL_SECONDS = 0.2


class PostLaunchError(CombinedError):
    """A child ran; do not accept another job without independent cleanup."""


def require(condition: bool, message: str) -> None:
    if not condition:
        raise CombinedError(message)


def exact_spool(path: Path) -> Path:
    require(path.is_absolute() and path.parent == SPOOL_ROOT and
            len(path.name) == 32 and
            all(c in "0123456789abcdef" for c in path.name),
            "spool must be one exact nonce directory under target")
    require(path.resolve(strict=False) == path.absolute(),
            "spool path contains a link or reparse point")
    for ancestor in (path, path.parent, path.parent.parent):
        require(ancestor.is_dir() and not linked(ancestor),
                "spool directory is absent or linked")
    return path


def linked(path: Path) -> bool:
    try:
        attributes = path.lstat().st_file_attributes
    except AttributeError:
        return path.is_symlink()
    return bool(attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def exact_queue(spool: Path) -> tuple[Path, Path]:
    exact_spool(spool)
    requests, results = spool / "requests", spool / "results"
    require(requests.is_dir() and results.is_dir() and
            not linked(requests) and not linked(results) and
            requests.resolve(strict=True) == requests.absolute() and
            results.resolve(strict=True) == results.absolute(),
            "worker queue is absent or linked")
    return requests, results


def atomic_json(path: Path, value: dict) -> None:
    report_atomic(path, value)


def read_json(path: Path) -> dict:
    value = json.loads(path.read_text(encoding="utf-8"))
    require(isinstance(value, dict), "spool record must be an object")
    return value


def source_binding(args: argparse.Namespace) -> None:
    for path, expected in ((Path(__file__).resolve(), args.expected_self),
                           (LAUNCHER, args.expected_launcher),
                           (ADMISSION, args.expected_admission),
                           (MANAGED, args.expected_managed),
                           (RECOVERY_HELPER, args.expected_recovery_helper),
                           (TRACE_STATUS_HELPER, args.expected_trace_status_helper),
                           (TRACE_RECOVERY_MODULE,
                            args.expected_trace_recovery_module)):
        require(len(expected) == 64 and
                all(c in "0123456789abcdef" for c in expected) and
                digest(path) == expected,
                "pinned S217 source changed: " + path.name)
    require(len(args.candidate_sha) == 64 and
            all(c in "0123456789abcdef" for c in args.candidate_sha),
            "candidate SHA-256 binding is invalid")
    python = Path(args.python)
    require(python.is_absolute() and python.is_file() and
            python.name.lower() == "python.exe" and
            python.resolve(strict=True) == python.absolute(),
            "exact hidden Python executable is unavailable")


def attempt_number(admission: Path, managed: Path, combined: Path) -> int:
    exact_paths(admission, managed, combined)
    attempt = admission.parent.name
    require(attempt.startswith("attempt-") and len(attempt) == 10 and
            attempt[8:].isdigit() and attempt == managed.parent.name,
            "persistent worker requires matching numbered attempts")
    return int(attempt[8:])


def run_job(args: argparse.Namespace, request: dict) -> dict:
    source_binding(args)
    admission = Path(request["admission_run_dir"])
    managed = Path(request["managed_run_dir"])
    combined = Path(request["combined_report"])
    number = attempt_number(admission, managed, combined)
    require(number > args.last_attempt,
            "attempt is stale or already used in this worker")
    if args.probe:
        # Exercise the complete queue and lifecycle without a test side effect.
        return {"status": "probe_verified", "attempt": number,
                "effects": "none"}
    qualification = prepared(admission, managed, combined)
    require(qualification["candidate_sha256"] == args.candidate_sha,
            "prepared attempt uses a different candidate")
    phase = "worker-dry-run" if args.dry_run else "worker"
    command = [str(args.python), "-B", str(LAUNCHER), "--phase", phase,
               "--admission-run-dir", str(admission),
               "--managed-run-dir", str(managed),
               "--combined-report", str(combined),
               "--expected-self", args.expected_launcher,
               "--expected-admission", args.expected_admission,
               "--expected-managed", args.expected_managed]
    proc = subprocess.Popen(command, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            text=True,
                            creationflags=subprocess.CREATE_NO_WINDOW)
    try:
        try:
            stdout, stderr = proc.communicate(timeout=min(
                1800, max(1, int(args.deadline - time.monotonic()))))
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.communicate(timeout=5)
            raise CombinedError("exact child exceeded bounded window; cleanup unverified")
        require(combined.is_file(),
                "exact child ended without report: " + stderr[-500:])
        result = read_json(combined)
    except Exception as exc:
        raise PostLaunchError(str(exc)) from exc
    if args.dry_run:
        require(proc.returncode == 0 and
                result.get("status") == "dry_run_verified",
                "exact child dry run failed: " + stderr[-500:])
        combined.unlink()
        return {"status": "dry_run_verified", "attempt": number,
                "worker_exit": proc.returncode}
    first = result.get("admission", {})
    second = result.get("managed_load", {})
    if not isinstance(first, dict) or not isinstance(second, dict):
        raise PostLaunchError("exact child report has no suite outcomes")
    native_clean = ((first.get("verdict") == "native_admission_pass" and
                     first.get("scratch_residual") == "absent") or
                    first.get("cleanup_unverified") is False)
    driver = second.get("driver_cleanup", {})
    managed_clean = (second.get("managed_recovery_required") is False and
                     second.get("capture_recovery_required") is False and
                     second.get("cleanup_unverified") is not True and
                     isinstance(driver, dict) and
                     driver.get("status") == "released" and
                     driver.get("service_absent") is True and
                     driver.get("driver_unlocked") is True)
    clean = (native_clean and managed_clean and
             first.get("owned_descendants_status") !=
             "unverified_after_watchdog" and
             second.get("owned_descendants_status") !=
             "unverified_after_watchdog")
    return {"status": "job_complete", "attempt": number,
            "worker_exit": proc.returncode,
            "verdict": result.get("verdict", "inconclusive"),
            "cleanup_proven": clean,
            "reason": (stderr[-500:] if proc.returncode else "")}


def wait_pid_absent(pid: int, seconds: float) -> bool:
    """Wait on the exact recorded process object without debugging it."""
    require(os.name == "nt" and isinstance(pid, int) and pid > 0,
            "recorded product PID is invalid")
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.argtypes = [ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
    kernel.OpenProcess.restype = ctypes.c_void_p
    kernel.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    kernel.WaitForSingleObject.restype = ctypes.c_ulong
    kernel.CloseHandle.argtypes = [ctypes.c_void_p]
    deadline = time.monotonic() + seconds
    while True:
        handle = kernel.OpenProcess(0x00100000, 0, pid)  # SYNCHRONIZE only
        if handle:
            try:
                state = kernel.WaitForSingleObject(handle, 0)
            finally:
                kernel.CloseHandle(handle)
            require(state in (0, 0x102),
                    "recorded product process state is unqueryable")
            if state == 0:
                return True
        else:
            code = ctypes.get_last_error()
            if code == 87:  # ERROR_INVALID_PARAMETER: PID no longer exists
                return True
            raise CombinedError(f"recorded product PID query failed: {code}")
        if time.monotonic() >= deadline:
            return False
        time.sleep(POLL_SECONDS)


def invoke_recovery_helper(helper: Path, arguments: list[str]) -> dict:
    command = [str(PWSH), "-NoLogo", "-NoProfile", "-NonInteractive",
               "-File", str(helper), *arguments]
    try:
        child = subprocess.run(command, stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               text=True, timeout=30,
                               creationflags=subprocess.CREATE_NO_WINDOW)
    except subprocess.TimeoutExpired as exc:
        raise CombinedError("exact trace helper exceeded 30 seconds") from exc
    lines = [line for line in child.stdout.splitlines() if line.strip()]
    require(bool(lines), "exact trace helper returned no JSON")
    value = json.loads(lines[-1])
    require(isinstance(value, dict) and isinstance(value.get("status"), str),
            "exact trace helper returned no typed status")
    return {"status": value["status"], "helper_exit": child.returncode,
            "reason": value.get("reason", "")}


def recover_first_stop_stall(args: argparse.Namespace, request: dict,
                             result: dict, spool: Path, nonce: str) -> dict:
    """Reconcile only a fully identified first-case ETW STOP stall."""
    require(result.get("status") == "job_complete" and
            result.get("cleanup_proven") is False,
            "post-job recovery requires an unverified completed job")
    source_binding(args)
    admission = Path(request["admission_run_dir"])
    managed = Path(request["managed_run_dir"])
    combined = Path(request["combined_report"])
    attempt_number(admission, managed, combined)
    suite = read_json(combined)
    first, second = suite.get("admission"), suite.get("managed_load")
    require(isinstance(first, dict) and isinstance(second, dict) and
            first.get("cleanup_unverified") is True and
            first.get("exit_code") == 1 and
            first.get("owned_descendants_status") !=
            "unverified_after_watchdog" and
            second.get("verdict") == "not_run",
            "post-job recovery is only for one ended native suite")
    case_dir = admission / "ipv4-tcp-idle"
    diagnostic_path = case_dir / "failure-diagnostic.json"
    journal = case_dir / "product-etw-owner.journal"
    require(first.get("case_diagnostics") == [str(diagnostic_path)] and
            diagnostic_path.is_file() and journal.is_file() and
            not linked(diagnostic_path) and not linked(journal) and
            diagnostic_path.resolve() == diagnostic_path.absolute() and
            journal.resolve() == journal.absolute(),
            "first-case cleanup diagnostic or exact journal is absent")
    diagnostic = read_json(diagnostic_path)
    cleanup = diagnostic.get("cleanup", {})
    expected_stopped = ("etw", "npcap", "owner_helper", "peer", "product",
                        "product_handle", "target", "target_events",
                        "unrelated", "unrelated_events")
    require(diagnostic.get("case_id") == "ipv4-tcp-idle" and
            str(diagnostic.get("reason", "")).startswith("TimeoutExpired:") and
            isinstance(cleanup, dict) and
            all(cleanup.get(name) == "stopped" for name in expected_stopped) and
            cleanup.get("event_reader") == "stopped_partial_after_forced_exit" and
            cleanup.get("product_etw") ==
            "unverified: fixed-name trace present" and
            cleanup.get("product_processes") in ("present", "absent") and
            diagnostic.get("product_trace_journal", {}).get("status") ==
            "recorded" and
            diagnostic["product_trace_journal"].get("journal_path") ==
            str(journal),
            "native diagnostic is not the exact ETW STOP stall")
    pid = diagnostic.get("product_pid")
    require(diagnostic.get("product_at_failure", {}).get("pid") == pid and
            wait_pid_absent(pid, 10),
            "recorded product process did not become absent")
    pre = {"status": "recovery_started", "journal": str(journal),
           "journal_sha256": digest(journal), "product_pid": pid,
           "product_absent": True, "npcap_stopped": True,
           "native_runner_exit": first["exit_code"],
           "managed_verdict": second["verdict"]}
    atomic_json(spool / "results" / (nonce + ".recovery-pre.json"), pre)
    source_binding(args)
    require(digest(journal) == pre["journal_sha256"],
            "exact journal changed during post-job preparation")
    post_path = spool / "results" / (nonce + ".recovery-post.json")
    try:
        recovered = invoke_recovery_helper(RECOVERY_HELPER,
                                           ["-Action", "Recover",
                                            "-JournalPath", str(journal)])
        post = {"status": "recovery_unverified", "recover": recovered,
                "process_absent": wait_pid_absent(pid, 1)}
        if (recovered["status"] in ("recovered", "not_found") and
                recovered["helper_exit"] == 0):
            source_binding(args)
            post["trace_query"] = invoke_recovery_helper(
                TRACE_STATUS_HELPER, [])
    except Exception as exc:
        atomic_json(post_path, {"status": "recovery_error",
                                "reason": str(exc)})
        raise
    atomic_json(post_path, post)
    query = post.get("trace_query", {})
    require(post["process_absent"] and
            recovered["status"] in ("recovered", "not_found") and
            recovered["helper_exit"] == 0 and
            query.get("status") == "absent" and
            query.get("helper_exit") == 0,
            "post-job exact trace recovery did not prove absence")
    return {"status": "recovered", "post_status": "absent",
            "journal_sha256": pre["journal_sha256"]}


def serve(args: argparse.Namespace) -> int:
    spool = exact_spool(args.spool)
    require(args.max_jobs >= 1 and args.max_jobs <= MAX_JOBS and
            args.ttl_seconds >= 1 and args.ttl_seconds <= TTL_SECONDS,
            "worker limit exceeds bounded S217 window")
    require(args.dry_run is False or args.probe is False,
            "select one no-effect worker mode")
    admin = bool(ctypes.windll.shell32.IsUserAnAdmin()) if os.name == "nt" else False
    require(not admin if (args.dry_run or args.probe) else admin,
            "worker elevation does not match requested mode")
    source_binding(args)
    requests, results = exact_queue(spool)
    require(not any(requests.iterdir()) and not any(results.iterdir()),
            "worker queue must be fresh and empty")
    ready = spool / "ready.json"
    require(not ready.exists() and not (spool / "stop.json").exists(),
            "worker marker already occupied")
    token = secrets.token_hex(16)
    atomic_json(ready, {"schema": "s217-persistent-v1", "status": "ready",
                        "token": token,
                        "pid": os.getpid(), "max_jobs": args.max_jobs,
                        "ttl_seconds": args.ttl_seconds,
                        "source_sha256": args.expected_self,
                        "candidate_sha256": args.candidate_sha})
    deadline = time.monotonic() + args.ttl_seconds
    args.deadline = deadline
    completed = 0
    args.last_attempt = -1
    reason = "time_limit"
    try:
        while time.monotonic() < deadline and completed < args.max_jobs:
            requests, results = exact_queue(spool)
            stop = spool / "stop.json"
            if stop.exists():
                try:
                    record = read_json(stop)
                    if record.get("token") == token:
                        reason = "operator_stop"
                        break
                except (OSError, ValueError):
                    pass
            pending = sorted(requests.glob("*.json"),
                             key=lambda p: (p.stat().st_mtime_ns, p.name))
            if not pending:
                time.sleep(POLL_SECONDS)
                continue
            request_path = pending[0]
            nonce = request_path.stem
            if len(nonce) != 32 or any(c not in "0123456789abcdef" for c in nonce):
                reason = "invalid_queue_entry"
                break
            result_path = results / request_path.name
            post_launch = False
            try:
                require(not linked(request_path), "job request is linked")
                request = read_json(request_path)
                require(request.get("token") == token and
                        request.get("nonce") == nonce,
                        "job token or nonce is wrong")
                if not args.probe and not args.dry_run:
                    require(deadline - time.monotonic() >= 1800,
                            "insufficient bounded window for another native job")
                result = run_job(args, request)
                args.last_attempt = result["attempt"]
            except PostLaunchError as exc:
                post_launch = True
                result = {"status": "refused", "reason": str(exc),
                          "cleanup_proven": False}
            except Exception as exc:
                result = {"status": "refused", "reason": str(exc)}
            if (result.get("status") == "job_complete" and
                    result.get("cleanup_proven") is False):
                try:
                    recovery = recover_first_stop_stall(
                        args, request, result, spool, nonce)
                    result["cleanup_proven"] = True
                    result["trace_recovery"] = recovery
                except Exception as exc:
                    result["trace_recovery_error"] = str(exc)
            atomic_json(result_path, result)
            request_path.unlink()
            completed += 1
            if post_launch:
                reason = "cleanup_unverified"
                break
            if result.get("status") == "job_complete" and not result["cleanup_proven"]:
                reason = "cleanup_unverified"
                break
            if result.get("status") == "refused" and "pinned S217 source changed" in result.get("reason", ""):
                reason = "source_changed"
                break
        if completed >= args.max_jobs:
            reason = "job_limit"
        return 0 if reason in ("operator_stop", "time_limit", "job_limit") else 1
    finally:
        atomic_json(spool / "closed.json", {"reason": reason,
                                            "jobs": completed,
                                            "last_attempt": args.last_attempt})
        ready.unlink(missing_ok=True)


def submit(args: argparse.Namespace) -> int:
    spool = exact_spool(args.spool)
    ready = read_json(spool / "ready.json")
    token = ready.get("token")
    require(isinstance(token, str) and len(token) == 32,
            "worker ready token is invalid")
    nonce = secrets.token_hex(16)
    request = {"token": token, "nonce": nonce,
               "admission_run_dir": str(args.admission_run_dir),
               "managed_run_dir": str(args.managed_run_dir),
               "combined_report": str(args.combined_report)}
    path = spool / "requests" / (nonce + ".json")
    atomic_json(path, request)
    result_path = spool / "results" / path.name
    deadline = time.monotonic() + args.wait_seconds
    while time.monotonic() < deadline:
        if result_path.exists():
            result = read_json(result_path)
            print(json.dumps(result, sort_keys=True), flush=True)
            return 0 if (result.get("status") in (
                "probe_verified", "dry_run_verified") or
                (result.get("status") == "job_complete" and
                 result.get("verdict") == "qualified" and
                 result.get("cleanup_proven") is True)) else 1
        if (spool / "closed.json").exists():
            break
        time.sleep(POLL_SECONDS)
    raise CombinedError("worker closed or timed out without this job result")


def stop(args: argparse.Namespace) -> int:
    spool = exact_spool(args.spool)
    ready = read_json(spool / "ready.json")
    atomic_json(spool / "stop.json", {"token": ready["token"]})
    deadline = time.monotonic() + args.wait_seconds
    while time.monotonic() < deadline:
        if (spool / "closed.json").exists():
            print((spool / "closed.json").read_text(encoding="utf-8").strip())
            return 0
        time.sleep(POLL_SECONDS)
    raise CombinedError("worker did not close within stop wait; do not force-kill active case")


def start(args: argparse.Namespace) -> int:
    require(os.name == "nt", "persistent test window requires Windows")
    require(not (args.dry_run and args.probe),
            "select one no-effect start mode")
    require(1 <= args.max_jobs <= MAX_JOBS and
            1 <= args.ttl_seconds <= TTL_SECONDS,
            "worker limit exceeds bounded S217 window")
    require(0 <= args.attempt <= 99, "attempt must be a two-digit number")
    suffix = f"attempt-{args.attempt:02d}"
    admission = ROOT / "target" / "s217-native-window" / suffix / "s217-native-window"
    managed = ROOT / "target" / "s217-managed-window" / suffix / "s217-managed-window"
    combined = managed.parent / "s217-combined-report.json"
    qualification = ({"candidate_sha256": "0" * 64} if args.probe else
                     prepared(admission, managed, combined))
    recovery_args = recovery_binding(args.recover_journal, admission, managed)
    journal_args = (recovery_args[:4] if recovery_args else [])
    python = Path(sys.executable).with_name("python.exe")
    require(python.is_file() and PWSH.is_file() and WRAPPER.is_file(),
            "exact hidden interpreter or wrapper is unavailable")
    hashes = {"wrapper": digest(WRAPPER), "broker": digest(Path(__file__).resolve()),
              "launcher": digest(LAUNCHER), "admission": digest(ADMISSION),
              "managed": digest(MANAGED),
              "recovery_helper": digest(RECOVERY_HELPER),
              "trace_status_helper": digest(TRACE_STATUS_HELPER),
              "trace_recovery_module": digest(TRACE_RECOVERY_MODULE)}
    SPOOL_ROOT.mkdir(exist_ok=True)
    spool = SPOOL_ROOT / secrets.token_hex(16)
    spool.mkdir()
    for name in ("requests", "results"):
        (spool / name).mkdir()
    command = [str(PWSH), "-NoLogo", "-NoProfile", "-NonInteractive",
               "-File", str(WRAPPER), "-Action", "Start", "-Spool", str(spool),
               "-PythonExe", str(python),
               "-ExpectedWrapper", hashes["wrapper"],
               "-ExpectedBroker", hashes["broker"],
               "-ExpectedLauncher", hashes["launcher"],
               "-ExpectedAdmission", hashes["admission"],
               "-ExpectedManaged", hashes["managed"],
               "-ExpectedRecoveryHelper", hashes["recovery_helper"],
               "-ExpectedTraceStatusHelper", hashes["trace_status_helper"],
               "-ExpectedTraceRecoveryModule", hashes["trace_recovery_module"],
               "-CandidateSha", qualification["candidate_sha256"],
               "-Attempt", str(args.attempt),
               "-MaxJobs", str(args.max_jobs),
               "-TtlSeconds", str(args.ttl_seconds), *journal_args]
    if args.dry_run:
        command.append("-DryRun")
    if args.probe:
        command.append("-Probe")
    wrapper = subprocess.Popen(command, stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               text=True,
                               creationflags=subprocess.CREATE_NO_WINDOW)
    ready_deadline = time.monotonic() + 330
    while not (spool / "ready.json").is_file():
        if wrapper.poll() is not None:
            stdout, stderr = wrapper.communicate(timeout=5)
            raise CombinedError("persistent worker did not arm: " +
                                (stderr or stdout)[-600:])
        if time.monotonic() >= ready_deadline:
            wrapper.terminate()
            wrapper.communicate(timeout=5)
            raise CombinedError("persistent worker consent timed out before READY")
        time.sleep(POLL_SECONDS)
    ready = read_json(spool / "ready.json")
    require(ready.get("status") == "ready" and
            ready.get("source_sha256") == hashes["broker"] and
            ready.get("candidate_sha256") == qualification["candidate_sha256"],
            "persistent worker READY did not match prepared package")
    recovery = None
    if args.recover_journal is not None:
        recovery = read_json(spool / "trace-recovery-result.json")
        expected_status = ("dry_run_verified" if args.dry_run or args.probe
                           else "recovered")
        require(recovery.get("status") in ("not_found", expected_status) and
                (args.dry_run or args.probe or
                 recovery.get("post_status") == "absent"),
                "exact trace recovery did not prove absence before READY")
    require(wrapper.poll() is None and not (spool / "closed.json").exists(),
            "persistent worker ended before READY acknowledgement")
    print(json.dumps({"status": "ready", "spool": str(spool),
                      "attempt": args.attempt,
                      "candidate_sha256": qualification["candidate_sha256"],
                      **({"trace_recovery": recovery} if recovery else {})},
                     sort_keys=True), flush=True)
    try:
        stdout, stderr = wrapper.communicate(timeout=args.ttl_seconds + 150)
    except subprocess.TimeoutExpired as exc:
        raise CombinedError("persistent wrapper exceeded bounded lifetime; "
                            "inspect worker cleanup before retry") from exc
    require(wrapper.returncode == 0,
            "persistent worker exited with failure: " +
            (stderr or stdout)[-600:])
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    opening = sub.add_parser("start")
    opening.add_argument("--attempt", type=int, required=True)
    opening.add_argument("--max-jobs", type=int, default=MAX_JOBS)
    opening.add_argument("--ttl-seconds", type=int, default=TTL_SECONDS)
    opening.add_argument("--dry-run", action="store_true")
    opening.add_argument("--probe", action="store_true")
    opening.add_argument("--recover-journal", type=Path)
    service = sub.add_parser("serve")
    service.add_argument("--spool", type=Path, required=True)
    service.add_argument("--python", type=Path, required=True)
    for name in ("self", "launcher", "admission", "managed"):
        service.add_argument("--expected-" + name, required=True)
    for name in ("recovery-helper", "trace-status-helper",
                 "trace-recovery-module"):
        service.add_argument("--expected-" + name, required=True)
    service.add_argument("--candidate-sha", required=True)
    service.add_argument("--max-jobs", type=int, default=MAX_JOBS)
    service.add_argument("--ttl-seconds", type=int, default=TTL_SECONDS)
    service.add_argument("--dry-run", action="store_true")
    service.add_argument("--probe", action="store_true")
    job = sub.add_parser("submit")
    job.add_argument("--spool", type=Path, required=True)
    job.add_argument("--admission-run-dir", type=Path, required=True)
    job.add_argument("--managed-run-dir", type=Path, required=True)
    job.add_argument("--combined-report", type=Path, required=True)
    job.add_argument("--wait-seconds", type=int, default=1800)
    finish = sub.add_parser("stop")
    finish.add_argument("--spool", type=Path, required=True)
    finish.add_argument("--wait-seconds", type=int, default=1800)
    args = parser.parse_args()
    try:
        return {"start": start, "serve": serve, "submit": submit,
                "stop": stop}[args.action](args)
    except Exception as exc:
        print(json.dumps({"status": "error", "reason": str(exc)},
                         sort_keys=True), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
