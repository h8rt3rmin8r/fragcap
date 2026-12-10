#!/usr/bin/env python3
"""Bounded independent Npcap witness for the private S217 no-game fixture.

This uses a second pcap handle, separate from Fragcap, with an explicit broad
IP driver filter. The owned handle reports its own driver counters at shutdown.
An optional independent, offline port predicate limits retained packet bytes
to the fixture peer; it does not narrow the handle's driver admission.
"""
from __future__ import annotations

import ctypes
import struct
import threading
from pathlib import Path


class WitnessError(RuntimeError):
    pass


# A finite per-handle Npcap driver buffer. This is independent of the 32 MiB
# bounded witness output file and Fragcap's separate userspace queues.
NPCAP_KERNEL_BUFFER_BYTES = 8 << 20


class Timeval(ctypes.Structure):
    _fields_ = [("sec", ctypes.c_long), ("usec", ctypes.c_long)]


class PcapHeader(ctypes.Structure):
    _fields_ = [("ts", Timeval), ("captured", ctypes.c_uint),
                ("original", ctypes.c_uint)]


class BpfProgram(ctypes.Structure):
    _fields_ = [("length", ctypes.c_uint),
                ("instructions", ctypes.c_void_p)]


class PcapStats(ctypes.Structure):
    _fields_ = [("received", ctypes.c_uint),
                ("dropped", ctypes.c_uint),
                ("interface_dropped", ctypes.c_uint)]


class PcapIf(ctypes.Structure):
    pass


PcapIf._fields_ = [("next", ctypes.POINTER(PcapIf)),
                   ("name", ctypes.c_char_p),
                   ("description", ctypes.c_char_p),
                   ("addresses", ctypes.c_void_p),
                   ("flags", ctypes.c_uint)]


def block(kind: int, body: bytes) -> bytes:
    body += bytes((-len(body)) % 4)
    size = len(body) + 12
    return struct.pack("<II", kind, size) + body + struct.pack("<I", size)


def option(code: int, data: bytes) -> bytes:
    return struct.pack("<HH", code, len(data)) + data + bytes((-len(data)) % 4)


def section_header() -> bytes:
    return block(0x0A0D0D0A, b"\x4d\x3c\x2b\x1a" +
                 struct.pack("<HHq", 1, 0, -1) +
                 option(4, b"s217-independent-npcap/1") +
                 struct.pack("<HH", 0, 0))


def interface_description(link_type: int, device: str,
                          retain_port: int | None = None) -> bytes:
    retention = (option(1, f"driver=ip or ip6; local=port {retain_port}"
                        .encode("ascii")) if retain_port is not None else b"")
    return block(1, struct.pack("<HHI", link_type, 0, 65535) +
                 option(2, device.encode("utf-8")) +
                 retention +
                 option(9, b"\x06") + struct.pack("<HH", 0, 0))


def enhanced_packet(ts_us: int, frame: bytes, original: int) -> bytes:
    return block(6, struct.pack("<IIIII", 0, ts_us >> 32,
                                ts_us & 0xFFFFFFFF,
                                len(frame), original) +
                 frame + bytes((-len(frame)) % 4))


def interface_statistics(stats: dict) -> bytes:
    return block(5, struct.pack("<III", 0, 0, 0) +
                 option(4, struct.pack("<Q", stats["received"])) +
                 option(5, struct.pack("<Q", stats["interface_dropped"])) +
                 option(7, struct.pack("<Q", stats["kernel_dropped"])) +
                 struct.pack("<HH", 0, 0))


def load_pcap():
    if not hasattr(ctypes, "WinDLL"):
        raise WitnessError("native Npcap witness requires Windows")
    lib = ctypes.WinDLL("wpcap.dll")
    lib.pcap_lib_version.argtypes = []
    lib.pcap_lib_version.restype = ctypes.c_char_p
    lib.pcap_create.argtypes = [ctypes.c_char_p, ctypes.c_char_p]
    lib.pcap_create.restype = ctypes.c_void_p
    for setter in ("pcap_set_snaplen", "pcap_set_promisc",
                   "pcap_set_timeout", "pcap_set_buffer_size"):
        function = getattr(lib, setter)
        function.argtypes = [ctypes.c_void_p, ctypes.c_int]
        function.restype = ctypes.c_int
    lib.pcap_activate.argtypes = [ctypes.c_void_p]
    lib.pcap_activate.restype = ctypes.c_int
    lib.pcap_compile.argtypes = [
        ctypes.c_void_p, ctypes.POINTER(BpfProgram), ctypes.c_char_p,
        ctypes.c_int, ctypes.c_uint]
    lib.pcap_compile.restype = ctypes.c_int
    lib.pcap_setfilter.argtypes = [ctypes.c_void_p, ctypes.POINTER(BpfProgram)]
    lib.pcap_setfilter.restype = ctypes.c_int
    lib.pcap_offline_filter.argtypes = [
        ctypes.POINTER(BpfProgram), ctypes.POINTER(PcapHeader),
        ctypes.POINTER(ctypes.c_ubyte)]
    lib.pcap_offline_filter.restype = ctypes.c_int
    lib.pcap_freecode.argtypes = [ctypes.POINTER(BpfProgram)]
    lib.pcap_freecode.restype = None
    lib.pcap_datalink.argtypes = [ctypes.c_void_p]
    lib.pcap_datalink.restype = ctypes.c_int
    lib.pcap_next_ex.argtypes = [
        ctypes.c_void_p, ctypes.POINTER(ctypes.POINTER(PcapHeader)),
        ctypes.POINTER(ctypes.POINTER(ctypes.c_ubyte))]
    lib.pcap_next_ex.restype = ctypes.c_int
    lib.pcap_stats.argtypes = [ctypes.c_void_p, ctypes.POINTER(PcapStats)]
    lib.pcap_stats.restype = ctypes.c_int
    lib.pcap_breakloop.argtypes = [ctypes.c_void_p]
    lib.pcap_breakloop.restype = None
    lib.pcap_geterr.argtypes = [ctypes.c_void_p]
    lib.pcap_geterr.restype = ctypes.c_char_p
    lib.pcap_close.argtypes = [ctypes.c_void_p]
    lib.pcap_close.restype = None
    lib.pcap_findalldevs.argtypes = [ctypes.POINTER(ctypes.POINTER(PcapIf)),
                                    ctypes.c_char_p]
    lib.pcap_findalldevs.restype = ctypes.c_int
    lib.pcap_freealldevs.argtypes = [ctypes.POINTER(PcapIf)]
    lib.pcap_freealldevs.restype = None
    version = lib.pcap_lib_version()
    if not version:
        raise WitnessError("Npcap reported no library version")
    return lib, version.decode("utf-8", "replace")


def list_devices() -> list[str]:
    lib, _ = load_pcap()
    first = ctypes.POINTER(PcapIf)()
    error = ctypes.create_string_buffer(256)
    if lib.pcap_findalldevs(ctypes.byref(first), error) != 0:
        raise WitnessError("Npcap adapter inventory failed: " +
                           error.value.decode("utf-8", "replace"))
    names = []
    try:
        current = first
        while current:
            names.append(current.contents.name.decode("utf-8", "replace"))
            if len(names) > 256:
                raise WitnessError("Npcap adapter inventory exceeded bound")
            current = current.contents.next
    finally:
        if first:
            lib.pcap_freealldevs(first)
    return names


def configure_inactive_handle(lib, handle: int) -> None:
    """Request a bounded driver buffer before activating the independent handle.

    Check every setter instead of silently falling back to Npcap defaults.
    The caller owns and closes `handle` on any failure.
    """
    for stage, value in (("snaplen", 65535), ("promisc", 0),
                         ("timeout", 50),
                         ("buffer_size", NPCAP_KERNEL_BUFFER_BYTES)):
        if getattr(lib, f"pcap_set_{stage}")(handle, value) != 0:
            raise WitnessError(f"independent Npcap {stage} configuration failed")
    if lib.pcap_activate(handle) != 0:
        raise WitnessError("independent Npcap activation failed")


class NpcapWitness:
    """One owner, one second pcap handle, one bounded packet file."""

    def __init__(self, device: str, path: Path, max_bytes: int = 32 << 20,
                 retain_port: int | None = None):
        if (not device or path.exists() or max_bytes < (1 << 20) or
                (retain_port is not None and not 1 <= retain_port <= 65535)):
            raise WitnessError("device, absent output, or finite size bound invalid")
        self.device = device
        self.path = path
        self.max_bytes = max_bytes
        self.retain_port = retain_port
        self.ready = threading.Event()
        self.stopping = threading.Event()
        self._handle_lock = threading.Lock()
        self.thread: threading.Thread | None = None
        self.handle: int | None = None
        self.error: str | None = None
        self.stats: dict | None = None
        self.frames = 0
        self.observed_frames = 0
        self.locally_omitted_frames = 0

    def start(self) -> None:
        self.thread = threading.Thread(target=self._run, name="s217-npcap",
                                       daemon=False)
        self.thread.start()
        if not self.ready.wait(8):
            self.stop()
            raise WitnessError("independent Npcap handle did not arm in 8 seconds")
        if self.error:
            raise WitnessError(self.error)

    def stop(self) -> dict:
        self.stopping.set()
        with self._handle_lock:
            if self.handle is not None:
                self._lib.pcap_breakloop(self.handle)
        if self.thread is not None:
            self.thread.join(5)
            if self.thread.is_alive():
                raise WitnessError("independent Npcap handle did not stop")
        if self.error:
            raise WitnessError(self.error)
        if self.stats is None:
            raise WitnessError("independent Npcap driver stats unavailable")
        return self.stats

    def _close_handle(self, handle: int) -> None:
        # `stop()` can run from the owner thread while the packet thread
        # reaches its finally block. Never break a handle after pcap_close.
        with self._handle_lock:
            self._lib.pcap_close(handle)
            self.handle = None

    def _run(self) -> None:
        handle = None
        retain_program = None
        try:
            self._lib, _ = load_pcap()
            error = ctypes.create_string_buffer(256)
            handle = self._lib.pcap_create(self.device.encode("utf-8"), error)
            if not handle:
                raise WitnessError("cannot create independent Npcap handle: " +
                                   error.value.decode("utf-8", "replace"))
            with self._handle_lock:
                self.handle = handle
            configure_inactive_handle(self._lib, handle)
            program = BpfProgram()
            if self._lib.pcap_compile(handle, ctypes.byref(program),
                                      b"ip or ip6", 1, 0xFFFFFFFF) != 0:
                raise WitnessError("independent broad IP filter rejected")
            try:
                if self._lib.pcap_setfilter(handle, ctypes.byref(program)) != 0:
                    raise WitnessError("independent broad IP filter install failed")
            finally:
                self._lib.pcap_freecode(ctypes.byref(program))
            if self.retain_port is not None:
                retain_program = BpfProgram()
                expression = f"port {self.retain_port}".encode("ascii")
                if self._lib.pcap_compile(handle, ctypes.byref(retain_program),
                                          expression, 1, 0xFFFFFFFF) != 0:
                    raise WitnessError("independent local fixture-port predicate rejected")
            link = self._lib.pcap_datalink(handle)
            if link not in (0, 1, 101):
                raise WitnessError(f"unsupported Npcap link type {link}")
            with self.path.open("xb") as output:
                output.write(section_header())
                output.write(interface_description(link, self.device,
                                                   self.retain_port))
                output.flush()
                self.ready.set()
                while not self.stopping.is_set():
                    header = ctypes.POINTER(PcapHeader)()
                    payload = ctypes.POINTER(ctypes.c_ubyte)()
                    state = self._lib.pcap_next_ex(
                        handle, ctypes.byref(header), ctypes.byref(payload))
                    if state == 0:
                        continue
                    if state == -2 and self.stopping.is_set():
                        break
                    if state != 1:
                        raise WitnessError("independent Npcap packet read failed")
                    self.observed_frames += 1
                    if (retain_program is not None and
                            self._lib.pcap_offline_filter(
                                ctypes.byref(retain_program), header, payload) == 0):
                        self.locally_omitted_frames += 1
                        continue
                    snap = header.contents
                    packet = ctypes.string_at(payload, snap.captured)
                    output.write(enhanced_packet(
                        snap.ts.sec * 1_000_000 + snap.ts.usec,
                        packet, snap.original))
                    self.frames += 1
                    if output.tell() > self.max_bytes:
                        raise WitnessError("independent packet file reached size bound")
                measured = PcapStats()
                if self._lib.pcap_stats(handle, ctypes.byref(measured)) != 0:
                    raise WitnessError("independent Npcap stats read failed")
                self.stats = {
                    "received": int(measured.received),
                    "interface_dropped": int(measured.interface_dropped),
                    "kernel_dropped": int(measured.dropped),
                    "broad_observed_frames": self.observed_frames,
                    "fixture_retained_frames": self.frames,
                    "local_fixture_omitted_frames":
                        self.locally_omitted_frames,
                    "local_retention_port": self.retain_port}
                output.write(interface_statistics(self.stats))
                output.flush()
        except Exception as exc:
            self.error = str(exc)
            self.ready.set()
        finally:
            if retain_program is not None:
                self._lib.pcap_freecode(ctypes.byref(retain_program))
            if handle:
                self._close_handle(handle)
            self.ready.set()
