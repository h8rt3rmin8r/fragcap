#!/usr/bin/env python3
"""No-elevation gates for the S217 managed-load worker and exact-plan relay."""
from __future__ import annotations

import io
import base64
import json
import os
import queue
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import s217_managed_load as fixture
import s217_npcap_witness as witness


class PlanRelayTests(unittest.TestCase):
    def synthetic_event(self, directory: Path, peer: str) -> tuple[dict, dict, Path]:
        target = directory / "s217-load-target.exe"
        case_dir = directory / "managed"
        plan = {
            "schema": 1, "session_id": "synthetic", "mode": "capture",
            "target": {
                "anchor": None, "name": "S217 load fixture", "row_id": 1,
                "stable_id": 123,
                "handle": "s217_load_fixture", "launch_case": "direct-exe-cold",
                "launch_entries": [{"executable": "s217-load-target.exe",
                                    "role": "client"}],
                "install_root": str(directory),
                "inspection": {"effective_scope": "exact-game",
                               "middleware_handling": "blind-relay",
                               "policy_id": "exact-game-v2",
                               "recommendation_source": "default",
                               "requested_scope": "auto"},
                "resolved_launch": {"managed_launch": {"kind": "direct",
                                 "root": {"executable": str(target),
                                          "working_directory": str(directory),
                                          "arguments": []}},
                                    "profile": {"fidelity": "authored",
                                                "game": {"app_id": None,
                                                         "id": "capture",
                                                         "name": "ad hoc capture",
                                                         "platform": None},
                                                "stages": [{
                                        "lifecycle": "session",
                                        "match": {"cmdline_contains": None,
                                                  "descends_from": None,
                                                  "exe": "s217-load-target.exe",
                                                  "path_contains": None,
                                                  "path_regex": None},
                                        "role": "target", "terminal": True}]},
                                    "shutdown_scope": [str(target)]}},
            "launch": {"observed_case": "direct-exe-cold",
                       "declared_case": None, "direct_alternate": None,
                       "additional_shutdown_class": "same-account, same-session, canonical-path and generation-proven descendants of the exact created root; incomplete proof receives no control and blocks release",
                       "grace_seconds": 60,
                       "force_by_seconds": 90, "release_ceiling_seconds": 120,
                       "process_control": "automatic graceful close and bounded force for exact receipt-backed causal descendants, including undeclared helpers, after observation",
                       "unsaved_progress": "automatic close or force may discard unsaved application progress",
                       "shutdown_scope": [str(target)]},
            "capture": {"interfaces": [r"\Device\NPF_Loopback"],
                        "scope": "exact-game", "payload_retention": True,
                        "max_bytes": None, "max_packets": None,
                        "pending_packet_bytes_ceiling": 33_553_920,
                        "window": "launch inception through verified route-owner release or finite release deadline"},
            "proxy": {"address_family": "ipv4", "backend": "fragcap-native",
                      "backend_version": "0.11.2",
                      "route_identity": "direct-socket-v1",
                      "routing_scope": "native",
                      "listener": "exact loopback address; concrete ephemeral port selected after authorization",
                      "dns_policy": "match requested authority before resolution and check every answer",
                      "exact_upstream_grants": [peer],
                      "environment_effects": [], "environment_variables": [],
                      "system_proxy_change": False,
                      "normalized_bypass_rules": [],
                      "direct_socket": {"final_role": "client",
                                        "administrator_required": True,
                                        "target_id": 1, "max_flows": 256,
                                        "max_packets": 4096,
                                        "candidate_wait_ms": 40,
                                        "selected_retirement_grace_ms": 100,
                                        "component_identity": "certified WinDivert 2.2.2-A x64 exact SHA-256 set",
                                        "component_version": "WinDivert-2.2.2-A-x64",
                                        "tcp": True, "udp": True},
                      "fallback": {"packet_capture_allowed": False,
                                   "game_scope_retry_allowed": False,
                                   "maximum_game_scope_successors": 0},
                      "inspection": {"effective_scope": "exact-game",
                                     "middleware_handling": "blind-relay",
                                     "policy_id": "exact-game-v2",
                                     "recommendation_source": "default",
                                     "requested_scope": "auto",
                                     "unresolved_owner_handling": "blind-relay"}},
            "trust": {"action": "use retained installation CA; no session trust mutation",
                      "store": "LocalMachine/Root",
                      "certificate_fingerprint_sha256": "synthetic",
                      "certificate_thumbprint_sha1": "synthetic",
                      "not_before": "synthetic", "not_after": "synthetic"},
            "artifacts": {"bundle": str(case_dir / "bundle"),
                          "capture": str(case_dir / "bundle" / "capture.fcapng"),
                          "application_jsonl": str(case_dir / "bundle" / "application.jsonl"),
                          "key_log": None, "client_private_key": None,
                          "client_certificate": None, "har": None,
                          "client_identity_ownership": "none",
                          "maintenance_boundary": "after authorized effectful session finalization, excluding this returned bundle",
                          "output_access": "verify actual recipient enumeration and reads after final reconciliation",
                          "output_recipient_sid": "S-1-5-21-synthetic",
                          "preserve_empty_container": True,
                          "retention": "retain-until-explicit-cleanup",
                          "retention_limits": None,
                          "sensitivity": "bundle may contain plaintext application traffic and credentials",
                          "output_recipient_proof": "session-shell"},
            "cleanup": list(fixture.SYNTHETIC_CLEANUP),
            "deadlines_milliseconds": {
                "capture_prepare_allowance": 30_000,
                "capture_return_allowance": 5_000,
                "cleanup": 15_000, "launch": 10_000,
                "observation": 8_000,
                "route_owner_release": 120_000, "shutdown": 10_000},
            "requested_deadlines_milliseconds": {"launch": 10_000,
                                                  "observation": 8_000},
            "phase_budget": dict(fixture.SYNTHETIC_PHASE_BUDGET),
            "facts": {"authority": "append-only directly observed compatibility facts",
                      "possible_protocol": None, "target_stable_id": 123},
            "refusal_boundaries": [
                "target or launch authority drift",
                "listener reservation or routing collision",
                "compatibility prerequisite failure",
                "certificate trust mismatch",
                "capture preparation failure"],
            "versions": {"fragcap": "0.11.2", "proxy": "0.11.2"}}
        event = {"plan_id": "plan-v1:" + "a" * 64, "plan": plan}
        prepared = {"product": str(directory / "fragcap.exe"),
                    "target": str(target),
                    "adapter": r"\Device\NPF_Loopback"}
        return event, prepared, case_dir

    def test_owner_approved_synthetic_plan_submits_only_exact_id(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            event, prepared, case_dir = self.synthetic_event(
                directory, "127.0.0.1:65000")
            request, approval = directory / "request.json", directory / "approved.txt"
            output = io.BytesIO()
            self.assertEqual(fixture.relay_exact_plan(
                event, approval, request, output,
                synthetic=(prepared, "127.0.0.1:65000", case_dir)),
                event["plan_id"])
            self.assertEqual(output.getvalue(), (event["plan_id"] + "\n").encode())
            self.assertFalse(approval.exists())
            self.assertFalse(approval.with_name(approval.name + ".part").exists())
            self.assertEqual(json.loads(request.read_text())["plan_id"],
                             event["plan_id"])
            fixture.record_synthetic_approval(directory, event["plan_id"])
            self.assertEqual(json.loads((directory / "plan-approved.json")
                                        .read_text(encoding="utf-8")),
                             {"plan_id": event["plan_id"],
                              "authority": "preauthorized_synthetic_fixture"})
            self.assertFalse((directory / "plan-approved.json.part").exists())

    def test_changed_synthetic_effects_refuse_before_approval_or_request(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            event, prepared, case_dir = self.synthetic_event(
                directory, "127.0.0.1:65000")
            for section, field, changed in (
                    ("proxy", "exact_upstream_grants", ["127.0.0.1:65001"]),
                    ("proxy", "system_proxy_change", True),
                    ("artifacts", "bundle", str(directory / "outside")),
                    ("trust", "action", "install new trust"),
                    ("capture", "interfaces", [r"\Device\NPF_Other"])):
                with self.subTest(section=section, field=field):
                    original = event["plan"][section][field]
                    event["plan"][section][field] = changed
                    output = io.BytesIO()
                    request, approval = (directory / "request.json",
                                         directory / "approved.txt")
                    with self.assertRaises(fixture.LoadError):
                        fixture.relay_exact_plan(
                            event, approval, request, output,
                            synthetic=(prepared, "127.0.0.1:65000", case_dir))
                    self.assertEqual(output.getvalue(), b"")
                    self.assertFalse(request.exists())
                    self.assertFalse(approval.exists())
                    event["plan"][section][field] = original
            for section, original, changed in (
                    ("cleanup", list(event["plan"]["cleanup"]),
                     ["stop an unrelated process"] + event["plan"]["cleanup"][1:]),
                    ("phase_budget", dict(event["plan"]["phase_budget"]),
                     dict(event["plan"]["phase_budget"],
                          total_attempt_ceiling_ms=2_000_000))):
                with self.subTest(section=section):
                    event["plan"][section] = changed
                    output = io.BytesIO()
                    with self.assertRaises(fixture.LoadError):
                        fixture.relay_exact_plan(
                            event, directory / "approved.txt",
                            directory / "request.json", output,
                            synthetic=(prepared, "127.0.0.1:65000", case_dir))
                    self.assertEqual(output.getvalue(), b"")
                    self.assertFalse((directory / "request.json").exists())
                    self.assertFalse((directory / "approved.txt").exists())
                    event["plan"][section] = original

    def test_fast_exit_drains_armed_event_before_reporting_failure(self):
        child = subprocess.Popen(
            [sys.executable, "-B", "-c",
             "import json,sys; print(json.dumps({'event':'session.armed'}), "
             "file=sys.stderr, flush=True)"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE, text=True,
            creationflags=fixture.CREATE_NO_WINDOW)
        events: queue.Queue = queue.Queue()
        lines = []
        raw = []
        reader = threading.Thread(target=fixture.event_reader,
                                  args=(child.stderr, events, lines, raw))
        reader.start()
        try:
            child.wait(timeout=3)
            reader.join(3)
            self.assertEqual(fixture.wait_event(
                events, "session.armed", child, 1, lines=lines,
                non_json_tail=raw)["event"], "session.armed")
        finally:
            fixture.stop_owned(child)
            reader.join(3)
            child.stderr.close()

    def test_early_exit_preserves_bounded_cli_error_without_plan_body(self):
        child = subprocess.Popen(
            [sys.executable, "-B", "-c",
             "import json,sys; print('synthetic startup failure', "
             "file=sys.stderr, flush=True); "
             "print(json.dumps({'event':'deep_capture.authorization_plan', "
             "'plan':{'secret':'never-retain-this'}, 'plan_id':'secret'}), "
             "file=sys.stderr, flush=True); "
             "print(json.dumps({'event':'error', 'message':'route refused'}), "
             "file=sys.stderr, flush=True); raise SystemExit(2)"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE, text=True,
            creationflags=fixture.CREATE_NO_WINDOW)
        events: queue.Queue = queue.Queue()
        lines = []
        raw = []
        reader = threading.Thread(target=fixture.event_reader,
                                  args=(child.stderr, events, lines, raw))
        reader.start()
        try:
            child.wait(timeout=3)
            reader.join(3)
            with self.assertRaises(fixture.LoadError) as raised:
                fixture.wait_event(events, "deep_capture.launch", child, 1,
                                   lines=lines, non_json_tail=raw)
            message = str(raised.exception)
            self.assertIn("route refused", message)
            self.assertIn("synthetic startup failure", message)
            self.assertNotIn("never-retain-this", message)
            self.assertLessEqual(len(message), fixture.CLI_TAIL_CHARS + 100)
        finally:
            fixture.stop_owned(child)
            reader.join(3)
            child.stderr.close()

    def test_real_hidden_fake_child_receives_only_operator_approved_line(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            plan_id = "plan-v1:" + "c" * 64
            child_code = (
                "import json,os,sys\n"
                "print(json.dumps({'event':'deep_capture.authorization_plan',"
                "'plan_id':sys.argv[1],'plan':{'schema':1}}),"
                "file=sys.stderr,flush=True)\n"
                "answer=bytearray()\n"
                "while not answer.endswith(b'\\n'):\n"
                "    chunk=os.read(0,1)\n"
                "    if not chunk: break\n"
                "    answer.extend(chunk)\n"
                "print(json.dumps({'event':'answer',"
                "'answer_hex':answer.hex()}),file=sys.stderr,flush=True)\n"
            )
            process = subprocess.Popen([sys.executable, "-c", child_code,
                                        plan_id], stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE,
                                       stderr=subprocess.PIPE, text=True,
                                       creationflags=fixture.CREATE_NO_WINDOW)
            events: queue.Queue = queue.Queue()
            lines = []
            reader = threading.Thread(target=fixture.event_reader,
                                      args=(process.stderr, events, lines))
            reader.start()
            request = directory / "request.json"
            approval = directory / "approval.txt"

            def operator():
                while not request.is_file():
                    time.sleep(0.005)
                approval.write_bytes((plan_id + "\n").encode("ascii"))

            thread = threading.Thread(target=operator)
            thread.start()
            try:
                event = fixture.wait_event(events,
                                           "deep_capture.authorization_plan",
                                           process, 3)
                fixture.relay_exact_plan(event, approval, request,
                                         process.stdin.buffer, timeout=3)
                answer = fixture.wait_event(events, "answer", process, 3)
                self.assertEqual(answer["answer_hex"],
                                 (plan_id + "\n").encode("ascii").hex())
                self.assertFalse(answer["answer_hex"].endswith("0d0a"))
                process.wait(timeout=3)
                self.assertEqual(process.returncode, 0)
            finally:
                fixture.stop_owned(process)
                thread.join(2)
                reader.join(2)
                process.stdin.close()
                process.stdout.close()
                process.stderr.close()

    def test_exact_operator_answer_is_the_only_submitted_value(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            request = directory / "request.json"
            approval = directory / "approval.txt"
            plan_id = "plan-v1:" + "a" * 64
            event = {"plan_id": plan_id, "plan": {"schema": 1}}
            output = io.BytesIO()

            def operator():
                deadline = time.monotonic() + 2
                while not request.is_file() and time.monotonic() < deadline:
                    time.sleep(0.005)
                self.assertTrue(request.is_file())
                self.assertEqual(json.loads(request.read_text())["plan_id"], plan_id)
                approval.write_text(plan_id + "\n", encoding="ascii")

            thread = threading.Thread(target=operator)
            thread.start()
            self.assertEqual(fixture.relay_exact_plan(event, approval, request,
                                                       output, timeout=2), plan_id)
            thread.join(2)
            self.assertEqual(output.getvalue(),
                             (plan_id + "\n").encode("ascii"))
            self.assertFalse(approval.exists())

    def test_wrong_id_never_reaches_product_stdin(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            request = directory / "request.json"
            approval = directory / "approval.txt"
            plan_id = "plan-v1:" + "a" * 64
            output = io.BytesIO()

            def wrong_operator():
                while not request.is_file():
                    time.sleep(0.005)
                approval.write_text("plan-v1:" + "b" * 64 + "\n",
                                    encoding="ascii")

            thread = threading.Thread(target=wrong_operator)
            thread.start()
            with self.assertRaisesRegex(fixture.LoadError, "did not match"):
                fixture.relay_exact_plan({"plan_id": plan_id, "plan": {}},
                                         approval, request, output, timeout=2)
            thread.join(2)
            self.assertEqual(output.getvalue(), b"")

    def test_missing_answer_times_out_with_no_stdin_write(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            output = io.BytesIO()
            with self.assertRaisesRegex(fixture.LoadError, "not approved"):
                fixture.relay_exact_plan(
                    {"plan_id": "plan-v1:" + "a" * 64, "plan": {}},
                    directory / "approval.txt", directory / "request.json",
                    output, timeout=0.05)
            self.assertEqual(output.getvalue(), b"")

    def test_incomplete_plan_refuses_before_request_file(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            with self.assertRaisesRegex(fixture.LoadError, "complete exact"):
                fixture.relay_exact_plan({"plan_id": "plan-v1:a"},
                                         directory / "approval.txt",
                                         directory / "request.json",
                                         io.BytesIO(), timeout=0.05)
            self.assertFalse((directory / "request.json").exists())


class OwnedCleanupTests(unittest.TestCase):
    def test_passed_cases_survive_driver_file_cleanup_failure_without_false_pass(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "s217-managed-window"
            directory.mkdir()
            with (mock.patch.object(fixture, "check_prepared", return_value={}),
                  mock.patch.object(fixture.ctypes, "windll", create=True) as api,
                  mock.patch.object(fixture, "pre_effect_probe",
                                    return_value={"authorization_closed": True}),
                  mock.patch.object(fixture, "case",
                                    side_effect=lambda _plan, _dir, kind, *_args:
                                        {"case": kind}),
                  mock.patch.object(fixture, "classify_case_status",
                                    return_value="passed"),
                  mock.patch.object(fixture, "native_gate_pass",
                                    return_value=True),
                  mock.patch.object(fixture, "release_owned_driver",
                                    return_value={"status": "released"}),
                  mock.patch.object(fixture, "cleanup_exact",
                                    side_effect=PermissionError("driver in use"))):
                api.shell32.IsUserAnAdmin.return_value = True
                result = fixture.run_window(directory)
            self.assertEqual(result["verdict"], "inconclusive")
            self.assertEqual(result["case_count"], 3)
            self.assertTrue(result["cleanup_unverified"])
            self.assertIn("driver in use", result["reason"])
            checkpoint = directory.parent / "s217-managed-precleanup.json"
            saved = json.loads(checkpoint.read_text(encoding="utf-8"))
            self.assertEqual(saved["verdict"], "pending_cleanup")
            self.assertEqual(saved["case_count"], 3)
            self.assertEqual(len(saved["cases"]), 3)

    def test_driver_cleanup_refusal_keeps_case_results_and_file(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "s217-managed-window"
            directory.mkdir()
            with (mock.patch.object(fixture, "check_prepared", return_value={}),
                  mock.patch.object(fixture.ctypes, "windll", create=True) as api,
                  mock.patch.object(fixture, "pre_effect_probe", return_value={}),
                  mock.patch.object(fixture, "case",
                                    side_effect=lambda _plan, _dir, kind, *_args:
                                        {"case": kind}),
                  mock.patch.object(fixture, "classify_case_status",
                                    return_value="passed"),
                  mock.patch.object(fixture, "native_gate_pass",
                                    return_value=True),
                  mock.patch.object(fixture, "release_owned_driver",
                                    side_effect=fixture.LoadError(
                                        "service path mismatch"))):
                api.shell32.IsUserAnAdmin.return_value = True
                result = fixture.run_window(directory)
            self.assertEqual(result["verdict"], "inconclusive")
            self.assertEqual(result["case_count"], 3)
            self.assertTrue(result["cleanup_unverified"])
            self.assertTrue(directory.exists())
            self.assertIn("service path mismatch", result["reason"])

    @unittest.skipUnless(os.name == "nt", "Windows driver cleanup contract")
    def test_driver_release_requires_matching_image_before_service_effect(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            driver = (root / "target" / "s217-managed-window" /
                      "attempt-16" / "s217-managed-window" /
                      "WinDivert64.sys")
            driver.parent.mkdir(parents=True)
            driver.write_bytes(b"certified fixture")
            later = (root / "target" / "s217-managed-window" /
                     "attempt-17" / "s217-managed-window")
            with (mock.patch.object(fixture, "ROOT", root),
                  mock.patch.object(fixture, "digest",
                                    return_value=fixture.HASHES[
                                        "WinDivert64.sys"]),
                  mock.patch.object(fixture.ctypes, "windll", create=True) as api,
                  mock.patch.object(fixture, "_service_state",
                                    return_value="running"),
                  mock.patch.object(fixture, "_service_image",
                                    return_value=str(root / "unrelated.sys")),
                  mock.patch.object(fixture, "_windows_command") as command):
                api.shell32.IsUserAnAdmin.return_value = True
                self.assertEqual(fixture.prior_driver_binding(driver, later),
                                 driver)
                with self.assertRaisesRegex(fixture.LoadError, "ImagePath"):
                    fixture.release_owned_driver(driver)
                command.assert_not_called()

    def test_prior_driver_binding_refuses_same_or_newer_attempt(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            driver = (root / "target" / "s217-managed-window" /
                      "attempt-16" / "s217-managed-window" /
                      "WinDivert64.sys")
            driver.parent.mkdir(parents=True)
            driver.write_bytes(b"certified fixture")
            with (mock.patch.object(fixture, "ROOT", root),
                  mock.patch.object(fixture, "digest",
                                    return_value=fixture.HASHES[
                                        "WinDivert64.sys"])):
                older = (root / "target" / "s217-managed-window" /
                         "attempt-15" / "s217-managed-window")
                same = driver.parent
                newer = (root / "target" / "s217-managed-window" /
                         "attempt-17" / "s217-managed-window")
                with self.assertRaisesRegex(fixture.LoadError,
                                            "earlier exact managed"):
                    fixture.prior_driver_binding(driver, older)
                with self.assertRaisesRegex(fixture.LoadError,
                                            "earlier exact managed"):
                    fixture.prior_driver_binding(driver, same)
                self.assertEqual(fixture.prior_driver_binding(driver, newer),
                                 driver)

    @unittest.skipUnless(os.name == "nt", "Windows driver cleanup contract")
    def test_driver_release_refuses_active_fixture_before_service_effect(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            driver = (root / "target" / "s217-managed-window" /
                      "attempt-16" / "s217-managed-window" /
                      "WinDivert64.sys")
            driver.parent.mkdir(parents=True)
            driver.write_bytes(b"certified fixture")
            with (mock.patch.object(fixture, "ROOT", root),
                  mock.patch.object(fixture, "digest",
                                    return_value=fixture.HASHES[
                                        "WinDivert64.sys"]),
                  mock.patch.object(fixture.ctypes, "windll", create=True) as api,
                  mock.patch.object(fixture, "_service_state",
                                    return_value="running"),
                  mock.patch.object(fixture, "_service_image",
                                    return_value=str(driver)),
                  mock.patch.object(fixture, "_no_windivert_users",
                                    side_effect=fixture.LoadError(
                                        "fixture still running")),
                  mock.patch.object(fixture, "_windows_command") as command):
                api.shell32.IsUserAnAdmin.return_value = True
                with self.assertRaisesRegex(fixture.LoadError,
                                            "fixture still running"):
                    fixture.release_owned_driver(driver)
                command.assert_not_called()

    @unittest.skipUnless(os.name == "nt", "Windows driver cleanup contract")
    def test_driver_release_stops_deletes_and_proves_file_unlocked(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            driver = (root / "target" / "s217-managed-window" /
                      "attempt-16" / "s217-managed-window" /
                      "WinDivert64.sys")
            driver.parent.mkdir(parents=True)
            driver.write_bytes(b"certified fixture")
            with (mock.patch.object(fixture, "ROOT", root),
                  mock.patch.object(fixture, "digest",
                                    return_value=fixture.HASHES[
                                        "WinDivert64.sys"]),
                  mock.patch.object(fixture.ctypes, "windll", create=True) as api,
                  mock.patch.object(fixture, "_service_state",
                                    side_effect=["running", "running",
                                                 "stopped", "stopped",
                                                 "stopped", "absent"]),
                  mock.patch.object(fixture, "_service_image",
                                    side_effect=[str(driver), str(driver),
                                                 str(driver), None]),
                  mock.patch.object(fixture, "_no_windivert_users"),
                  mock.patch.object(fixture, "_exclusive_driver_file",
                                    return_value=True),
                  mock.patch.object(fixture, "_windows_command",
                                    return_value=subprocess.CompletedProcess(
                                        [], 0, "", "")) as command):
                api.shell32.IsUserAnAdmin.return_value = True
                result = fixture.release_owned_driver(driver)
            self.assertEqual(result["status"], "released")
            self.assertEqual(command.call_count, 2)
            self.assertEqual(command.call_args_list[0].args[0][-2:],
                             ["stop", "WinDivert"])
            self.assertEqual(command.call_args_list[1].args[0][-2:],
                             ["delete", "WinDivert"])

    @unittest.skipUnless(os.name == "nt", "Windows driver cleanup contract")
    def test_driver_release_accepts_service_auto_removal_after_stop(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            driver = (root / "target" / "s217-managed-window" /
                      "attempt-16" / "s217-managed-window" /
                      "WinDivert64.sys")
            driver.parent.mkdir(parents=True)
            driver.write_bytes(b"certified fixture")
            with (mock.patch.object(fixture, "ROOT", root),
                  mock.patch.object(fixture, "digest",
                                    return_value=fixture.HASHES[
                                        "WinDivert64.sys"]),
                  mock.patch.object(fixture.ctypes, "windll", create=True) as api,
                  mock.patch.object(fixture, "_service_state",
                                    side_effect=["running", "running",
                                                 "absent", "absent"]),
                  mock.patch.object(fixture, "_service_image",
                                    side_effect=[str(driver), str(driver), None]),
                  mock.patch.object(fixture, "_no_windivert_users"),
                  mock.patch.object(fixture, "_exclusive_driver_file",
                                    return_value=True),
                  mock.patch.object(fixture, "_windows_command",
                                    return_value=subprocess.CompletedProcess(
                                        [], 0, "", "")) as command):
                api.shell32.IsUserAnAdmin.return_value = True
                result = fixture.release_owned_driver(driver)
            self.assertEqual(result["status"], "released")
            self.assertEqual(command.call_count, 1)
            self.assertEqual(command.call_args.args[0][-2:],
                             ["stop", "WinDivert"])

    @unittest.skipUnless(os.name == "nt", "Windows driver cleanup contract")
    def test_driver_replacement_before_stop_or_delete_has_no_effect(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            driver = (root / "target" / "s217-managed-window" /
                      "attempt-16" / "s217-managed-window" /
                      "WinDivert64.sys")
            driver.parent.mkdir(parents=True)
            driver.write_bytes(b"certified fixture")
            with (mock.patch.object(fixture, "ROOT", root),
                  mock.patch.object(fixture, "digest",
                                    return_value=fixture.HASHES[
                                        "WinDivert64.sys"]),
                  mock.patch.object(fixture.ctypes, "windll", create=True) as api,
                  mock.patch.object(fixture, "_no_windivert_users"),
                  mock.patch.object(fixture, "_windows_command") as command):
                api.shell32.IsUserAnAdmin.return_value = True
                with (mock.patch.object(fixture, "_service_state",
                                        return_value="running"),
                      mock.patch.object(fixture, "_service_image",
                                        side_effect=[str(driver),
                                                     str(root / "replaced.sys")])):
                    with self.assertRaisesRegex(fixture.LoadError,
                                                "before guarded stop"):
                        fixture.release_owned_driver(driver)
                command.assert_not_called()
                with (mock.patch.object(fixture, "_service_state",
                                        return_value="stopped"),
                      mock.patch.object(fixture, "_service_image",
                                        side_effect=[str(driver),
                                                     str(root / "replaced.sys")])):
                    with self.assertRaisesRegex(fixture.LoadError,
                                                "before guarded delete"):
                        fixture.release_owned_driver(driver)
                command.assert_not_called()

    def test_prepared_validation_failure_removes_exact_agent_scratch(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "s217-managed-window"
            directory.mkdir()
            (directory / "plan.json").write_text("bad", encoding="ascii")
            with self.assertRaises(Exception):
                fixture.run_window(directory)
            self.assertFalse(directory.exists())

    def test_unresolved_managed_bundle_is_preserved_with_original_error(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "s217-managed-window"
            managed = directory / "managed"
            managed.mkdir(parents=True)
            (managed / "UNRESOLVED.txt").write_text("pending", encoding="ascii")
            (managed / "bundle").mkdir()
            with self.assertRaisesRegex(fixture.LoadError,
                                        "prepared plan schema changed.*preserve"):
                (directory / "plan.json").write_text("{}", encoding="ascii")
                fixture.run_window(directory)
            self.assertTrue((managed / "bundle").is_dir())

    def test_exact_paths_rejects_unrelated_names(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            with self.assertRaisesRegex(fixture.LoadError, "unexpected exact"):
                fixture.exact_paths(base / "wrong", base / "report.json")


class ControlledSenderTests(unittest.TestCase):
    def test_socket_snapshot_gate_requires_product_endpoint_observation(self):
        process = mock.Mock()
        process.poll.return_value = None
        with self.assertRaisesRegex(fixture.LoadError, "did not publish"):
            fixture.wait_target_socket_snapshot(
                [{"event": "capture.refresh_trace_ready"},
                 {"event": "filter.endpoint_set", "endpoints": 0}],
                process, 0.01)
        fixture.wait_target_socket_snapshot(
            [{"event": "filter.endpoint_set", "endpoints": 1}],
            process, 0.01)

    def test_stress_target_deficit_cannot_hide_behind_one_other_drop(self):
        with self.assertRaisesRegex(fixture.LoadError,
                                    "deficit exceeds named"):
            fixture.ordinary_marker_status(8000, 1, 1, 0)
        self.assertEqual(fixture.ordinary_marker_status(
            8000, 7999, 1, 0)["target_retention_state"], "partial")
        self.assertEqual(fixture.ordinary_marker_status(
            8000, 8000, 1, 0)["target_retention_state"], "complete")

    def test_managed_coverage_gap_is_not_misreported_as_overload(self):
        self.assertFalse(fixture.managed_overload_observed(
            {"coverage_gaps": 1, "sink_failures": 1,
             "sink_dropped": 1, "buffer_dropped": 0,
             "kernel_dropped": 0, "interface_dropped": 0}, False))
        self.assertTrue(fixture.managed_overload_observed(
            {"buffer_dropped": 1}, False))
        self.assertTrue(fixture.managed_overload_observed(
            {"kernel_dropped": 1}, False))
        self.assertTrue(fixture.managed_overload_observed(
            {"coverage_gaps": 1}, True))

    def test_partial_native_stress_is_explicit_in_compact_status(self):
        cases = [
            {"case": "ordinary-low", "status": "passed"},
            {"case": "managed", "status": "passed"},
            {"case": "ordinary-stress", "status": "partial"}]
        summary = fixture.case_status_summary(cases)
        self.assertEqual(summary["partial_case_count"], 1)
        self.assertEqual(summary["case_status_counts"],
                         {"passed": 2, "partial": 1})
        self.assertTrue(fixture.native_gate_pass(cases))

    def test_managed_measured_loss_marks_gate_inconclusive(self):
        product_stats = {"kernel_dropped": 0, "interface_dropped": 0}
        no_loss = {"state": "none", "coverage_gaps": 0}
        self.assertFalse(fixture.managed_loss_observed(no_loss, product_stats))
        complete = {"case": "managed", "manifest_state": "complete",
                    "pcapng_completeness": "complete",
                    "managed_measured_loss": False,
                    "coverage_gap_observed": False}
        self.assertEqual(fixture.classify_case_status(complete),
                         "passed")
        cases = [{"case": "ordinary-low", "status": "passed"},
                 {"case": "managed", "status": "passed"},
                 {"case": "ordinary-stress", "status": "passed"}]
        self.assertTrue(fixture.native_gate_pass(cases))
        for loss, stats in (
                ({"state": "partial", "coverage_gaps": 0}, product_stats),
                (no_loss, {"kernel_dropped": 1, "interface_dropped": 0})):
            with self.subTest(loss=loss, stats=stats):
                self.assertTrue(fixture.managed_loss_observed(loss, stats))
                measured = {**complete, "manifest_state": "partial",
                            "pcapng_completeness": "partial",
                            "managed_measured_loss": True}
                cases[1]["status"] = fixture.classify_case_status(measured)
                self.assertEqual(cases[1]["status"], "partial")
                self.assertFalse(fixture.native_gate_pass(cases))
        with self.assertRaisesRegex(fixture.LoadError,
                                    "no measured-loss classification"):
            fixture.classify_case_status({"case": "managed"})

    def test_managed_coverage_gap_is_truthful_partial_without_packet_loss(self):
        loss = {"state": "none", "coverage_gaps": 17,
                "buffer_dropped": 0, "sink_dropped": 0,
                "kernel_dropped": 0, "interface_dropped": 0}
        stats = {"kernel_dropped": 0, "interface_dropped": 0}
        self.assertFalse(fixture.managed_loss_observed(loss, stats))
        observed = {"case": "managed", "manifest_state": "partial",
                    "pcapng_completeness": "partial",
                    "managed_measured_loss": False,
                    "coverage_gap_observed": True,
                    "witness_loss_state": "complete",
                    "application_target_markers": 2000,
                    "route_transfer_events": 2000}
        self.assertEqual(fixture.classify_case_status(observed), "passed")
        cases = [{"case": "ordinary-low", "status": "passed"},
                 {**observed, "status": "passed"},
                 {"case": "ordinary-stress", "status": "passed"}]
        self.assertTrue(fixture.native_gate_pass(cases))
        for changed in ({"manifest_state": "complete"},
                        {"pcapng_completeness": "complete"}):
            with self.subTest(changed=changed):
                with self.assertRaisesRegex(fixture.LoadError,
                                            "coverage gap was hidden"):
                    fixture.classify_case_status({**observed, **changed})
        with self.assertRaisesRegex(fixture.LoadError,
                                    "packet artifact partial has no named cause"):
            fixture.classify_case_status({**observed,
                                          "coverage_gap_observed": False})

    def test_named_process_trace_partial_does_not_invent_packet_loss(self):
        with tempfile.TemporaryDirectory() as temporary:
            bundle = Path(temporary)
            (bundle / "process-trace.jsonl").write_text("\n".join([
                json.dumps({"type": "process-trace.limitation",
                            "reason": "flow-owner-unavailable", "count": 10}),
                json.dumps({"type": "process-trace.limitation",
                            "reason": "packet-evidence-unretained",
                            "count": 6274}),
                json.dumps({"type": "process-trace.trailer",
                            "completeness": "partial", "limitations": 6284,
                            "unresolved_flow_owners": 10})]) + "\n",
                encoding="utf-8")
            manifest = {"state": "partial", "artifacts": [
                {"role": "pcapng", "required": True,
                 "completeness": "complete"},
                {"role": "process-trace", "required": True,
                 "completeness": "partial", "path": "process-trace.jsonl",
                 "finalization": "complete",
                 "correlation": {"unresolved_flow_owners": 10}}]}
            causes = fixture.named_nonpacket_partial_causes(
                manifest, bundle)
            self.assertEqual(causes["process-trace"]["limitations"], 6284)
            observed = {"case": "managed", "manifest_state": "partial",
                        "pcapng_completeness": "complete",
                        "managed_measured_loss": False,
                        "coverage_gap_observed": False,
                        "nonpacket_partial_causes": causes}
            self.assertEqual(fixture.classify_case_status(observed),
                             "passed")
            with self.assertRaisesRegex(fixture.LoadError,
                                        "named nonpacket cause"):
                fixture.classify_case_status({**observed,
                                              "nonpacket_partial_causes": {}})
            (bundle / "process-trace.jsonl").write_text("\n".join([
                json.dumps({"type": "process-trace.limitation",
                            "reason": "flow-owner-unavailable", "count": 10}),
                json.dumps({"type": "process-trace.trailer",
                            "completeness": "partial", "limitations": 11,
                            "unresolved_flow_owners": 10})]) + "\n",
                encoding="utf-8")
            with self.assertRaisesRegex(fixture.LoadError,
                                        "reconciled named cause"):
                fixture.named_nonpacket_partial_causes(manifest, bundle)
            manifest["artifacts"].append({
                "role": "route-lifecycle", "required": True,
                "completeness": "omitted", "finalization": "complete"})
            with self.assertRaisesRegex(fixture.LoadError,
                                        "unclassified required nonpacket"):
                fixture.named_nonpacket_partial_causes(manifest, bundle)

    def test_unknown_partial_nonpacket_artifact_is_not_accepted(self):
        with tempfile.TemporaryDirectory() as temporary:
            manifest = {"artifacts": [{"role": "route-lifecycle",
                                       "required": True,
                                       "completeness": "partial",
                                       "finalization": "complete"}]}
            with self.assertRaisesRegex(fixture.LoadError,
                                        "unclassified partial"):
                fixture.named_nonpacket_partial_causes(
                    manifest, Path(temporary))

    def test_failure_diagnostic_is_bounded_and_excludes_plan_body(self):
        events = [{"event": "deep_capture.authorization_plan",
                   "plan": {"secret": "must-never-be-retained"},
                   "plan_id": "plan-v1:secret"}]
        events.extend({"event": "capture.pipeline_diagnostics",
                       "queue_dropped": index}
                      for index in range(120))
        result = fixture.bounded_case_failure(
            "managed", fixture.LoadError("synthetic failure"), 100,
            {"product_armed": 5}, events, ["synthetic stderr"],
            {"product": None, "target": None})
        self.assertLessEqual(len(result["product_event_tail"]), 96)
        self.assertEqual(result["product_event_counts"][
            "capture.pipeline_diagnostics"], 120)
        self.assertNotIn("must-never-be-retained", json.dumps(result))
        self.assertNotIn("plan-v1:secret", json.dumps(result))
        self.assertEqual(result["phase_ms"]["product_armed"], 5)

    def test_managed_hold_and_full_pacing_are_explicit(self):
        with tempfile.TemporaryDirectory() as temporary:
            env = fixture.child_env("127.0.0.1:1234", "target", 2000,
                                    1000, 2000, Path(temporary), hold_ms=12000)
        self.assertEqual(env["S217_LOAD_HOLD_MS"], "12000")
        self.assertEqual(env["S217_LOAD_SLOW_COUNT"], env["S217_LOAD_COUNT"])
        with self.assertRaisesRegex(fixture.LoadError, "paced portion too quickly"):
            fixture.require_paced_send([{"started_us": 100,
                                        "ended_us": 500_000}], 1000, 2000)
        fixture.require_paced_send([{"started_us": 100,
                                    "ended_us": 2_000_100}], 1000, 2000)

    def test_etw_stop_and_read_use_separate_bounded_calls(self):
        with mock.patch.object(fixture, "hidden", return_value=mock.Mock(
                stdout='{"status":"ok"}\n')) as hidden:
            plan = {"pwsh": "pwsh.exe"}
            trace = Path("network.etl")
            self.assertEqual(fixture.etw("Stop", plan, "test-trace", trace),
                             {"status": "ok"})
            self.assertEqual(fixture.etw("Read", plan, "test-trace", trace,
                                         Path("events.json"), [12, 34]),
                             {"status": "ok"})
        self.assertEqual([call.kwargs["timeout"]
                          for call in hidden.call_args_list], [25, 90])
        self.assertIn("Stop", hidden.call_args_list[0].args[0])
        self.assertIn("Read", hidden.call_args_list[1].args[0])

    def test_peer_port_and_driver_stats_keep_local_retention_separate(self):
        peer = fixture.UdpPeer()
        try:
            port = peer.port
            self.assertEqual(peer.address, f"127.0.0.1:{port}")
            self.assertGreaterEqual(port, 60_000)
        finally:
            peer.sock.close()
        full = {"received": 90, "interface_dropped": 0,
                "kernel_dropped": 0, "broad_observed_frames": 80,
                "fixture_retained_frames": 8,
                "local_fixture_omitted_frames": 72,
                "local_retention_port": port}
        self.assertEqual(fixture.witness_driver_counters(full),
                         {"received": 90, "interface_dropped": 0,
                          "kernel_dropped": 0})
        self.assertNotEqual(fixture.witness_driver_counters(full), full)
        with self.assertRaisesRegex(fixture.LoadError, "driver stats unavailable"):
            fixture.witness_driver_counters({"received": 90})

    def test_ready_receipt_checks_sender_order_before_go(self):
        with tempfile.TemporaryDirectory() as temporary:
            ready = Path(temporary) / "target.ready"
            ready.write_text(json.dumps({"pid": 12,
                                         "local": "127.0.0.1:55000",
                                         "peer": "127.0.0.1:65000"}),
                             encoding="utf-8")
            self.assertEqual(fixture.ready_socket(
                ready, "127.0.0.1:65000")["pid"], 12)
            ready.write_text(json.dumps({"pid": 12,
                                         "local": "127.0.0.1:55000",
                                         "peer": "127.0.0.1:50000"}),
                             encoding="utf-8")
            with self.assertRaisesRegex(fixture.LoadError, "did not precede"):
                fixture.ready_socket(ready, "127.0.0.1:50000")
            with self.assertRaisesRegex(fixture.LoadError, "changed identity"):
                fixture.ready_socket(ready, "127.0.0.2:65000")

    def test_native_packet_shape_and_etw_session_name(self):
        self.assertRegex(fixture.new_trace_name(),
                         r"^fragcap-field-[a-f0-9]{32}-net$")
        payload = fixture.PREFIX + b"T" + (7).to_bytes(4, "big") + bytes(51)
        parsed = {"packets": [(("ipv4", "udp", "127.0.0.1", 1,
                                "127.0.0.1", 2), payload, None, 1, "", "sha",
                                "fingerprint")]}
        self.assertEqual(fixture.marker_counts(parsed, b"T"), {7: 1})

    def test_real_pcapng_parser_rows_reach_both_managed_consumers(self):
        def frame(role: bytes) -> bytes:
            payload = fixture.PREFIX + role + (0).to_bytes(4, "big") + bytes(51)
            ip = struct.pack("!BBHHHBBH4s4s", 0x45, 0,
                             20 + 8 + len(payload), 0, 0, 64, 17, 0,
                             b"\x7f\x00\x00\x01", b"\x7f\x00\x00\x01")
            udp = struct.pack("!HHHH", 55000, 65000, 8 + len(payload), 0)
            return ip + udp + payload

        def capture(application: bytes, packets: list[tuple[bytes, str]]) -> bytes:
            section = witness.block(
                0x0A0D0D0A, b"\x4d\x3c\x2b\x1a" +
                struct.pack("<HHq", 1, 0, -1) +
                witness.option(4, application) + struct.pack("<HH", 0, 0))
            data = section + witness.interface_description(101, "test")
            for offset, (packet, comment) in enumerate(packets):
                body = (struct.pack("<IIIII", 0, 0, offset + 1,
                                    len(packet), len(packet)) + packet +
                        bytes((-len(packet)) % 4) +
                        witness.option(1, comment.encode("utf-8")) +
                        struct.pack("<HH", 0, 0))
                data += witness.block(6, body)
            data += witness.interface_statistics({
                "received": len(packets), "kernel_dropped": 0,
                "interface_dropped": 0})
            return data

        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            raw, product = directory / "raw.pcapng", directory / "product.fcapng"
            raw.write_bytes(capture(b"s217-independent-npcap/1",
                                    [(frame(b"T"), ""), (frame(b"U"), "")]))
            product.write_bytes(capture(
                b"fragcap/0.11.2", [(frame(b"T"),
                                     "fragcap:pid=123;proc=target.exe;dir=out;attr=live")]))
            self.assertEqual(len(fixture.pcapng(raw)["packets"][0]), 10)
            result = fixture.inspect_packets(raw, product, 1, 123, strict=True)
            self.assertEqual(result["raw_target_markers"], 1)
            self.assertEqual(result["product_target_markers"], 1)

    def test_stress_witness_drop_stays_measured_and_partial(self):
        def packet(role: bytes, sequence: int, comment: str = ""):
            payload = (fixture.PREFIX + role + sequence.to_bytes(4, "big") +
                       bytes(51))
            return (("ipv4", "udp", "127.0.0.1", 1, "127.0.0.1", 2),
                    payload, None, 1, comment, "sha", "fingerprint")

        raw = {"application": "Npcap witness", "interfaces": [(101, "loopback")],
               "statistics": {0: {"received": 4, "kernel_dropped": 1,
                                  "interface_dropped": 0}},
               "packets": [packet(b"T", 1), packet(b"U", 0), packet(b"U", 1)]}
        product = {"application": "fragcap/field",
                   "interfaces": [(101, "loopback")],
                   "statistics": {0: {"received": 3, "kernel_dropped": 1,
                                      "interface_dropped": 0}},
                   "packets": [packet(b"T", 0,
                                      "fragcap:pid=123;proc=target.exe;dir=out;attr=live"),
                               packet(b"T", 1,
                                      "fragcap:pid=123;proc=target.exe;dir=out;attr=live")]}
        with mock.patch.object(fixture, "pcapng", side_effect=[raw, product]):
            result = fixture.inspect_packets(
                Path("raw"), Path("product"), 2, 123, strict=False,
                allow_witness_loss=True)
        self.assertEqual(result["witness_loss_state"], "partial")
        self.assertEqual(result["raw_target_marker_deficit"], 1)
        self.assertEqual(result["product_target_without_raw"], 1)
        with mock.patch.object(fixture, "pcapng", side_effect=[raw, product]):
            with self.assertRaisesRegex(fixture.LoadError,
                                        "independent Npcap witness missed"):
                fixture.inspect_packets(
                    Path("raw"), Path("product"), 2, 123, strict=True)

    def test_packet_readback_requires_two_raw_roles_and_exact_low_rate_count(self):
        def packet(role, sequence, comment=""):
            payload = (fixture.PREFIX + role + sequence.to_bytes(4, "big") +
                       bytes(51))
            return (("ipv4", "udp", "127.0.0.1", 1,
                     "127.0.0.1", 2), payload, None, 1, comment, "sha",
                    "fingerprint")

        raw = {"application": "Npcap witness", "interfaces": [(101, "loopback")],
               "statistics": {0: {"received": 4, "kernel_dropped": 0,
                                  "interface_dropped": 0}},
               "packets": [packet(b"T", 0), packet(b"T", 1),
                           packet(b"U", 0), packet(b"U", 1)]}
        target_comment = "fragcap:pid=123;proc=target.exe;dir=out;attr=live"
        unknown_comment = "fragcap:dir=out;attr=none"
        product = {"application": "fragcap/field", "interfaces": [(101, "loopback")],
                   "statistics": {0: {"received": 2, "kernel_dropped": 0,
                                      "interface_dropped": 0}},
                   "packets": [packet(b"T", 0, target_comment),
                               packet(b"T", 1, target_comment)]}
        with mock.patch.object(fixture, "pcapng", side_effect=[raw, product]):
            result = fixture.inspect_packets(Path("raw"), Path("product"), 2, 123,
                                             strict=True)
        self.assertEqual(result["product_unrelated_markers"], 0)
        self.assertEqual(result["raw_packet_count"], 4)
        missing_role = dict(raw, packets=raw["packets"][:2])
        with mock.patch.object(fixture, "pcapng",
                               side_effect=[missing_role, product]):
            with self.assertRaisesRegex(fixture.LoadError, "unrelated load"):
                fixture.inspect_packets(Path("raw"), Path("product"), 2, 123,
                                        strict=True)
        duplicate = dict(product, packets=product["packets"] +
                         [packet(b"T", 0, target_comment)])
        with mock.patch.object(fixture, "pcapng", side_effect=[raw, duplicate]):
            with self.assertRaisesRegex(fixture.LoadError, "duplicated"):
                fixture.inspect_packets(Path("raw"), Path("product"), 2, 123,
                                        strict=True)

        empty_product = dict(product, packets=[])
        with mock.patch.object(fixture, "pcapng",
                               side_effect=[raw, empty_product]):
            result = fixture.inspect_packets(
                Path("raw"), Path("product"), 2, 123, strict=False,
                expect_product_markers=False)
        self.assertEqual(result["product_target_markers"], 0)

        three_stats = {0: {"received": 3, "kernel_dropped": 0,
                           "interface_dropped": 0}}
        unknown_unrelated = dict(product, statistics=three_stats,
                                 packets=product["packets"] +
                                 [packet(b"U", 0, unknown_comment)])
        with mock.patch.object(fixture, "pcapng",
                               side_effect=[raw, unknown_unrelated]):
            result = fixture.inspect_packets(
                Path("raw"), Path("product"), 2, 123, strict=True)
        self.assertEqual(result["unrelated_unresolved_retained"], 1)

        managed_unknown_target = dict(
            product, packets=[packet(b"T", 0, unknown_comment),
                              packet(b"T", 1, target_comment)])
        with mock.patch.object(fixture, "pcapng",
                               side_effect=[raw, managed_unknown_target]):
            with self.assertRaisesRegex(fixture.LoadError,
                                        "lacks exact target attribution"):
                fixture.inspect_packets(Path("raw"), Path("product"), 2, 123,
                                        strict=False)
        with mock.patch.object(fixture, "pcapng",
                               side_effect=[raw, managed_unknown_target]):
            result = fixture.inspect_packets(
                Path("raw"), Path("product"), 2, 123, strict=False,
                allow_unresolved_target=True)
        self.assertEqual(result["product_unresolved_target_payload_packets"], 1)

        other_comment = "fragcap:pid=999;proc=other.exe;dir=out;attr=live"
        managed_other_target = dict(
            product, packets=[packet(b"T", 0, other_comment),
                              packet(b"T", 1, target_comment)])
        with mock.patch.object(fixture, "pcapng",
                               side_effect=[raw, managed_other_target]):
            with self.assertRaisesRegex(fixture.LoadError,
                                        "attributed to another process"):
                fixture.inspect_packets(
                    Path("raw"), Path("product"), 2, 123, strict=False,
                    allow_unresolved_target=True)

        falsely_targeted = dict(product, statistics=three_stats,
                                packets=product["packets"] +
                                [packet(b"U", 0, target_comment)])
        with mock.patch.object(fixture, "pcapng",
                               side_effect=[raw, falsely_targeted]):
            with self.assertRaisesRegex(fixture.LoadError,
                                        "falsely target attributed"):
                fixture.inspect_packets(
                    Path("raw"), Path("product"), 2, 123, strict=True)

    def test_managed_application_requires_all_exact_target_markers(self):
        with tempfile.TemporaryDirectory() as temporary:
            bundle = Path(temporary)
            target_pid, local, peer = 123, "127.0.0.1:50000", "127.0.0.1:60000"
            route = [{"type": "lifecycle.header"}]
            route.append({"type": "route.event", "fields": {
                "kind": "selected", "flow_id": 1, "fields": {
                    "pid": target_pid, "protocol": "udp", "local": local,
                    "remote": peer}}})
            route.extend({"type": "route.event", "fields": {
                "kind": "datagram-transfer", "flow_id": 1, "fields": {
                    "client_datagrams": 1, "client_to_upstream": 64,
                    "peer_datagrams": 0, "upstream_to_client": 0}}}
                         for _ in range(2))
            route.append({"type": "lifecycle.trailer", "records": 3})
            (bundle / "route.jsonl").write_text(
                "\n".join(json.dumps(item) for item in route) + "\n",
                encoding="utf-8")
            application = [{"type": "application.header"}]
            for index in range(2):
                marker = (fixture.PREFIX + b"T" + index.to_bytes(4, "big") +
                          bytes(51))
                application.append({
                    "type": "generic.udp_datagram", "direction": "client-to-upstream",
                    "remote_endpoint": peer, "outcome": "complete",
                    "payload_encoding": "base64", "payload": base64.b64encode(
                        marker).decode("ascii"), "observed_len": 64,
                    "retained_len": 64})
            application.append({"type": "application.correlation",
                                "connection_owner": {"pid": target_pid},
                                "direct_route": {"receipt_state": "consumed",
                                                 "selected_packet_disposition":
                                                     "consumed"}})
            application.append({
                "type": "application.trailer", "accepted_records": 3,
                "generic_udp_datagrams_observed": 2,
                "generic_udp_datagrams_queue_dropped": 0,
                "generic_udp_datagrams_storage_dropped": 0,
                "generic_udp_datagrams_truncated": 0,
                "writer_status": "complete"})
            application_file = bundle / "application.jsonl"
            application_file.write_text(
                "\n".join(json.dumps(item) for item in application) + "\n",
                encoding="utf-8")
            (bundle / "cleanup.json").write_text(json.dumps({"resources": [{
                "resource": "route", "status": "succeeded",
                "reason": "signed route closed; consumed=2, lost=0;"}]}),
                encoding="utf-8")
            result = fixture.inspect_managed_application(
                bundle, 2, target_pid, local, peer)
            self.assertEqual(result["application_target_markers"], 2)
            self.assertEqual(result["route_transfer_events"], 2)
            application[2]["payload"] = base64.b64encode(
                fixture.PREFIX + b"U" + (1).to_bytes(4, "big") +
                bytes(51)).decode("ascii")
            application_file.write_text(
                "\n".join(json.dumps(item) for item in application) + "\n",
                encoding="utf-8")
            with self.assertRaisesRegex(fixture.LoadError, "unrelated marker"):
                fixture.inspect_managed_application(
                    bundle, 2, target_pid, local, peer)

    @unittest.skipUnless(os.name == "nt" and shutil.which("rustc"),
                         "requires Windows and rustc")
    def test_compiled_sender_waits_for_release_and_records_exact_udp_count(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            executable = directory / "fixture.exe"
            subprocess.run([shutil.which("rustc"), "--edition=2021",
                            str(fixture.SOURCE), "-o", str(executable)],
                           check=True, stdout=subprocess.PIPE,
                           stderr=subprocess.PIPE, timeout=30,
                           creationflags=fixture.CREATE_NO_WINDOW)
            peer = fixture.UdpPeer().sock
            peer.settimeout(3)
            try:
                environment = fixture.child_env(
                    f"127.0.0.1:{peer.getsockname()[1]}", "target", 3, 0, 0,
                    directory)
                process = subprocess.Popen([str(executable)], env=environment,
                                           stdin=subprocess.DEVNULL,
                                           stdout=subprocess.PIPE,
                                           stderr=subprocess.PIPE,
                                           creationflags=fixture.CREATE_NO_WINDOW)
                try:
                    fixture.await_file(directory / "target.ready", 2)
                    ready = fixture.ready_socket(directory / "target.ready",
                                                 environment["S217_LOAD_PEER"])
                    self.assertEqual(ready["pid"], process.pid)
                    generation, created_us = fixture.process_generation(process.pid)
                    self.assertTrue(generation.isdecimal())
                    self.assertGreater(created_us, 1_000_000_000_000_000)
                    with self.assertRaises(socket.timeout):
                        peer.settimeout(0.05)
                        peer.recvfrom(256)
                    (directory / "GO").write_text("go\n", encoding="ascii")
                    received = [peer.recvfrom(256)[0] for _ in range(3)]
                    self.assertEqual([int.from_bytes(item[9:13], "big")
                                      for item in received], [0, 1, 2])
                    self.assertTrue(all(item.startswith(fixture.PREFIX + b"T")
                                        for item in received))
                    process.wait(timeout=5)
                    self.assertEqual(process.returncode, 0)
                    self.assertTrue(fixture.wait_managed_child_exit(
                        process.pid, generation, timeout=1))
                    ledger = json.loads((directory / "target.json").read_text())
                    self.assertEqual(ledger["count"], 3)
                    self.assertEqual(ledger["pid"], process.pid)
                    self.assertLess(int(ledger["local"].rsplit(":", 1)[1]),
                                    peer.getsockname()[1])
                finally:
                    fixture.stop_owned(process)
                    process.stdout.close()
                    process.stderr.close()
            finally:
                peer.close()


if __name__ == "__main__":
    unittest.main()
