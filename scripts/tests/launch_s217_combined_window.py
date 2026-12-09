#!/usr/bin/env python3
"""Run both prepared S217 native suites in one hidden Administrator window.

The normal launcher uses a hidden PowerShell 7 elevation relay, then waits on
its exact process handle. The relay starts windowless Python with redirected
I/O. The worker executes the independent short-flow gate and the managed
load gate sequentially, saving both compact verdicts even if one fails. The
managed gate itself emits an exact plan request, validates that every effect
belongs to the preauthorized synthetic fixture, and submits the emitted ID.
This launcher reports that submission only after the worker writes a matching
approval receipt. It never writes authorization input.

The no-elevation dry run uses the same relay and hidden Python child,
exercising prepared-plan checks without starting either
suite. Large packet and ETW files remain within the two exact approved scratch
directories, whose owning runners remove them after readback.
"""
from __future__ import annotations

import argparse
import ctypes
import hashlib
import json
import os
import secrets
import subprocess
import sys
import time
from pathlib import Path

from run_s217_native_window import check_prepared as check_admission
from s217_managed_load import PASS_VERDICT as MANAGED_PASS_VERDICT
from s217_managed_load import check_prepared as check_managed
from s217_managed_load import cleanup_exact as cleanup_managed_exact
from s217_managed_load import prior_driver_binding, release_owned_driver

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
ADMISSION = HERE / "run_s217_native_window.py"
MANAGED = HERE / "s217_managed_load.py"
RELAY = HERE / "Invoke-S217CombinedRelay.ps1"
RECOVERY_HELPER = HERE / "Invoke-S217ProductTraceOwner.ps1"
TRACE_STATUS_HELPER = HERE / "Invoke-S217ProductTraceStatus.ps1"
TRACE_RECOVERY_MODULE = HERE.parent / "InstalledFieldOrphan.psm1"
PWSH = Path(r"C:\Program Files\PowerShell\7\pwsh.exe")
# Windows consent can arrive while the operator is briefly away. No worker GO
# or capture effect occurs during this bounded wait.
STARTUP_WAIT_S = 300


class CombinedError(RuntimeError):
    pass


def require(condition: bool, message: str) -> None:
    if not condition:
        raise CombinedError(message)


def digest(path: Path) -> str:
    sha = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1 << 20), b""):
            sha.update(chunk)
    return sha.hexdigest()


def exact_paths(admission: Path, managed: Path, combined: Path) -> tuple[Path, Path]:
    target = ROOT / "target"
    require(target.is_dir(), "repository target directory is absent")
    for path, name in ((admission, "s217-native-window"),
                       (managed, "s217-managed-window"),
                       (combined, "s217-combined-report.json")):
        require(path.is_absolute() and path.name == name and
                path.resolve(strict=False) == path.absolute() and
                not path.is_symlink(),
                f"unexpected or linked exact S217 path: {path}")
    direct = (admission.parent == managed.parent == combined.parent == target)
    nested = (admission.parent.parent == target / "s217-native-window" and
              managed.parent.parent == target / "s217-managed-window" and
              admission.parent.name == managed.parent.name and
              admission.parent.name.startswith("attempt-") and
              admission.parent.name[8:].isdigit() and
              len(admission.parent.name[8:]) == 2 and
              combined.parent == managed.parent)
    require(direct or nested, "unexpected or linked exact S217 path layout")
    require(admission != managed and combined not in (admission, managed),
            "S217 scratch paths overlap")
    return (admission.parent / "s217-native-report.json",
            managed.parent / "s217-managed-report.json")


def recovery_binding(journal: Path | None, admission: Path,
                     managed: Path) -> list[str]:
    if journal is None:
        return []
    exact_paths(admission, managed,
                managed.parent / "s217-combined-report.json")
    current_attempt = managed.parent.name
    prior_attempt = journal.parent.parent.parent.name
    native_root = ROOT / "target" / "s217-native-window"
    require(current_attempt.startswith("attempt-") and
            len(current_attempt) == 10 and current_attempt[8:].isdigit() and
            prior_attempt.startswith("attempt-") and
            len(prior_attempt) == 10 and prior_attempt[8:].isdigit() and
            int(prior_attempt[8:]) < int(current_attempt[8:]) and
            journal == (native_root / prior_attempt / "s217-native-window" /
                        "ipv4-tcp-idle" / "product-etw-owner.journal") and
            journal.is_absolute() and journal.is_file(),
            "exact prior-attempt product trace journal is unavailable")
    for path in (journal, *journal.parents):
        require(path.resolve(strict=False) == path.absolute() and
                not path.is_symlink(),
                "exact prior-attempt product trace path is linked")
        if path == ROOT / "target":
            break
    require(RECOVERY_HELPER.is_file() and TRACE_STATUS_HELPER.is_file() and
            TRACE_RECOVERY_MODULE.is_file(),
            "exact product trace recovery helpers are unavailable")
    return ["-RecoveryJournal", str(journal),
            "-ExpectedRecoveryJournal", digest(journal),
            "-ExpectedRecoveryHelper", digest(RECOVERY_HELPER),
            "-ExpectedTraceStatusHelper", digest(TRACE_STATUS_HELPER),
            "-ExpectedTraceRecoveryModule", digest(TRACE_RECOVERY_MODULE)]


def driver_recovery_binding(driver: Path | None, managed: Path) -> list[str]:
    if driver is None:
        return []
    prior_driver_binding(driver, managed)
    return ["-RecoveryDriver", str(driver),
            "-ExpectedRecoveryDriver", digest(driver)]


def prepared(admission: Path, managed: Path, combined: Path) -> dict:
    admission_report, managed_report = exact_paths(admission, managed, combined)
    require(not combined.exists() and not admission_report.exists() and
            not managed_report.exists(),
            "a fresh combined window requires absent compact reports")
    admission_plan = check_admission(admission)
    managed_plan = check_managed(managed)
    require(admission_plan["fragcap_sha256"] ==
            managed_plan["candidate_sha256"],
            "admission and managed gates use different candidate binaries")
    require(admission_plan["adapter"] == managed_plan["adapter"] and
            admission_plan["npcap_version"] == managed_plan["npcap"],
            "admission and managed gates use different adapter/Npcap versions")
    return {"candidate_sha256": admission_plan["fragcap_sha256"],
            "adapter": admission_plan["adapter"],
            "npcap_version": admission_plan["npcap_version"]}


def report_atomic(path: Path, result: dict) -> None:
    require(not path.exists(), "combined report path is occupied")
    temporary = path.with_name(path.name + ".part")
    require(not temporary.exists(), "combined temporary report path is occupied")
    try:
        with temporary.open("x", encoding="utf-8", newline="\n") as output:
            json.dump(result, output, sort_keys=True)
            output.write("\n")
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, path)
    finally:
        if temporary.exists():
            temporary.unlink()


def approved_synthetic_plan(request_path: Path, receipt_path: Path) -> str | None:
    """Report only an exact managed fixture approval the worker completed."""
    if not request_path.is_file() or not receipt_path.is_file():
        return None
    try:
        request = json.loads(request_path.read_text(encoding="utf-8"))
        receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    plan_id = request.get("plan_id") if isinstance(request, dict) else None
    if (isinstance(plan_id, str) and len(plan_id) == 72 and
            plan_id.startswith("plan-v1:") and
            all(char in "0123456789abcdef" for char in plan_id[8:]) and
            isinstance(receipt, dict) and
            receipt.get("authority") == "preauthorized_synthetic_fixture" and
            receipt.get("plan_id") == plan_id):
        return plan_id
    return None


def run_suite(command: list[str], report: Path, scratch: Path,
              timeout_s: int) -> dict:
    started = time.time_ns()
    try:
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   text=True,
                                   creationflags=subprocess.CREATE_NO_WINDOW)
    except OSError as exc:
        return {"verdict": "inconclusive",
                "reason": f"suite could not start: {exc}",
                "scratch_residual": str(scratch) if scratch.exists() else "absent",
                "started_unix_ns": started, "ended_unix_ns": time.time_ns()}
    try:
        stdout, stderr = process.communicate(timeout=timeout_s)
    except subprocess.TimeoutExpired:
        process.terminate()
        try:
            stdout, stderr = process.communicate(timeout=3)
        except subprocess.TimeoutExpired:
            process.kill()
            stdout, stderr = process.communicate(timeout=3)
        return {"verdict": "inconclusive", "reason": "suite watchdog expired",
                "timeout_s": timeout_s, "exit_code": process.returncode,
                "owned_descendants_status": "unverified_after_watchdog",
                "scratch_residual": str(scratch) if scratch.exists() else "absent",
                "stderr_tail": stderr[-600:], "started_unix_ns": started,
                "ended_unix_ns": time.time_ns()}
    if report.is_file():
        try:
            result = json.loads(report.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            result = {"verdict": "inconclusive",
                      "reason": f"suite compact report unreadable: {exc}"}
    else:
        result = {"verdict": "inconclusive",
                  "reason": "suite ended without compact report"}
    result.update({"exit_code": process.returncode,
                   "scratch_residual": str(scratch) if scratch.exists() else "absent",
                   "started_unix_ns": started,
                   "ended_unix_ns": time.time_ns()})
    if process.returncode and "reason" not in result:
        result["reason"] = stderr[-600:] or stdout[-600:]
    return result


def worker(admission: Path, managed: Path, combined: Path,
           expected_self: str, expected_admission: str,
           expected_managed: str, dry_run: bool,
           expect_trace_recovery: bool = False,
           recover_driver: Path | None = None) -> dict:
    expected = ((Path(__file__).resolve(), expected_self),
                (ADMISSION, expected_admission), (MANAGED, expected_managed))
    require(all(digest(path) == sha for path, sha in expected),
            "suite or launcher source changed after hidden launch")
    qualification = prepared(admission, managed, combined)
    if recover_driver is not None:
        prior_driver_binding(recover_driver, managed)
    if dry_run:
        require(not expect_trace_recovery,
                "dry run cannot require a trace recovery effect")
        require(not bool(ctypes.windll.shell32.IsUserAnAdmin()),
                "dry run must remain non-elevated")
        result = {"status": "dry_run_verified", **qualification,
                  "driver_recovery_bound": recover_driver is not None}
        report_atomic(combined, result)
        return result
    require(bool(ctypes.windll.shell32.IsUserAnAdmin()),
            "native suites require one elevated hidden worker")
    recovery_result = managed.parent / "s217-trace-recovery-result.json"
    recovery_record = check_recovery_record(recovery_result,
                                            expect_trace_recovery)
    driver_record = None
    if recover_driver is not None:
        driver_result = managed.parent / "s217-driver-recovery-result.json"
        require(not driver_result.exists(),
                "fresh driver recovery result path is occupied")
        try:
            driver_record = release_owned_driver(recover_driver)
            cleanup_managed_exact(recover_driver.parent)
            report_atomic(driver_result, driver_record)
        except Exception as exc:
            report_atomic(driver_result, {"status": "inconclusive",
                                          "reason": str(exc),
                                          "driver_path": str(recover_driver)})
            raise CombinedError("exact prior driver recovery failed: " +
                                str(exc)) from exc
    admission_report, managed_report = exact_paths(admission, managed, combined)
    python = str(Path(sys.executable).resolve())
    require(Path(python).name.lower() == "python.exe",
            "combined worker must use exact hidden Python")
    first = run_suite([python, "-B", str(ADMISSION), "--phase", "run",
                       "--run-dir", str(admission), "--report-path",
                       str(admission_report)], admission_report,
                      admission, timeout_s=780)
    # Continue within the same UAC window only when the preceding native case
    # proved cleanup. An unverified fixed-name ETW session would make the
    # managed result meaningless and could belong to another process.
    if managed_suite_allowed(first):
        second = run_suite([python, "-B", str(MANAGED), "--phase", "run",
                            "--run-dir", str(managed), "--report",
                            str(managed_report)], managed_report,
                           managed, timeout_s=600)
    else:
        second = {"verdict": "not_run", "reason":
                  "native suite cleanup unverified; managed run withheld",
                  "scratch_residual": str(managed)}
    result = {"schema": "fragcap-s217-combined-v1", **qualification,
              "admission": first, "managed_load": second,
              "verdict": aggregate_verdict(first, second)}
    if recovery_record is not None:
        result["trace_recovery"] = recovery_record
    if driver_record is not None:
        result["driver_recovery"] = driver_record
    report_atomic(combined, result)
    return result


def aggregate_verdict(first: dict, second: dict) -> str:
    if (first.get("verdict") == "native_admission_pass" and
            second.get("verdict") == MANAGED_PASS_VERDICT and
            first.get("exit_code") == second.get("exit_code") == 0 and
            first.get("scratch_residual") ==
            second.get("scratch_residual") == "absent"):
        return "qualified"
    return "inconclusive"


def managed_suite_allowed(first: dict) -> bool:
    if (first.get("verdict") == "native_admission_pass" and
            first.get("exit_code") == 0 and
            first.get("scratch_residual") == "absent"):
        return True
    return (first.get("verdict") == "inconclusive" and
            first.get("cleanup_unverified") is False)


def check_recovery_record(path: Path, required: bool) -> dict | None:
    if not path.is_file():
        require(not required, "required exact trace recovery result is absent")
        return None
    require(required, "unexpected exact trace recovery result is present")
    record = json.loads(path.read_text(encoding="utf-8"))
    require(isinstance(record, dict) and
            record.get("status") in ("recovered", "not_found") and
            record.get("post_status") == "absent" and
            record.get("helper_exit") ==
            record.get("post_helper_exit") == 0,
            "exact trace recovery was not proven before native suites")
    return record


def launch(admission: Path, managed: Path, combined: Path,
           python: Path, dry_run: bool,
           recovery_journal: Path | None = None,
           recover_driver: Path | None = None) -> dict:
    require(os.name == "nt", "hidden native suites require Windows")
    prepared(admission, managed, combined)
    if recovery_journal is not None:
        require(admission.parent != ROOT / "target" and
                managed.parent != ROOT / "target",
                "exact trace recovery requires fresh nested prepared runs")
    # Older invocations passed --pythonw. Use its sibling python.exe instead:
    # the child is hidden by CREATE_NO_WINDOW, while PythonW was refused as a
    # direct UAC target on the field machine.
    if python.name.lower() == "pythonw.exe":
        python = python.with_name("python.exe")
    require(python.is_absolute() and python.is_file() and
            python.name.lower() == "python.exe",
            "exact hidden Python interpreter is unavailable")
    require(PWSH.is_file() and RELAY.is_file(),
            "exact PowerShell 7 elevation relay is unavailable")
    recovery_args = recovery_binding(recovery_journal, admission, managed)
    driver_args = driver_recovery_binding(recover_driver, managed)
    # The managed runner removes its own run directory after readback.
    # Keep recovery evidence beside the compact reports so it survives.
    recovery_result = managed.parent / "s217-trace-recovery-result.json"
    require(not recovery_result.exists() and
            not recovery_result.with_name(recovery_result.name + ".part").exists(),
            "fresh trace recovery result path is occupied")
    driver_result = managed.parent / "s217-driver-recovery-result.json"
    require(not driver_result.exists() and
            not driver_result.with_name(driver_result.name + ".part").exists(),
            "fresh driver recovery result path is occupied")
    nonce = secrets.token_hex(16)
    ready_marker = managed / f"relay-{nonce}.ready"
    go_marker = managed / f"relay-{nonce}.go"
    start_marker = managed / f"relay-{nonce}.started"
    require(not any(path.exists() for path in
                    (ready_marker, go_marker, start_marker)),
            "fresh S217 relay marker path is occupied")
    self_sha = digest(Path(__file__).resolve())
    command = [str(PWSH), "-NoLogo", "-NoProfile", "-NonInteractive",
               "-File", str(RELAY), "-AdmissionRunDir", str(admission),
               "-ManagedRunDir", str(managed), "-CombinedReport", str(combined),
               "-RelayNonce", nonce,
               "-PythonExe", str(python), "-ExpectedRelay", digest(RELAY),
               "-ExpectedSelf", self_sha,
               "-ExpectedAdmission", digest(ADMISSION),
               "-ExpectedManaged", digest(MANAGED), *recovery_args,
               *driver_args]
    if dry_run:
        command.append("-DryRun")
    relay = subprocess.Popen(command, stdin=subprocess.DEVNULL,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                             text=True, creationflags=subprocess.CREATE_NO_WINDOW)
    plan_request = managed / "managed" / "plan-request.json"
    admission_report, _ = exact_paths(admission, managed, combined)
    announced = False
    approval_receipt = plan_request.with_name("plan-approved.json")
    previous_stage = None
    started = time.monotonic()
    last_progress = started
    go_sent = False
    relay_started = False
    try:
        while relay.poll() is None:
            time.sleep(1)
            now = time.monotonic()
            if not go_sent and now - started >= STARTUP_WAIT_S:
                relay.terminate()
                try:
                    relay.communicate(timeout=3)
                except subprocess.TimeoutExpired:
                    relay.kill()
                    relay.communicate(timeout=3)
                raise CombinedError(
                    f"elevation consent unresolved after {STARTUP_WAIT_S} seconds; no "
                    f"worker GO was issued (nonce {nonce}); dismiss any "
                    "remaining UAC prompt before retry")
            if not go_sent and ready_marker.is_file():
                temporary_go = go_marker.with_suffix(".go.part")
                with temporary_go.open("x", encoding="ascii", newline="\n") as output:
                    output.write(self_sha)
                    output.flush()
                    os.fsync(output.fileno())
                os.replace(temporary_go, go_marker)
                go_sent = True
            relay_started = relay_started or start_marker.is_file()
            if not relay_started:
                continue
            if not announced:
                approved_id = approved_synthetic_plan(plan_request,
                                                      approval_receipt)
                if approved_id is not None:
                    print(json.dumps({"status": "exact_plan_approved",
                                      "plan_id": approved_id,
                                      "authority":
                                      "preauthorized_synthetic_fixture"},
                                     sort_keys=True), flush=True)
                    announced = True
            stage = ("managed_load" if any((managed / name).exists()
                     for name in ("ordinary-low", "ordinary-overload",
                                  "managed")) or admission_report.exists()
                     else "admission")
            if recovery_journal is not None and not recovery_result.exists():
                stage = "trace_recovery"
            elif recover_driver is not None and not driver_result.exists():
                stage = "driver_recovery"
            if stage != previous_stage or now - last_progress >= 30:
                print(json.dumps({"status": "worker_running",
                                  "stage": stage,
                                  "elapsed_s": int(now - started)}), flush=True)
                previous_stage = stage
                last_progress = now
        stdout, stderr = relay.communicate()
    finally:
        for marker in (go_marker, ready_marker, start_marker):
            if marker.is_file():
                marker.unlink()
    if not combined.is_file():
        recovery_detail = (recovery_result.read_text(encoding="utf-8")[-600:]
                           if recovery_result.is_file() else "absent")
        raise CombinedError("hidden worker ended without combined report; "
                            f"trace recovery: {recovery_detail}; " +
                            (stderr[-600:] or stdout[-600:]))
    result = json.loads(combined.read_text(encoding="utf-8"))
    if dry_run:
        require(relay.returncode == 0 and
                result.get("status") == "dry_run_verified" and
                admission.is_dir() and managed.is_dir(),
                "no-elevation worker dry run failed its prepared-plan gate")
        combined.unlink()
        return {"status": "dry_run_verified", "worker_exit": 0}
    require(relay.returncode == 0 and result.get("verdict") == "qualified",
            "combined native window incomplete: " + json.dumps(result) +
            " relay stderr: " + stderr[-600:])
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--phase", choices=("launch", "worker",
                                          "worker-dry-run"), default="launch")
    parser.add_argument("--admission-run-dir", type=Path, required=True)
    parser.add_argument("--managed-run-dir", type=Path, required=True)
    parser.add_argument("--combined-report", type=Path, required=True)
    parser.add_argument("--python", "--pythonw", dest="python", type=Path,
                        default=Path(sys.executable).with_name("python.exe"))
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--recovery-journal", type=Path,
                        help="exact previously journaled S217 product trace")
    parser.add_argument("--recover-driver", type=Path,
                        help="certified driver file from an earlier exact managed attempt")
    parser.add_argument("--expected-self")
    parser.add_argument("--expected-admission")
    parser.add_argument("--expected-managed")
    parser.add_argument("--expect-trace-recovery", action="store_true")
    args = parser.parse_args()
    try:
        if args.phase == "launch":
            result = launch(args.admission_run_dir, args.managed_run_dir,
                            args.combined_report, args.python, args.dry_run,
                            args.recovery_journal, args.recover_driver)
        else:
            require(all((args.expected_self, args.expected_admission,
                         args.expected_managed)),
                    "hidden worker source hash contract is absent")
            result = worker(args.admission_run_dir, args.managed_run_dir,
                            args.combined_report, args.expected_self,
                            args.expected_admission, args.expected_managed,
                            args.phase == "worker-dry-run",
                            args.expect_trace_recovery, args.recover_driver)
        print(json.dumps(result, sort_keys=True), flush=True)
        return 0 if result.get("verdict", "qualified") == "qualified" else 1
    except Exception as exc:
        failure = {"verdict": "inconclusive",
                   "reason": f"{type(exc).__name__}: {exc}"}
        if args.phase in ("worker", "worker-dry-run"):
            try:
                exact_paths(args.admission_run_dir, args.managed_run_dir,
                            args.combined_report)
                if not args.combined_report.exists():
                    report_atomic(args.combined_report, failure)
            except Exception as report_error:
                failure["report_error"] = str(report_error)
        print(json.dumps(failure),
              file=sys.stderr, flush=True)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
