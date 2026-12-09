#!/usr/bin/env python3
"""Offline contract tests for the S217 native packet-evidence readback gate."""
from __future__ import annotations

import ipaddress
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_s217_native_evidence import (InvalidEvidence, frame_fingerprint,
                                         markers, pcapng, verify)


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
        struct.pack_into("!I", transport, 4, 100)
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
        body = (struct.pack("<IIIII", 0, 0, 1_000_000 + n, len(wire), len(wire)) +
                wire + bytes((-len(wire)) % 4) + packet_options)
        packets += block(6, body)
    isb = block(5, struct.pack("<III", 0, 0, 1_000_000) +
                b"".join(option(code, struct.pack("<Q", value))
                         for code, value in ((4, len(rows)), (5, dropped), (7, 0))) +
                struct.pack("<HH", 0, 0))
    return shb + idb + packets + isb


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
        self.sent = [
            row(1, "ipv4", "tcp", 40000, "target", "control", 0, 1_000_000),
            row(2, "ipv6", "udp", 40001, "target", "short", 300_000, 550_000),
            row(3, "ipv4", "udp", 40002, "unrelated", "sentinel", 300_000, 550_000),
        ]
        self.manifest = {
            "schema": "fragcap-s217-native-v1", "case_id": "fixture-idle",
            "variant": "idle", "raw_capture": str(self.raw),
            "product_capture": str(self.product),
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
        self.product.write_bytes(capture(
            "fragcap/fixture",
            [record for record in self.sent if record["role"] == "target"],
            True))

    def test_exact_independent_parity(self) -> None:
        self.assertEqual(verify(self.manifest)["verdict"], "packet_parity")
        self.assertEqual(len(pcapng(self.raw)["packets"]), 3)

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
        self.product.write_bytes(capture("fragcap/fixture", [self.sent[0]], True))
        with self.assertRaisesRegex(InvalidEvidence, "packet identity or count"):
            verify(self.manifest)

    def test_unrelated_packet_refuses_target_scope(self) -> None:
        self.product.write_bytes(capture("fragcap/fixture", self.sent, True))
        with self.assertRaisesRegex(InvalidEvidence, "known unrelated packet entered"):
            verify(self.manifest)

    def test_unrelated_marker_may_be_retained_only_as_unresolved(self) -> None:
        rows = [dict(record, comment="fragcap:dir=out;attr=none")
                if record["role"] == "unrelated" else record
                for record in self.sent]
        self.product.write_bytes(capture("fragcap/fixture", rows, True))
        result = verify(self.manifest)
        self.assertEqual(result["unrelated_unresolved_retained"], 1)
        rows[-1]["comment"] = "fragcap:pid=100;dir=out;attr=none"
        self.product.write_bytes(capture("fragcap/fixture", rows, True))
        with self.assertRaisesRegex(InvalidEvidence, "fabricated process identity"):
            verify(self.manifest)

    def test_target_marker_cannot_pass_as_unresolved(self) -> None:
        rows = [dict(record, comment="fragcap:dir=out;attr=none")
                if record["role"] == "target" and
                record["flow_role"] == "short" else record
                for record in self.sent]
        self.product.write_bytes(capture("fragcap/fixture", rows, True))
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
        self.product.write_bytes(capture("fragcap/fixture", self.sent[:2],
                                         True, dropped=1))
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
