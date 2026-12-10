#!/usr/bin/env python3
"""One-window S217 no-game native admission qualification.

Prepare with no elevation, then invoke run from one already elevated hidden
worker. All subprocesses are owned, noninteractive, and CREATE_NO_WINDOW.
Each of eight cases arms independent broad Npcap and exact network ETW before
Fragcap, waits for session.armed, starts a synthetic target, waits for the
target's stage.matched event, and only then releases its short-flow sequence.

This is a controlled native fixture, not an installed-product or game test.
The caller must approve the exact run directory before prepare. A passing run
removes its trace files after readback. A failed run retains the exact owned
scratch for diagnosis after attempting to stop its children and traces.
"""
from __future__ import annotations

import argparse
import ctypes
import hashlib
import ipaddress
import json
import os
import queue
import shutil
import socket
import subprocess
import sys
import threading
import time
import uuid
from collections import Counter, defaultdict, deque
from pathlib import Path

from s217_npcap_witness import NpcapWitness, list_devices, load_pcap
from verify_s217_native_evidence import pcapng, tuple_key, verify

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "integration" / "s217_native_client.rs"
ETW_HELPER = Path(__file__).with_name("Invoke-S217NativeEtw.ps1")
PRODUCT_TRACE_HELPER = Path(__file__).with_name("Invoke-S217ProductTraceStatus.ps1")
PRODUCT_OWNER_HELPER = Path(__file__).with_name("Invoke-S217ProductTraceOwner.ps1")
RUNNER = Path(__file__).resolve()
WITNESS = Path(__file__).with_name("s217_npcap_witness.py")
VERIFIER = Path(__file__).with_name("verify_s217_native_evidence.py")
CREATE_NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
SCHEMA = "fragcap-s217-native-v1"
PRODUCT_RETURN_WAIT_S = 30
COOLDOWN_SHORT_DELAY_S = 0.120
PRODUCT_STACK_CHECK_S = 8
PRODUCT_STOP_STALL_S = 5
PROCDUMP_TIMEOUT_S = 10
PROCDUMP = Path(r"C:\bin\procdump64.exe")
PROCDUMP_VERSION = "12.01"
PROCDUMP_SHA256 = "d1fc99ae304bd1d2bf28abeb62531da959e2431916194981b88c958fd713a8e6"
MAX_FAILURE_EVENT_BYTES = 16 * 1024 * 1024
CASES = [(family, protocol, variant)
         for family in ("ipv4", "ipv6")
         for protocol in ("tcp", "udp")
         for variant in ("idle", "saturated")]


class NativeError(RuntimeError):
    pass


def require(ok: bool, message: str) -> None:
    if not ok:
        raise NativeError(message)


def digest(path: Path) -> str:
    sha = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1 << 20), b""):
            sha.update(chunk)
    return sha.hexdigest()


def procdump_identity() -> dict:
    """Bind an optional synthetic-fixture diagnostic to the reviewed executable."""
    result = {"path": str(PROCDUMP), "version": PROCDUMP_VERSION,
              "expected_sha256": PROCDUMP_SHA256}
    try:
        observed = digest(PROCDUMP) if PROCDUMP.is_file() else None
    except OSError as exc:
        result.update(status="unavailable", detail=str(exc)[-300:])
        return result
    result["observed_sha256"] = observed
    result["status"] = ("available" if observed == PROCDUMP_SHA256 else
                        "missing" if observed is None else "hash_mismatch")
    return result


def stop_phase_stalled(receipts: dict[str, float], now: float) -> bool:
    start = receipts.get("etw_control_stop_start")
    complete = receipts.get("etw_control_stop_complete")
    return (start is not None and (complete is None or complete < start)
            and now - start >= PRODUCT_STOP_STALL_S)


def capture_stop_stack(plan: dict, case_dir: Path,
                       product: subprocess.Popen, timeout: float) -> dict:
    """Take one bounded clone minidump of this owned synthetic-case product."""
    identity = procdump_identity()  # Recheck immediately before execution.
    result = {"status": "not_captured", "product_pid": product.pid,
              "tool": identity, "dump": "fragcap-etw-stop-hang.dmp"}
    dump = case_dir / result["dump"]
    prepared = plan.get("procdump")
    if (not isinstance(prepared, dict) or
            prepared.get("path") != str(PROCDUMP) or
            prepared.get("version") != PROCDUMP_VERSION or
            prepared.get("expected_sha256") != PROCDUMP_SHA256):
        result["reason"] = "prepared ProcDump identity is unavailable"
    elif identity["status"] != "available":
        result["reason"] = "hash-pinned ProcDump unavailable"
    elif product.poll() is not None:
        result["reason"] = "product exited before stack snapshot"
    elif dump.exists():
        result["reason"] = "exact dump path already occupied"
    else:
        command = [str(PROCDUMP), "-accepteula", "-r", "-mm",
                   str(product.pid), str(dump)]
        try:
            completed = subprocess.run(
                command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                stderr=subprocess.PIPE, text=True, errors="replace",
                timeout=timeout, creationflags=CREATE_NO_WINDOW,
                check=False)
            result["tool_exit_code"] = completed.returncode
            result["stdout_tail"] = completed.stdout.replace("\x00", "")[-1200:]
            result["stderr_tail"] = completed.stderr.replace("\x00", "")[-1200:]
            if completed.returncode == 0 and dump.is_file() and dump.stat().st_size:
                result.update(status="captured", dump_bytes=dump.stat().st_size,
                              dump_sha256=digest(dump))
            else:
                result["reason"] = "ProcDump did not produce a complete minidump"
        except (OSError, subprocess.TimeoutExpired) as exc:
            result["reason"] = f"{type(exc).__name__}: {exc}"[-400:]
    try:
        (case_dir / "etw-stop-stack.json").write_text(
            json.dumps(result, sort_keys=True, indent=2) + "\n",
            encoding="utf-8")
    except OSError as exc:
        result["record_error"] = f"{type(exc).__name__}: {exc}"[-300:]
    return result


def wait_product_with_stop_diagnostic(
        product: subprocess.Popen, receipts: dict[str, float],
        plan: dict, case_dir: Path) -> dict | None:
    """Use one absolute deadline; snapshot only a proven stalled STOP phase."""
    began = time.monotonic()
    deadline = began + PRODUCT_RETURN_WAIT_S
    diagnostic = None
    while True:
        now = time.monotonic()
        remaining = deadline - now
        if remaining <= 0:
            raise subprocess.TimeoutExpired(product.args, PRODUCT_RETURN_WAIT_S)
        try:
            product.wait(timeout=min(0.25, remaining))
            return diagnostic
        except subprocess.TimeoutExpired:
            pass
        now = time.monotonic()
        if (diagnostic is None and now - began >= PRODUCT_STACK_CHECK_S
                and stop_phase_stalled(receipts, now)
                and product.poll() is None):
            remaining = deadline - now
            if remaining > 0:
                diagnostic = capture_stop_stack(
                    plan, case_dir, product,
                    min(PROCDUMP_TIMEOUT_S, remaining))


def hidden_run(command: list[str], timeout: float = 15,
               input_text: str | None = None) -> subprocess.CompletedProcess:
    result = subprocess.run(command, input=input_text, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            stdin=subprocess.DEVNULL if input_text is None else None,
                            timeout=timeout, creationflags=CREATE_NO_WINDOW,
                            check=False)
    if result.returncode:
        raise NativeError(f"hidden child failed ({Path(command[0]).name}, "
                          f"code {result.returncode}): "
                          f"{result.stderr.strip()[-600:]}")
    return result


def preflight(fragcap: Path, run_dir: Path, adapter: str) -> dict:
    require(os.name == "nt", "native qualification requires Windows")
    require(fragcap.is_absolute() and fragcap.is_file(),
            "exact Fragcap candidate executable is absent")
    require(run_dir.is_absolute() and run_dir.parent.is_dir() and
            not run_dir.is_symlink(), "approved run directory parent is absent")
    require(adapter and "\x00" not in adapter,
            "exact Npcap adapter name is required")
    require(all(path.is_file() for path in
                (SOURCE, ETW_HELPER, PRODUCT_TRACE_HELPER,
                 PRODUCT_OWNER_HELPER, RUNNER, WITNESS, VERIFIER)),
            "a native fixture source or helper is absent")
    rustc = shutil.which("rustc")
    pwsh = shutil.which("pwsh")
    require(rustc is not None and pwsh is not None,
            "rustc and PowerShell 7 are required")
    _, version = load_pcap()
    require(adapter in list_devices(), "exact adapter absent from Npcap inventory")
    hidden_run([pwsh, "-NoProfile", "-NonInteractive", "-File",
                str(ETW_HELPER), "-Help"], timeout=8)
    # Exercise argument binding and the module import without starting ETW.
    # WhatIf must reach the helper's explicit no-effect refusal.
    probe = subprocess.run(
        [pwsh, "-NoProfile", "-NonInteractive", "-File",
         str(ETW_HELPER), "-Action", "Start", "-TraceName",
         f"fragcap-field-{uuid.uuid4().hex}-net", "-TracePath",
         str(run_dir / "preflight-absent.etl"), "-WhatIf"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        timeout=8, creationflags=CREATE_NO_WINDOW)
    require(probe.returncode == 1 and
            "start was not authorized" in probe.stderr,
            "ETW no-effect preflight did not reach the expected refusal")
    hidden_run([str(fragcap), "--version"], timeout=8)
    return {"fragcap_sha256": digest(fragcap),
            "client_source_sha256": digest(SOURCE),
            "etw_helper_sha256": digest(ETW_HELPER),
            "product_trace_helper_sha256": digest(PRODUCT_TRACE_HELPER),
            "product_owner_helper_sha256": digest(PRODUCT_OWNER_HELPER),
            "runner_sha256": digest(RUNNER),
            "witness_sha256": digest(WITNESS),
            "verifier_sha256": digest(VERIFIER),
            "npcap_version": version,
            "adapter": adapter, "rustc": rustc, "pwsh": pwsh,
            "procdump": procdump_identity()}


def prepare(fragcap: Path, run_dir: Path, adapter: str) -> dict:
    proof = preflight(fragcap, run_dir, adapter)
    require(not run_dir.exists(), "exact run directory already exists")
    run_dir.mkdir()
    try:
        target = run_dir / "s217-target.exe"
        hidden_run([proof["rustc"], "--edition=2021", str(SOURCE),
                    "-o", str(target)], timeout=30)
        unrelated = run_dir / "s217-unrelated.exe"
        shutil.copyfile(target, unrelated)
        db = run_dir / "local.db"
        hidden_run([str(fragcap), "--json", "targets", "add",
                    "S217 fixture", "--handle", "s217_fixture",
                    "--db", str(db), "--exe", str(target),
                    "--socket-holder", "yes"], timeout=15)
        proof.update({"schema": SCHEMA, "fragcap": str(fragcap),
                      "target_sha256": digest(target),
                      "unrelated_sha256": digest(unrelated),
                      "target": str(target), "unrelated": str(unrelated),
                      "local_db": str(db), "local_db_sha256": digest(db)})
        (run_dir / "plan.json").write_text(json.dumps(proof, indent=2),
                                           encoding="utf-8")
        return {"status": "prepared", "run_dir": str(run_dir),
                "cases": len(CASES), "fragcap_sha256": proof["fragcap_sha256"],
                "npcap_version": proof["npcap_version"]}
    except BaseException:
        cleanup_exact(run_dir)
        raise


def cleanup_exact(run_dir: Path) -> None:
    resolved = run_dir.resolve(strict=False)
    require(resolved == run_dir.absolute() and not run_dir.is_symlink(),
            "refusing cleanup outside the exact named run directory")
    if run_dir.exists():
        shutil.rmtree(run_dir)
    require(not run_dir.exists(), "owned run directory remained after cleanup")


def child_start_us(proc: subprocess.Popen) -> tuple[str, int]:
    """Read the creation FILETIME from this exact owned process handle."""
    class FILETIME(ctypes.Structure):
        _fields_ = [("low", ctypes.c_uint32), ("high", ctypes.c_uint32)]
    created = FILETIME()
    exited = FILETIME()
    kernel = FILETIME()
    user = FILETIME()
    ok = ctypes.windll.kernel32.GetProcessTimes(
        ctypes.c_void_p(int(proc._handle)), ctypes.byref(created),
        ctypes.byref(exited), ctypes.byref(kernel), ctypes.byref(user))
    require(bool(ok), "cannot read owned child creation time")
    value = (created.high << 32) | created.low
    return str(value), (value - 116444736000000000) // 10


class Peer:
    def __init__(self, family: str, protocol: str):
        self.family, self.protocol = family, protocol
        self.stop_event = threading.Event()
        af = socket.AF_INET if family == "ipv4" else socket.AF_INET6
        kind = socket.SOCK_STREAM if protocol == "tcp" else socket.SOCK_DGRAM
        self.sock = None
        local_ip = "127.0.0.1" if family == "ipv4" else "::1"
        # Loopback flow-key ordering puts the lower port first. A high peer
        # leaves the ephemeral senders room below it. The sender still checks
        # every actual socket before sending a marker.
        for port in range(65535, 64999, -1):
            candidate = socket.socket(af, kind)
            try:
                candidate.bind((local_ip, port))
            except OSError:
                candidate.close()
                continue
            self.sock = candidate
            break
        require(self.sock is not None, "no high-port loopback peer available")
        self.sock.settimeout(0.1)
        self.address = self.sock.getsockname()
        if protocol == "tcp":
            self.sock.listen(8)
        self.thread = threading.Thread(target=self._serve, name="s217-peer")
        self.clients: list[threading.Thread] = []

    def start(self) -> None:
        self.thread.start()

    def _client(self, conn: socket.socket) -> None:
        try:
            conn.settimeout(0.1)
            while not self.stop_event.is_set():
                try:
                    if not conn.recv(1024):
                        break
                except socket.timeout:
                    continue
        finally:
            conn.close()

    def _serve(self) -> None:
        while not self.stop_event.is_set():
            try:
                if self.protocol == "tcp":
                    conn, _ = self.sock.accept()
                    worker = threading.Thread(target=self._client,
                                              args=(conn,), name="s217-peer-client")
                    worker.start()
                    self.clients.append(worker)
                else:
                    self.sock.recvfrom(1024)
            except socket.timeout:
                continue
            except OSError:
                if not self.stop_event.is_set():
                    raise
                break

    def close(self) -> None:
        self.stop_event.set()
        self.sock.close()
        self.thread.join(3)
        for worker in self.clients:
            worker.join(3)
        require(not self.thread.is_alive() and
                all(not worker.is_alive() for worker in self.clients),
                "owned socket peer did not stop")


def etw(action: str, plan: dict, name: str, trace: Path,
        output: Path | None = None, pids: list[int] | None = None) -> dict:
    command = [plan["pwsh"], "-NoProfile", "-NonInteractive", "-File",
               str(ETW_HELPER), "-Action", action, "-TraceName", name,
               "-TracePath", str(trace), "-Confirm:$false"]
    if output is not None:
        command += ["-OutputPath", str(output)]
    if pids:
        command += ["-ExpectedPidCsv", ",".join(str(pid) for pid in pids)]
    result = hidden_run(command, timeout={"Start": 15, "Stop": 25,
                                          "StopRead": 90, "Read": 90,
                                          "Query": 15}[action])
    return json.loads(result.stdout.strip().splitlines()[-1])


def product_trace_status(pwsh: str) -> dict:
    """Query `fragcap-cli` only; never adopt or stop a fixed-name session."""
    try:
        result = subprocess.run(
            [pwsh, "-NoLogo", "-NoProfile", "-NonInteractive", "-File",
             str(PRODUCT_TRACE_HELPER)],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, timeout=8,
            creationflags=CREATE_NO_WINDOW)
    except (OSError, subprocess.TimeoutExpired) as exc:
        return {"status": "error", "reason": f"query failed: {exc}"[-400:]}
    try:
        state = json.loads(result.stdout.strip().splitlines()[-1])
        require(isinstance(state, dict) and state.get("status") in
                ("absent", "present", "error") and
                ((result.returncode == 0 and state["status"] != "error") or
                 (result.returncode == 2 and state["status"] == "error")),
                "fixed-name ETW query result or exit code was invalid")
        return state
    except (IndexError, ValueError, NativeError) as exc:
        reason = f"query result invalid: {exc}; stderr={result.stderr[-240:]}"
        return {"status": "error", "reason": reason[-400:]}


def owner_command(plan: dict, action: str, journal: Path,
                  product: subprocess.Popen | None = None) -> list[str]:
    require(action in ("Record", "Recover") and journal.is_absolute() and
            journal.name == "product-etw-owner.journal",
            "exact product ETW owner action is invalid")
    command = [plan["pwsh"], "-NoLogo", "-NoProfile", "-NonInteractive",
               "-File", str(PRODUCT_OWNER_HELPER), "-Action", action,
               "-JournalPath", str(journal)]
    if action == "Record":
        require(product is not None and product.poll() is None,
                "product must be live for exact ETW journal")
        command += ["-CapturePid", str(product.pid),
                    "-CapturePath", plan["fragcap"],
                    "-CaptureSha256", plan["fragcap_sha256"]]
    return command


def owner_result(returncode: int, stdout: str, stderr: str) -> dict:
    try:
        result = json.loads(stdout.strip().splitlines()[-1])
        require(isinstance(result, dict) and isinstance(
            result.get("status"), str),
            "product ETW owner helper returned no typed status")
    except (IndexError, ValueError, NativeError) as exc:
        return {"status": "error", "reason":
                f"owner helper output invalid: {exc}; {stderr[-240:]}"[-400:]}
    if returncode != 0 and result["status"] != "error":
        return {"status": "error", "reason":
                f"owner helper exited {returncode}: {stderr[-240:]}"[-400:]}
    return result


def recover_product_trace(plan: dict, journal: Path) -> dict:
    if not journal.is_file():
        return {"status": "refused", "reason": "exact_owner_journal_absent"}
    try:
        result = subprocess.run(
            owner_command(plan, "Recover", journal),
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, timeout=30,
            creationflags=CREATE_NO_WINDOW)
        return owner_result(result.returncode, result.stdout, result.stderr)
    except (OSError, subprocess.TimeoutExpired) as exc:
        return {"status": "error", "reason": f"recovery helper failed: {exc}"[-400:]}


def wait_fragcap_processes_absent(pwsh: str) -> dict:
    """Use one hidden process to wait briefly for Windows process removal.

    A Popen return code alone is insufficient for the fixed-name ETW owner
    guard: Windows may still enumerate the exited process while its handle is
    held. Any other Fragcap instance vetoes recovery as well.
    """
    command = (
        "$clock=[Diagnostics.Stopwatch]::StartNew(); "
        "do { $rows=@(Get-Process -Name fragcap -ErrorAction SilentlyContinue); "
        "if ($rows.Count -eq 0) { "
        "@{status='absent';process_count=0}|ConvertTo-Json -Compress; exit 0 }; "
        "Start-Sleep -Milliseconds 50 } while ($clock.Elapsed.TotalSeconds -lt 2); "
        "@{status='present';process_count=$rows.Count}|ConvertTo-Json -Compress"
    )
    try:
        result = subprocess.run(
            [pwsh, "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", command],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, timeout=8,
            creationflags=CREATE_NO_WINDOW)
        state = json.loads(result.stdout.strip().splitlines()[-1])
        require(result.returncode == 0 and isinstance(state, dict) and
                state.get("status") in ("absent", "present") and
                type(state.get("process_count")) is int and
                ((state["status"] == "absent") ==
                 (state["process_count"] == 0)),
                "Fragcap process-absence result was invalid")
        return state
    except (OSError, subprocess.TimeoutExpired, IndexError, ValueError,
            NativeError) as exc:
        return {"status": "error", "reason":
                f"Fragcap process-absence check failed: {exc}"[-400:]}


def close_owned_process_handle(proc: subprocess.Popen) -> None:
    """Release a waited Windows process object before ETW owner recovery."""
    require(proc.poll() is not None, "owned product still live at handle release")
    handle = getattr(proc, "_handle", None)
    if handle is not None and hasattr(handle, "Close"):
        handle.Close()
        proc._handle = None


def finalize_network_trace(plan: dict, name: str, trace: Path,
                           output: Path, pids: list[int] | None,
                           active: bool, started: bool,
                           read_started: bool) -> dict[str, str]:
    """Settle trace ownership and readback as separate, truthful outcomes."""
    cleanup = {"etw": "not_started"}
    if active:
        try:
            etw("Stop", plan, name, trace)
            active = False
            cleanup["etw"] = "stopped"
        except Exception as exc:
            # Stop may remove the exact session before failing. Query that
            # session, rather than retrying a stop against absent/changed state.
            try:
                state = etw("Query", plan, name, trace)
            except Exception as query_error:
                state = {"status": "error", "reason": str(query_error)[-240:]}
            if state.get("status") == "absent":
                active = False
                cleanup["etw"] = "absent_after_stop_error"
            else:
                cleanup["etw"] = "unverified: " + (
                    f"stop failed: {exc}; exact query=" +
                    json.dumps(state, sort_keys=True))[-400:]
    elif started:
        cleanup["etw"] = "already_stopped"
    if started and not active and pids is not None:
        if not read_started:
            try:
                etw("Read", plan, name, trace, output, pids)
                require(output.is_file(), "ETW reader returned without JSON")
                cleanup["etw_readback"] = "read_partial"
            except Exception as exc:
                cleanup["etw_readback"] = "unverified: " + str(exc)[-400:]
        elif output.is_file():
            cleanup["etw_readback"] = "already_read"
        else:
            cleanup["etw_readback"] = "unverified: prior_read_failed"
    return cleanup


def stop_owned(proc: subprocess.Popen | None) -> None:
    if proc is None or proc.poll() is not None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=2)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=2)


def event_reader(stderr, output: queue.Queue, lines: list[dict],
                 raw_tail: deque[str] | None = None,
                 stop: threading.Event | None = None,
                 eof: threading.Event | None = None,
                 errors: list[str] | None = None,
                 phase_receipts: dict[str, float] | None = None) -> None:
    def accept(line: str) -> None:
        if raw_tail is not None:
            raw_tail.append(line.rstrip()[-1200:])
        try:
            event = json.loads(line)
        except ValueError:
            return
        if not isinstance(event, dict):
            return
        if phase_receipts is not None and event.get("event") == "capture.shutdown_phase":
            phase = event.get("phase")
            if phase in ("etw_control_stop_start", "etw_control_stop_complete"):
                phase_receipts[phase] = time.monotonic()
        lines.append(event)
        output.put(event)

    try:
        # A normal `for line in stderr` can wait forever if a descendant
        # inherited the writer after the product was terminated. Peek before
        # each read so forced cleanup can stop the reader within one poll.
        try:
            descriptor = stderr.fileno()
        except (AttributeError, OSError, ValueError):
            descriptor = None
        if os.name != "nt" or descriptor is None:
            for line in stderr:
                if stop is not None and stop.is_set():
                    break
                accept(line)
            else:
                if eof is not None:
                    eof.set()
            return

        import msvcrt

        pipe = msvcrt.get_osfhandle(descriptor)
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        peek = kernel.PeekNamedPipe
        peek.argtypes = [ctypes.c_void_p, ctypes.c_void_p,
                         ctypes.c_uint32, ctypes.c_void_p,
                         ctypes.POINTER(ctypes.c_uint32), ctypes.c_void_p]
        peek.restype = ctypes.c_int
        pending = bytearray()
        while stop is None or not stop.is_set():
            available = ctypes.c_uint32()
            if not peek(pipe, None, 0, None, ctypes.byref(available), None):
                code = ctypes.get_last_error()
                if code in (38, 109, 232):
                    if eof is not None:
                        eof.set()
                    break
                raise NativeError(f"event pipe peek failed with Windows code {code}")
            if available.value == 0:
                if stop is None:
                    time.sleep(0.05)
                else:
                    stop.wait(0.05)
                continue
            chunk = os.read(descriptor, min(available.value, 65536))
            if not chunk:
                if eof is not None:
                    eof.set()
                break
            pending.extend(chunk)
            while b"\n" in pending:
                raw, _, remaining = pending.partition(b"\n")
                pending = bytearray(remaining)
                accept(raw.decode("utf-8", "replace"))
        if pending and raw_tail is not None:
            raw_tail.append(("partial: " +
                             pending.decode("utf-8", "replace"))[-1200:])
    except Exception as exc:
        if errors is not None:
            errors.append(f"{type(exc).__name__}: {exc}"[-400:])
        elif raw_tail is not None:
            raw_tail.append(f"reader error: {type(exc).__name__}: {exc}"[-400:])


def wait_event(events: queue.Queue, name: str, deadline: float,
               pid: int | None = None,
               history: list[dict] | None = None) -> dict:
    if history is not None:
        for event in history:
            if event.get("event") == name and (
                    pid is None or event.get("pid") == pid):
                return event
            if event.get("event") == "error":
                raise NativeError("Fragcap error before required event " +
                                  name + ": " +
                                  str(event.get("message", "no message"))[-400:])
    while time.monotonic() < deadline:
        try:
            event = events.get(timeout=min(0.1, deadline - time.monotonic()))
        except queue.Empty:
            continue
        if event.get("event") == name and (
                pid is None or event.get("pid") == pid):
            return event
        if event.get("event") == "error":
            raise NativeError("Fragcap error before required event " +
                              name + ": " +
                              str(event.get("message", "no message"))[-400:])
        if event.get("event") == "session.complete":
            raise NativeError("Fragcap completed before required event " + name)
    raise NativeError("timed out waiting for Fragcap " + name)


def _endpoint(value: str) -> tuple[str, int]:
    """Normalize an emitted IPv4/IPv6 socket without assuming direction."""
    if value.startswith("["):
        host, separator, port = value[1:].partition("]:")
    else:
        host, separator, port = value.rpartition(":")
    require(bool(separator) and port.isdecimal(),
            "invalid refresh-trigger endpoint")
    return str(ipaddress.ip_address(host)), int(port)


def _exact_flow(event: dict, sent: dict) -> bool:
    if event.get("event") != "capture.refresh_trigger" or (
            event.get("proto") != sent.get("protocol")):
        return False
    try:
        actual = {_endpoint(event["local"]), _endpoint(event["remote"])}
        expected = {
            (str(ipaddress.ip_address(sent["src"])), sent["sport"]),
            (str(ipaddress.ip_address(sent["dst"])), sent["dport"]),
        }
    except (KeyError, ValueError, TypeError, NativeError):
        return False
    return actual == expected


def send_fixture_command(proc: subprocess.Popen, command: str) -> None:
    require(proc.poll() is None and proc.stdin is not None,
            f"fixture exited before {command}")
    proc.stdin.write(command + "\n")
    proc.stdin.flush()


def failure_diagnostic(case_dir: Path, case_id: str, error: Exception | None,
                       started: float, product: subprocess.Popen | None,
                       events: list[dict], raw_tail: deque[str],
                       cleanup: dict[str, str], phase_times: dict[str, int],
                       product_at_failure: dict | None,
                       sent: list[dict], product_trace_after: dict | None,
                       owner_record: dict | None,
                       owner_recovery: dict | None,
                       target_identity: dict | None = None,
                       unrelated_identity: dict | None = None) -> Path:
    """Keep a bounded local failure snapshot after attempting exact cleanup."""
    path = case_dir / "failure-diagnostic.json"
    require(not path.exists(), "case failure diagnostic already exists")
    transcript = case_dir / "product-events.ndjson"
    temporary_transcript = transcript.with_name(transcript.name + ".part")
    require(not transcript.exists() and not temporary_transcript.exists(),
            "case event transcript already exists")
    retained = 0
    retained_bytes = 0
    try:
        with temporary_transcript.open("xb") as output:
            for event in events:
                encoded = (json.dumps(event, sort_keys=True,
                                      separators=(",", ":")) + "\n").encode("utf-8")
                if retained_bytes + len(encoded) > MAX_FAILURE_EVENT_BYTES:
                    break
                output.write(encoded)
                retained += 1
                retained_bytes += len(encoded)
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary_transcript, transcript)
    finally:
        if temporary_transcript.exists():
            temporary_transcript.unlink()
    result = {
        "schema": SCHEMA,
        "case_id": case_id,
        "reason": (f"{type(error).__name__}: {error}" if error else
                   "case cleanup did not complete"),
        "elapsed_ms": round((time.monotonic() - started) * 1000),
        "phase_elapsed_ms": phase_times,
        "product_at_failure": product_at_failure,
        "product_trace_after": product_trace_after,
        "product_trace_journal": owner_record,
        "product_trace_recovery": owner_recovery,
        "product_pid": product.pid if product else None,
        "product_exit_code": product.returncode if product else None,
        "process_identities": {"target": target_identity,
                               "unrelated": unrelated_identity},
        "event_tail": [
            {"event": event.get("event"),
             "json_tail": json.dumps(event, sort_keys=True)[-1600:]}
            for event in events[-32:]
        ],
        "event_count": len(events),
        "event_transcript": {
            "path": transcript.name,
            "retained_count": retained,
            "retained_bytes": retained_bytes,
            "complete": retained == len(events),
        },
        "etw_stop_stack": ("etw-stop-stack.json" if
                           (case_dir / "etw-stop-stack.json").is_file() else None),
        "stderr_tail": list(raw_tail),
        "sent_marker_ledger": [
            {key: row.get(key) for key in
             ("marker", "role", "flow_role", "family", "protocol",
              "src", "sport", "dst", "dport", "start_us", "end_us")}
            for row in sent[-16:]
        ],
        "cleanup": cleanup,
        "files": {name: {"present": (case_dir / name).is_file(),
                          "size": (case_dir / name).stat().st_size if
                          (case_dir / name).is_file() else None}
                  for name in ("network.etl", "etw.json", "raw.pcapng",
                               "product.fcapng", "product.jsonl",
                                "packet-trace-readback.json",
                                "etw-stop-stack.json", "fragcap-etw-stop-hang.dmp")},
    }
    temporary = path.with_name(path.name + ".part")
    require(not temporary.exists(), "case diagnostic temporary path occupied")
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
    return path


def exact_etw_rows(raw_trace: dict, sent: list[dict],
                   identities: dict[str, tuple[str, int, int]]) -> list[dict]:
    require(not raw_trace.get("truncated"), "ETW readback hit record cap")
    rows = []
    for record in sent:
        flow = tuple_key(record)
        role_pid = identities["target"][2] if record["role"] == "target" else identities["unrelated"][2]
        generation = identities["target"][0] if record["role"] == "target" else identities["unrelated"][0]
        created_us = identities["target"][1] if record["role"] == "target" else identities["unrelated"][1]
        # ETW exposes a PID and network tuple, not a process generation. Join
        # that event to our exact owned child handle's FILETIME, allowing only
        # 10 ms for the ETW millisecond timestamp's rounding and clock skew.
        matching = [event for event in raw_trace.get("events", [])
                    if event.get("pid") == role_pid and
                    event.get("protocol") == flow[1] and
                    flow[2] in event.get("source_candidates", []) and
                    flow[4] in event.get("destination_candidates", []) and
                    flow[3] in event.get("source_port_candidates", []) and
                    flow[5] in event.get("destination_port_candidates", []) and
                    created_us - 10_000 <= event.get("utc_us", 0) <=
                    record["end_us"] + 10_000]
        require(matching, f"ETW lacks exact owned tuple for {record['marker']}")
        rows.append({key: record[key] for key in
                     ("family", "protocol", "src", "sport", "dst", "dport")} |
                    {"pid": role_pid, "generation": generation})
    return rows


def refresh_trace_proof(events: list[dict], sent: list[dict],
                        variant: str, created_us: int) -> dict:
    """Verify an occupied limiter window without requiring a short-flow miss.

    A timely socket snapshot may attribute the short flow before its packet
    requests a refresh. In the saturated case, an accepted request on another
    flow within 200 ms before the short socket opened proves the limiter was
    occupied at opening. Retained accepted claims include repeated flows.
    """
    summaries = [event for event in events if event.get("event") ==
                 "capture.refresh_trigger_summary"]
    require(len(summaries) == 1,
            "refresh trigger summary missing or duplicated")
    summary = summaries[0]
    require(all(type(summary.get(key)) is int and summary[key] >= 0
                for key in ("omitted", "overflowed", "contended",
                            "contention_recovered", "duplicates_suppressed")) and
            summary["omitted"] == summary["overflowed"] + summary["contended"],
            "refresh trigger omission causes missing or inconsistent")
    # An omitted accepted claim could falsely make the occupied-window check
    # fail, or make a later claim look like the first. Keep the test explicit.
    require(summary["omitted"] == 0,
            "refresh trigger trace incomplete: "
            f"overflowed={summary['overflowed']} "
            f"contended={summary['contended']}")

    def exact_decision(role: str, owner: str = "target") -> dict | None:
        matching_rows = [row for row in sent if row.get("role") == owner
                         and row.get("flow_role") == role]
        require(len(matching_rows) == 1,
                f"expected one sent {owner} {role} tuple")
        row = matching_rows[0]
        candidates = [event for event in events if
                      _exact_flow(event, row) and
                      type(event.get("request_unix_ns")) is int and
                      (created_us - 10_000) * 1000 <=
                      event["request_unix_ns"] <=
                      (row["end_us"] + 50_000) * 1000 and
                      type(event.get("accepted")) is bool]
        return (min(candidates, key=lambda event: event["request_unix_ns"])
                if candidates else None)

    short = exact_decision("short")
    if variant == "idle":
        return {"omitted": 0, "contention_recovered":
                summary["contention_recovered"], "duplicates_suppressed":
                summary["duplicates_suppressed"],
                "short": short, "short_decision_observed": short is not None}
    require(variant == "saturated", "unknown cooldown variant")
    preflow = exact_decision("cooldown", "unrelated")
    short_rows = [row for row in sent if row.get("role") == "target" and
                  row.get("flow_role") == "short"]
    require(len(short_rows) == 1, "expected one target short tuple")
    short_open_ns = short_rows[0]["start_us"] * 1000
    target_rows = [row for row in sent if row.get("role") == "target"]
    unrelated_rows = [row for row in sent if row.get("role") == "unrelated"]
    claims = [event for event in events if
              event.get("event") == "capture.refresh_trigger" and
              event.get("accepted") is True and
              type(event.get("request_unix_ns")) is int and
              created_us * 1000 <= event["request_unix_ns"] < short_open_ns and
              short_open_ns - event["request_unix_ns"] < 200_000_000 and
              not any(_exact_flow(event, row) for row in target_rows)]
    require(claims, "runtime occupied cooldown window not proven")
    claim = max(claims, key=lambda event: event["request_unix_ns"])
    difference = short_open_ns - claim["request_unix_ns"]
    return {"omitted": 0, "contention_recovered":
            summary["contention_recovered"], "duplicates_suppressed":
            summary["duplicates_suppressed"],
            "preflow": preflow, "short": short,
            "claim": claim, "claim_origin": ("unrelated_fixture"
                 if any(_exact_flow(claim, row) for row in unrelated_rows)
                 else "ambient"),
            "short_decision_observed": short is not None,
            "delta_ns": difference}


def verify_parity_then_refresh(manifest: dict, events: list[dict],
                               sent: list[dict], variant: str,
                               created_us: int, parity_path: Path) -> tuple[dict, dict]:
    verdict = verify(manifest)
    # This independent result survives a later timing-proof failure, so one
    # native window still yields decisive packet evidence for that case.
    parity_path.write_text(
        json.dumps(verdict, sort_keys=True, separators=(",", ":")) + "\n",
        encoding="utf-8")
    return verdict, refresh_trace_proof(events, sent, variant, created_us)


def packet_trace_readback(raw_packets: list[tuple], target_flows: set[tuple],
                          events: list[dict], path: Path) -> dict:
    """Locate each independent target frame at Fragcap acquisition and gate.

    This diagnostic does not relax the separate full raw/product parity gate.
    It is written before that gate so a failed case preserves the causal cut.
    """
    traces = [row for row in events if row.get("event") == "capture.packet_trace"]
    summaries = [row for row in events if row.get("event") ==
                 "capture.packet_trace_summary"]
    by_hash: dict[str, list[dict]] = defaultdict(list)
    for row in traces:
        fingerprint = row.get("frame_fingerprint")
        require(isinstance(fingerprint, str) and len(fingerprint) == 32 and
                all(char in "0123456789abcdef" for char in fingerprint),
                "packet trace contains invalid full-frame fingerprint")
        by_hash[fingerprint].append(row)

    def endpoint(address: str, port: int) -> str:
        ip = ipaddress.ip_address(address)
        return (f"[{ip}]:{port}" if ip.version == 6
                else f"{ip}:{port}")

    def same_frame(row: dict, packet: tuple) -> bool:
        flow = packet[0]
        source = endpoint(flow[2], flow[3])
        destination = endpoint(flow[4], flow[5])
        instant = row.get("observed_unix_ns")
        return (row.get("proto") == flow[1] and
                {row.get("local"), row.get("remote")} ==
                {source, destination} and
                type(instant) is int and
                abs(instant - packet[3] * 1000) <= 10_000_000)
    rows = []
    occurrences = Counter()
    for packet in raw_packets:
        if packet[0] not in target_flows:
            continue
        occurrence_key = packet[0], packet[5], packet[3]
        occurrences[occurrence_key] += 1
        fingerprint = packet[6]
        candidates = by_hash[fingerprint]
        positions = [position for position, row in enumerate(candidates)
                     if same_frame(row, packet)]
        position = min(positions, key=lambda index:
                       abs(candidates[index]["observed_unix_ns"] -
                           packet[3] * 1000)) if positions else None
        hit = candidates.pop(position) if position is not None else None
        rows.append({"frame_fingerprint": fingerprint,
                     "frame_sha256": packet[5],
                     "raw_timestamp_us": packet[3],
                     "occurrence": occurrences[occurrence_key],
                     "flow": list(packet[0]),
                     "tcp_sequence": packet[2],
                     "tcp_flags": packet[7],
                     "tcp_acknowledgment": packet[8],
                     "source_received": hit is not None,
                     "acquisition_owner_pid": (hit.get("acquisition_owner_pid")
                                                if hit else None),
                     "acquisition_fidelity": (hit.get("acquisition_fidelity")
                                               if hit else None),
                     "output_owner_pid": (hit.get("output_owner_pid")
                                          if hit else None),
                     "output_fidelity": (hit.get("output_fidelity")
                                         if hit else None),
                     "final_decision": (hit.get("final_decision")
                                        if hit else None),
                     "trace_timestamp_ns": (hit.get("observed_unix_ns")
                                            if hit else None)})
    summary = summaries[0] if len(summaries) == 1 else None
    report = {"schema": SCHEMA, "target_frames": len(rows),
              "source_received": sum(row["source_received"] for row in rows),
              "source_absent": sum(not row["source_received"] for row in rows),
              "trace_summary": summary, "trace_summary_count": len(summaries),
              "target_frame_decisions": rows}
    path.write_text(json.dumps(report, sort_keys=True, separators=(",", ":")) +
                    "\n", encoding="utf-8")
    require(summary is not None and summary.get("omitted") == 0 and
            summary.get("retained") == len(traces) and
            report["source_received"] > 0,
            "packet trace missing, duplicated, or incomplete")
    return report


def owner_trace_readback(events: list[dict], path: Path, port: int) -> dict:
    """Retain the complete bounded socket-owner diagnostic before parity checks.

    These are candidate rows and lookup decisions, not independently proven
    packet owners. A missing or truncated trace remains explicit in the file.
    """
    names = {"capture.owner_refresh", "capture.owner_row",
             "capture.owner_resolution", "capture.owner_tcp_state"}
    observations = [row for row in events if row.get("event") in names]
    summaries = [row for row in events if row.get("event") ==
                 "capture.owner_trace_summary"]
    summary = summaries[0] if len(summaries) == 1 else None
    counts = Counter(row["event"] for row in observations)
    expected_rows = sum(row.get("live_rows", 0) +
                        row.get("retained_rows", 0)
                        for row in observations if row["event"] ==
                        "capture.owner_refresh")
    complete = (summary is not None and summary.get("port") == port and
                all(type(summary.get(field)) is int and
                    summary[field] == 0 for field in
                    ("refresh_omitted", "resolution_omitted",
                     "tcp_states_omitted")) and
                summary.get("refreshes") == counts["capture.owner_refresh"] and
                summary.get("resolutions") ==
                counts["capture.owner_resolution"] and
                summary.get("tcp_states") ==
                counts["capture.owner_tcp_state"] and
                expected_rows == counts["capture.owner_row"])
    report = {"schema": "fragcap-s217-owner-trace-v1", "port": port,
              "summary_count": len(summaries), "summary": summary,
              "complete": complete, "observation_count": len(observations),
              "observations": observations}
    path.write_text(json.dumps(report, sort_keys=True, separators=(",", ":")) +
                    "\n", encoding="utf-8")
    return report


def verify_network_owner_readback(events: list[dict], owner_trace: dict,
                                  packet_trace: dict, sent: list[dict],
                                  target_pid: int, protocol: str,
                                  variant: str, parity: dict) -> dict:
    """Read back bounded network diagnostics without treating them as owner proof.

    Connect/disconnect events and a zero-loss provider query cannot identify
    the sender of an individual close packet. The separate parity verifier
    establishes the raw opening and sequence continuity before this diagnostic
    accepts a distinct, inferred `connection-origin` output label.
    """
    require(owner_trace.get("complete") is True,
            "bounded product owner trace was incomplete")
    summaries = [row for row in events if row.get("event") ==
                 "capture.network_owner_summary"]
    require(len(summaries) == 1 and summaries[0].get("enabled") is True and
            summaries[0].get("finalized") is True and
            summaries[0].get("final_provider_available") is True,
            "product final network owner summary was absent, duplicated, "
            "disabled, or lacked final provider loss readback")
    summary = summaries[0]
    count_names = ("observed", "connected", "disconnected", "matched_events",
                   "orphan_events", "invalid_events", "overlapping_epochs",
                   "conflicting_events", "capacity_omitted", "provider_lost",
                   "provider_buffers_lost", "provider_queries_verified",
                   "provider_queries_unavailable", "decode_failed",
                   "queue_omitted", "disconnect_ingest_lag_max_us",
                   "disconnect_ingest_lag_over_250ms",
                   "disconnect_ingest_lag_over_1000ms")
    require(all(type(summary.get(name)) is int and summary[name] >= 0
                for name in count_names),
            "product network owner summary omitted exact numeric counters")
    require(all(summary[name] == 0 for name in
                ("capacity_omitted", "provider_lost",
                 "provider_buffers_lost", "decode_failed", "queue_omitted")),
            "product network event diagnostics reported loss")
    phases = [row for row in events if row.get("event") ==
              "capture.shutdown_phase"]
    for name in ("etw_network_provider_disable_start",
                 "etw_network_provider_disable_complete"):
        matches = [row for row in phases if row.get("phase") == name]
        require(len(matches) == 1,
                f"product network provider {name} was not observed exactly once")
        if name.endswith("complete"):
            require(matches[0].get("windows_code") == 0,
                    "product network provider disable did not succeed")

    result = {"owner_trace_complete": True,
              "network_provider_enabled": True,
              "network_owner_counts": {name: summary[name] for name in count_names},
              "close_tail_frames": 0,
              "ambiguous_close_tail_frames": 0,
              "unattributed_close_tail_frames": 0,
              "inherited_close_tail_frames": 0,
              "live_close_tail_frames": 0}
    if protocol != "tcp":
        return result
    short = [row for row in sent if row.get("role") == "target" and
             row.get("flow_role") == "short"]
    require(len(short) == 1, "TCP idle needs one exact target short flow")
    source = short[0]
    local_ip = ipaddress.ip_address(source["src"])
    remote_ip = ipaddress.ip_address(source["dst"])
    local = (f"[{local_ip}]:{source['sport']}" if local_ip.version == 6
             else f"{local_ip}:{source['sport']}")
    remote = (f"[{remote_ip}]:{source['dport']}" if remote_ip.version == 6
              else f"{remote_ip}:{source['dport']}")
    original_lookups = [row for row in owner_trace["observations"]
        if row.get("event") == "capture.owner_resolution" and
        row.get("proto") == "tcp" and
        row.get("local") == local and row.get("remote") == remote and
        type(row.get("packet_unix_ns")) is int and
        type(row.get("snapshot_unix_ns")) is int]
    last_lookup = {}
    for row in original_lookups:
        packet_at = row["packet_unix_ns"]
        if (packet_at not in last_lookup or
                row["snapshot_unix_ns"] >=
                last_lookup[packet_at]["snapshot_unix_ns"]):
            last_lookup[packet_at] = row
    ambiguous_packets = {instant for instant, row in last_lookup.items()
                         if row.get("reason") ==
                         "live_retained_cross_owner"}
    # The later diagnostic socket snapshot can become ambiguous after a
    # close packet was already admitted with exact live ownership. Preserve
    # that timing distinction: it does not turn a live label into an inferred
    # one or invalidate a correctly captured close.
    tail = [row for row in packet_trace["target_frame_decisions"]
            if row.get("flow") == list(tuple_key(source)) and
            type(row.get("raw_timestamp_us")) is int and
            abs(row["raw_timestamp_us"] - source["end_us"]) <= 1_000 and
            type(row.get("tcp_flags")) is int and
            row["tcp_flags"] & 0x05]
    ambiguous_tail = [row for row in tail if
                      row["raw_timestamp_us"] * 1000 in ambiguous_packets]
    result["close_tail_frames"] = len(tail)
    result["ambiguous_close_tail_frames"] = len(ambiguous_tail)
    result["unattributed_close_tail_frames"] = sum(
        row.get("output_owner_pid") is None for row in tail)
    verified = {
        (tuple(receipt["flow"]), receipt["frame_sha256"],
         receipt["raw_timestamp_us"], receipt["occurrence"])
        for receipt in parity.get("close_origin_receipts", [])}
    def is_verified(row: dict) -> bool:
        return (tuple(row.get("flow", [])), row.get("frame_sha256"),
                row.get("raw_timestamp_us"), row.get("occurrence")) in verified
    result["inherited_close_tail_frames"] = sum(
        row.get("output_owner_pid") == target_pid and
        row.get("output_fidelity") == "connection-origin" and
        is_verified(row) for row in tail)
    result["live_close_tail_frames"] = sum(
        row.get("output_owner_pid") == target_pid and
        row.get("output_fidelity") == "live" for row in tail)
    require(tail, "native TCP close-tail fixture lacks a closing frame")
    require(all(row.get("source_received") is True and
                row.get("final_decision") == "Admit" and
                row.get("output_owner_pid") == target_pid and
                (row.get("output_fidelity") == "live" or
                 row.get("output_fidelity") == "connection-origin" and
                 is_verified(row)) and
                type(row.get("tcp_sequence")) is int and
                type(row.get("tcp_flags")) is int and
                row["tcp_flags"] & 0x05 for row in tail),
            "TCP close tail lacks exact live ownership or verified "
            "connection-origin continuity and distinct inferred fidelity")
    return result


def run_case(plan: dict, run_dir: Path, family: str, protocol: str,
             variant: str) -> dict:
    started = time.monotonic()
    case_id = f"{family}-{protocol}-{variant}"
    fixed_before = product_trace_status(plan["pwsh"])
    require(fixed_before.get("status") == "absent",
            "fixed-name product ETW preflight refused before capture: " +
            json.dumps(fixed_before, sort_keys=True))
    case_dir = run_dir / case_id
    case_dir.mkdir()
    owner_journal = case_dir / "product-etw-owner.journal"
    peer = Peer(family, protocol)
    address = (f"127.0.0.1:{peer.address[1]}" if family == "ipv4"
               else f"[::1]:{peer.address[1]}")
    trace = case_dir / "network.etl"
    etw_out = case_dir / "etw.json"
    trace_name = f"fragcap-field-{uuid.uuid4().hex}-net"
    witness = NpcapWitness(plan["adapter"], case_dir / "raw.pcapng",
                           retain_port=peer.address[1])
    product_path = case_dir / "product.fcapng"
    product_jsonl = case_dir / "product.jsonl"
    product: subprocess.Popen | None = None
    owner_proc: subprocess.Popen | None = None
    target: subprocess.Popen | None = None
    unrelated: subprocess.Popen | None = None
    etw_active = False
    etw_started = False
    etw_read_started = False
    reader: threading.Thread | None = None
    reader_stop = threading.Event()
    reader_eof = threading.Event()
    reader_errors: list[str] = []
    events: queue.Queue = queue.Queue()
    event_lines: list[dict] = []
    phase_receipts: dict[str, float] = {}
    raw_tail: deque[str] = deque(maxlen=32)
    stats = None
    failure: Exception | None = None
    cleanup: dict[str, str] = {}
    product_started: float | None = None
    phase_times: dict[str, int] = {}
    product_at_failure: dict | None = None
    product_trace_after: dict | None = None
    owner_record: dict | None = None
    owner_recovery: dict | None = None
    sent: list[dict] = []
    target_identity: dict | None = None
    unrelated_identity: dict | None = None
    client_stop = threading.Event()
    client_readers: list[tuple[str, threading.Thread, threading.Event,
                               list[str], subprocess.Popen]] = []

    def mark(phase: str) -> None:
        phase_times[phase] = round((time.monotonic() - started) * 1000)

    try:
        peer.start()
        etw("Start", plan, trace_name, trace)
        etw_active = True
        etw_started = True
        mark("etw_armed")
        witness.start()
        mark("npcap_armed")
        command = [plan["fragcap"], "--json", "capture",
                   "--target", "s217_fixture", "--local-db", plan["local_db"],
                   "--catalog-db", str(run_dir / "catalog.db"),
                   "--interface", plan["adapter"], "--loopback",
                   "--out", str(product_path), "--wait", "8s",
                   "--sink", "jsonl:" + str(product_jsonl).replace(",", ",,") +
                   ",payload=true",
                   "--duration", "6s"]
        product_env = os.environ.copy()
        product_env["FRAGCAP_REFRESH_TRACE"] = "1"
        product_env["FRAGCAP_PACKET_TRACE_PORT"] = "65535"
        product = subprocess.Popen(command, env=product_env,
                                   stdin=subprocess.DEVNULL,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                                   text=True, bufsize=1,
                                   creationflags=CREATE_NO_WINDOW)
        product_started = time.monotonic()
        reader = threading.Thread(target=event_reader,
                                  args=(product.stderr, events, event_lines,
                                        raw_tail, reader_stop, reader_eof,
                                         reader_errors, phase_receipts),
                                  name="s217-product-events")
        reader.start()
        wait_event(events, "session.armed", time.monotonic() + 8)
        mark("product_armed")
        target = subprocess.Popen(
            [plan["target"], "target", protocol, variant, address],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True,
            creationflags=CREATE_NO_WINDOW)
        target_generation, target_created_us = child_start_us(target)
        target_identity = {"pid": target.pid, "generation": target_generation,
                           "created_us": target_created_us}
        wait_event(events, "stage.matched", time.monotonic() + 8,
                   pid=target.pid)
        mark("target_matched")
        wait_event(events, "capture.refresh_trace_ready",
                   time.monotonic() + 4, history=event_lines)
        mark("refresh_trace_ready")
        # Journal creation runs concurrently with the fixed sender sequence;
        # the six-second Capture duration starts at arm and must not be spent
        # waiting for PowerShell before the first synthetic packet.
        owner_proc = subprocess.Popen(
            owner_command(plan, "Record", owner_journal, product),
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True,
            creationflags=CREATE_NO_WINDOW)
        mark("owner_journal_started")
        unrelated = subprocess.Popen(
            [plan["unrelated"], "unrelated", protocol, variant, address],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True,
            creationflags=CREATE_NO_WINDOW)
        unrelated_generation, unrelated_created_us = child_start_us(unrelated)
        unrelated_identity = {"pid": unrelated.pid,
                              "generation": unrelated_generation,
                              "created_us": unrelated_created_us}
        target_lines: list[dict] = []
        unrelated_lines: list[dict] = []
        target_events: queue.Queue = queue.Queue()
        unrelated_events: queue.Queue = queue.Queue()
        for label, proc, output, stream in (
                ("target", target, target_events, target_lines),
                ("unrelated", unrelated, unrelated_events, unrelated_lines)):
            eof = threading.Event()
            errors: list[str] = []
            thread = threading.Thread(
                target=event_reader,
                args=(proc.stdout, output, stream, None, client_stop,
                      eof, errors),
                name=f"s217-{label}-events")
            thread.start()
            client_readers.append((label, thread, eof, errors, proc))
        send_fixture_command(target, "GO")
        wait_event(target_events, "fixture.short_ready",
                   time.monotonic() + 2)
        if variant == "saturated":
            cooldown_dispatched = time.monotonic()
            send_fixture_command(unrelated, "COOLDOWN")
            # Schedule the short socket from the fixture's command clock, not
            # the product's asynchronous JSON output. In native evidence the
            # accepted refresh request can arrive promptly while its event
            # reaches this reader too late to use as a live trigger. The
            # final readback still requires an actual accepted non-target
            # request less than 200 ms before the short socket opened.
            time.sleep(max(0.0, cooldown_dispatched + COOLDOWN_SHORT_DELAY_S -
                           time.monotonic()))
        send_fixture_command(target, "PREPARE_SHORT")
        short_prepared = wait_event(target_events, "fixture.short_prepared",
                                    time.monotonic() + 2)
        require(short_prepared.get("protocol") == protocol and
                short_prepared.get("dst") == peer.address[0] and
                short_prepared.get("dport") == peer.address[1] and
                type(short_prepared.get("sport")) is int and
                0 < short_prepared["sport"] < peer.address[1],
                "short-flow socket direction was not proven before marker")
        send_fixture_command(target, "SHORT")
        if variant == "saturated":
            cooldown = wait_event(unrelated_events, "fixture.flow_sent",
                                  time.monotonic() + 2)
            require(cooldown.get("role") == "unrelated" and
                    cooldown.get("flow_role") == "cooldown",
                    "unrelated cooldown was not sent before target short flow")
        target.wait(timeout=5)
        send_fixture_command(unrelated, "SENTINEL")
        unrelated.wait(timeout=3)
        for label, thread, eof, errors, _ in client_readers:
            thread.join(2)
            require(not thread.is_alive() and eof.is_set() and not errors,
                    f"{label} fixture event stream incomplete: {errors[-1:]}")
        target_stderr = target.stderr.read()
        unrelated_stderr = unrelated.stderr.read()
        mark("fixture_send_complete")
        require(target.returncode == unrelated.returncode == 0,
                f"synthetic client failed: {target_stderr[-300:]} {unrelated_stderr[-300:]}")
        sent = [row for row in target_lines + unrelated_lines
                if row.get("event") == "fixture.flow_sent"]
        require(sent, "synthetic sent ledger is empty")
        require(all(type(row.get("sport")) is int and
                    row.get("dport") == peer.address[1] and
                    0 < row["sport"] < peer.address[1]
                    for row in sent),
                "a fixture sender port did not precede its loopback peer")
        short_sent = [row for row in sent if row.get("role") == "target" and
                      row.get("flow_role") == "short"]
        require(len(short_sent) == 1 and
                all(short_sent[0].get(key) == short_prepared.get(key)
                    for key in ("src", "sport", "dst", "dport", "protocol")),
                "short-flow marker did not use the prepared exact tuple")
        owner_stdout, owner_stderr = owner_proc.communicate(timeout=8)
        owner_record = owner_result(owner_proc.returncode,
                                    owner_stdout, owner_stderr)
        mark("owner_journal_finished")
        require(owner_record.get("status") == "recorded" and
                owner_journal.is_file(),
                "exact product ETW owner journal was not recorded: " +
                json.dumps(owner_record, sort_keys=True))
        mark("product_wait_started")
        wait_product_with_stop_diagnostic(
            product, phase_receipts, plan, case_dir)
        mark("product_exited")
        product_runtime_ms = round((time.monotonic() - product_started) * 1000)
        require(product.returncode == 0,
                f"Fragcap returned {product.returncode} in {case_id}")
        fixed_after = product_trace_status(plan["pwsh"])
        require(fixed_after.get("status") == "absent",
                "product left its fixed-name ETW session active: " +
                json.dumps(fixed_after, sort_keys=True))
        if reader:
            reader.join(5)
            require(not reader.is_alive() and reader_eof.is_set() and
                    not reader_errors,
                    "Fragcap event stream did not close cleanly: " +
                    str(reader_errors[-1:] if reader_errors else "no EOF"))
        stats = witness.stop()
        etw("Stop", plan, trace_name, trace)
        etw_active = False
        etw_read_started = True
        etw("Read", plan, trace_name, trace, etw_out,
            [target.pid, unrelated.pid])
        etw_raw = json.loads(etw_out.read_text(encoding="utf-8"))
        identities = {
            "target": (target_generation, target_created_us, target.pid),
            "unrelated": (unrelated_generation, unrelated_created_us,
                          unrelated.pid)}
        etw_rows = exact_etw_rows(etw_raw, sent, identities)
        manifest = {"schema": SCHEMA, "case_id": case_id,
                    "variant": variant, "target": {
                        "pid": target.pid, "generation": target_generation},
                    "raw_capture": str(witness.path),
                    "product_capture": str(product_path),
                    "product_jsonl": str(product_jsonl),
                    "raw_driver_stats": stats, "sent": sent,
                    "etw": etw_rows,
                    "filter_events": [x for x in event_lines
                                      if x.get("event") == "filter.effective"]}
        require(any(x.get("installed") is True and
                    x.get("expression") == "ip or ip6"
                    for x in manifest["filter_events"]),
                "Fragcap did not report effective broad IP admission")
        raw_readback = pcapng(witness.path)
        owner_readback = owner_trace_readback(
            event_lines, case_dir / "owner-trace-readback.json",
            peer.address[1])
        target_flows = {tuple_key(row) for row in sent
                        if row["role"] == "target"}
        packet_readback = packet_trace_readback(
            raw_readback["packets"], target_flows, event_lines,
            case_dir / "packet-trace-readback.json")
        verdict, refresh_proof = verify_parity_then_refresh(
            manifest, event_lines, sent, variant, target_created_us,
            case_dir / "parity-readback.json")
        network_owner_diagnostics = verify_network_owner_readback(
            event_lines, owner_readback, packet_readback, sent, target.pid,
            protocol, variant, verdict)
        (case_dir / "network-owner-diagnostics.json").write_text(
            json.dumps(network_owner_diagnostics, sort_keys=True, indent=2) + "\n",
            encoding="utf-8")
        terminals = [event for event in event_lines
                     if event.get("event") == "session.complete"]
        require(len(terminals) == 1 and
                type(terminals[0].get("scope_unresolved_admitted")) is int and
                terminals[0]["scope_unresolved_admitted"] >=
                verdict["unrelated_unresolved_retained"],
                "terminal omitted or understated unresolved packet admission")
        product_readback = pcapng(product_path)
        verdict.update({
            "target": manifest["target"],
            "product_runtime_ms": product_runtime_ms,
            "filter_events": manifest["filter_events"],
            "sent_timing_us": [
                {key: row[key] for key in
                 ("marker", "role", "flow_role", "start_us", "end_us")}
                for row in sent],
            "raw_driver_stats": stats,
            "product_driver_stats": product_readback["statistics"],
            "raw_packet_count": len(raw_readback["packets"]),
            "product_packet_count": len(product_readback["packets"]),
            "etw_tuple_matches": len(etw_rows),
            "refresh_trace": refresh_proof,
            "network_owner_diagnostics": network_owner_diagnostics,
            "scope_unresolved_admitted":
                terminals[0]["scope_unresolved_admitted"],
        })
        return verdict
    except Exception as exc:
        failure = exc
        product_at_failure = ({"pid": product.pid,
                               "exit_code": product.poll(),
                               "running": product.poll() is None}
                              if product is not None else None)
        raise
    finally:
        errors: list[str] = []

        def attempt(label: str, action, active: bool = True) -> None:
            if not active:
                cleanup[label] = "not_started"
                return
            try:
                action()
                cleanup[label] = "stopped"
            except Exception as exc:
                detail = f"{label}: {type(exc).__name__}: {exc}"
                cleanup[label] = "unverified: " + detail[-400:]
                errors.append(detail)

        def stop_process(proc: subprocess.Popen) -> None:
            stop_owned(proc)
            require(proc.poll() is not None,
                    f"owned process {proc.pid} remains live")

        if owner_proc is not None:
            try:
                if owner_record is None:
                    owner_stdout, owner_stderr = owner_proc.communicate(timeout=3)
                    owner_record = owner_result(owner_proc.returncode,
                                                owner_stdout, owner_stderr)
                cleanup["owner_helper"] = "stopped"
            except (OSError, subprocess.TimeoutExpired) as exc:
                attempt("owner_helper", lambda: stop_process(owner_proc))
                if owner_record is None:
                    owner_record = {"status": "error",
                                    "reason": f"owner journal helper: {exc}"[-400:]}
        else:
            cleanup["owner_helper"] = "not_started"

        for label, proc in (("target", target), ("unrelated", unrelated),
                            ("product", product)):
            attempt(label, lambda proc=proc: stop_process(proc),
                    proc is not None)
        client_stop.set()
        for label, thread, eof, reader_errors, proc in client_readers:
            def close_fixture_reader(thread=thread, eof=eof,
                                     reader_errors=reader_errors, proc=proc) -> None:
                thread.join(2)
                require(not thread.is_alive() and not reader_errors,
                        "fixture event reader did not stop cleanly")
                if proc.stdout is not None:
                    proc.stdout.close()
                if proc.stdin is not None:
                    proc.stdin.close()
                if proc.stderr is not None:
                    proc.stderr.close()
            attempt(f"{label}_events", close_fixture_reader)

        def close_reader() -> None:
            reader_stop.set()
            reader.join(2)
            require(not reader.is_alive(),
                    "Fragcap event reader did not stop")
            if product is not None and product.stderr is not None:
                product.stderr.close()
            require(not reader_errors,
                    "Fragcap event reader failed: " + str(reader_errors[-1:]))

        attempt("event_reader", close_reader, reader is not None)
        if (failure is not None and cleanup.get("event_reader") == "stopped"
                and not reader_eof.is_set()):
            cleanup["event_reader"] = "stopped_partial_after_forced_exit"
        attempt("npcap", lambda: (witness.stop(), require(
            not witness.thread.is_alive() and witness.handle is None,
            "independent Npcap handle remains active")),
            witness.thread is not None)
        cleanup.update(finalize_network_trace(
            plan, trace_name, trace, etw_out,
            [target.pid, unrelated.pid] if target is not None and
            unrelated is not None else None,
            etw_active, etw_started, etw_read_started))
        errors.extend(f"{label}: {status}" for label, status in
                      cleanup.items() if label in ("etw", "etw_readback") and
                      status.startswith("unverified"))
        attempt("peer", peer.close if peer.thread.ident is not None
                else peer.sock.close)
        if failure is not None and product is not None:
            if cleanup.get("product") == "stopped":
                attempt("product_handle", lambda: close_owned_process_handle(product))
            if (cleanup.get("product") == "stopped" and
                    cleanup.get("product_handle") == "stopped"):
                process_state = wait_fragcap_processes_absent(plan["pwsh"])
                cleanup["product_processes"] = process_state["status"]
                if process_state["status"] == "absent":
                    owner_recovery = recover_product_trace(plan, owner_journal)
                else:
                    owner_recovery = {"status": "refused", "reason":
                                      "fragcap_process_absence_unverified",
                                      "process_check": process_state}
            else:
                owner_recovery = {"status": "refused", "reason":
                                  "owned_product_exit_unverified"}
            product_trace_after = product_trace_status(plan["pwsh"])
            if product_trace_after.get("status") == "absent":
                cleanup["product_etw"] = "absent"
            else:
                cleanup["product_etw"] = (
                    "unverified: fixed-name trace " +
                    str(product_trace_after.get("status")))
                errors.append("fixed-name product ETW session remains or "
                              "could not be queried; no automatic stop")
        if failure is not None or errors:
            try:
                failure_diagnostic(case_dir, case_id, failure, started,
                                   product, event_lines, raw_tail, cleanup,
                                   phase_times, product_at_failure, sent,
                                   product_trace_after, owner_record,
                                   owner_recovery, target_identity,
                                   unrelated_identity)
            except Exception as diagnostic_error:
                if failure is not None:
                    failure.add_note(
                        f"case diagnostic unavailable: {diagnostic_error}")
                else:
                    errors.append(f"case diagnostic: {diagnostic_error}")
        if errors and failure is None:
            raise NativeError("owned case cleanup incomplete: " +
                              "; ".join(errors))


def check_prepared(run_dir: Path) -> dict:
    plan_path = run_dir / "plan.json"
    require(plan_path.is_file() and not run_dir.is_symlink(),
            "prepared exact run directory missing")
    plan = json.loads(plan_path.read_text(encoding="utf-8"))
    require(plan["schema"] == SCHEMA, "prepared plan schema changed")
    procdump = plan.get("procdump")
    require(isinstance(procdump, dict) and
            procdump.get("path") == str(PROCDUMP) and
            procdump.get("version") == PROCDUMP_VERSION and
            procdump.get("expected_sha256") == PROCDUMP_SHA256,
            "prepared optional ProcDump identity changed")
    # A changed or absent optional diagnostic is recorded, not a case failure.
    plan["procdump_current"] = procdump_identity()
    require(all(Path(plan[key]).resolve().parent == run_dir.resolve()
                for key in ("target", "unrelated", "local_db")),
            "prepared owned paths escaped the exact run directory")
    for label, path, sha in (
        ("Fragcap candidate", Path(plan["fragcap"]), plan["fragcap_sha256"]),
        ("synthetic target", Path(plan["target"]), plan["target_sha256"]),
        ("unrelated sentinel", Path(plan["unrelated"]),
         plan["unrelated_sha256"]),
        ("fixture source", SOURCE, plan["client_source_sha256"]),
        ("ETW helper", ETW_HELPER, plan["etw_helper_sha256"]),
        ("product trace query", PRODUCT_TRACE_HELPER,
         plan["product_trace_helper_sha256"]),
        ("product trace owner", PRODUCT_OWNER_HELPER,
         plan["product_owner_helper_sha256"]),
        ("native runner", RUNNER, plan["runner_sha256"]),
        ("independent witness", WITNESS, plan["witness_sha256"]),
        ("evidence verifier", VERIFIER, plan["verifier_sha256"]),
        ("synthetic local target store", Path(plan["local_db"]),
         plan["local_db_sha256"]),
    ):
        require(path.is_file() and digest(path) == sha,
                f"{label} changed after preparation")
    _, version = load_pcap()
    require(version == plan["npcap_version"] and
            plan["adapter"] in list_devices(),
            "Npcap version or exact adapter changed after preparation")
    return plan


def run_window(run_dir: Path) -> dict:
    # An unverified directory must never be recursively removed. A successful
    # readback owns cleanup. A failed case retains its exact approved scratch
    # and bounded diagnostic until the owner reconciles the native failure.
    plan = check_prepared(run_dir)
    results = []
    failed_cases = []
    passed = False
    try:
        require(bool(ctypes.windll.shell32.IsUserAnAdmin()),
                "run must use one already elevated hidden worker")
        for family, protocol, variant in CASES:
            case_id = f"{family}-{protocol}-{variant}"
            try:
                results.append(run_case(plan, run_dir, family, protocol, variant))
            except Exception as exc:
                diagnostic_path = run_dir / case_id / "failure-diagnostic.json"
                require(diagnostic_path.is_file(),
                        f"{case_id} failed without a completed cleanup diagnostic: {exc}")
                diagnostic = json.loads(diagnostic_path.read_text(encoding="utf-8"))
                cleanup = diagnostic.get("cleanup", {})
                allowed = {"stopped", "not_started", "already_stopped",
                           "already_read", "read_partial", "absent",
                           "absent_after_stop_error",
                           "stopped_partial_after_forced_exit"}
                required = {"etw", "npcap", "peer", "target", "unrelated",
                            "product", "owner_helper", "event_reader"}
                require(diagnostic.get("case_id") == case_id and
                        diagnostic.get("reason") ==
                        f"{type(exc).__name__}: {exc}" and
                        required.issubset(cleanup) and
                        all(status in allowed for status in cleanup.values()),
                        f"{case_id} cleanup is unverified; stopping remaining cases")
                if cleanup["product"] == "stopped":
                    require(cleanup.get("product_handle") == "stopped" and
                            cleanup.get("product_processes") == "absent" and
                            cleanup.get("product_etw") == "absent" and
                            diagnostic.get("product_trace_after", {}).get(
                                "status") == "absent",
                            f"{case_id} product residue is unverified; "
                            "stopping remaining cases")
                failed_cases.append(case_id)
                results.append({"case_id": case_id, "verdict": "inconclusive",
                                "reason": diagnostic["reason"],
                                "failure_diagnostic": str(diagnostic_path)})
        if failed_cases:
            return {"schema": SCHEMA, "verdict": "inconclusive",
                    "reason": "one or more native cases failed",
                    "candidate_sha256": plan["fragcap_sha256"],
                    "npcap_version": plan["npcap_version"],
                    "adapter": plan["adapter"],
                    "cases": results, "case_count": len(results),
                    "failed_cases": failed_cases,
                    "scratch_retained_for_diagnosis": str(run_dir),
                    "cleanup_unverified": False}
        passed = True
        return {"schema": SCHEMA, "verdict": "native_admission_pass",
                "candidate_sha256": plan["fragcap_sha256"],
                "npcap_version": plan["npcap_version"],
                "adapter": plan["adapter"],
                "cases": results, "case_count": len(results)}
    finally:
        if passed:
            cleanup_exact(run_dir)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fragcap", type=Path)
    parser.add_argument("--run-dir", type=Path, required=True)
    parser.add_argument("--adapter")
    parser.add_argument("--report-path", type=Path,
                        help="exact optional JSON status file outside the owned run directory")
    parser.add_argument("--phase", choices=("preflight", "prepare", "dry-run", "run"),
                        required=True)
    args = parser.parse_args()
    result: dict
    status = 0
    try:
        if args.phase in ("preflight", "prepare"):
            require(args.fragcap is not None and args.adapter is not None,
                    "preflight and prepare require exact Fragcap and adapter")
        if args.phase == "preflight":
            result = {"status": "preflight_ready", **preflight(
                args.fragcap, args.run_dir, args.adapter)}
        elif args.phase == "prepare":
            result = prepare(args.fragcap, args.run_dir, args.adapter)
        elif args.phase == "dry-run":
            check_prepared(args.run_dir)
            require(not bool(ctypes.windll.shell32.IsUserAnAdmin()),
                    "dry-run must not be elevated")
            result = {"status": "dry_run_verified"}
        else:
            result = run_window(args.run_dir)
            if result.get("verdict") != "native_admission_pass":
                status = 1
    except Exception as exc:
        result = {"verdict": "inconclusive",
                  "reason": f"{type(exc).__name__}: {exc}"}
        if args.phase == "run" and args.run_dir.exists():
            result["scratch_retained_for_diagnosis"] = str(args.run_dir)
            diagnostics = sorted(args.run_dir.glob("*/failure-diagnostic.json"))
            result["case_diagnostics"] = [str(path) for path in diagnostics]
            result["cleanup_unverified"] = not diagnostics
            for path in diagnostics:
                try:
                    case = json.loads(path.read_text(encoding="utf-8"))
                    result["cleanup_unverified"] = (
                        result["cleanup_unverified"] or any(
                            status.startswith("unverified") for status in
                            case.get("cleanup", {}).values()))
                except (OSError, ValueError, AttributeError):
                    result["cleanup_unverified"] = True
        status = 1
    if args.report_path is not None:
        temporary = None
        try:
            report = args.report_path
            require(report.is_absolute() and report.parent.is_dir() and
                    not report.exists() and not report.is_symlink() and
                    report.parent.resolve() == args.run_dir.parent.resolve(),
                    "report must be a fresh exact sibling of run directory")
            temporary = report.with_name(report.name + ".part")
            require(not temporary.exists(), "report temporary path already exists")
            temporary.write_text(json.dumps(result, sort_keys=True) + "\n",
                                 encoding="utf-8")
            os.replace(temporary, report)
        except (NativeError, OSError) as exc:
            result = {"verdict": "inconclusive", "reason":
                      f"report write failed: {exc}"}
            status = 1
        finally:
            if temporary is not None and temporary.exists():
                try:
                    temporary.unlink()
                except OSError as exc:
                    result = {"verdict": "inconclusive", "reason":
                              f"report temporary cleanup failed: {exc}"}
                    status = 1
    print(json.dumps(result, sort_keys=True),
          file=sys.stderr if status else sys.stdout)
    return status


if __name__ == "__main__":
    raise SystemExit(main())
