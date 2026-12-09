#!/usr/bin/env python3
"""Offline contract tests for the S217 native packet-evidence readback gate."""
from __future__ import annotations

import ipaddress
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from run_s217_native_window import (NativeError,
                                    verify_parity_then_refresh)
from verify_s217_native_evidence import (InvalidEvidence, frame_fingerprint,
                                         markers, pcapng, product_fields, verify,
                                         verify_jsonl_packet_sink)


class FingerprintTests(unittest.TestCase):
    def test_cross_language_fixture_vector(self) -> None:
        self.assertEqual(frame_fingerprint(b"same frame"),
                         "9886bd534edb84f20e772da9eae3dbd9")


def option(code: int, value: bytes) -> bytes:
    return struct.pack("<HH", code, len(value)) + value + bytes((-len(value)) % 4)


def block(kind: int, body: bytes) -> bytes:
    body += bytes((-len(body)) % 4)
    size = len(body) + 12
    return struct.pack("<II", kind, size) + body + struct.pack("<I", size)


def frame(record: dict) -> bytes:
    marker = record["marker"].encode("ascii")
    protocol = record["protocol"]
    family = record["family"]
    transport = bytearray(20 if protocol == "tcp" else 8)
    struct.pack_into("!HH", transport, 0, record["sport"], record["dport"])
    if protocol == "tcp":
        transport[12] = 0x50
        transport[13] = record.get("flags", 0)
        struct.pack_into("!I", transport, 4, record.get("sequence", 100))
        struct.pack_into("!I", transport, 8, record.get("acknowledgment", 0))
    else:
        struct.pack_into("!H", transport, 4, 8 + len(marker))
    if family == "ipv4":
        ip = bytearray(20)
        ip[0], ip[8], ip[9] = 0x45, 64, 6 if protocol == "tcp" else 17
        struct.pack_into("!H", ip, 2, 20 + len(transport) + len(marker))
        ip[12:16] = ipaddress.IPv4Address(record["src"]).packed
        ip[16:20] = ipaddress.IPv4Address(record["dst"]).packed
        ethertype = b"\x08\x00"
    else:
        ip = bytearray(40)
        ip[0], ip[6], ip[7] = 0x60, 6 if protocol == "tcp" else 17, 64
        struct.pack_into("!H", ip, 4, len(transport) + len(marker))
        ip[8:24] = ipaddress.IPv6Address(record["src"]).packed
        ip[24:40] = ipaddress.IPv6Address(record["dst"]).packed
        ethertype = b"\x86\xdd"
    return bytes(12) + ethertype + ip + transport + marker


def capture(application: str, rows: list[dict], product: bool,
            dropped: int = 0) -> bytes:
    shb = block(0x0a0d0d0a, b"\x4d\x3c\x2b\x1a" +
                struct.pack("<HHq", 1, 0, -1) +
                option(4, application.encode("ascii")) +
                struct.pack("<HH", 0, 0))
    idb = block(1, struct.pack("<HHI", 1, 0, 65535) +
                option(2, b"Npcap Loopback") + option(9, b"\x06") +
                struct.pack("<HH", 0, 0))
    packets = b""
    for n, row in enumerate(rows):
        wire = frame(row)
        comment = (row.get("comment", "fragcap:pid=100;proc=fixture.exe;dir=out;attr=live")
                   if product else "")
        packet_options = (option(1, comment.encode("ascii")) +
                          struct.pack("<HH", 0, 0) if product else b"")
        body = (struct.pack("<IIIII", 0, 0,
                            row.get("timestamp_us", 1_000_000 + n), len(wire),
                            row.get("original_len", len(wire))) +
                wire + bytes((-len(wire)) % 4) + packet_options)
        packets += block(6, body)
    isb = block(5, struct.pack("<III", 0, 0, 1_000_000) +
                b"".join(option(code, struct.pack("<Q", value))
                         for code, value in ((4, len(rows)), (5, dropped), (7, 0))) +
                struct.pack("<HH", 0, 0))
    return shb + idb + packets + isb


def packet_jsonl(rows: list[dict]) -> str:
    records = [{"type": "header", "version": "fragcap/fixture",
                "interfaces": ["Npcap Loopback"]}]
    for number, record in enumerate(rows):
        wire = frame(record)
        fields = product_fields(record.get(
            "comment", "fragcap:pid=100;proc=fixture.exe;dir=out;attr=live"))
        packet = {"ts": "__timestamp__", "iface": "Npcap Loopback",
                  "dir": fields["dir"], "attr": fields["attr"],
                  "proto": record["protocol"],
                  "src": f'{record["src"]}:{record["sport"]}',
                  "dst": f'{record["dst"]}:{record["dport"]}',
                  "len": len(wire),
                  "orig_len": record.get("original_len", len(wire)),
                  "data": wire.hex()}
        for key in ("pid", "proc", "role", "stage", "flow_id"):
            if key in fields:
                packet[key] = (int(fields[key]) if key == "pid" else fields[key])
        records.append((packet, record.get("timestamp_us", 1_000_000 + number)))
    lines = [json.dumps(records[0], separators=(",", ":"))]
    for packet, timestamp in records[1:]:
        encoded = json.dumps(packet, separators=(",", ":"))
        lines.append(encoded.replace('"__timestamp__"',
                                     f"{timestamp // 1_000_000}.{timestamp % 1_000_000:06}"))
    lines.append(json.dumps({"type": "trailer", "packets": len(rows),
                             "buffer_dropped": 0, "sink_dropped": 0},
                            separators=(",", ":")))
    return "\n".join(lines) + "\n"


def row(marker: int, family: str, protocol: str, sport: int,
        role: str, flow_role: str, start_us: int, end_us: int) -> dict:
    address = "127.0.0.1" if family == "ipv4" else "::1"
    return {"marker": f"S217-{marker:016x}", "family": family,
            "protocol": protocol, "src": address, "sport": sport,
            "dst": address, "dport": 5055, "role": role,
            "flow_role": flow_role, "start_us": start_us, "end_us": end_us}


class NativeEvidenceTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name)
        self.raw = root / "raw.pcapng"
        self.product = root / "product.fcapng"
        self.product_jsonl = root / "product.jsonl"
        self.sent = [
            row(1, "ipv4", "tcp", 40000, "target", "control", 0, 1_000_000),
            row(2, "ipv6", "udp", 40001, "target", "short", 300_000, 550_000),
            row(3, "ipv4", "udp", 40002, "unrelated", "sentinel", 300_000, 550_000),
        ]
        self.manifest = {
            "schema": "fragcap-s217-native-v1", "case_id": "fixture-idle",
            "variant": "idle", "raw_capture": str(self.raw),
            "product_capture": str(self.product),
            "product_jsonl": str(self.product_jsonl),
            "raw_driver_stats": {"received": 3, "interface_dropped": 0,
                                 "kernel_dropped": 0,
                                 "broad_observed_frames": 3,
                                 "fixture_retained_frames": 3,
                                 "local_fixture_omitted_frames": 0,
                                 "local_retention_port": 5055},
            "target": {"pid": 100, "generation": "fixture-gen-100"},
            "sent": self.sent, "etw": [
                {**{key: record[key] for key in
                    ("family", "protocol", "src", "sport", "dst", "dport")},
                 "pid": 100 if record["role"] == "target" else 101,
                 "generation": ("fixture-gen-100" if record["role"] == "target"
                                else "fixture-gen-101")}
                for record in self.sent],
        }
        self.write_files()

    def write_files(self) -> None:
        self.raw.write_bytes(capture("dumpcap/fixture", self.sent, False))
        product_rows = [record for record in self.sent
                        if record["role"] == "target"]
        self.write_product_rows(product_rows)

    def write_product_rows(self, rows: list[dict], dropped: int = 0) -> None:
        self.product.write_bytes(capture("fragcap/fixture", rows, True,
                                         dropped=dropped))
        self.product_jsonl.write_text(packet_jsonl(rows), encoding="utf-8")

    def tcp_origin_case(self) -> tuple[list[dict], list[dict]]:
        """One witnessed opening, live owner, data, FIN, and final ACK."""
        self.sent[1] = row(2, "ipv4", "tcp", 40001, "target", "short",
                           300_000, 550_000)
        self.manifest["etw"][1] = {
            **{key: self.sent[1][key] for key in
               ("family", "protocol", "src", "sport", "dst", "dport")},
            "pid": 100, "generation": "fixture-gen-100"}
        base = self.sent[1]
        live = "fragcap:pid=100;proc=fixture.exe;dir=out;attr=live"
        origin = "fragcap:pid=100;proc=fixture.exe;dir=out;attr=connection-origin"
        short = [
            {**base, "marker": "", "sequence": 1000, "flags": 0x02,
             "comment": live},
            {**base, "marker": "", "sequence": 1001, "flags": 0x10,
             "acknowledgment": 2001, "comment": origin},
            {**base, "sequence": 1001, "flags": 0x18,
             "acknowledgment": 2001, "comment": origin},
            {**base, "marker": "", "sequence": 1022, "flags": 0x11,
             "acknowledgment": 2002, "comment": origin},
            {**base, "marker": "", "sequence": 1023, "flags": 0x10,
             "acknowledgment": 2002, "comment": origin},
        ]
        raw_rows = [self.sent[0], *short, self.sent[2]]
        product_rows = [self.sent[0], *short]
        self.write_origin_files(raw_rows, product_rows)
        return raw_rows, product_rows

    def write_origin_files(self, raw_rows: list[dict],
                           product_rows: list[dict]) -> None:
        self.manifest["raw_driver_stats"].update({
            "received": len(raw_rows), "broad_observed_frames": len(raw_rows),
            "fixture_retained_frames": len(raw_rows)})
        self.raw.write_bytes(capture("dumpcap/fixture", raw_rows, False))
        self.write_product_rows(product_rows)

    def test_exact_independent_parity(self) -> None:
        proof = verify(self.manifest)
        self.assertEqual(proof["verdict"], "packet_parity")
        self.assertEqual(proof["product_jsonl_packet_count"], 2)
        self.assertEqual(len(pcapng(self.raw)["packets"]), 3)

    def test_unparsed_unrelated_frame_omits_protocol_without_losing_wire_parity(self) -> None:
        unrelated = {**self.sent[2],
                     "comment": "fragcap:dir=unknown;attr=none"}
        self.write_product_rows([self.sent[0], unrelated])
        records = self.product_jsonl.read_text(encoding="utf-8").splitlines()
        packet = json.loads(records[2])
        for key in ("proto", "src", "dst"):
            packet.pop(key)
        records[2] = json.dumps(packet)
        self.product_jsonl.write_text("\n".join(records) + "\n", encoding="utf-8")
        self.assertEqual(verify_jsonl_packet_sink(
            self.product_jsonl, pcapng(self.product)), 2)

        records[2] = json.dumps({**packet, "proto": None})
        self.product_jsonl.write_text("\n".join(records) + "\n", encoding="utf-8")
        with self.assertRaisesRegex(InvalidEvidence, "protocol differs"):
            verify_jsonl_packet_sink(self.product_jsonl, pcapng(self.product))

        records[2] = json.dumps(packet)
        attributed = json.loads(records[1])
        attributed.pop("proto")
        records[1] = json.dumps(attributed)
        self.product_jsonl.write_text("\n".join(records) + "\n", encoding="utf-8")
        with self.assertRaisesRegex(InvalidEvidence,
                                    "owner without protocol"):
            verify_jsonl_packet_sink(self.product_jsonl, pcapng(self.product))

    def test_jsonl_missing_or_modified_packet_refuses_native_parity(self) -> None:
        self.product_jsonl.unlink()
        with self.assertRaisesRegex(InvalidEvidence, "JSON Lines sink missing"):
            verify(self.manifest)
        self.write_files()
        records = self.product_jsonl.read_text(encoding="utf-8").splitlines()
        records.pop(1)
        self.product_jsonl.write_text("\n".join(records) + "\n", encoding="utf-8")
        with self.assertRaisesRegex(InvalidEvidence, "packet counts differ"):
            verify(self.manifest)

    def test_jsonl_wrong_attribution_or_frame_refuses_native_parity(self) -> None:
        records = self.product_jsonl.read_text(encoding="utf-8").splitlines()
        packet = json.loads(records[1])
        packet["attr"] = "connection-origin"
        records[1] = json.dumps(packet)
        self.product_jsonl.write_text("\n".join(records) + "\n", encoding="utf-8")
        with self.assertRaisesRegex(InvalidEvidence, "attr differs"):
            verify(self.manifest)
        self.write_files()
        records = self.product_jsonl.read_text(encoding="utf-8").splitlines()
        packet = json.loads(records[1])
        packet["data"] = "ff" + packet["data"][2:]
        records[1] = json.dumps(packet)
        self.product_jsonl.write_text("\n".join(records) + "\n", encoding="utf-8")
        with self.assertRaisesRegex(InvalidEvidence, "frame differs"):
            verify(self.manifest)

    def test_connection_origin_requires_witnessed_syn_and_continuous_close(self) -> None:
        raw_rows, product_rows = self.tcp_origin_case()
        proof = verify(self.manifest)
        self.assertEqual(proof["connection_origin_frames"], 4)
        self.assertEqual(len(proof["close_origin_receipts"]), 2)
        self.assertEqual(proof["target_outbound_packets"], 6)

        without_syn = [row for row in raw_rows if not
                       (row.get("sport") == 40001 and row.get("flags") == 0x02)]
        self.write_origin_files(without_syn, without_syn[:-1])
        with self.assertRaisesRegex(InvalidEvidence, "opening SYN"):
            verify(self.manifest)

        bad_fin_raw = [dict(row) for row in raw_rows]
        bad_fin_product = [dict(row) for row in product_rows]
        bad_fin_raw[4]["sequence"] = 9000
        bad_fin_product[4]["sequence"] = 9000
        self.write_origin_files(bad_fin_raw, bad_fin_product)
        with self.assertRaisesRegex(InvalidEvidence, "sequence continuity"):
            verify(self.manifest)

        without_fin = [row for row in raw_rows if not
                       (row.get("sport") == 40001 and row.get("flags") == 0x11)]
        self.write_origin_files(without_fin, without_fin[:-1])
        with self.assertRaisesRegex(InvalidEvidence, "sequence continuity"):
            verify(self.manifest)

        truncated_raw = [dict(row) for row in raw_rows]
        truncated_product = [dict(row) for row in product_rows]
        truncated_raw[4]["original_len"] = 100
        truncated_product[4]["original_len"] = 100
        self.write_origin_files(truncated_raw, truncated_product)
        with self.assertRaisesRegex(InvalidEvidence, "truncated frame"):
            verify(self.manifest)

    def test_same_isn_retransmission_cannot_certify_inherited_owner(self) -> None:
        raw_rows, product_rows = self.tcp_origin_case()
        repeat = dict(product_rows[1])
        self.write_origin_files([*raw_rows[:2], repeat, *raw_rows[2:]],
                                [*product_rows[:2], repeat, *product_rows[2:]])
        with self.assertRaisesRegex(InvalidEvidence, "same-ISN SYN"):
            verify(self.manifest)

        # Reuse after FIN with the same ISN is equally ambiguous without a
        # socket-creation witness, even if the new opening is labeled live.
        reused_syn = dict(product_rows[1])
        reused_tail = dict(product_rows[-1], sequence=1001)
        raw_reuse = [*raw_rows[:5], reused_syn, reused_tail, raw_rows[-1]]
        product_reuse = [*product_rows[:5], reused_syn, reused_tail]
        self.write_origin_files(raw_reuse, product_reuse)
        with self.assertRaisesRegex(InvalidEvidence, "same-ISN SYN"):
            verify(self.manifest)

    def test_close_receipt_identifies_one_retransmit_occurrence(self) -> None:
        raw_rows, product_rows = self.tcp_origin_case()
        repeat = dict(product_rows[4])
        repeat["comment"] = product_rows[1]["comment"]  # fresh live proof
        raw_with_repeat = [*raw_rows[:5], repeat, *raw_rows[5:]]
        product_with_repeat = [*product_rows[:5], repeat, *product_rows[5:]]
        self.write_origin_files(raw_with_repeat, product_with_repeat)
        proof = verify(self.manifest)
        close = proof["close_origin_receipts"]
        self.assertEqual(len(close), 2)
        self.assertNotIn(1_000_005, {receipt["raw_timestamp_us"]
                                    for receipt in close})

        equal_time_raw = [dict(record) for record in raw_with_repeat]
        equal_time_product = [dict(record) for record in product_with_repeat]
        equal_time_raw[5]["timestamp_us"] = 1_000_004
        equal_time_product[5]["timestamp_us"] = 1_000_004
        self.write_origin_files(equal_time_raw, equal_time_product)
        with self.assertRaisesRegex(InvalidEvidence,
                                    "indistinguishable retransmits"):
            verify(self.manifest)

    def test_connection_origin_rejects_missing_proof_and_peer_side(self) -> None:
        raw_rows, product_rows = self.tcp_origin_case()
        without_live = [dict(row) for row in product_rows]
        without_live[1]["comment"] = without_live[2]["comment"]
        self.write_origin_files(raw_rows, without_live)
        with self.assertRaisesRegex(InvalidEvidence, "no live owner proof"):
            verify(self.manifest)

        later_live = [dict(row) for row in product_rows]
        later_live[1]["comment"] = product_rows[2]["comment"]
        later_live[2]["comment"] = product_rows[1]["comment"]
        self.write_origin_files(raw_rows, later_live)
        with self.assertRaisesRegex(InvalidEvidence, "before this packet"):
            verify(self.manifest)

        peer = {**self.sent[1], "src": "127.0.0.1", "sport": 5055,
                "dst": "127.0.0.1", "dport": 40001, "marker": "",
                "sequence": 2001, "flags": 0x11,
                "comment": product_rows[-1]["comment"]}
        self.write_origin_files([*raw_rows, peer], [*product_rows, peer])
        with self.assertRaisesRegex(InvalidEvidence, "peer or unproved flow"):
            verify(self.manifest)

    def test_tcp_marker_split_across_segments(self) -> None:
        flow = ("ipv4", "tcp", "127.0.0.1", 40000,
                "127.0.0.1", 5055)
        pieces = [
            (flow, b"S217-00000000", 100, 1_000_000,
             "fragcap:pid=100;attr=live"),
            (flow, b"00000001", 113, 1_000_001,
             "fragcap:pid=100;attr=live"),
        ]
        self.assertEqual(len(markers(pieces)[flow, "S217-0000000000000001"]), 1)

    def test_absent_target_packet_refuses_parity(self) -> None:
        self.write_product_rows([self.sent[0]])
        with self.assertRaisesRegex(InvalidEvidence, "packet identity or count"):
            verify(self.manifest)

    def test_unrelated_packet_refuses_target_scope(self) -> None:
        self.write_product_rows(self.sent)
        with self.assertRaisesRegex(InvalidEvidence, "known unrelated packet entered"):
            verify(self.manifest)

    def test_unrelated_marker_may_be_retained_only_as_unresolved(self) -> None:
        rows = [dict(record, comment="fragcap:dir=out;attr=none")
                if record["role"] == "unrelated" else record
                for record in self.sent]
        self.write_product_rows(rows)
        result = verify(self.manifest)
        self.assertEqual(result["unrelated_unresolved_retained"], 1)
        rows[-1]["comment"] = "fragcap:pid=100;dir=out;attr=none"
        self.write_product_rows(rows)
        with self.assertRaisesRegex(InvalidEvidence, "fabricated process identity"):
            verify(self.manifest)

    def test_target_marker_cannot_pass_as_unresolved(self) -> None:
        rows = [dict(record, comment="fragcap:dir=out;attr=none")
                if record["role"] == "target" and
                record["flow_role"] == "short" else record
                for record in self.sent]
        self.write_product_rows(rows)
        with self.assertRaisesRegex(InvalidEvidence,
                                    "without exact target ownership"):
            verify(self.manifest)

    def test_unavailable_or_nonzero_driver_stats_refuse_parity(self) -> None:
        self.manifest["raw_driver_stats"] = {"received": 3}
        with self.assertRaisesRegex(InvalidEvidence, "stats unavailable"):
            verify(self.manifest)
        self.manifest["raw_driver_stats"] = {"received": 3,
                                              "interface_dropped": 1,
                                              "kernel_dropped": 0,
                                              "broad_observed_frames": 3,
                                              "fixture_retained_frames": 3,
                                              "local_fixture_omitted_frames": 0,
                                              "local_retention_port": 5055}
        self.raw.write_bytes(capture("s217-independent-npcap/1", self.sent,
                                     False, dropped=1))
        with self.assertRaisesRegex(InvalidEvidence, "reported loss"):
            verify(self.manifest)
        self.manifest["raw_driver_stats"]["interface_dropped"] = 0
        self.raw.write_bytes(capture("s217-independent-npcap/1", self.sent,
                                     False))
        self.write_product_rows(self.sent[:2], dropped=1)
        with self.assertRaisesRegex(InvalidEvidence, "reported loss"):
            verify(self.manifest)

    def test_wrong_etw_generation_refuses_owner(self) -> None:
        self.manifest["etw"][1]["generation"] = "recycled-pid"
        with self.assertRaisesRegex(InvalidEvidence, "ETW owner mismatch"):
            verify(self.manifest)

    def test_saturated_variant_needs_cooldown_flow(self) -> None:
        self.manifest["variant"] = "saturated"
        with self.assertRaisesRegex(InvalidEvidence, "cooldown-consuming"):
            verify(self.manifest)

    def test_saturated_variant_records_only_cooldown_pressure(self) -> None:
        cooldown = row(4, "ipv4", "udp", 40003, "unrelated", "cooldown",
                       280_000, 290_000)
        self.sent.append(cooldown)
        self.manifest["variant"] = "saturated"
        self.manifest["etw"].append({
            **{key: cooldown[key] for key in
               ("family", "protocol", "src", "sport", "dst", "dport")},
            "pid": 101, "generation": "fixture-gen-101"})
        self.manifest["raw_driver_stats"]["received"] = 4
        self.manifest["raw_driver_stats"]["broad_observed_frames"] = 4
        self.manifest["raw_driver_stats"]["fixture_retained_frames"] = 4
        self.write_files()
        result = verify(self.manifest)
        self.assertEqual(result["cooldown_pressure_interval_us"], 10_000)
        self.assertEqual(result["cooldown_pressure_owner"], "unrelated")

    def test_saturated_timing_uses_accepted_claim_not_sender_gap(self) -> None:
        self.sent[1]["start_us"] = 550_000
        self.sent[1]["end_us"] = 800_000
        self.sent[2]["start_us"] = 820_000
        self.sent[2]["end_us"] = 830_000
        cooldown = row(4, "ipv4", "udp", 40003, "unrelated", "cooldown",
                       320_000, 330_000)
        self.sent.insert(1, cooldown)
        self.manifest["variant"] = "saturated"
        self.manifest["etw"].insert(1, {
            **{key: cooldown[key] for key in
               ("family", "protocol", "src", "sport", "dst", "dport")},
            "pid": 101, "generation": "fixture-gen-101"})
        for key in ("received", "broad_observed_frames",
                    "fixture_retained_frames"):
            self.manifest["raw_driver_stats"][key] = 4
        self.write_files()

        summary = {"event": "capture.refresh_trigger_summary", "omitted": 0,
                   "overflowed": 0, "contended": 0,
                   "contention_recovered": 0, "duplicates_suppressed": 0}
        claim = {"event": "capture.refresh_trigger", "proto": "udp",
                 "local": "127.0.0.1:40003", "remote": "127.0.0.1:5055",
                 "request_unix_ns": 430_000_000, "accepted": True}
        parity_path = Path(self.tmp.name) / "parity-readback.json"
        verdict, proof = verify_parity_then_refresh(
            self.manifest, [claim, summary], self.sent, "saturated", 0,
            parity_path)
        self.assertEqual(verdict["cooldown_pressure_interval_us"], 220_000)
        self.assertEqual(proof["delta_ns"], 120_000_000)
        self.assertEqual(proof["claim_origin"], "unrelated_fixture")

        ambient = {**claim, "proto": "tcp", "local": "127.0.0.1:7000",
                   "remote": "127.0.0.1:8000"}
        _, ambient_proof = verify_parity_then_refresh(
            self.manifest, [ambient, summary], self.sent, "saturated", 0,
            parity_path)
        self.assertEqual(ambient_proof["claim_origin"], "ambient")
        self.assertEqual(ambient_proof["delta_ns"], 120_000_000)

        for events in ([summary],
                       [{**claim, "request_unix_ns": 550_000_000}, summary],
                       [{**claim, "request_unix_ns": 350_000_000}, summary]):
            with self.subTest(events=events), self.assertRaisesRegex(
                    NativeError, "runtime occupied cooldown window not proven"):
                verify_parity_then_refresh(self.manifest, events, self.sent,
                                           "saturated", 0, parity_path)

    def test_saturated_variant_refuses_target_owned_cooldown(self) -> None:
        cooldown = row(4, "ipv4", "udp", 40003, "target", "cooldown",
                       280_000, 290_000)
        self.sent.append(cooldown)
        self.manifest["variant"] = "saturated"
        with self.assertRaisesRegex(InvalidEvidence, "unrelated cooldown"):
            verify(self.manifest)

    def test_open_to_close_short_duration_bounds_apply_to_both_variants(self) -> None:
        for variant in ("idle", "saturated"):
            self.manifest["variant"] = variant
            if variant == "saturated":
                self.sent[2]["flow_role"] = "cooldown"
                self.sent[2]["start_us"] = 280_000
                self.sent[2]["end_us"] = 290_000
            self.assertEqual(verify(self.manifest)["verdict"], "packet_parity")
            for duration in (199_999, 300_001):
                with self.subTest(variant=variant, duration_us=duration):
                    self.sent[1]["end_us"] = self.sent[1]["start_us"] + duration
                    with self.assertRaisesRegex(InvalidEvidence,
                                                "did not last 200-300 ms"):
                        verify(self.manifest)
            self.sent[1]["end_us"] = self.sent[1]["start_us"] + 250_000

    def test_raw_must_be_independent(self) -> None:
        self.raw.write_bytes(capture("fragcap/fixture", self.sent, False))
        with self.assertRaisesRegex(InvalidEvidence, "provenance"):
            verify(self.manifest)

    def test_local_retention_counters_cannot_invent_packet_coverage(self) -> None:
        self.manifest["raw_driver_stats"]["broad_observed_frames"] = 8
        with self.assertRaisesRegex(InvalidEvidence, "local-retention accounting"):
            verify(self.manifest)
        self.manifest["raw_driver_stats"]["local_fixture_omitted_frames"] = 5
        self.manifest["raw_driver_stats"]["fixture_retained_frames"] = 2
        with self.assertRaisesRegex(InvalidEvidence, "local-retention accounting"):
            verify(self.manifest)
        self.manifest["raw_driver_stats"]["fixture_retained_frames"] = 3
        self.manifest["raw_driver_stats"]["local_retention_port"] = 9999
        with self.assertRaisesRegex(InvalidEvidence, "local-retention accounting"):
            verify(self.manifest)

    def test_reject_corrupt_pcapng(self) -> None:
        data = self.raw.read_bytes()
        self.raw.write_bytes(data[:-4] + b"\x00\x00\x00\x00")
        with self.assertRaisesRegex(InvalidEvidence, "trailer mismatch"):
            verify(self.manifest)


if __name__ == "__main__":
    unittest.main()
