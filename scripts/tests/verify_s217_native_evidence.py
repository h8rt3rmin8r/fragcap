#!/usr/bin/env python3
"""Check an S217 native short-flow case against packet sinks and ETW facts.

The controlled runner supplies a sent marker ledger and exact process-generation
ETW rows. This reader checks the raw Npcap, Fragcap pcapng, and Fragcap packet
JSON Lines files. It does not launch capture or infer ownership from ETW alone.
"""
from __future__ import annotations

import argparse
import hashlib
import ipaddress
import json
import re
import struct
import sys
from collections import Counter, defaultdict
from decimal import Decimal
from pathlib import Path

MARKER = re.compile(rb"S217-[0-9a-f]{16}")
SCHEMA = "fragcap-s217-native-v1"


def frame_fingerprint(frame: bytes) -> str:
    """Bounded trace join key; strict packet parity still uses SHA-256."""
    mask = (1 << 64) - 1
    prime = 0x00000100000001b3
    forward = 0xcbf29ce484222325
    reverse = 0x84222325cbf29ce4
    for byte in frame:
        forward = ((forward ^ byte) * prime) & mask
    for byte in reversed(frame):
        reverse = ((reverse ^ byte) * prime) & mask
    return f"{forward:016x}{reverse:016x}"


class InvalidEvidence(ValueError):
    pass


def need(ok: bool, reason: str) -> None:
    if not ok:
        raise InvalidEvidence(reason)


def opts(data: bytes, endian: str) -> dict[int, bytes]:
    values = {}
    offset = 0
    while offset < len(data):
        need(offset + 4 <= len(data), "truncated pcapng option")
        code, length = struct.unpack_from(endian + "HH", data, offset)
        offset += 4
        if code == 0:
            need(length == 0, "invalid option terminator")
            break
        need(code not in values and offset + length <= len(data),
             "duplicate or truncated option")
        values[code] = data[offset:offset + length]
        offset += (length + 3) & ~3
    return values


def flow_payload(frame: bytes, link: int) -> tuple[tuple, bytes, int | None,
                                                  int | None, int | None]:
    if link == 1:
        need(len(frame) >= 14, "short Ethernet frame")
        at = 14
        kind = int.from_bytes(frame[12:14], "big")
        while kind in (0x8100, 0x88a8):
            need(at + 4 <= len(frame), "short VLAN header")
            kind = int.from_bytes(frame[at + 2:at + 4], "big")
            at += 4
    elif link == 101:
        need(frame, "empty raw IP frame")
        kind = {4: 0x0800, 6: 0x86dd}.get(frame[0] >> 4)
        at = 0
    elif link == 0:
        need(len(frame) >= 4, "short Npcap loopback frame")
        kind = {2: 0x0800, 23: 0x86dd, 24: 0x86dd, 28: 0x86dd}.get(
            int.from_bytes(frame[:4], "little"))
        at = 4
    else:
        raise InvalidEvidence(f"unsupported link type {link}")
    if kind == 0x0800:
        need(at + 20 <= len(frame), "short IPv4 header")
        ihl = (frame[at] & 15) * 4
        need(frame[at] >> 4 == 4 and ihl >= 20 and at + ihl <= len(frame),
             "invalid IPv4 header")
        need(int.from_bytes(frame[at + 6:at + 8], "big") & 0x3fff == 0,
             "fragmented IPv4 fixture packet")
        proto = frame[at + 9]
        src = str(ipaddress.IPv4Address(frame[at + 12:at + 16]))
        dst = str(ipaddress.IPv4Address(frame[at + 16:at + 20]))
        end = min(len(frame), at + int.from_bytes(frame[at + 2:at + 4], "big"))
        at += ihl
        family = "ipv4"
    elif kind == 0x86dd:
        need(at + 40 <= len(frame) and frame[at] >> 4 == 6,
             "short or invalid IPv6 header")
        proto = frame[at + 6]
        need(proto not in (0, 43, 44, 50, 51, 60),
             "IPv6 extension header not supported by fixture reader")
        src = str(ipaddress.IPv6Address(frame[at + 8:at + 24]))
        dst = str(ipaddress.IPv6Address(frame[at + 24:at + 40]))
        end = min(len(frame), at + 40 +
                  int.from_bytes(frame[at + 4:at + 6], "big"))
        at += 40
        family = "ipv6"
    else:
        return (), b"", None, None, None
    if proto == 6:
        need(at + 20 <= end, "short TCP header")
        sport, dport, sequence = struct.unpack_from("!HHI", frame, at)
        acknowledgment = struct.unpack_from("!I", frame, at + 8)[0]
        flags = frame[at + 13]
        size = (frame[at + 12] >> 4) * 4
        need(size >= 20 and at + size <= end, "invalid TCP header size")
        return ((family, "tcp", src, sport, dst, dport),
                frame[at + size:end], sequence, flags, acknowledgment)
    if proto == 17:
        need(at + 8 <= end, "short UDP header")
        sport, dport, size = struct.unpack_from("!HHH", frame, at)
        need(size >= 8 and at + size <= end, "invalid UDP size")
        return ((family, "udp", src, sport, dst, dport),
                frame[at + 8:at + size], None, None, None)
    return (), b"", None, None, None


def pcapng(path: Path) -> dict:
    data = path.read_bytes()
    need(len(data) >= 28, "empty pcapng")
    endian = "<"
    interfaces = []
    packets = []
    statistics = {}
    application = None
    offset = 0
    while offset < len(data):
        need(offset + 12 <= len(data), "truncated pcapng block")
        if data[offset:offset + 4] == b"\x0a\x0d\x0d\x0a":
            magic = data[offset + 8:offset + 12]
            need(magic in (b"\x4d\x3c\x2b\x1a", b"\x1a\x2b\x3c\x4d"),
                 "unknown pcapng byte order")
            endian = "<" if magic[0] == 0x4d else ">"
        kind, size = struct.unpack_from(endian + "II", data, offset)
        need(size >= 12 and size % 4 == 0 and offset + size <= len(data),
             "invalid pcapng block length")
        need(struct.unpack_from(endian + "I", data, offset + size - 4)[0] == size,
             "pcapng block trailer mismatch")
        body = data[offset + 8:offset + size - 4]
        if kind == 0x0a0d0d0a:
            need(len(body) >= 16 and not interfaces and not packets,
                 "malformed or repeated pcapng section")
            app = opts(body[16:], endian).get(4)
            application = app.decode("utf-8") if app else None
        elif kind == 1:
            need(len(body) >= 8, "short interface declaration")
            options = opts(body[8:], endian)
            resolution = options.get(9)
            need(resolution in (None, b"\x06"),
                 "fixture requires microsecond timestamps")
            name = options.get(2)
            interfaces.append((struct.unpack_from(endian + "H", body)[0],
                               name.decode("utf-8") if name else None))
        elif kind == 6:
            need(len(body) >= 20, "short enhanced packet")
            iface, high, low, length, original = struct.unpack_from(
                endian + "IIIII", body)
            need(iface < len(interfaces) and length <= original and
                 20 + length <= len(body), "invalid enhanced packet")
            packet_opts = opts(body[20 + ((length + 3) & ~3):], endian)
            comment = packet_opts.get(1, b"").decode("utf-8")
            frame = body[20:20 + length]
            flow, payload, sequence, flags, acknowledgment = flow_payload(
                frame, interfaces[iface][0])
            if flow:
                packets.append((flow, payload, sequence, (high << 32) | low,
                                comment,
                                hashlib.sha256(frame).hexdigest(),
                                frame_fingerprint(frame), flags, acknowledgment,
                                length == original))
        elif kind == 5:
            need(len(body) >= 12, "short interface statistics")
            iface = struct.unpack_from(endian + "I", body)[0]
            need(iface < len(interfaces) and iface not in statistics,
                 "invalid or duplicate interface statistics")
            options = opts(body[12:], endian)
            row = {}
            for label, code in (("received", 4), ("interface_dropped", 5),
                                ("kernel_dropped", 7)):
                if code in options:
                    need(len(options[code]) == 8, "invalid statistics width")
                    row[label] = struct.unpack(endian + "Q", options[code])[0]
            statistics[iface] = row
        offset += size
    need(application is not None and interfaces, "missing pcapng provenance")
    return {"application": application, "interfaces": interfaces,
            "packets": packets, "statistics": statistics}


def verify_jsonl_packet_sink(path: Path, product: dict) -> int:
    """Read the independent output format and pair each actual packet record."""
    need(path.is_file(), "product packet JSON Lines sink missing")
    rows = []
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        try:
            row = json.loads(line, parse_float=Decimal)
        except (ValueError, TypeError) as exc:
            raise InvalidEvidence(
                f"invalid product packet JSON Lines record {number}") from exc
        need(isinstance(row, dict), "product packet JSON Lines row is not an object")
        rows.append(row)
    need(len(rows) >= 2 and rows[0].get("type") == "header" and
         rows[-1].get("type") == "trailer",
         "product packet JSON Lines header or trailer missing")
    need(rows[0].get("version", "").startswith("fragcap/") and
         rows[0].get("interfaces") ==
         [name for _, name in product["interfaces"]],
         "product packet JSON Lines provenance or interface mismatch")
    trailer = rows[-1]
    need(type(trailer.get("packets")) is int and
         trailer["packets"] >= len(rows) - 2 and
         trailer.get("buffer_dropped") == 0 and
         trailer.get("sink_dropped") == 0,
         "product packet JSON Lines trailer reports missing packets or loss")
    need(len(product["interfaces"]) == 1,
         "native fixture needs one exact product interface")
    link = product["interfaces"][0][0]
    packets = product["packets"]
    need(len(rows) - 2 == len(packets),
         "product pcapng and JSON Lines packet counts differ")
    for number, (row, packet) in enumerate(zip(rows[1:-1], packets), 1):
        need("type" not in row and type(row.get("ts")) is Decimal and
             row["ts"] >= 0 and row["ts"] * 1_000_000 == packet[3],
             f"product JSON Lines packet {number} timestamp differs")
        data = row.get("data")
        need(isinstance(data, str) and
             re.fullmatch(r"[0-9a-f]*", data) is not None and
             type(row.get("len")) is int and len(data) == row["len"] * 2 and
             type(row.get("orig_len")) is int and
             row["orig_len"] >= row["len"],
             f"product JSON Lines packet {number} lacks complete frame hex")
        frame = bytes.fromhex(data)
        flow, payload, sequence, flags, acknowledgment = flow_payload(frame, link)
        need((flow, payload, sequence, hashlib.sha256(frame).hexdigest(),
              frame_fingerprint(frame), flags, acknowledgment,
              row["len"] == row["orig_len"]) ==
             (packet[0], packet[1], packet[2], packet[5], packet[6],
              packet[7], packet[8], packet[9]),
             f"product JSON Lines packet {number} frame differs from pcapng")
        fields = product_fields(packet[4])
        for json_key, annotation_key in (("pid", "pid"), ("proc", "proc"),
                                         ("role", "role"), ("stage", "stage"),
                                         ("dir", "dir"), ("attr", "attr"),
                                         ("flow_id", "flow_id")):
            value = row.get(json_key)
            if json_key == "pid" and value is not None:
                need(type(value) is int, "JSON Lines packet PID is not an integer")
                value = str(value)
            need(value == fields.get(annotation_key),
                 f"product JSON Lines packet {number} {json_key} differs")
        need(row.get("iface") == rows[0]["interfaces"][0],
             f"product JSON Lines packet {number} interface differs")
        if "proto" not in row:
            # The product omits protocol and endpoints when its own parser
            # cannot form a flow key. Our independent raw-frame reader may
            # still decode that frame. It must remain unattributed here.
            need(fields.get("attr") == "none" and not any(
                key in row for key in ("pid", "proc", "role", "stage",
                                       "flow_id", "src", "dst", "local",
                                       "remote")),
                f"product JSON Lines packet {number} has owner without protocol")
        else:
            need(flow is not None and row["proto"] == flow[1],
                 f"product JSON Lines packet {number} protocol differs")
    return len(packets)


def markers(packets: list[tuple]) -> dict[tuple, list[set[str]]]:
    by_flow = defaultdict(list)
    for packet in packets:
        if packet[1]:
            by_flow[packet[0]].append(packet)
    seen = defaultdict(list)
    for flow, frames in by_flow.items():
        if flow[1] == "udp":
            for frame in frames:
                for marker in MARKER.findall(frame[1]):
                    seen[flow, marker.decode("ascii")].append({frame[4]})
            continue
        frames.sort(key=lambda p: p[2])
        stream = bytearray()
        end_seq = frames[0][2]
        for frame in frames:
            start = frame[2]
            need(start - end_seq < 1_000_000, "fixture TCP sequence gap too large")
            if start > end_seq:
                stream.extend(b"\x00" * (start - end_seq))
                end_seq = start
            new = frame[1][max(0, end_seq - start):]
            stream.extend(new)
            end_seq = max(end_seq, start + len(frame[1]))
        for marker in MARKER.findall(stream):
            seen[flow, marker.decode("ascii")].append(
                {frame[4] for frame in frames})
    return seen


def tuple_key(row: dict) -> tuple:
    for key in ("family", "protocol", "src", "sport", "dst", "dport"):
        need(key in row, f"missing tuple field {key}")
    family, protocol = row["family"], row["protocol"]
    need(family in ("ipv4", "ipv6") and protocol in ("tcp", "udp"),
         "unsupported fixture tuple")
    src = str(ipaddress.ip_address(row["src"]))
    dst = str(ipaddress.ip_address(row["dst"]))
    need((":" in src) == (family == "ipv6") and
         (":" in dst) == (family == "ipv6"), "tuple IP family mismatch")
    ports = row["sport"], row["dport"]
    need(all(type(p) is int and 1 <= p <= 65535 for p in ports),
         "invalid fixture tuple port")
    return family, protocol, src, ports[0], dst, ports[1]


def product_fields(comment: str) -> dict[str, str]:
    need(comment.startswith("fragcap:"), "product packet lacks attribution annotation")
    fields = {}
    for item in comment[len("fragcap:"):].split(";"):
        need("=" in item, "malformed product attribution annotation")
        key, value = item.split("=", 1)
        need(key and key not in fields, "duplicate product annotation key")
        fields[key] = value
    fidelity = fields.get("attr")
    need(fidelity in ("none", "live", "retained", "connection-origin",
                      "direct-route"),
         "product attribution fidelity missing or invalid")
    return fields


def product_owner(comment: str, target_pid: int) -> str:
    """Classify a product packet without inventing an owner from its tuple."""
    fields = product_fields(comment)
    fidelity = fields["attr"]
    if fidelity == "none":
        need(not any(key in fields for key in ("pid", "proc", "role", "stage")),
             "unresolved packet carries a fabricated process identity")
        return "unresolved"
    need(fields.get("pid", "").isdigit() and "proc" in fields,
         "resolved packet lacks process identity")
    return "target" if fields["pid"] == str(target_pid) else "other"


def verify_connection_origins(packets: list[tuple], target_flows: set[tuple],
                              target_pid: int) -> tuple[list[tuple], list[tuple]]:
    """Independently check the wire continuity behind inherited TCP labels.

    The product annotation is an inference. The raw witness and ETW tuple proof
    are checked separately by `verify`; a PID on this later frame is not a new
    operating-system observation of its sender.
    """
    origins = []
    close_origins = []
    for packet in packets:
        if product_fields(packet[4])["attr"] == "connection-origin":
            need(packet[0] in target_flows and packet[0][1] == "tcp",
                 "connection-origin labeled a peer or unproved flow")
    for flow in sorted(target_flows):
        if flow[1] != "tcp":
            continue
        epoch = None
        last_syn_sequence = None
        for packet in sorted((packet for packet in packets if packet[0] == flow),
                             key=lambda packet: packet[3]):
            payload, sequence, at, flags, ack = (packet[1], packet[2], packet[3],
                                                  packet[7], packet[8])
            fidelity = product_fields(packet[4])["attr"]
            need(sequence is not None and flags is not None and ack is not None,
                 "TCP frame lacks sequence or flag evidence")
            if epoch is not None and (at < epoch["syn_at"] or
                                      at - epoch["last_at"] > 30_000_000 or
                                      (epoch["first_fin_at"] is not None and
                                       at - epoch["first_fin_at"] > 30_000_000)):
                epoch = None
            initial_syn = bool(flags & 0x02 and not flags & 0x10)
            if initial_syn:
                need(not payload or fidelity != "connection-origin",
                     "connection-origin used a SYN with application data")
                same_isn_without_socket_proof = sequence == last_syn_sequence
                last_syn_sequence = sequence
                repeated = (epoch is not None and not payload and
                            sequence == epoch["syn_sequence"] and
                            epoch["first_fin_at"] is None)
                if not repeated:
                    epoch = None if payload else {
                        "syn_at": at, "syn_sequence": sequence,
                        "next_sequence": (sequence + 1) & 0xffffffff,
                        "last_ack": None, "last_payload": None,
                        "last_fin": None, "first_fin_at": None,
                        "last_at": at, "live_proof": False,
                        "same_isn_unproved": same_isn_without_socket_proof}
                else:
                    # The verifier has no socket-creation evidence to tell an
                    # exact retransmission from tuple reuse with the same ISN.
                    epoch["same_isn_unproved"] = True
            if epoch is None:
                need(fidelity != "connection-origin",
                     "connection-origin lacks a raw payload-free opening SYN")
                continue
            continuous = True
            if not initial_syn:
                repeated_payload = (epoch["last_payload"] is not None and
                                    (sequence, payload) == epoch["last_payload"])
                repeated_fin = bool(flags & 0x01 and
                                    epoch["last_fin"] == sequence)
                in_sequence = sequence == epoch["next_sequence"]
                continuous = in_sequence or repeated_payload or repeated_fin
                need(fidelity != "connection-origin" or continuous,
                     "connection-origin broke TCP sequence continuity")
                if continuous:
                    if flags & 0x10 and not repeated_payload and not repeated_fin:
                        if (epoch["last_ack"] is not None and
                            (ack - epoch["last_ack"]) & 0xffffffff >= 0x80000000):
                            need(fidelity != "connection-origin",
                                 "connection-origin acknowledgment regressed")
                            continuous = False
                        else:
                            epoch["last_ack"] = ack
                    if continuous and in_sequence:
                        epoch["next_sequence"] = (sequence + len(payload) +
                                                  bool(flags & 0x01)) & 0xffffffff
                        if payload:
                            epoch["last_payload"] = (sequence, payload)
                        if flags & 0x01:
                            epoch["last_fin"] = sequence
                elif fidelity == "live":
                    # A fresh socket answer is independent, but a sequence gap
                    # cannot establish this observed epoch's origin.
                    continue
            if (continuous and fidelity == "live" and
                    product_owner(packet[4], target_pid) == "target"):
                epoch["live_proof"] = True
            if fidelity == "connection-origin":
                need(epoch["live_proof"],
                     "connection-origin has no live owner proof before this packet")
                need(not epoch["same_isn_unproved"],
                     "connection-origin crossed a same-ISN SYN without socket proof")
                origins.append(packet)
                if flags & 0x01 or epoch["first_fin_at"] is not None:
                    close_origins.append(packet)
            epoch["last_at"] = max(epoch["last_at"], at)
            if continuous and flags & 0x01 and epoch["first_fin_at"] is None:
                epoch["first_fin_at"] = at
            if flags & 0x04:
                epoch = None
    return origins, close_origins


def match_target_occurrences(raw_packets: list[tuple], product_packets: list[tuple],
                             target_flows: set[tuple]) -> dict[int, dict]:
    """Pair each product packet with one exact raw occurrence, not just a hash."""
    raw_groups = defaultdict(list)
    product_groups = defaultdict(list)
    for position, packet in enumerate(raw_packets):
        if packet[0] in target_flows:
            raw_groups[packet[0], packet[5]].append((position, packet))
    for position, packet in enumerate(product_packets):
        if packet[0] in target_flows:
            product_groups[packet[0], packet[5]].append((position, packet))
    need(raw_groups.keys() == product_groups.keys(),
         "target packet flow and identity differ from Npcap witness")
    occurrences = {}
    raw_ordinals = Counter()
    for packet in raw_packets:
        if packet[0] not in target_flows:
            continue
        key = packet[0], packet[5], packet[3]
        raw_ordinals[key] += 1
        occurrences[id(packet)] = raw_ordinals[key]
    paired = {}
    for key, raw_group in raw_groups.items():
        product_group = product_groups[key]
        need(len(raw_group) == len(product_group),
             "target packet occurrence count differs from Npcap witness")
        raw_group.sort(key=lambda item: (item[1][3], item[0]))
        product_group.sort(key=lambda item: (item[1][3], item[0]))
        for (_, raw), (_, product) in zip(raw_group, product_group):
            need(abs(raw[3] - product[3]) <= 10_000,
                 "target packet timestamps differ by more than 10 ms")
            paired[id(product)] = {
                "flow": list(raw[0]), "frame_sha256": raw[5],
                "raw_timestamp_us": raw[3],
                "occurrence": occurrences[id(raw)]}
        # Equal bytes and timestamps carry no identity with which to separate
        # two copies. Mixed annotations could be paired in either order.
        by_raw_instant = defaultdict(set)
        for (_, raw), (_, product) in zip(raw_group, product_group):
            by_raw_instant[raw[3]].add(product[4])
        need(all(len(annotations) == 1 for annotations in by_raw_instant.values()),
             "indistinguishable retransmits have conflicting annotations")
    return paired


def verify(manifest: dict) -> dict:
    need(manifest.get("schema") == "fragcap-s217-native-v1",
         "unknown evidence schema")
    raw_path = Path(manifest["raw_capture"])
    product_path = Path(manifest["product_capture"])
    jsonl_path = Path(manifest["product_jsonl"])
    need(raw_path.resolve() != product_path.resolve(),
         "independent witness and product capture share one file")
    need(jsonl_path.resolve() not in (raw_path.resolve(),
                                      product_path.resolve()),
         "product JSON Lines path collides with a pcapng witness")
    raw = pcapng(raw_path)
    product = pcapng(product_path)
    jsonl_packet_count = verify_jsonl_packet_sink(jsonl_path, product)
    need(not raw["application"].startswith("fragcap/") and
         product["application"].startswith("fragcap/"),
         "recorder provenance does not establish independence")
    need(raw["interfaces"] == product["interfaces"],
         "recorders did not select the same interface set")
    raw_stats = manifest.get("raw_driver_stats")
    need(isinstance(raw_stats, dict), "raw Npcap stats unavailable")
    need(all(key in raw_stats for key in ("received", "interface_dropped",
                                           "kernel_dropped")),
         "raw driver stats unavailable")
    driver_keys = ("received", "interface_dropped", "kernel_dropped")
    driver_stats = {key: raw_stats[key] for key in driver_keys}
    need(len(raw["interfaces"]) == 1 and
         raw["statistics"].get(0) == driver_stats,
         "independent Npcap file disagrees with its handle statistics")
    local_keys = ("broad_observed_frames", "fixture_retained_frames",
                  "local_fixture_omitted_frames", "local_retention_port")
    need(all(key in raw_stats for key in local_keys),
         "independent Npcap local-retention accounting unavailable")
    observed, retained, omitted, port = (raw_stats[key] for key in local_keys)
    need(all(type(value) is int and value >= 0 for value in
             (observed, retained, omitted)) and
         type(port) is int and 1 <= port <= 65535 and
         observed == retained + omitted and retained == len(raw["packets"]) and
         all(port in (packet[0][3], packet[0][5])
             for packet in raw["packets"]),
         "independent Npcap local-retention accounting or port disagrees")
    for label, row in (("raw", raw_stats), *(
            (f"product interface {i}", product["statistics"].get(i))
            for i in range(len(product["interfaces"])))):
        need(isinstance(row, dict) and
             all(key in row for key in ("received", "interface_dropped",
                                       "kernel_dropped")),
             f"{label} driver stats unavailable")
        need(row["interface_dropped"] == row["kernel_dropped"] == 0,
             f"{label} driver reported loss")
    target = manifest["target"]
    need(type(target.get("pid")) is int and target.get("generation"),
         "target PID or generation missing")
    sent = manifest["sent"]
    need(sent and len({row["marker"] for row in sent}) == len(sent),
         "sent marker ledger empty or duplicated")
    need({"target", "unrelated"} <= {row.get("role") for row in sent},
         "target or unrelated marker absent")
    need({"control", "short"} <= {row.get("flow_role") for row in sent},
         "control or short flow absent")
    variant = manifest["variant"]
    need(variant in ("idle", "saturated"), "unknown refresh-cooldown variant")
    if variant == "saturated":
        need(sum(row.get("role") == "unrelated" and
                 row.get("flow_role") == "cooldown" for row in sent) == 1,
             "saturated variant needs one unrelated cooldown-consuming flow")
    raw_markers = markers(raw["packets"])
    product_markers = markers(product["packets"])
    target_flows = {tuple_key(row) for row in sent
                    if row["role"] == "target"}
    raw_target_packets = Counter(packet[5]
                                 for packet in raw["packets"]
                                 if packet[0] in target_flows)
    product_target_packets = Counter(packet[5]
                                     for packet in product["packets"]
                                     if packet[0] in target_flows)
    need(raw_target_packets == product_target_packets,
         "target outbound packet identity or count differs from Npcap witness")
    need(all(packet[9] for capture in (raw, product)
             for packet in capture["packets"] if packet[0] in target_flows),
         "target packet continuity cannot be proved from a truncated frame")
    need(all(product_owner(packet[4], target["pid"]) == "target"
             for packet in product["packets"] if packet[0] in target_flows),
         "target outbound packet was retained without exact target ownership")
    paired = match_target_occurrences(
        raw["packets"], product["packets"], target_flows)
    origin_packets, close_origin_packets = verify_connection_origins(
        product["packets"], target_flows, target["pid"])
    unrelated_flows = {tuple_key(row) for row in sent
                       if row["role"] == "unrelated"}
    need(all(product_owner(packet[4], target["pid"]) == "unresolved"
             for packet in product["packets"] if packet[0] in unrelated_flows),
         "known unrelated packet entered target output")
    control = short = cooldown = None
    for row in sent:
        flow = tuple_key(row)
        marker = row["marker"]
        need(re.fullmatch(r"S217-[0-9a-f]{16}", marker) is not None,
             "invalid fixture marker")
        key = flow, marker
        need(len(raw_markers.get(key, [])) == 1,
             f"independent Npcap witness lacks unique marker {marker}")
        need(sum(len(hits) for (observed, name), hits in raw_markers.items()
                 if name == marker and observed != flow) == 0,
             f"raw witness placed {marker} on another tuple")
        matches = [event for event in manifest["etw"]
                   if tuple_key(event) == flow]
        need(matches, f"ETW lacks exact tuple for {marker}")
        product_hits = product_markers.get(key, [])
        if row["role"] == "target":
            need(any(event.get("pid") == target["pid"] and
                     event.get("generation") == target["generation"]
                     for event in matches),
                 f"ETW owner mismatch for {marker}")
            need(len(product_hits) == 1,
                 f"Fragcap lacks unique target marker {marker}")
            need(sum(len(hits) for (observed, name), hits in product_markers.items()
                     if name == marker and observed != flow) == 0,
                 f"Fragcap placed target marker {marker} on another tuple")
            need(all(comment.startswith("fragcap:") and
                     f"pid={target['pid']}" in
                     comment.removeprefix("fragcap:").split(";")
                     for comment in product_hits[0]),
                 f"Fragcap owner annotation mismatch for {marker}")
        elif row["role"] == "unrelated":
            need(all(event.get("pid") != target["pid"] or
                     event.get("generation") != target["generation"]
                     for event in matches),
                 "unrelated ETW event reused target identity")
            need(len(product_hits) <= 1 and
                 all(product_owner(comment, target["pid"]) == "unresolved"
                     for hit in product_hits for comment in hit),
                 f"unrelated marker carried a target or other owner: {marker}")
        else:
            raise InvalidEvidence("unknown sent-ledger role")
        if row.get("flow_role") == "control":
            control = row["start_us"], row["end_us"]
        elif row.get("flow_role") == "short":
            need(200_000 <= row["end_us"] - row["start_us"] <= 300_000,
                 "short flow did not last 200-300 ms")
            short = row["start_us"]
        elif row.get("flow_role") == "cooldown":
            need(row["role"] == "unrelated",
                 "cooldown-pressure flow must be unrelated")
            cooldown = row["end_us"]
    need(control is not None and short is not None and
         control[0] + 250_000 <= short < control[1],
         "control flow did not span a short opening after trigger floor")
    if variant == "saturated":
        # This proves sender order only. Waiting for Fragcap's accepted claim
        # and preparing the short socket can exceed 200 ms after the cooldown
        # send. The runner separately proves the actual accepted claim was
        # within 200 ms before the short opening.
        need(cooldown is not None and 0 <= short - cooldown,
             "short flow did not follow cooldown-pressure flow")
    result = {"schema": SCHEMA, "case_id": manifest["case_id"],
              "verdict": "packet_parity",
              "product_jsonl_packet_count": jsonl_packet_count,
              "target_outbound_packets": sum(raw_target_packets.values()),
              "connection_origin_frames": len(origin_packets),
              "close_origin_receipts": [paired[id(packet)]
                                        for packet in close_origin_packets],
              "target_markers": sum(row["role"] == "target" for row in sent),
              "unrelated_markers": sum(row["role"] == "unrelated" for row in sent),
              "unrelated_unresolved_retained": sum(
                  len(product_markers.get((tuple_key(row), row["marker"]), []))
                  for row in sent if row["role"] == "unrelated")}
    if cooldown is not None:
        result["cooldown_pressure_interval_us"] = short - cooldown
        result["cooldown_pressure_owner"] = "unrelated"
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    args = parser.parse_args()
    try:
        document = json.loads(args.manifest.read_text(encoding="utf-8"))
        print(json.dumps(verify(document), sort_keys=True))
        return 0
    except (InvalidEvidence, OSError, KeyError, ValueError) as exc:
        print(json.dumps({"verdict": "inconclusive", "reason": str(exc)}),
              file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
