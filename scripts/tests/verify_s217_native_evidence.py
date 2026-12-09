#!/usr/bin/env python3
"""Check an S217 native short-flow case against two pcapng files and ETW facts.

The controlled runner supplies a sent marker ledger and exact process-generation
ETW rows. This reader checks the actual raw Npcap and Fragcap packet files. It
does not launch a capture or infer packet ownership from ETW alone.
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


def flow_payload(frame: bytes, link: int) -> tuple[tuple, bytes, int | None]:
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
        return (), b"", None
    if proto == 6:
        need(at + 20 <= end, "short TCP header")
        sport, dport, sequence = struct.unpack_from("!HHI", frame, at)
        size = (frame[at + 12] >> 4) * 4
        need(size >= 20 and at + size <= end, "invalid TCP header size")
        return (family, "tcp", src, sport, dst, dport), frame[at + size:end], sequence
    if proto == 17:
        need(at + 8 <= end, "short UDP header")
        sport, dport, size = struct.unpack_from("!HHH", frame, at)
        need(size >= 8 and at + size <= end, "invalid UDP size")
        return (family, "udp", src, sport, dst, dport), frame[at + 8:at + size], None
    return (), b"", None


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
            flow, payload, sequence = flow_payload(
                frame, interfaces[iface][0])
            if flow:
                packets.append((flow, payload, sequence, (high << 32) | low,
                                comment,
                                hashlib.sha256(frame).hexdigest(),
                                frame_fingerprint(frame)))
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


def product_owner(comment: str, target_pid: int) -> str:
    """Classify a product packet without inventing an owner from its tuple."""
    need(comment.startswith("fragcap:"), "product packet lacks attribution annotation")
    fields = {}
    for item in comment[len("fragcap:"):].split(";"):
        need("=" in item, "malformed product attribution annotation")
        key, value = item.split("=", 1)
        need(key and key not in fields, "duplicate product annotation key")
        fields[key] = value
    fidelity = fields.get("attr")
    need(fidelity in ("none", "live", "retained", "direct-route"),
         "product attribution fidelity missing or invalid")
    if fidelity == "none":
        need(not any(key in fields for key in ("pid", "proc", "role", "stage")),
             "unresolved packet carries a fabricated process identity")
        return "unresolved"
    need(fields.get("pid", "").isdigit() and "proc" in fields,
         "resolved packet lacks process identity")
    return "target" if fields["pid"] == str(target_pid) else "other"


def verify(manifest: dict) -> dict:
    need(manifest.get("schema") == "fragcap-s217-native-v1",
         "unknown evidence schema")
    raw_path = Path(manifest["raw_capture"])
    product_path = Path(manifest["product_capture"])
    need(raw_path.resolve() != product_path.resolve(),
         "independent witness and product capture share one file")
    raw = pcapng(raw_path)
    product = pcapng(product_path)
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
    need(all(product_owner(packet[4], target["pid"]) == "target"
             for packet in product["packets"] if packet[0] in target_flows),
         "target outbound packet was retained without exact target ownership")
    unrelated_flows = {tuple_key(row) for row in sent
                       if row["role"] == "unrelated"}
    need(all(product_owner(packet[4], target["pid"]) == "unresolved"
             for packet in product["packets"] if packet[0] in unrelated_flows),
         "known unrelated packet entered target output")
    for fingerprint in raw_target_packets:
        raw_times = sorted(packet[3] for packet in raw["packets"]
                           if packet[0] in target_flows and
                           packet[5] == fingerprint)
        product_times = sorted(packet[3] for packet in product["packets"]
                               if packet[0] in target_flows and
                               packet[5] == fingerprint)
        need(all(abs(left - right) <= 10_000 for left, right in
                 zip(raw_times, product_times)),
             "target packet timestamps differ by more than 10 ms")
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
        need(cooldown is not None and 0 <= short - cooldown < 200_000,
             "short flow did not follow cooldown-pressure flow within 200 ms")
    result = {"schema": SCHEMA, "case_id": manifest["case_id"],
              "verdict": "packet_parity",
              "target_outbound_packets": sum(raw_target_packets.values()),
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
