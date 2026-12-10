#!/usr/bin/env python3
"""No-elevation contract tests for the one-UAC S217 combined worker."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import launch_s217_combined_window as combined_module
from launch_s217_combined_window import (ADMISSION, MANAGED, PWSH, RELAY,
                                         CombinedError, ROOT, digest,
                                         aggregate_verdict, approved_synthetic_plan,
                                         exact_paths,
                                         check_recovery_record,
                                         managed_suite_allowed,
                                         recovery_binding, driver_recovery_binding,
                                         report_atomic,
                                         run_suite)
from s217_managed_load import PASS_VERDICT


class CombinedWindowTests(unittest.TestCase):
    def test_reports_only_matching_synthetic_approval_receipt(self) -> None:
        plan_id = "plan-v1:" + "a" * 64
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            request = root / "plan-request.json"
            receipt = root / "plan-approved.json"
            self.assertIsNone(approved_synthetic_plan(request, receipt))
            request.write_text(json.dumps({"plan_id": plan_id, "plan": {}}),
                               encoding="utf-8")
            self.assertIsNone(approved_synthetic_plan(request, receipt))
            receipt.write_text(json.dumps({"plan_id": plan_id,
                                           "authority":
                                           "preauthorized_synthetic_fixture"}),
                               encoding="utf-8")
            self.assertEqual(approved_synthetic_plan(request, receipt), plan_id)
            receipt.write_text(json.dumps({"plan_id": "plan-v1:" + "b" * 64,
                                           "authority":
                                           "preauthorized_synthetic_fixture"}),
                               encoding="utf-8")
            self.assertIsNone(approved_synthetic_plan(request, receipt))

    def test_managed_suite_requires_confirmed_native_cleanup(self) -> None:
        passed = {"verdict": "native_admission_pass", "exit_code": 0,
                  "scratch_residual": "absent"}
        self.assertTrue(managed_suite_allowed(passed))
        self.assertTrue(managed_suite_allowed(
            {"verdict": "inconclusive", "cleanup_unverified": False}))
        self.assertFalse(managed_suite_allowed(
            {"verdict": "inconclusive", "cleanup_unverified": True}))
        self.assertFalse(managed_suite_allowed({"verdict": "inconclusive"}))

    def test_real_suite_verdicts_are_accepted_only_after_clean_exit(self) -> None:
        admission = {"verdict": "native_admission_pass", "exit_code": 0,
                     "scratch_residual": "absent"}
        managed = {"verdict": PASS_VERDICT, "exit_code": 0,
                   "scratch_residual": "absent"}
        self.assertEqual(aggregate_verdict(admission, managed), "qualified")
        self.assertEqual(aggregate_verdict(admission,
                         {**managed, "scratch_residual": "present"}),
                         "inconclusive")
        self.assertEqual(aggregate_verdict(admission,
                         {**managed, "verdict": "inconclusive"}),
                         "inconclusive")

    @unittest.skipUnless(os.name == "nt", "Windows relay fixture")
    def test_hidden_powershell_relay_starts_python_child(self) -> None:
        if not PWSH.is_file():
            self.skipTest("exact PowerShell 7 installation unavailable")
        python = Path(sys.executable).with_name("python.exe")
        self.assertTrue(python.is_file())
        target = ROOT / "target"
        with tempfile.TemporaryDirectory() as temp:
            marker = Path(temp) / "hidden child marker.txt"
            nonce = "a" * 32
            ready = Path(temp) / f"relay-{nonce}.ready"
            go = Path(temp) / f"relay-{nonce}.go"
            command = [str(PWSH), "-NoLogo", "-NoProfile", "-NonInteractive",
                       "-File", str(RELAY),
                       "-AdmissionRunDir", str(target / "invalid-admission"),
                       "-ManagedRunDir", temp,
                       "-CombinedReport", str(target / "invalid-report.json"),
                       "-RelayNonce", nonce,
                       "-PythonExe", str(python),
                       "-ExpectedRelay", digest(RELAY),
                       "-ExpectedSelf", digest(RELAY.with_name(
                           "launch_s217_combined_window.py")),
                       "-ExpectedAdmission", digest(ADMISSION),
                       "-ExpectedManaged", digest(MANAGED), "-DryRun",
                       "-ProbePath", str(marker)]
            process = subprocess.Popen(command, stdin=subprocess.DEVNULL,
                                       stdout=subprocess.PIPE,
                                       stderr=subprocess.PIPE, text=True,
                                       creationflags=subprocess.CREATE_NO_WINDOW)
            try:
                deadline = time.monotonic() + 8
                while not ready.is_file() and time.monotonic() < deadline:
                    self.assertIsNone(process.poll(), "relay exited before ready")
                    time.sleep(0.05)
                self.assertTrue(ready.is_file(), "hidden relay did not arm")
                temporary_go = go.with_suffix(".go.part")
                temporary_go.write_text(digest(RELAY.with_name(
                    "launch_s217_combined_window.py")), encoding="ascii")
                os.replace(temporary_go, go)
                stdout, stderr = process.communicate(timeout=8)
            finally:
                if process.poll() is None:
                    process.kill()
                    process.communicate(timeout=3)
            result = process.returncode
            self.assertEqual(result, 1, stdout + stderr)
            self.assertEqual(marker.read_text(encoding="utf-8"),
                             "child-started")
            self.assertFalse((target / "invalid-report.json").exists())

            # A late UAC approval cannot start Python after the waiting
            # launcher has withheld its nonce-scoped GO token.
            marker.unlink()
            second_nonce = "b" * 32
            command[command.index(nonce)] = second_nonce
            command += ["-GateTimeoutSeconds", "1"]
            timed_out = subprocess.run(command, stdin=subprocess.DEVNULL,
                                       capture_output=True, text=True,
                                       timeout=8,
                                       creationflags=subprocess.CREATE_NO_WINDOW)
            self.assertEqual(timed_out.returncode, 1)
            self.assertFalse(marker.exists())
            self.assertFalse((Path(temp) /
                              f"relay-{second_nonce}.ready").exists())

    def test_exact_approved_sibling_names(self) -> None:
        target = ROOT / "target"
        self.assertEqual(exact_paths(target / "s217-native-window",
                                     target / "s217-managed-window",
                                     target / "s217-combined-report.json"),
                         (target / "s217-native-report.json",
                          target / "s217-managed-report.json"))
        with self.assertRaisesRegex(CombinedError, "unexpected or linked"):
            exact_paths(target / "unrelated", target / "s217-managed-window",
                        target / "s217-combined-report.json")

    def test_exact_nested_attempt_stays_inside_both_approved_roots(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            target = root / "target"
            target.mkdir()
            admission = (target / "s217-native-window" / "attempt-02" /
                         "s217-native-window")
            managed = (target / "s217-managed-window" / "attempt-02" /
                       "s217-managed-window")
            combined = managed.parent / "s217-combined-report.json"
            with patch.object(combined_module, "ROOT", root):
                self.assertEqual(exact_paths(admission, managed, combined),
                                 (admission.parent / "s217-native-report.json",
                                  managed.parent / "s217-managed-report.json"))
                with self.assertRaisesRegex(CombinedError, "layout"):
                    exact_paths(admission, managed.parent.parent / "attempt-03" /
                                "s217-managed-window", combined)
                with self.assertRaisesRegex(CombinedError, "layout"):
                    exact_paths(admission, managed,
                                target / "s217-combined-report.json")
                with self.assertRaisesRegex(CombinedError, "layout"):
                    exact_paths(admission.parent.parent / "attempt-2" /
                                "s217-native-window", managed, combined)

    def test_recovery_binding_requires_exact_read_only_journal(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            target = root / "target"
            journal = (target / "s217-native-window" / "attempt-11" /
                       "s217-native-window" / "ipv4-tcp-idle" /
                       "product-etw-owner.journal")
            journal.parent.mkdir(parents=True)
            admission = (target / "s217-native-window" / "attempt-12" /
                         "s217-native-window")
            managed = (target / "s217-managed-window" / "attempt-12" /
                       "s217-managed-window")
            helper = root / "recover.ps1"
            status = root / "status.ps1"
            module = root / "orphan.psm1"
            for path in (journal, helper, status, module):
                path.write_bytes(b"fixture")
            with (patch.object(combined_module, "ROOT", root),
                  patch.object(combined_module, "RECOVERY_HELPER", helper),
                  patch.object(combined_module, "TRACE_STATUS_HELPER", status),
                  patch.object(combined_module, "TRACE_RECOVERY_MODULE", module)):
                args = recovery_binding(journal, admission, managed)
                self.assertIn("-RecoveryJournal", args)
                self.assertIn(digest(journal), args)
                self.assertIn(digest(module), args)
                with self.assertRaisesRegex(CombinedError, "prior-attempt"):
                    recovery_binding(root / "other.journal", admission, managed)
                with self.assertRaisesRegex(CombinedError, "layout"):
                    recovery_binding(journal, admission,
                                     target / "s217-managed-window" /
                                     "attempt-11" / "s217-managed-window")
                with self.assertRaisesRegex(CombinedError, "layout"):
                    recovery_binding(journal, admission,
                                     target / "s217-managed-window" /
                                     "attempt-13" / "s217-managed-window")
                later = (target / "s217-native-window" / "attempt-13" /
                         "s217-native-window" / "ipv4-tcp-idle" /
                         "product-etw-owner.journal")
                later.parent.mkdir(parents=True)
                later.write_bytes(b"fixture")
                with self.assertRaisesRegex(CombinedError, "prior-attempt"):
                    recovery_binding(later, admission, managed)

    def test_driver_recovery_binding_rejects_wrong_or_newer_scratch(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            prior = (root / "target" / "s217-managed-window" /
                     "attempt-16" / "s217-managed-window" /
                     "WinDivert64.sys")
            prior.parent.mkdir(parents=True)
            prior.write_bytes(b"fixture")
            current = (root / "target" / "s217-managed-window" /
                       "attempt-17" / "s217-managed-window")
            with (patch.object(combined_module, "ROOT", root),
                  patch.object(combined_module,
                               "prior_driver_binding") as binding):
                args = driver_recovery_binding(prior, current)
                binding.assert_called_once_with(prior, current)
                self.assertEqual(args, ["-RecoveryDriver", str(prior),
                                        "-ExpectedRecoveryDriver",
                                        digest(prior)])
            self.assertEqual(driver_recovery_binding(None, current), [])

    def test_driver_recovery_dry_run_binds_without_service_effect(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            base = Path(temp)
            managed = base / "s217-managed-window"
            managed.mkdir()
            combined = base / "s217-combined-report.json"
            previous = base / "previous" / "WinDivert64.sys"
            with (patch.object(combined_module, "prepared",
                               return_value={"candidate_sha256": "fixture"}),
                  patch.object(combined_module,
                               "prior_driver_binding") as binding,
                  patch.object(combined_module, "release_owned_driver") as release,
                  patch.object(combined_module, "run_suite") as suite,
                  patch.object(combined_module.ctypes, "windll",
                               create=True) as api):
                api.shell32.IsUserAnAdmin.return_value = False
                result = combined_module.worker(
                    base / "s217-native-window", managed, combined,
                    digest(Path(combined_module.__file__)),
                    digest(ADMISSION), digest(MANAGED), True,
                    recover_driver=previous)
            self.assertEqual(result["status"], "dry_run_verified")
            self.assertTrue(result["driver_recovery_bound"])
            binding.assert_called_once_with(previous, managed)
            release.assert_not_called()
            suite.assert_not_called()

    def test_required_recovery_sidecar_cannot_disappear_before_suites(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "s217-trace-recovery-result.json"
            with self.assertRaisesRegex(CombinedError, "required exact trace"):
                check_recovery_record(path, required=True)
            self.assertIsNone(check_recovery_record(path, required=False))
            path.write_text(json.dumps({"status": "recovered",
                                        "helper_exit": 0,
                                        "post_status": "present",
                                        "post_helper_exit": 0}),
                            encoding="utf-8")
            with self.assertRaisesRegex(CombinedError, "not proven"):
                check_recovery_record(path, required=True)
            with self.assertRaisesRegex(CombinedError, "unexpected"):
                check_recovery_record(path, required=False)
            path.write_text(json.dumps({"status": "recovered",
                                        "helper_exit": 0,
                                        "post_status": "absent",
                                        "post_helper_exit": 0}),
                            encoding="utf-8")
            self.assertEqual(check_recovery_record(path, required=True)
                             ["post_status"], "absent")

    @unittest.skipUnless(os.name == "nt", "Windows relay fixture")
    def test_recovery_refusal_stops_before_hidden_python(self) -> None:
        if not PWSH.is_file():
            self.skipTest("exact PowerShell 7 installation unavailable")
        python = Path(sys.executable).with_name("python.exe")
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            managed = root / "s217-managed-window"
            managed.mkdir()
            marker = root / "child.txt"
            nonce = "c" * 32
            ready = managed / f"relay-{nonce}.ready"
            go = managed / f"relay-{nonce}.go"
            command = [str(PWSH), "-NoLogo", "-NoProfile", "-NonInteractive",
                       "-File", str(RELAY),
                       "-AdmissionRunDir", str(ROOT / "target" / "unused"),
                       "-ManagedRunDir", str(managed),
                       "-CombinedReport", str(ROOT / "target" / "unused.json"),
                       "-RelayNonce", nonce, "-PythonExe", str(python),
                       "-ExpectedRelay", digest(RELAY),
                       "-ExpectedSelf", digest(Path(combined_module.__file__)),
                       "-ExpectedAdmission", digest(ADMISSION),
                       "-ExpectedManaged", digest(MANAGED),
                       "-DryRun", "-ProbePath", str(marker),
                       "-ProbeRecoveryJson",
                       '{"status":"refused","reason":"fixture_mismatch"}']
            process = subprocess.Popen(command, stdin=subprocess.DEVNULL,
                                       stdout=subprocess.PIPE,
                                       stderr=subprocess.PIPE, text=True,
                                       creationflags=subprocess.CREATE_NO_WINDOW)
            try:
                deadline = time.monotonic() + 8
                while not ready.is_file() and time.monotonic() < deadline:
                    self.assertIsNone(process.poll(), "relay exited before ready")
                    time.sleep(0.05)
                self.assertTrue(ready.is_file())
                go.write_text(digest(Path(combined_module.__file__)), encoding="ascii")
                stdout, stderr = process.communicate(timeout=8)
            finally:
                if process.poll() is None:
                    process.kill()
                    process.communicate(timeout=3)
            self.assertEqual(process.returncode, 1, stdout + stderr)
            self.assertFalse(marker.exists())
            result = json.loads((root / "s217-trace-recovery-result.json").read_text())
            self.assertEqual(result["status"], "refused")
            self.assertEqual(result["reason"], "fixture_mismatch")

    def test_atomic_combined_report_refuses_overwrite(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "combined.json"
            report_atomic(path, {"verdict": "inconclusive"})
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")),
                             {"verdict": "inconclusive"})
            self.assertFalse(path.with_name(path.name + ".part").exists())
            with self.assertRaisesRegex(CombinedError, "occupied"):
                report_atomic(path, {"verdict": "qualified"})

    def test_one_suite_failure_is_a_typed_result(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            scratch = root / "owned"
            scratch.mkdir()
            report = root / "suite.json"
            result = run_suite([sys.executable, "-B", "-c",
                                "raise SystemExit(3)"], report,
                               scratch, timeout_s=5)
            self.assertEqual(result["verdict"], "inconclusive")
            self.assertEqual(result["exit_code"], 3)
            self.assertEqual(result["scratch_residual"], str(scratch))


if __name__ == "__main__":
    unittest.main()
