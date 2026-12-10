#!/usr/bin/env python3
"""No-elevation checks for the S217 native sender and witness file format."""
from __future__ import annotations

import json
import io
import ctypes
import hashlib
import queue
import socket
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections import deque
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
from run_s217_native_window import (COOLDOWN_SHORT_DELAY_S, CREATE_NO_WINDOW,
                                    ETW_HELPER, NativeError, PRODUCT_OWNER_HELPER,
                                    Peer, SOURCE, event_reader,
                                    capture_stop_stack, procdump_identity,
                                    failure_diagnostic, finalize_network_trace,
                                    owner_trace_readback, packet_trace_readback,
                                    product_trace_status,
                                    recover_product_trace,
                                    refresh_trace_proof, run_case, run_window,
                                    verify_network_owner_readback,
                                    verify_parity_then_refresh,
                                    wait_event, stop_phase_stalled,
                                    wait_product_with_stop_diagnostic)
from s217_npcap_witness import (BpfProgram, NPCAP_KERNEL_BUFFER_BYTES,
                                NpcapWitness, PcapHeader,
                                configure_inactive_handle,
                                interface_description, interface_statistics,
                                load_pcap, section_header)
from verify_s217_native_evidence import pcapng


class NativeRunnerFixtureTests(unittest.TestCase):
    def test_stop_stack_phase_requires_five_seconds_without_completion(self) -> None:
        receipts: dict[str, float] = {}
        events: list[dict] = []
        event_reader(io.StringIO(
            '{"event":"capture.shutdown_phase","phase":"etw_control_stop_start"}\n'),
            queue.Queue(), events, phase_receipts=receipts)
        start = receipts["etw_control_stop_start"]
        self.assertFalse(stop_phase_stalled(receipts, start + 4.9))
        self.assertTrue(stop_phase_stalled(receipts, start + 5.1))
        receipts["etw_control_stop_complete"] = start + 5.2
        self.assertFalse(stop_phase_stalled(receipts, start + 8))

    def test_stop_stack_snapshot_is_hidden_hash_pinned_and_bounded(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            case_dir = Path(temp)
            tool = case_dir / "procdump64.exe"
            tool.write_bytes(b"reviewed disposable tool")
            expected = hashlib.sha256(tool.read_bytes()).hexdigest()
            plan = {"procdump": {"path": str(tool), "version": "12.01",
                                 "expected_sha256": expected}}
            class Product:
                pid = 12345
                def poll(self):
                    return None
            product = Product()
            def fake_run(command, **kwargs):
                self.assertEqual(command[:4],
                                 [str(tool), "-accepteula", "-r", "-mm"])
                self.assertEqual(command[4], str(product.pid))
                self.assertEqual(kwargs["timeout"], 7)
                self.assertEqual(kwargs["creationflags"], CREATE_NO_WINDOW)
                Path(command[5]).write_bytes(b"MDMP synthetic stack")
                return subprocess.CompletedProcess(command, 0, "captured", "")
            with mock.patch("run_s217_native_window.PROCDUMP", tool), \
                    mock.patch("run_s217_native_window.PROCDUMP_SHA256", expected), \
                    mock.patch("run_s217_native_window.subprocess.run",
                               side_effect=fake_run) as run:
                captured = capture_stop_stack(plan, case_dir, product, 7)
                self.assertEqual(captured["status"], "captured")
                self.assertEqual(captured["dump_bytes"], len(b"MDMP synthetic stack"))
                self.assertEqual(run.call_count, 1)
                report = json.loads((case_dir / "etw-stop-stack.json").read_text(
                    encoding="utf-8"))
                self.assertEqual(report["dump_sha256"], captured["dump_sha256"])
            with mock.patch("run_s217_native_window.PROCDUMP", tool), \
                    mock.patch("run_s217_native_window.PROCDUMP_SHA256", "0" * 64), \
                    mock.patch("run_s217_native_window.subprocess.run") as run:
                identity = procdump_identity()
                self.assertEqual(identity["status"], "hash_mismatch")
                refused = capture_stop_stack(plan, case_dir, product, 7)
                self.assertEqual(refused["status"], "not_captured")
                run.assert_not_called()

    def test_product_wait_keeps_one_deadline_and_one_stop_snapshot(self) -> None:
        class StalledProduct:
            pid = 12345
            args = ["synthetic-fragcap.exe"]
            def wait(self, timeout):
                time.sleep(min(timeout, 0.002))
                raise subprocess.TimeoutExpired(self.args, timeout)
            def poll(self):
                return None
        with tempfile.TemporaryDirectory() as temp:
            product = StalledProduct()
            receipts = {"etw_control_stop_start": time.monotonic() - 10}
            with mock.patch("run_s217_native_window.PRODUCT_RETURN_WAIT_S", 0.03), \
                    mock.patch("run_s217_native_window.PRODUCT_STACK_CHECK_S", 0), \
                    mock.patch("run_s217_native_window.capture_stop_stack",
                               return_value={"status": "captured"}) as snapshot:
                began = time.monotonic()
                with self.assertRaises(subprocess.TimeoutExpired):
                    wait_product_with_stop_diagnostic(
                        product, receipts, {}, Path(temp))
                self.assertLess(time.monotonic() - began, 0.2)
                snapshot.assert_called_once()

    def test_network_owner_readback_accepts_live_or_verified_inherited_close_tail(self) -> None:
        sent = [{"role": "target", "flow_role": "short", "family": "ipv4",
                 "protocol": "tcp",
                 "src": "127.0.0.1", "sport": 40000, "dst": "127.0.0.1",
                 "dport": 65535, "end_us": 5000}]
        events = [
            {"event": "capture.network_owner_summary", "enabled": True,
             "finalized": True, "final_provider_available": True,
             "observed": 2, "connected": 1, "disconnected": 1,
             "matched_events": 1, "orphan_events": 0,
             "invalid_events": 0, "overlapping_epochs": 0,
             "conflicting_events": 0, "capacity_omitted": 0,
             "provider_lost": 0, "provider_buffers_lost": 0,
             "provider_queries_verified": 0,
             "provider_queries_unavailable": 0, "decode_failed": 0,
             "queue_omitted": 0, "disconnect_ingest_lag_max_us": 0,
             "disconnect_ingest_lag_over_250ms": 0,
             "disconnect_ingest_lag_over_1000ms": 0},
            {"event": "capture.shutdown_phase",
             "phase": "etw_network_provider_disable_start"},
            {"event": "capture.shutdown_phase",
             "phase": "etw_network_provider_disable_complete",
             "windows_code": 0},
        ]
        owner = {"complete": True, "observations": [
            {"event": "capture.owner_resolution",
             "reason": "live_retained_cross_owner", "proto": "tcp",
             "local": "127.0.0.1:40000", "remote": "127.0.0.1:65535",
             "packet_unix_ns": 5_000_000,
             "snapshot_unix_ns": 5_000_100},
        ]}
        packet = {"target_frame_decisions": [
            {"flow": ["ipv4", "tcp", "127.0.0.1", 40000,
                      "127.0.0.1", 65535],
             "frame_fingerprint": "a" * 32,
             "frame_sha256": "b" * 64,
             "raw_timestamp_us": 5000,
             "occurrence": 1,
             "tcp_sequence": 123, "tcp_flags": 0x11,
             "source_received": True,
             "output_owner_pid": 42,
             "output_fidelity": "connection-origin",
             "final_decision": "Admit"},
        ]}
        parity = {"close_origin_receipts": [{
            "flow": ["ipv4", "tcp", "127.0.0.1", 40000,
                     "127.0.0.1", 65535],
            "frame_sha256": "b" * 64, "raw_timestamp_us": 5000,
            "occurrence": 1}]}
        proof = verify_network_owner_readback(
            events, owner, packet, sent, 42, "tcp", "idle", parity)
        self.assertEqual(proof["close_tail_frames"], 1)
        self.assertEqual(proof["ambiguous_close_tail_frames"], 1)
        self.assertEqual(proof["unattributed_close_tail_frames"], 0)
        self.assertEqual(proof["inherited_close_tail_frames"], 1)
        self.assertEqual(proof["live_close_tail_frames"], 0)
        self.assertEqual(proof["network_owner_counts"]["disconnected"], 1)
        saturated = verify_network_owner_readback(
            events, owner, packet, sent, 42, "tcp", "saturated", parity)
        self.assertEqual(saturated["inherited_close_tail_frames"], 1)
        saturated_clean = verify_network_owner_readback(
            events, {**owner, "observations": []}, packet, sent, 42,
            "tcp", "saturated", parity)
        self.assertEqual(saturated_clean["ambiguous_close_tail_frames"], 0)
        with self.assertRaisesRegex(NativeError, "owner trace was incomplete"):
            verify_network_owner_readback(
                events, {**owner, "complete": False}, packet, sent, 42,
                "tcp", "idle", parity)
        with self.assertRaisesRegex(NativeError, "provider .* not observed"):
            verify_network_owner_readback(
                events[:2], owner, packet, sent, 42, "tcp", "idle", parity)
        with self.assertRaisesRegex(NativeError, "summary was absent"):
            verify_network_owner_readback(
                events[1:], owner, packet, sent, 42, "tcp", "idle", parity)
        with self.assertRaisesRegex(NativeError, "reported loss"):
            verify_network_owner_readback(
                [{**events[0], "queue_omitted": 1}, *events[1:]],
                owner, packet, sent, 42, "tcp", "idle", parity)
        with self.assertRaisesRegex(NativeError, "lacks exact live ownership"):
            verify_network_owner_readback(
                events, owner, {"target_frame_decisions": [
                    {**packet["target_frame_decisions"][0],
                     "output_owner_pid": None}]},
                sent, 42, "tcp", "idle", parity)
        for changed in ({"output_owner_pid": 43},
                        {"output_fidelity": "retained"},
                        {"source_received": False}):
            with self.subTest(changed=changed):
                with self.assertRaisesRegex(NativeError,
                                            "lacks exact live ownership"):
                    verify_network_owner_readback(
                        events, owner, {"target_frame_decisions": [
                            {**packet["target_frame_decisions"][0], **changed}]},
                        sent, 42, "tcp", "idle", parity)
        with self.assertRaisesRegex(NativeError, "lacks a closing frame"):
            verify_network_owner_readback(
                events, owner, {"target_frame_decisions": [
                    {**packet["target_frame_decisions"][0],
                     "tcp_flags": 0x02}]},
                sent, 42, "tcp", "idle", parity)
        with self.assertRaisesRegex(NativeError, "lacks a closing frame"):
            verify_network_owner_readback(
                events, owner, {"target_frame_decisions": [
                    {**packet["target_frame_decisions"][0],
                     "tcp_flags": 0x02}]},
                sent, 42, "tcp", "saturated", parity)
        with self.assertRaisesRegex(NativeError, "lacks exact live ownership"):
            verify_network_owner_readback(
                events, owner, packet, sent, 42, "tcp", "idle",
                {"close_origin_receipts": []})
        # The same frame can be retransmitted. A fingerprint from its other
        # occurrence must not certify this particular close-tail decision.
        with self.assertRaisesRegex(NativeError, "lacks exact live ownership"):
            verify_network_owner_readback(
                events, owner, packet, sent, 42, "tcp", "idle",
                {"close_origin_receipts": [{**parity["close_origin_receipts"][0],
                                            "raw_timestamp_us": 5001}]})

        # Live packet-time proof remains valid even when a later socket
        # snapshot turns the same tuple ambiguous after close.
        live_packet = {"target_frame_decisions": [
            {**packet["target_frame_decisions"][0],
             "output_fidelity": "live"}]}
        live = verify_network_owner_readback(
            events, owner, live_packet, sent, 42, "tcp", "idle",
            {"close_origin_receipts": []})
        self.assertEqual(live["live_close_tail_frames"], 1)
        self.assertEqual(live["inherited_close_tail_frames"], 0)
        self.assertEqual(live["ambiguous_close_tail_frames"], 1)
        with self.assertRaisesRegex(NativeError, "lacks exact live ownership"):
            verify_network_owner_readback(
                events, owner, {"target_frame_decisions": [
                    {**live_packet["target_frame_decisions"][0],
                     "output_owner_pid": 43}]},
                sent, 42, "tcp", "idle", {"close_origin_receipts": []})

    def test_owner_trace_keeps_all_candidate_rows_and_flags_omission(self) -> None:
        observations = [
            {"event": "capture.owner_refresh", "taken_at_ns": 10,
             "live_rows": 1, "retained_rows": 0},
            {"event": "capture.owner_row", "pid": 0,
             "source": "live", "taken_at_ns": 10},
            {"event": "capture.owner_tcp_state", "pid": 0,
             "state_name": "time_wait", "taken_at_ns": 10},
            {"event": "capture.owner_resolution", "owner_pid": None,
             "reason": "live_retained_cross_owner"},
        ]
        summary = {"event": "capture.owner_trace_summary", "port": 65535,
                   "refresh_omitted": 0, "resolution_omitted": 0,
                   "tcp_states_omitted": 0, "refreshes": 1,
                   "resolutions": 1, "tcp_states": 1}
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "owner-trace-readback.json"
            result = owner_trace_readback(observations + [summary], path, 65535)
            self.assertTrue(result["complete"])
            self.assertEqual(result["observations"], observations)
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")),
                             result)
            summary["resolution_omitted"] = 1
            result = owner_trace_readback(observations + [summary], path, 65535)
            self.assertFalse(result["complete"])
            summary["resolution_omitted"] = 0
            result = owner_trace_readback(observations[:-1] + [summary], path,
                                          65535)
            self.assertFalse(result["complete"])

    def test_independent_npcap_buffer_is_configured_before_activation(self) -> None:
        calls = []

        class FakePcap:
            def __getattr__(self, name):
                def call(handle, value=None):
                    calls.append((name, handle, value))
                    return 0
                return call

        configure_inactive_handle(FakePcap(), 17)
        self.assertEqual(calls, [
            ("pcap_set_snaplen", 17, 65535),
            ("pcap_set_promisc", 17, 0),
            ("pcap_set_timeout", 17, 50),
            ("pcap_set_buffer_size", 17, NPCAP_KERNEL_BUFFER_BYTES),
            ("pcap_activate", 17, None),
        ])

    def test_independent_npcap_rejects_failed_buffer_setter_without_activation(self) -> None:
        calls = []

        class FakePcap:
            def __getattr__(self, name):
                def call(handle, value=None):
                    calls.append(name)
                    return -1 if name == "pcap_set_buffer_size" else 0
                return call

        with self.assertRaisesRegex(Exception, "buffer_size configuration failed"):
            configure_inactive_handle(FakePcap(), 17)
        self.assertNotIn("pcap_activate", calls)

    def test_packet_trace_locates_an_exact_missing_frame_without_weakening_parity(self) -> None:
        flow = ("ipv4", "tcp", "127.0.0.1", 42000,
                "127.0.0.1", 65535)
        raw = [(flow, b"", 1, 100, "", "x" * 64, "a" * 32, 0x10, 1),
               (flow, b"", 2, 101, "", "y" * 64, "b" * 32, 0x11, 1)]
        events = [{"event": "capture.packet_trace", "frame_fingerprint": "a" * 32,
                   "proto": "tcp", "local": "127.0.0.1:42000",
                   "remote": "127.0.0.1:65535",
                   "observed_unix_ns": 100000,
                   "acquisition_owner_pid": 17,
                   "output_owner_pid": 17,
                   "final_decision": "Admit"},
                  {"event": "capture.packet_trace_summary",
                   "retained": 1, "omitted": 0}]
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "packet-trace-readback.json"
            report = packet_trace_readback(raw, {flow}, events, path)
            self.assertEqual(report["source_received"], 1)
            self.assertEqual(report["source_absent"], 1)
            self.assertEqual(report["target_frame_decisions"][0]
                             ["final_decision"], "Admit")
            self.assertIsNone(report["target_frame_decisions"][1]
                              ["final_decision"])
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")),
                             report)
            events[-1]["omitted"] = 1
            with self.assertRaisesRegex(NativeError, "incomplete"):
                packet_trace_readback(raw, {flow}, events, path)

    def test_packet_trace_does_not_match_retransmit_at_another_instant(self) -> None:
        flow = ("ipv4", "tcp", "127.0.0.1", 42000,
                "127.0.0.1", 65535)
        raw = [(flow, b"", 1, 100, "", "x" * 64, "a" * 32, 0x10, 1),
               (flow, b"", 1, 1_000_000, "", "x" * 64, "a" * 32, 0x10, 1)]
        events = [{"event": "capture.packet_trace", "frame_fingerprint": "a" * 32,
                   "proto": "tcp", "local": "127.0.0.1:42000",
                   "remote": "127.0.0.1:65535",
                   "observed_unix_ns": 1_000_000_000},
                  {"event": "capture.packet_trace_summary",
                   "retained": 1, "omitted": 0}]
        with tempfile.TemporaryDirectory() as temp:
            report = packet_trace_readback(raw, {flow}, events,
                                           Path(temp) / "trace.json")
        self.assertFalse(report["target_frame_decisions"][0]
                         ["source_received"])
        self.assertTrue(report["target_frame_decisions"][1]
                        ["source_received"])

    def test_etw_read_failure_never_retries_a_stopped_session(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            trace = Path(temp) / "network.etl"
            output = Path(temp) / "etw.json"
            with mock.patch("run_s217_native_window.etw") as helper:
                state = finalize_network_trace(
                    {"pwsh": "pwsh"}, "exact-session", trace, output,
                    [101, 102], active=False, started=True,
                    read_started=True)
            self.assertEqual(state["etw"], "already_stopped")
            self.assertEqual(state["etw_readback"],
                             "unverified: prior_read_failed")
            helper.assert_not_called()

    def test_etw_stop_error_queries_exact_absence_before_readback(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            trace = Path(temp) / "network.etl"
            output = Path(temp) / "etw.json"
            actions = []

            def fake_etw(action, *_args):
                actions.append(action)
                if action == "Stop":
                    raise NativeError("stop response lost after removal")
                if action == "Query":
                    return {"status": "absent"}
                if action == "Read":
                    output.write_text('{"events":[]}', encoding="utf-8")
                    return {"status": "read"}
                raise AssertionError(action)

            with mock.patch("run_s217_native_window.etw",
                            side_effect=fake_etw):
                state = finalize_network_trace(
                    {"pwsh": "pwsh"}, "exact-session", trace, output,
                    [101, 102], active=True, started=True,
                    read_started=False)
            self.assertEqual(actions, ["Stop", "Query", "Read"])
            self.assertEqual(state["etw"], "absent_after_stop_error")
            self.assertEqual(state["etw_readback"], "read_partial")

    def test_breakloop_cannot_use_a_closed_npcap_handle(self) -> None:
        entered = threading.Event()
        release = threading.Event()
        close_attempt = threading.Event()
        closed = threading.Event()

        class FakePcap:
            def pcap_breakloop(self, handle):
                self.assert_handle(handle)
                entered.set()
                release.wait(2)

            def pcap_close(self, handle):
                self.assert_handle(handle)
                closed.set()

            @staticmethod
            def assert_handle(handle):
                if handle != 7:
                    raise AssertionError("wrong Npcap handle")

        with tempfile.TemporaryDirectory() as temp:
            witness = NpcapWitness("loopback", Path(temp) / "raw.pcapng")
            witness._lib = FakePcap()
            witness.handle = 7
            witness.stats = {"received": 0, "interface_dropped": 0,
                             "kernel_dropped": 0}
            result: list[dict] = []
            failures: list[Exception] = []

            def close_now():
                close_attempt.set()
                witness._close_handle(7)

            closer = threading.Thread(target=close_now)
            witness.thread = closer

            def stop_now():
                try:
                    result.append(witness.stop())
                except Exception as exc:
                    failures.append(exc)

            stopper = threading.Thread(target=stop_now)
            try:
                stopper.start()
                self.assertTrue(entered.wait(1))
                closer.start()
                self.assertTrue(close_attempt.wait(1))
                self.assertFalse(closed.wait(0.05))
            finally:
                release.set()
                stopper.join(2)
                closer.join(2)
            self.assertFalse(stopper.is_alive())
            self.assertFalse(closer.is_alive())
            self.assertTrue(closed.is_set())
            self.assertIsNone(witness.handle)
            self.assertEqual(failures, [])
            self.assertEqual(result[0]["received"], 0)

    @unittest.skipUnless(sys.platform == "win32", "Windows pipe reader required")
    def test_event_reader_stops_with_a_live_inherited_pipe_writer(self) -> None:
        process = subprocess.Popen(
            [sys.executable, "-B", "-c",
             "import sys,time; sys.stderr.write('{\"event\":\"session.armed\"}\\n'); sys.stderr.flush(); time.sleep(5)"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE, text=True,
            creationflags=CREATE_NO_WINDOW)
        stop = threading.Event()
        eof = threading.Event()
        errors: list[str] = []
        events: queue.Queue = queue.Queue()
        thread = threading.Thread(target=event_reader,
                                  args=(process.stderr, events, [],
                                        deque(maxlen=4), stop, eof, errors))
        try:
            thread.start()
            self.assertEqual(events.get(timeout=2)["event"], "session.armed")
            stop.set()
            thread.join(1)
            self.assertFalse(thread.is_alive())
            self.assertFalse(eof.is_set())
            self.assertEqual(errors, [])
        finally:
            stop.set()
            if process.poll() is None:
                process.terminate()
            process.wait(timeout=2)
            thread.join(2)
            process.stderr.close()

    @unittest.skipUnless(sys.platform == "win32", "Npcap offline BPF requires Windows")
    def test_broad_driver_witness_retains_only_fixture_port_offline(self) -> None:
        lib, _ = load_pcap()
        lib.pcap_open_dead.argtypes = [ctypes.c_int, ctypes.c_int]
        lib.pcap_open_dead.restype = ctypes.c_void_p
        handle = lib.pcap_open_dead(1, 65535)
        self.assertTrue(handle)
        program = BpfProgram()
        try:
            self.assertEqual(lib.pcap_compile(
                handle, ctypes.byref(program), b"port 5557", 1,
                0xFFFFFFFF), 0, lib.pcap_geterr(handle))

            def accepted(source_port: int) -> bool:
                address = socket.inet_aton("127.0.0.1")
                frame = (b"\x00" * 12 + b"\x08\x00" +
                         struct.pack("!BBHHHBBH4s4s", 0x45, 0, 28, 0, 0,
                                     64, 17, 0, address, address) +
                         struct.pack("!HHHH", source_port, 60742, 8, 0))
                header = PcapHeader()
                header.captured = header.original = len(frame)
                payload = (ctypes.c_ubyte * len(frame)).from_buffer_copy(frame)
                return bool(lib.pcap_offline_filter(
                    ctypes.byref(program), ctypes.byref(header), payload))

            self.assertTrue(accepted(5557))
            self.assertFalse(accepted(6610))
        finally:
            lib.pcap_freecode(ctypes.byref(program))
            lib.pcap_close(handle)

    def test_owner_helper_refuses_missing_journal_without_effect(self) -> None:
        pwsh = shutil.which("pwsh")
        if pwsh is None:
            self.skipTest("PowerShell 7 absent")
        with tempfile.TemporaryDirectory() as temp:
            journal = Path(temp) / "product-etw-owner.journal"
            result = subprocess.run(
                [pwsh, "-NoLogo", "-NoProfile", "-NonInteractive", "-File",
                 str(PRODUCT_OWNER_HELPER), "-Action", "Recover",
                 "-JournalPath", str(journal)],
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                stderr=subprocess.PIPE, text=True, timeout=8,
                creationflags=CREATE_NO_WINDOW)
            self.assertEqual(result.returncode, 0, result.stderr)
            status = json.loads(result.stdout.strip().splitlines()[-1])
            self.assertEqual(status,
                             {"status": "refused",
                              "reason": "exact_owner_journal_absent"})
            self.assertFalse(journal.exists())

    def test_product_error_event_fails_before_arm_deadline(self) -> None:
        events: queue.Queue = queue.Queue()
        events.put({"event": "error", "message": "StartTraceW code 183"})
        with self.assertRaisesRegex(NativeError,
                                    "StartTraceW code 183"):
            wait_event(events, "session.armed", time.monotonic() + 8)
        with self.assertRaisesRegex(NativeError,
                                    "StartTraceW code 183"):
            wait_event(queue.Queue(), "capture.refresh_trace_ready",
                       time.monotonic() + 8,
                       history=[{"event": "error",
                                 "message": "StartTraceW code 183"}])

    def test_existing_fixed_name_product_trace_refuses_before_case_effects(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            run_dir = Path(temp)
            with mock.patch("run_s217_native_window.product_trace_status",
                            return_value={"status": "present",
                                          "session_guid": "owned-elsewhere"}), \
                    mock.patch("run_s217_native_window.NpcapWitness") as witness:
                with self.assertRaisesRegex(NativeError,
                                            "fixed-name product ETW preflight"):
                    run_case({"pwsh": "pwsh"}, run_dir,
                             "ipv4", "tcp", "idle")
                witness.assert_not_called()
            self.assertFalse((run_dir / "ipv4-tcp-idle").exists())

    def test_fixed_name_product_trace_query_is_read_only_and_strict(self) -> None:
        with mock.patch("run_s217_native_window.subprocess.run",
                        return_value=subprocess.CompletedProcess(
                            ["pwsh"], 0,
                            '{"status":"present","session_guid":"a"}\n',
                            "")) as runner:
            status = product_trace_status("pwsh")
        self.assertEqual(status["status"], "present")
        command = runner.call_args.args[0]
        self.assertIn("Invoke-S217ProductTraceStatus.ps1", command[-1])
        self.assertNotIn("Stop", command)

    def test_product_trace_recovery_needs_exact_journal(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            journal = Path(temp) / "product-etw-owner.journal"
            with mock.patch("run_s217_native_window.subprocess.run") as runner:
                self.assertEqual(recover_product_trace(
                    {"pwsh": "pwsh"}, journal)["reason"],
                    "exact_owner_journal_absent")
                runner.assert_not_called()
            journal.write_text("fixture", encoding="utf-8")
            with mock.patch("run_s217_native_window.subprocess.run",
                            return_value=subprocess.CompletedProcess(
                                ["pwsh"], 0,
                                '{"status":"recovered"}\n', "")) as runner:
                self.assertEqual(recover_product_trace(
                    {"pwsh": "pwsh"}, journal)["status"], "recovered")
                command = runner.call_args.args[0]
                self.assertEqual(command[command.index("-Action") + 1],
                                 "Recover")
                self.assertEqual(command[command.index("-JournalPath") + 1],
                                 str(journal))

    def test_product_timeout_stops_owned_resources_and_keeps_phase_evidence(self) -> None:
        class FakePeer:
            address = ("127.0.0.1", 65535)

            def __init__(self, *_args):
                self.thread = threading.current_thread()

            def start(self):
                pass

            def close(self):
                pass

        class FakeProcess:
            def __init__(self, pid: int, role: str):
                self.pid = pid
                self.role = role
                self.returncode = None if role in ("product", "target", "unrelated") else 0
                self.stderr = io.StringIO('{"event":"session.armed"}\n')
                self.stdin = io.StringIO()
                rows = ([{"event": "fixture.short_ready"},
                         {"event": "fixture.short_prepared", "src": "127.0.0.1",
                          "sport": 40002, "dst": "127.0.0.1",
                          "dport": 65535, "protocol": "udp"},
                         {"event": "fixture.flow_sent", "marker": "S217-0000000000000001",
                          "role": "target", "flow_role": "control",
                          "sport": 40001, "dport": 65535},
                         {"event": "fixture.flow_sent", "marker": "S217-0000000000000002",
                          "role": "target", "flow_role": "short",
                          "src": "127.0.0.1", "sport": 40002,
                          "dst": "127.0.0.1", "dport": 65535,
                          "protocol": "udp"}]
                        if role == "target" else
                        [{"event": "fixture.flow_sent", "marker": "S217-0000000000000003",
                          "role": "unrelated", "flow_role": "sentinel",
                          "sport": 40003, "dport": 65535}]
                        if role == "unrelated" else [])
                self.stdout = io.StringIO("".join(json.dumps(row) + "\n" for row in rows))

            def communicate(self, *args, **kwargs):
                if self.role == "owner":
                    self.journal.write_text("exact owner fixture", encoding="utf-8")
                    return '{"status":"recorded"}\n', ""
                row = {"marker": "S217-0000000000000001",
                       "role": self.role, "flow_role": "short"}
                return json.dumps(row) + "\n", ""

            def wait(self, timeout: int):
                if self.role == "product":
                    raise subprocess.TimeoutExpired("synthetic product", timeout)
                self.returncode = 0
                return self.returncode

            def poll(self):
                return self.returncode

        class FakeWitness:
            def __init__(self, _adapter, path, retain_port=None):
                self.path = path
                self.retain_port = retain_port
                self.thread = None
                self.handle = None
                self.stopped = False

            def start(self):
                self.thread = self

            def is_alive(self):
                return not self.stopped

            def stop(self):
                self.stopped = True
                return {"received": 0, "kernel_dropped": 0}

        with tempfile.TemporaryDirectory() as temp:
            run_dir = Path(temp)
            product = FakeProcess(101, "product")
            target = FakeProcess(102, "target")
            unrelated = FakeProcess(103, "unrelated")
            owner = FakeProcess(104, "owner")
            owner.journal = run_dir / "ipv4-udp-idle" / "product-etw-owner.journal"
            witness = FakeWitness("loopback", run_dir / "raw.pcapng")
            processes = iter((product, target, owner, unrelated))
            launched: list[dict] = []
            actions: list[str] = []
            recovery_order: list[str] = []

            def fake_stop(proc):
                if proc.poll() is None:
                    proc.returncode = -15
                if proc.role == "product":
                    recovery_order.append("product_stopped")

            def fake_absence(_pwsh):
                self.assertIsNotNone(product.poll())
                recovery_order.append("processes_absent")
                return {"status": "absent", "process_count": 0}

            def fake_recover(*_args):
                recovery_order.append("recover")
                return {"status": "refused", "reason": "other_owner"}

            def fake_etw(action, *_args):
                actions.append(action)
                if action == "Read":
                    _args[3].write_text(
                        '{"truncated":false,"records":3,"events":[]}\n',
                        encoding="utf-8")

            def fake_popen(*_args, **kwargs):
                launched.append(kwargs)
                return next(processes)

            with mock.patch("run_s217_native_window.product_trace_status",
                            side_effect=({"status": "absent"},
                                         {"status": "present",
                                          "session_guid": "same-session"})), \
                    mock.patch("run_s217_native_window.recover_product_trace",
                               side_effect=fake_recover), \
                    mock.patch("run_s217_native_window.wait_fragcap_processes_absent",
                               side_effect=fake_absence), \
                    mock.patch("run_s217_native_window.NpcapWitness",
                            return_value=witness), mock.patch(
                    "run_s217_native_window.Peer", FakePeer), mock.patch(
                    "run_s217_native_window.etw",
                    side_effect=fake_etw), \
                    mock.patch("run_s217_native_window.subprocess.Popen",
                               side_effect=fake_popen), \
                    mock.patch("run_s217_native_window.wait_event",
                               side_effect=lambda _queue, name, *_args,
                               **_kwargs: ({"event": name, "src": "127.0.0.1",
                                           "sport": 40002, "dst": "127.0.0.1",
                                           "dport": 65535, "protocol": "udp"}
                                          if name == "fixture.short_prepared"
                                          else {"event": name})), \
                    mock.patch("run_s217_native_window.child_start_us",
                               side_effect=lambda proc: (str(proc.pid), 1)), \
                    mock.patch("run_s217_native_window.stop_owned",
                                side_effect=fake_stop), mock.patch(
                     "run_s217_native_window.wait_product_with_stop_diagnostic",
                     side_effect=subprocess.TimeoutExpired("synthetic capture", 30)):
                with self.assertRaises(subprocess.TimeoutExpired):
                    run_case({"pwsh": "pwsh", "adapter": "loopback",
                              "fragcap": "fragcap.exe",
                              "fragcap_sha256": "a" * 64,
                              "local_db": "local.db", "target": "target.exe",
                              "unrelated": "unrelated.exe"}, run_dir,
                             "ipv4", "udp", "idle")

            diagnostic = json.loads((run_dir / "ipv4-udp-idle" /
                                     "failure-diagnostic.json").read_text(
                                         encoding="utf-8"))
            self.assertEqual(actions, ["Start", "Stop", "Read"])
            self.assertEqual(launched[0]["env"]["FRAGCAP_REFRESH_TRACE"], "1")
            self.assertTrue(all("env" not in launch for launch in launched[1:]))
            self.assertEqual(recovery_order,
                             ["product_stopped", "processes_absent", "recover"])
            self.assertEqual(product.returncode, -15)
            self.assertTrue(witness.stopped)
            self.assertTrue(diagnostic["product_at_failure"]["running"])
            self.assertIn("product_wait_started",
                          diagnostic["phase_elapsed_ms"])
            self.assertEqual(diagnostic["cleanup"]["etw"], "stopped")
            self.assertEqual(diagnostic["cleanup"]["etw_readback"],
                             "read_partial")
            self.assertTrue((run_dir / "ipv4-udp-idle" / "etw.json").is_file())
            self.assertTrue(diagnostic["cleanup"]["product_etw"].startswith(
                "unverified"))
            self.assertEqual(diagnostic["product_trace_after"]["session_guid"],
                             "same-session")
            self.assertEqual(diagnostic["product_trace_journal"]["status"],
                             "recorded")
            self.assertEqual(diagnostic["product_trace_recovery"]["status"],
                             "refused")
            self.assertEqual(diagnostic["sent_marker_ledger"][0]["role"],
                             "target")
            self.assertEqual(diagnostic["process_identities"]["target"]["generation"],
                             str(diagnostic["process_identities"]["target"]["pid"]))
            self.assertEqual(diagnostic["process_identities"]["unrelated"]["generation"],
                             str(diagnostic["process_identities"]["unrelated"]["pid"]))

    def test_failure_retains_bounded_case_diagnostic_after_owned_cleanup(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            run_dir = Path(temp) / "s217-native-window"
            run_dir.mkdir()
            case_dir = run_dir / "ipv4-tcp-idle"
            case_dir.mkdir()
            raw_tail: deque[str] = deque(maxlen=32)
            events: list[dict] = []
            event_reader(io.StringIO("plain startup warning\n" +
                                     '{"event":"session.armed"}\n'),
                         queue.Queue(), events, raw_tail)

            def failed_case(*_args):
                error = subprocess.TimeoutExpired("synthetic capture", 12)
                failure_diagnostic(case_dir, "ipv4-tcp-idle", error,
                                   0.0, None, events, raw_tail,
                                   {"product": "stopped", "etw": "stopped",
                                    "npcap": "stopped"},
                                   {"product_wait_started": 600},
                                   {"running": True, "exit_code": None},
                                   [{"marker": "S217-0000000000000001",
                                     "role": "target"}], None, None, None,
                                   {"pid": 101, "generation": "filetime-101",
                                    "created_us": 1000},
                                   {"pid": 102, "generation": "filetime-102",
                                    "created_us": 2000})
                raise error

            with mock.patch("run_s217_native_window.check_prepared",
                            return_value={}), mock.patch(
                    "run_s217_native_window.ctypes.windll.shell32.IsUserAnAdmin",
                    return_value=1), mock.patch(
                    "run_s217_native_window.run_case",
                    side_effect=failed_case), mock.patch(
                    "run_s217_native_window.cleanup_exact") as cleanup:
                with self.assertRaisesRegex(NativeError, "cleanup is unverified"):
                    run_window(run_dir)
                cleanup.assert_not_called()
            diagnostic = json.loads((case_dir / "failure-diagnostic.json")
                                    .read_text(encoding="utf-8"))
            self.assertIn("TimeoutExpired", diagnostic["reason"])
            self.assertEqual(diagnostic["cleanup"]["product"], "stopped")
            self.assertEqual(diagnostic["event_tail"][0]["event"],
                             "session.armed")
            self.assertEqual(diagnostic["event_count"], 1)
            self.assertEqual(diagnostic["event_transcript"]["retained_count"], 1)
            self.assertTrue(diagnostic["event_transcript"]["complete"])
            transcript = (case_dir / diagnostic["event_transcript"]["path"])
            self.assertEqual([json.loads(line) for line in transcript.read_text(
                encoding="utf-8").splitlines()], events)
            self.assertTrue(diagnostic["product_at_failure"]["running"])
            self.assertEqual(diagnostic["phase_elapsed_ms"],
                             {"product_wait_started": 600})
            self.assertEqual(diagnostic["sent_marker_ledger"][0]["role"],
                             "target")
            self.assertEqual(diagnostic["process_identities"], {
                "target": {"pid": 101, "generation": "filetime-101",
                           "created_us": 1000},
                "unrelated": {"pid": 102, "generation": "filetime-102",
                              "created_us": 2000}})
            self.assertIn("plain startup warning", diagnostic["stderr_tail"])
            self.assertTrue(run_dir.is_dir())

    def test_verified_case_failure_does_not_discard_later_native_cases(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            run_dir = Path(temp) / "s217-native-window"
            run_dir.mkdir()
            case_ids = ("ipv4-tcp-idle", "ipv6-udp-saturated")
            calls = []

            def fake_case(_plan, _run_dir, family, protocol, variant):
                case_id = f"{family}-{protocol}-{variant}"
                calls.append(case_id)
                if case_id == case_ids[0]:
                    case_dir = run_dir / case_id
                    case_dir.mkdir()
                    (case_dir / "failure-diagnostic.json").write_text(
                        json.dumps({
                            "case_id": case_id,
                            "reason": "NativeError: fixture decision missing",
                            "cleanup": {
                                "etw": "already_stopped",
                                "npcap": "stopped",
                                "peer": "stopped",
                                "target": "stopped",
                                "unrelated": "stopped",
                                "product": "stopped",
                                "owner_helper": "stopped",
                                "event_reader": "stopped",
                                "product_handle": "stopped",
                                "product_processes": "absent",
                                "product_etw": "absent",
                            },
                            "product_trace_after": {"status": "absent"},
                        }), encoding="utf-8")
                    raise NativeError("fixture decision missing")
                return {"case_id": case_id, "verdict": "native_admission_pass"}

            plan = {"fragcap_sha256": "candidate", "npcap_version": "1.89",
                    "adapter": "loopback"}
            with mock.patch("run_s217_native_window.check_prepared",
                            return_value=plan), mock.patch(
                    "run_s217_native_window.ctypes.windll.shell32.IsUserAnAdmin",
                    return_value=1), mock.patch(
                    "run_s217_native_window.CASES",
                    [("ipv4", "tcp", "idle"),
                     ("ipv6", "udp", "saturated")]), mock.patch(
                    "run_s217_native_window.run_case",
                    side_effect=fake_case), mock.patch(
                    "run_s217_native_window.cleanup_exact") as cleanup:
                report = run_window(run_dir)
            self.assertEqual(calls, list(case_ids))
            self.assertEqual(report["verdict"], "inconclusive")
            self.assertEqual(report["failed_cases"], [case_ids[0]])
            self.assertEqual(report["case_count"], 2)
            self.assertFalse(report["cleanup_unverified"])
            cleanup.assert_not_called()

    def test_failure_transcript_cap_reports_incomplete_evidence(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            case_dir = Path(temp)
            events = [{"event": "first"}, {"event": "second"}]
            first_bytes = len((json.dumps(events[0], sort_keys=True,
                                          separators=(",", ":")) + "\n").encode("utf-8"))
            with mock.patch("run_s217_native_window.MAX_FAILURE_EVENT_BYTES",
                            first_bytes):
                failure_diagnostic(case_dir, "ipv4-tcp-idle", NativeError("fixture"),
                                   0.0, None, events, deque(maxlen=32), {}, {},
                                   None, [], None, None, None)
            diagnostic = json.loads((case_dir / "failure-diagnostic.json")
                                    .read_text(encoding="utf-8"))
            self.assertEqual(diagnostic["event_count"], 2)
            self.assertEqual(diagnostic["event_transcript"]["retained_count"], 1)
            self.assertFalse(diagnostic["event_transcript"]["complete"])

    def test_refresh_trace_requires_real_limiter_decisions(self) -> None:
        rows = [
            {"role": "unrelated", "flow_role": "cooldown", "protocol": "tcp",
             "src": "127.0.0.1", "sport": 40001,
             "dst": "127.0.0.1", "dport": 5055,
             "end_us": 1_310_000},
            {"role": "target", "flow_role": "short", "protocol": "tcp",
             "src": "127.0.0.1", "sport": 40002,
             "dst": "127.0.0.1", "dport": 5055,
             "start_us": 1_320_000,
             "end_us": 1_570_000},
        ]
        events = [
            {"event": "capture.refresh_trigger", "proto": "tcp",
             "local": "127.0.0.1:5055", "remote": "127.0.0.1:40001",
             "request_unix_ns": 1_300_000_000, "accepted": True},
            {"event": "capture.refresh_trigger", "proto": "tcp",
             "local": "127.0.0.1:5055", "remote": "127.0.0.1:40002",
             "request_unix_ns": 1_320_000_000, "accepted": False},
            {"event": "capture.refresh_trigger_summary", "omitted": 0,
             "overflowed": 0, "contended": 0, "contention_recovered": 2,
             "duplicates_suppressed": 7},
        ]
        self.assertEqual(refresh_trace_proof(
            events, rows, "saturated", 1_000_000)["delta_ns"], 20_000_000)
        self.assertEqual(refresh_trace_proof(
            events, rows, "saturated", 1_000_000)["claim_origin"],
            "unrelated_fixture")
        self.assertEqual(refresh_trace_proof(
            events, rows, "saturated", 1_000_000)["duplicates_suppressed"], 7)
        self.assertEqual(refresh_trace_proof(
            events, rows, "saturated", 1_000_000)["contention_recovered"], 2)
        with self.assertRaisesRegex(NativeError, "not proven"):
            refresh_trace_proof([{**events[0], "request_unix_ns": 1_100_000_000},
                                 events[1], events[2]],
                rows, "saturated", 1_000_000)
        with self.assertRaisesRegex(NativeError, "overflowed=1 contended=0"):
            refresh_trace_proof(events[:2] + [
                {"event": "capture.refresh_trigger_summary", "omitted": 1,
                 "overflowed": 1, "contended": 0, "contention_recovered": 2,
                 "duplicates_suppressed": 7}],
                rows, "saturated", 1_000_000)
        with self.assertRaisesRegex(NativeError, "overflowed=0 contended=1"):
            refresh_trace_proof(events[:2] + [
                {"event": "capture.refresh_trigger_summary", "omitted": 1,
                 "overflowed": 0, "contended": 1, "contention_recovered": 2,
                 "duplicates_suppressed": 7}],
                rows, "saturated", 1_000_000)
        with self.assertRaisesRegex(NativeError, "omission causes"):
            refresh_trace_proof(events[:2] + [
                {"event": "capture.refresh_trigger_summary", "omitted": 1}],
                rows, "saturated", 1_000_000)

    def test_final_cooldown_proof_uses_event_time_not_delivery_time(self) -> None:
        rows = [
            {"role": "unrelated", "flow_role": "cooldown", "protocol": "udp",
             "src": "127.0.0.1", "sport": 40001,
             "dst": "127.0.0.1", "dport": 65535,
             "start_us": 1_000_000, "end_us": 1_010_000},
            {"role": "target", "flow_role": "short", "protocol": "udp",
             "src": "127.0.0.1", "sport": 40002,
             "dst": "127.0.0.1", "dport": 65535,
             "start_us": 1_130_000, "end_us": 1_380_000},
        ]
        events = [
            {"event": "capture.refresh_trigger", "proto": "udp",
             "local": "127.0.0.1:40001", "remote": "127.0.0.1:65535",
             "request_unix_ns": 1_045_000_000, "accepted": True},
            {"event": "capture.refresh_trigger_summary", "omitted": 0,
             "overflowed": 0, "contended": 0,
             "contention_recovered": 0, "duplicates_suppressed": 0},
        ]
        # Receipt can be arbitrarily later; only request and socket-opening
        # instants establish whether the 200 ms limiter was occupied.
        proof = refresh_trace_proof(events, rows, "saturated", 900_000)
        self.assertEqual(proof["delta_ns"], 85_000_000)
        too_late = [rows[0], {**rows[1], "start_us": 1_250_000}]
        with self.assertRaisesRegex(NativeError, "not proven"):
            refresh_trace_proof(events, too_late, "saturated", 900_000)

    def test_idle_refresh_trace_does_not_require_short_trigger(self) -> None:
        short = {"role": "target", "flow_role": "short", "protocol": "udp",
                 "src": "::1", "sport": 40002, "dst": "::1", "dport": 5055,
                 "start_us": 1_320_000,
                 "end_us": 1_570_000}
        events = [
            {"event": "capture.refresh_trigger", "proto": "udp",
             "local": "[::1]:5055", "remote": "[::1]:40002",
             "request_unix_ns": 1_320_000_000, "accepted": True},
            {"event": "capture.refresh_trigger_summary", "omitted": 0,
             "overflowed": 0, "contended": 0, "contention_recovered": 0,
             "duplicates_suppressed": 0},
        ]
        self.assertTrue(refresh_trace_proof(
            events, [short], "idle", 1_000_000)["short"]["accepted"])
        self.assertFalse(refresh_trace_proof(
            events[1:], [short], "idle", 1_000_000)["short_decision_observed"])

    def test_saturated_trace_accepts_distinct_ambient_claim_without_short_trigger(self) -> None:
        rows = [
            {"role": "unrelated", "flow_role": "cooldown", "protocol": "udp",
             "src": "127.0.0.1", "sport": 40001,
             "dst": "127.0.0.1", "dport": 65535,
             "start_us": 1_300_000, "end_us": 1_310_000},
            {"role": "target", "flow_role": "short", "protocol": "udp",
             "src": "127.0.0.1", "sport": 40002,
             "dst": "127.0.0.1", "dport": 65535,
             "start_us": 1_320_000, "end_us": 1_570_000},
        ]
        summary = {"event": "capture.refresh_trigger_summary", "omitted": 0,
                   "overflowed": 0, "contended": 0,
                   "contention_recovered": 0, "duplicates_suppressed": 5}
        ambient = {"event": "capture.refresh_trigger", "proto": "tcp",
                   "local": "127.0.0.1:7000", "remote": "127.0.0.1:8000",
                   "request_unix_ns": 1_300_000_000, "accepted": True}
        preflow = {"event": "capture.refresh_trigger", "proto": "udp",
                   "local": "127.0.0.1:40001", "remote": "127.0.0.1:65535",
                   "request_unix_ns": 1_305_000_000, "accepted": False}
        proof = refresh_trace_proof(
            [ambient, preflow, summary], rows, "saturated", 1_000_000)
        self.assertEqual(proof["claim_origin"], "ambient")
        self.assertEqual(proof["delta_ns"], 20_000_000)
        self.assertFalse(proof["short_decision_observed"])

        target_control = {**rows[1], "flow_role": "control", "sport": 40003}
        target_claim = {**ambient, "proto": "udp",
                        "local": "127.0.0.1:40003",
                        "remote": "127.0.0.1:65535"}
        with self.assertRaisesRegex(NativeError, "not proven"):
            refresh_trace_proof([target_claim, preflow, summary],
                                rows + [target_control], "saturated", 1_000_000)

    def test_packet_parity_readback_survives_inconclusive_cooldown_trace(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "parity-readback.json"
            with mock.patch("run_s217_native_window.verify",
                            return_value={"verdict": "packet_parity",
                                          "target_markers": 2}):
                with self.assertRaisesRegex(NativeError, "summary missing"):
                    verify_parity_then_refresh({}, [], [], "saturated", 0, path)
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")),
                             {"verdict": "packet_parity", "target_markers": 2})

    def test_etw_address_and_port_candidates_without_trace(self) -> None:
        pwsh = shutil.which("pwsh")
        if pwsh is None:
            self.skipTest("PowerShell 7 absent")
        expression = r'''
$tokens=$null; $errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile(__PATH__,[ref]$tokens,[ref]$errors)
if($errors.Count){throw (($errors | ForEach-Object Message) -join '; ')}
foreach($name in @('Get-S217AddressCandidates','Get-S217PortCandidates')){
  $node=@($ast.FindAll({param($x) $x -is [Management.Automation.Language.FunctionDefinitionAst] -and $x.Name -ceq $name},$true))
  if($node.Count -ne 1){throw 'ETW helper function absent'}
  . ([scriptblock]::Create($node[0].Extent.Text))
}
$a=@(Get-S217AddressCandidates ([byte[]]@(127,0,0,1)))
$p=@(Get-S217PortCandidates ([byte[]]@(19,191)))
@{address=$a; port=$p} | ConvertTo-Json -Compress -Depth 3
'''
        expression = expression.replace(
            "__PATH__", "'" + str(ETW_HELPER).replace("'", "''") + "'")
        result = subprocess.run(
            [pwsh, "-NoProfile", "-NonInteractive", "-Command",
             expression],
            capture_output=True, text=True, timeout=8,
            creationflags=CREATE_NO_WINDOW)
        self.assertEqual(result.returncode, 0, result.stderr)
        output = json.loads(result.stdout.strip().splitlines()[-1])
        self.assertIn("127.0.0.1", output["address"])
        self.assertIn(5055, output["port"])

    def test_generated_witness_is_parseable_and_has_measured_stats(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "independent.pcapng"
            path.write_bytes(section_header() +
                             interface_description(1, "fixture-adapter") +
                             interface_statistics({
                                 "received": 0,
                                 "interface_dropped": 0,
                                 "kernel_dropped": 0}))
            parsed = pcapng(path)
            self.assertEqual(parsed["application"], "s217-independent-npcap/1")
            self.assertEqual(parsed["statistics"][0]["received"], 0)

    def test_client_handshake_orders_unrelated_cooldown_before_short(self) -> None:
        rustc = shutil.which("rustc")
        if rustc is None:
            self.skipTest("rustc absent")
        with tempfile.TemporaryDirectory() as temp:
            exe = Path(temp) / "s217-target.exe"
            built = subprocess.run(
                [rustc, "--edition=2021", str(SOURCE), "-o", str(exe)],
                capture_output=True, text=True, timeout=30,
                creationflags=CREATE_NO_WINDOW)
            self.assertEqual(built.returncode, 0, built.stderr)
            peer = Peer("ipv4", "tcp")
            peer.start()
            try:
                client = subprocess.Popen(
                    [str(exe), "target", "tcp", "saturated",
                     f"127.0.0.1:{peer.address[1]}"],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE, text=True,
                    creationflags=CREATE_NO_WINDOW)
                unrelated = subprocess.Popen(
                    [str(exe), "unrelated", "tcp", "saturated",
                     f"127.0.0.1:{peer.address[1]}"],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE, text=True,
                    creationflags=CREATE_NO_WINDOW)
                stop = threading.Event()
                target_events, unrelated_events = queue.Queue(), queue.Queue()
                target_rows: list[dict] = []
                unrelated_rows: list[dict] = []
                target_eof, unrelated_eof = threading.Event(), threading.Event()
                errors: list[str] = []
                target_reader = threading.Thread(
                    target=event_reader,
                    args=(client.stdout, target_events, target_rows, None,
                          stop, target_eof, errors))
                unrelated_reader = threading.Thread(
                    target=event_reader,
                    args=(unrelated.stdout, unrelated_events, unrelated_rows,
                          None, stop, unrelated_eof, errors))
                target_reader.start()
                unrelated_reader.start()
                try:
                    from run_s217_native_window import send_fixture_command

                    send_fixture_command(client, "GO")
                    wait_event(target_events, "fixture.short_ready",
                               time.monotonic() + 2)
                    cooldown_dispatched = time.monotonic()
                    send_fixture_command(unrelated, "COOLDOWN")
                    time.sleep(max(0.0, cooldown_dispatched +
                                   COOLDOWN_SHORT_DELAY_S -
                                   time.monotonic()))
                    send_fixture_command(client, "PREPARE_SHORT")
                    prepared = wait_event(target_events, "fixture.short_prepared",
                                          time.monotonic() + 2)
                    self.assertLess(prepared["sport"], prepared["dport"])
                    send_fixture_command(client, "SHORT")
                    cooldown = wait_event(unrelated_events,
                                          "fixture.flow_sent",
                                          time.monotonic() + 2)
                    self.assertEqual(cooldown["role"], "unrelated")
                    client.wait(timeout=5)
                    send_fixture_command(unrelated, "SENTINEL")
                    unrelated.wait(timeout=3)
                    target_reader.join(2)
                    unrelated_reader.join(2)
                    self.assertTrue(target_eof.is_set() and unrelated_eof.is_set())
                    self.assertEqual(errors, [])
                    error = client.stderr.read() + unrelated.stderr.read()
                finally:
                    stop.set()
                    if client.poll() is None:
                        client.kill()
                        client.wait(timeout=2)
                    if unrelated.poll() is None:
                        unrelated.kill()
                        unrelated.wait(timeout=2)
                    target_reader.join(2)
                    unrelated_reader.join(2)
                    for proc in (client, unrelated):
                        for stream in (proc.stdin, proc.stdout, proc.stderr):
                            if stream is not None:
                                stream.close()
                self.assertEqual(client.returncode, 0, error)
                self.assertEqual(unrelated.returncode, 0, error)
                rows = [r for r in target_rows + unrelated_rows
                        if r.get("event") == "fixture.flow_sent"]
                self.assertEqual({r["flow_role"] for r in rows},
                                 {"control", "cooldown", "short", "sentinel"})
                short = next(r for r in rows if r["flow_role"] == "short")
                control = next(r for r in rows if r["flow_role"] == "control")
                cooldown = next(r for r in rows if r["flow_role"] == "cooldown")
                self.assertEqual(cooldown["role"], "unrelated")
                self.assertEqual(short["sport"], prepared["sport"])
                self.assertLess(short["sport"], short["dport"])
                self.assertTrue(all(r["sport"] < r["dport"] for r in rows))
                self.assertGreaterEqual(short["start_us"] - control["start_us"],
                                        250_000)
                self.assertGreaterEqual(short["start_us"] - cooldown["end_us"],
                                        0)
                self.assertLess(short["start_us"] - cooldown["end_us"],
                                200_000)
                self.assertGreaterEqual(short["end_us"] - short["start_us"],
                                        200_000)
                self.assertLessEqual(short["end_us"] - short["start_us"],
                                     300_000)
                self.assertEqual(short["marker"], "S217-0000000000000002")
            finally:
                peer.close()

    def test_prepared_short_socket_has_exact_low_port_and_true_duration(self) -> None:
        rustc = shutil.which("rustc")
        if rustc is None:
            self.skipTest("rustc absent")
        with tempfile.TemporaryDirectory() as temp:
            exe = Path(temp) / "s217-target.exe"
            built = subprocess.run(
                [rustc, "--edition=2021", str(SOURCE), "-o", str(exe)],
                capture_output=True, text=True, timeout=30,
                creationflags=CREATE_NO_WINDOW)
            self.assertEqual(built.returncode, 0, built.stderr)
            from run_s217_native_window import send_fixture_command

            for family, protocol in (("ipv4", "tcp"), ("ipv4", "udp"),
                                     ("ipv6", "tcp"), ("ipv6", "udp")):
                with self.subTest(family=family, protocol=protocol):
                    peer = Peer(family, protocol)
                    peer.start()
                    address = (f"127.0.0.1:{peer.address[1]}" if family == "ipv4"
                               else f"[::1]:{peer.address[1]}")
                    child = subprocess.Popen(
                        [str(exe), "target", protocol, "idle", address],
                        stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE, text=True,
                        creationflags=CREATE_NO_WINDOW)
                    rows: list[dict] = []
                    events: queue.Queue = queue.Queue()
                    stopped, eof = threading.Event(), threading.Event()
                    errors: list[str] = []
                    reader = threading.Thread(
                        target=event_reader,
                        args=(child.stdout, events, rows, None, stopped, eof, errors))
                    try:
                        reader.start()
                        send_fixture_command(child, "GO")
                        wait_event(events, "fixture.short_ready",
                                   time.monotonic() + 2)
                        send_fixture_command(child, "PREPARE_SHORT")
                        prepared = wait_event(events, "fixture.short_prepared",
                                              time.monotonic() + 2)
                        self.assertEqual(prepared["dport"], peer.address[1])
                        self.assertLess(prepared["sport"], prepared["dport"])
                        send_fixture_command(child, "SHORT")
                        child.wait(timeout=5)
                        reader.join(2)
                        self.assertTrue(eof.is_set())
                        self.assertEqual(errors, [])
                        self.assertEqual(child.returncode, 0, child.stderr.read())
                        sent = [row for row in rows if row.get("event") ==
                                "fixture.flow_sent"]
                        self.assertEqual({row["flow_role"] for row in sent},
                                         {"control", "short"})
                        self.assertTrue(all(row["sport"] < row["dport"]
                                            for row in sent))
                        short = next(row for row in sent if row["flow_role"] ==
                                     "short")
                        self.assertEqual(short["sport"], prepared["sport"])
                        self.assertGreaterEqual(short["end_us"] - short["start_us"],
                                                200_000)
                        self.assertLessEqual(short["end_us"] - short["start_us"],
                                             300_000)
                    finally:
                        stopped.set()
                        if child.poll() is None:
                            child.kill()
                            child.wait(timeout=2)
                        reader.join(2)
                        for stream in (child.stdin, child.stdout, child.stderr):
                            if stream is not None:
                                stream.close()
                        peer.close()


if __name__ == "__main__":
    unittest.main()
