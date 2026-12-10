#!/usr/bin/env python3
"""No-game S217 native load witness for managed and ordinary Capture.

After the product emits its exact pre-effect plan, this owner-authorized
synthetic fixture checks its bounded target, route, output, trust, and cleanup
scope, then submits only that exact ID. A changed plan closes the product's
stdin with no session effects. Run only from one hidden, already elevated
worker after the exact scratch paths are approved.
"""
from __future__ import annotations

import argparse
import base64
import csv
import ctypes
import hashlib
import json
import os
import queue
import re
import shutil
import socket
import subprocess
import sys
import threading
import time
from collections import Counter
from pathlib import Path

from s217_npcap_witness import NpcapWitness, list_devices, load_pcap
from verify_s217_native_evidence import InvalidEvidence, pcapng, product_owner


ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "integration" / "s217_managed_load_client.rs"
ETW_HELPER = Path(__file__).with_name("Invoke-S217NativeEtw.ps1")
RUNNER = Path(__file__).resolve()
WITNESS_HELPER = Path(__file__).with_name("s217_npcap_witness.py")
READER_HELPER = Path(__file__).with_name("verify_s217_native_evidence.py")
COMPONENT = Path(r"C:\Program Files\fragcap")
CREATE_NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
SCHEMA = "fragcap-s217-managed-load-v1"
PASS_VERDICT = "native_stress_pass"
HASHES = {
    "WinDivert.dll": "c1e060ee19444a259b2162f8af0f3fe8c4428a1c6f694dce20de194ac8d7d9a2",
    "WinDivert64.sys": "8da085332782708d8767bcace5327a6ec7283c17cfb85e40b03cd2323a90ddc2",
    "WinDivert-LICENSE.txt": "14a0cb5214d536e4fdae6aa3f5696f981eeda106cd026e9794bba489ee79d628",
    "WinDivert-source.zip": "65ec79c9e6afa99f648a3f4d1f6db794640b40d0b65bd438770ea503ee14ecb7",
}
PREFIX = b"S217LOAD"
CLI_TAIL_LINES = 8
CLI_TAIL_CHARS = 3000
SYNTHETIC_CLEANUP = [
    "request graceful close of exact session-created launch descendants, including undeclared helpers after client acquisition; force still-owned generations after grace and verify exit within the route-owner release deadline while proxy and packet capture remain active",
    "stop proxy and capture within their deadlines",
    "retain installation CA trust across sessions and ordinary uninstall",
    "zero process-local private authority material when ownership ends",
    "retain truthful recovery records for any incomplete obligation",
]
SYNTHETIC_PHASE_BUDGET = {
    "acquisition_starts": "capture arm",
    "capture_attempt_ceiling_ms": 53_000,
    "cleanup_starts": "after proxy shutdown",
    "early_terminal_conditions": [
        "client exit without a proven handoff", "acquisition timeout",
        "incomplete handoff", "operator interrupt", "volume bound",
        "sink or process watcher failure"],
    "guaranteed_observation_if_client_remains_owned_ms": 8_000,
    "maximum_post_acquisition_observation_ms": 8_000,
    "observation_starts":
        "verified current terminal-client acquisition; resets only on a proven managed handoff",
    "proxy_shutdown_starts": "after route-owner release",
    "route_owner_release_starts":
        "effective observation end or another named true terminal condition",
    "startup_budget_ms": 10_000,
    "startup_starts": "after exact plan authorization",
    "total_attempt_ceiling_ms": 208_000,
}


class LoadError(RuntimeError):
    pass


def require(condition: bool, message: str) -> None:
    if not condition:
        raise LoadError(message)


def digest(path: Path) -> str:
    sha = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1 << 20), b""):
            sha.update(chunk)
    return sha.hexdigest()


def hidden(command: list[str], timeout: float = 15,
           env: dict | None = None) -> subprocess.CompletedProcess:
    result = subprocess.run(command, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            text=True, timeout=timeout, env=env,
                            creationflags=CREATE_NO_WINDOW, check=False)
    if result.returncode:
        raise LoadError(f"hidden {Path(command[0]).name} returned "
                        f"{result.returncode}: {result.stderr[-400:]}")
    return result


def exact_paths(run_dir: Path, report: Path) -> None:
    require(run_dir.is_absolute() and report.is_absolute(),
            "approved paths must be absolute")
    require(run_dir.parent.resolve() == report.parent.resolve(),
            "report must be a sibling of the approved run directory")
    require(run_dir.resolve(strict=False) == run_dir.absolute() and
            report.resolve(strict=False) == report.absolute() and
            not run_dir.is_symlink() and not report.is_symlink(),
            "approved paths must be direct, non-link paths")
    require(report.name == "s217-managed-report.json" and
            run_dir.name == "s217-managed-window", "unexpected exact scratch names")


def read_ca_status(candidate: Path) -> dict:
    result = hidden([str(candidate), "--json", "ca", "status"], timeout=8)
    try:
        status = json.loads(result.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError) as exc:
        raise LoadError("CA status was not machine readable") from exc
    require(status.get("state") == "ready", "installation CA is not ready")
    return {"state": status["state"], "store": status.get("store"),
            "key_usable": status.get("key_usable")}


def preflight(candidate: Path, run_dir: Path, report: Path,
              adapter: str) -> dict:
    require(os.name == "nt", "native load requires Windows")
    exact_paths(run_dir, report)
    require(run_dir.parent.is_dir() and not run_dir.exists() and
            not report.exists(), "approved scratch must be fresh")
    require(candidate.is_absolute() and candidate.is_file(),
            "exact candidate binary is absent")
    require(all(path.is_file() for path in
                (SOURCE, ETW_HELPER, RUNNER, WITNESS_HELPER, READER_HELPER)),
            "fixture source or ETW helper absent")
    require(adapter in list_devices(), "exact Npcap adapter absent")
    _, npcap = load_pcap()
    for name, expected in HASHES.items():
        file = COMPONENT / name
        require(file.is_file() and digest(file) == expected,
                f"certified component {name} absent or changed")
    catalog = COMPONENT / "catalog.db"
    require(catalog.is_file(), "installed catalog is absent")
    rustc = shutil.which("rustc")
    pwsh = shutil.which("pwsh")
    require(rustc is not None and pwsh is not None,
            "rustc and PowerShell 7 are required")
    hidden([str(candidate), "--version"], timeout=8)
    hidden([pwsh, "-NoProfile", "-NonInteractive", "-File",
            str(ETW_HELPER), "-Help"], timeout=8)
    dry_trace = run_dir / "binding-probe.etl"
    dry_name = "fragcap-field-" + "0" * 32 + "-net"
    dry = subprocess.run(
        [pwsh, "-NoProfile", "-NonInteractive", "-File", str(ETW_HELPER),
         "-Action", "Start", "-TraceName", dry_name, "-TracePath",
         str(dry_trace), "-WhatIf", "-Confirm:$false"],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, text=True, timeout=8,
        creationflags=CREATE_NO_WINDOW, check=False)
    require(dry.returncode == 1 and
            "start was not authorized" in dry.stderr and
            not dry_trace.exists(),
            "ETW Start binding or no-effect WhatIf contract failed")
    return {"schema": SCHEMA, "candidate": str(candidate),
            "candidate_sha256": digest(candidate),
            "source_sha256": digest(SOURCE), "etw_sha256": digest(ETW_HELPER),
            "runner_sha256": digest(RUNNER),
            "witness_sha256": digest(WITNESS_HELPER),
            "reader_sha256": digest(READER_HELPER),
            "adapter": adapter, "npcap": npcap,
            "catalog_sha256": digest(catalog), "rustc": rustc,
            "pwsh": pwsh, "ca": read_ca_status(candidate)}


def cleanup_exact(run_dir: Path) -> None:
    require(run_dir.resolve(strict=False) == run_dir.absolute() and
            not run_dir.is_symlink() and run_dir.name == "s217-managed-window",
            "refusing cleanup outside exact owned scratch")
    if run_dir.exists():
        shutil.rmtree(run_dir)
    require(not run_dir.exists(), "owned scratch remained after cleanup")


def exact_driver_path(driver: Path) -> Path:
    """Constrain service cleanup to this test's certified, direct scratch file."""
    run_dir = driver.parent
    root = ROOT / "target" / "s217-managed-window"
    direct = run_dir == root
    nested = (run_dir.name == "s217-managed-window" and
              run_dir.parent.name.startswith("attempt-") and
              len(run_dir.parent.name) == 10 and
              run_dir.parent.name[8:].isdigit() and
              run_dir.parent.parent == root)
    require(driver.name == "WinDivert64.sys" and (direct or nested) and
            driver.is_absolute() and driver.is_file() and
            digest(driver) == HASHES["WinDivert64.sys"],
            "driver cleanup requires an exact certified test-owned file")
    for part in (driver, *driver.parents):
        require(part.resolve(strict=False) == part.absolute() and
                not part.is_symlink(),
                "driver cleanup refuses a linked path")
        if part == ROOT / "target":
            break
    return run_dir


def prior_driver_binding(driver: Path, current_run: Path) -> Path:
    """A prior attempt may be recovered only by a later matching attempt."""
    exact_driver_path(driver)
    require(current_run.name == "s217-managed-window" and
            current_run.parent.parent == ROOT / "target" /
            "s217-managed-window" and
            current_run.parent.name.startswith("attempt-") and
            len(current_run.parent.name) == 10 and
            current_run.parent.name[8:].isdigit() and
            driver.parent.parent.name.startswith("attempt-") and
            int(driver.parent.parent.name[8:]) <
            int(current_run.parent.name[8:]),
            "driver recovery requires an earlier exact managed attempt")
    return driver


def _windows_command(arguments: list[str], timeout: float = 8) -> subprocess.CompletedProcess:
    return subprocess.run(arguments, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          text=True, timeout=timeout,
                          creationflags=CREATE_NO_WINDOW, check=False)


def _service_state() -> str:
    sc = str(Path(os.environ["SystemRoot"]) / "System32" / "sc.exe")
    result = _windows_command([sc, "query", "WinDivert"])
    if result.returncode != 0:
        if "1060" in result.stdout + result.stderr:
            return "absent"
        if "1072" in result.stdout + result.stderr:
            return "transition"
        raise LoadError("WinDivert service state could not be read: " +
                        (result.stderr or result.stdout)[-300:])
    match = re.search(r"(?m)^\s*STATE\s*:\s*(\d+)\b", result.stdout)
    require(match is not None, "WinDivert service returned no numeric state")
    return {"1": "stopped", "4": "running"}.get(match.group(1), "transition")


def _service_image() -> str | None:
    import winreg
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE,
                            r"SYSTEM\CurrentControlSet\Services\WinDivert") as key:
            image, _ = winreg.QueryValueEx(key, "ImagePath")
            service_type, _ = winreg.QueryValueEx(key, "Type")
    except FileNotFoundError:
        return None
    require(service_type == 1 and isinstance(image, str),
            "WinDivert is not the expected kernel service")
    if image.startswith('"') and image.endswith('"'):
        image = image[1:-1]
    for prefix in ("\\??\\", "\\\\??\\"):
        if image.startswith(prefix):
            image = image[len(prefix):]
            break
    require(Path(image).is_absolute(),
            "WinDivert service ImagePath is not an absolute file")
    return str(Path(image).absolute())


def _no_windivert_users() -> None:
    system = Path(os.environ["SystemRoot"]) / "System32"
    tasks = _windows_command([str(system / "tasklist.exe"), "/fo", "csv", "/nh"])
    require(tasks.returncode == 0,
            "cannot enumerate test processes before driver cleanup")
    forbidden = {"fragcap.exe", "s217-load-target.exe",
                 "s217-load-unrelated.exe"}
    running = {row[0].lower() for row in csv.reader(tasks.stdout.splitlines())
               if row and len(row) >= 2}
    require(not (running & forbidden),
            "test process still runs; WinDivert service must remain loaded")
    users = _windows_command([str(system / "tasklist.exe"), "/m",
                              "WinDivert.dll", "/fo", "csv", "/nh"])
    output = users.stdout.strip()
    require((users.returncode == 0 or "INFO:" in output) and
            (not output or output.startswith("INFO:")),
            "WinDivert.dll user is present or cannot be excluded")


def _exclusive_driver_file(driver: Path) -> bool:
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateFileW.argtypes = (ctypes.c_wchar_p, ctypes.c_uint32,
                                   ctypes.c_uint32, ctypes.c_void_p,
                                   ctypes.c_uint32, ctypes.c_uint32,
                                   ctypes.c_void_p)
    kernel.CreateFileW.restype = ctypes.c_void_p
    handle = kernel.CreateFileW(str(driver), 0x80000000, 0, None, 3, 0, None)
    if handle == ctypes.c_void_p(-1).value:
        return False
    kernel.CloseHandle.argtypes = (ctypes.c_void_p,)
    kernel.CloseHandle(handle)
    return True


def release_owned_driver(driver: Path) -> dict:
    """Unload only the certified test-owned service, with bounded readback."""
    exact_driver_path(driver)
    require(os.name == "nt" and
            bool(ctypes.windll.shell32.IsUserAnAdmin()),
            "driver cleanup requires the existing elevated test worker")
    image = _service_image()
    state = _service_state()
    require((image is None and state == "absent") or
            (image is not None and image.casefold() ==
             str(driver.absolute()).casefold() and state != "absent"),
            "WinDivert service ImagePath or state differs from test-owned driver")
    was_present = state != "absent"
    _no_windivert_users()
    sc = str(Path(os.environ["SystemRoot"]) / "System32" / "sc.exe")
    if state == "running":
        fresh_image = _service_image()
        require(fresh_image is not None and
                fresh_image.casefold() == str(driver.absolute()).casefold()
                and _service_state() == "running",
                "WinDivert service changed before guarded stop")
        _no_windivert_users()
        stopped = _windows_command([sc, "stop", "WinDivert"])
        require(stopped.returncode == 0,
                "WinDivert service stop refused: " +
                (stopped.stderr or stopped.stdout)[-300:])
        deadline = time.monotonic() + 10
        state = _service_state()
        while state not in ("stopped", "absent") and time.monotonic() < deadline:
            time.sleep(0.1)
            state = _service_state()
        require(state in ("stopped", "absent"),
                "WinDivert service did not stop or disappear within ten seconds")
    elif state != "absent":
        require(state == "stopped",
                "WinDivert service is transitioning; refusing cleanup")
    if state != "absent":
        fresh_image = _service_image()
        delete_state = _service_state()
        if delete_state == "absent" and fresh_image is None:
            state = "absent"
        else:
            require(fresh_image is not None and
                    fresh_image.casefold() == str(driver.absolute()).casefold()
                    and delete_state == "stopped",
                    "WinDivert service changed before guarded delete")
            deleted = _windows_command([sc, "delete", "WinDivert"])
            require(deleted.returncode == 0,
                    "WinDivert service delete refused: " +
                    (deleted.stderr or deleted.stdout)[-300:])
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if (_service_state() == "absent" and _service_image() is None and
                _exclusive_driver_file(driver)):
            return {"status": "released" if was_present else
                    "not_found", "driver_path": str(driver),
                    "service_absent": True, "driver_unlocked": True}
        time.sleep(0.1)
    raise LoadError("WinDivert service or test-owned driver remains after cleanup")


def prepare(candidate: Path, run_dir: Path, report: Path,
            adapter: str) -> dict:
    proof = preflight(candidate, run_dir, report, adapter)
    run_dir.mkdir()
    try:
        product = run_dir / "fragcap.exe"
        shutil.copyfile(candidate, product)
        for name in HASHES:
            shutil.copyfile(COMPONENT / name, run_dir / name)
        shutil.copyfile(COMPONENT / "catalog.db", run_dir / "catalog.db")
        target = run_dir / "s217-load-target.exe"
        hidden([proof["rustc"], "--edition=2021", str(SOURCE),
                "-o", str(target)], timeout=45)
        unrelated = run_dir / "s217-load-unrelated.exe"
        shutil.copyfile(target, unrelated)
        store = run_dir / "local.db"
        hidden([str(product), "--json", "targets", "add", "S217 load fixture",
                "--handle", "s217_load_fixture", "--db", str(store),
                "--exe", str(target), "--socket-holder", "yes"], timeout=15)
        proof.update({"product": str(product), "product_sha256": digest(product),
                      "target": str(target), "target_sha256": digest(target),
                      "unrelated": str(unrelated),
                      "unrelated_sha256": digest(unrelated),
                      "local_db": str(store), "local_db_sha256": digest(store)})
        (run_dir / "plan.json").write_text(json.dumps(proof, sort_keys=True) + "\n",
                                            encoding="utf-8")
        return {"status": "prepared", "run_dir": str(run_dir),
                "candidate_sha256": proof["candidate_sha256"],
                "product_sha256": proof["product_sha256"],
                "component_verified": True, "ca": proof["ca"]}
    except BaseException:
        cleanup_exact(run_dir)
        raise


def check_prepared(run_dir: Path) -> dict:
    require(run_dir.is_dir() and not run_dir.is_symlink(),
            "prepared exact scratch is absent")
    plan = json.loads((run_dir / "plan.json").read_text(encoding="utf-8"))
    require(plan.get("schema") == SCHEMA, "prepared plan schema changed")
    for label in ("product", "target", "unrelated", "local_db"):
        path = Path(plan[label])
        require(path.parent.resolve() == run_dir.resolve() and
                path.is_file() and digest(path) == plan[label + "_sha256"],
                f"prepared {label} changed")
    for name, expected in HASHES.items():
        require(digest(run_dir / name) == expected,
                f"prepared signed component {name} changed")
    require(digest(run_dir / "catalog.db") == plan["catalog_sha256"],
            "prepared catalog changed")
    require(digest(SOURCE) == plan["source_sha256"] and
            digest(ETW_HELPER) == plan["etw_sha256"] and
            digest(RUNNER) == plan["runner_sha256"] and
            digest(WITNESS_HELPER) == plan["witness_sha256"] and
            digest(READER_HELPER) == plan["reader_sha256"] and
            digest(Path(plan["candidate"])) == plan["candidate_sha256"],
            "fixture source, helper, or candidate changed after prepare")
    require(plan["adapter"] in list_devices() and
            load_pcap()[1] == plan["npcap"],
            "Npcap adapter or version changed after prepare")
    read_ca_status(Path(plan["product"]))
    return plan


def exact_plan_path(value: object, expected: Path) -> bool:
    if not isinstance(value, str):
        return False
    local = value.removeprefix("\\\\?\\")
    return (os.path.isabs(local) and
            os.path.normcase(os.path.normpath(local)) ==
            os.path.normcase(os.path.normpath(str(expected))))


def exact_keys(section: dict, names: str) -> bool:
    return set(section) == set(names.split())


def validate_synthetic_plan(event: dict, prepared: dict,
                            peer: str, case_dir: Path) -> None:
    """Admit only the exact, finite owner-approved S217 no-game scenario."""
    plan = event.get("plan")
    require(isinstance(plan, dict) and
            re.fullmatch(r"plan-v1:[0-9a-f]{64}",
                         str(event.get("plan_id", ""))) is not None,
            "synthetic exact plan ID or body is incomplete")
    require(set(plan) == {"schema", "session_id", "mode", "target", "launch",
                          "capture", "proxy", "trust", "artifacts", "cleanup",
                          "deadlines_milliseconds", "requested_deadlines_milliseconds",
                          "phase_budget", "facts", "refusal_boundaries",
                          "versions"} and plan["schema"] == 1 and
            plan["mode"] == "capture", "synthetic plan authority changed")
    target, launch = plan["target"], plan["launch"]
    capture, proxy = plan["capture"], plan["proxy"]
    trust, artifacts = plan["trust"], plan["artifacts"]
    deadlines = plan["deadlines_milliseconds"]
    require(all(isinstance(section, dict) for section in
                (target, launch, capture, proxy, trust, artifacts, deadlines,
                 plan["facts"], plan["versions"], plan["phase_budget"])),
            "synthetic plan section is invalid")
    require(exact_keys(target, "anchor handle inspection install_root launch_case "
                       "launch_entries name resolved_launch row_id stable_id") and
            exact_keys(launch, "additional_shutdown_class declared_case "
                       "direct_alternate force_by_seconds grace_seconds "
                       "observed_case process_control release_ceiling_seconds "
                       "shutdown_scope unsaved_progress") and
            exact_keys(capture, "interfaces max_bytes max_packets "
                       "payload_retention pending_packet_bytes_ceiling scope window") and
            exact_keys(proxy, "address_family backend backend_version "
                       "direct_socket dns_policy environment_effects "
                       "environment_variables exact_upstream_grants fallback "
                       "inspection listener normalized_bypass_rules "
                       "route_identity routing_scope system_proxy_change") and
            exact_keys(trust, "action certificate_fingerprint_sha256 "
                       "certificate_thumbprint_sha1 not_after not_before store") and
            exact_keys(artifacts, "application_jsonl bundle capture "
                       "client_certificate client_identity_ownership "
                       "client_private_key har key_log maintenance_boundary "
                       "output_access output_recipient_proof output_recipient_sid "
                       "preserve_empty_container retention retention_limits "
                       "sensitivity"),
            "synthetic plan effect-bearing keys changed")
    resolved = target.get("resolved_launch")
    require(isinstance(resolved, dict),
            "synthetic target or launch root changed")
    managed = resolved.get("managed_launch")
    require(isinstance(managed, dict),
            "synthetic target or launch root changed")
    root = managed.get("root")
    require(isinstance(root, dict),
            "synthetic target or launch root changed")
    require(exact_keys(resolved, "managed_launch profile shutdown_scope") and
            exact_keys(managed, "kind root") and
            exact_keys(root, "arguments executable working_directory"),
            "synthetic resolved launch fields changed")
    profile = resolved.get("profile")
    require(isinstance(profile, dict) and
            exact_keys(profile, "fidelity game stages") and
            profile.get("fidelity") == "authored" and
            profile.get("game") == {
                "app_id": None, "id": "capture",
                "name": "ad hoc capture", "platform": None} and
            profile.get("stages") == [{
                "lifecycle": "session",
                "match": {"cmdline_contains": None, "descends_from": None,
                          "exe": "s217-load-target.exe", "path_contains": None,
                          "path_regex": None},
                "role": "target", "terminal": True}],
            "synthetic profile stage changed")
    scoped = target.get("inspection", {})
    require(target.get("handle") == "s217_load_fixture" and
            target.get("name") == "S217 load fixture" and
            target.get("anchor") is None and target.get("row_id") == 1 and
            target.get("launch_case") == "direct-exe-cold" and
            target.get("launch_entries") == [{"executable":
                                                "s217-load-target.exe",
                                                "role": "client"}] and
            exact_plan_path(target.get("install_root"),
                            Path(prepared["product"]).parent) and
            isinstance(scoped, dict) and
            exact_keys(scoped, "effective_scope middleware_handling policy_id "
                       "recommendation_source requested_scope") and
            scoped.get("effective_scope") == "exact-game" and
            scoped.get("middleware_handling") == "blind-relay" and
            scoped.get("policy_id") == "exact-game-v2" and
            scoped.get("requested_scope") == "auto" and
            managed.get("kind") == "direct" and
            exact_plan_path(root.get("executable"), Path(prepared["target"])) and
            exact_plan_path(root.get("working_directory"),
                            Path(prepared["product"]).parent) and
            root.get("arguments") == [] and
            len(resolved.get("shutdown_scope", [])) == 1 and
            exact_plan_path(resolved["shutdown_scope"][0],
                            Path(prepared["target"])),
            "synthetic target or launch root changed")
    require(launch.get("observed_case") == "direct-exe-cold" and
            launch.get("declared_case") is None and
            launch.get("direct_alternate") is None and
            launch.get("grace_seconds") == 60 and
            launch.get("force_by_seconds") == 90 and
            launch.get("release_ceiling_seconds") == 120 and
            launch.get("process_control") ==
            "automatic graceful close and bounded force for exact receipt-backed causal descendants, including undeclared helpers, after observation" and
            launch.get("additional_shutdown_class") ==
            "same-account, same-session, canonical-path and generation-proven descendants of the exact created root; incomplete proof receives no control and blocks release" and
            len(launch.get("shutdown_scope", [])) == 1 and
            exact_plan_path(launch["shutdown_scope"][0],
                            Path(prepared["target"])),
            "synthetic shutdown authority changed")
    require(capture.get("interfaces") == [prepared["adapter"]] and
            capture.get("scope") == "exact-game" and
            capture.get("payload_retention") is True and
            capture.get("max_bytes") is None and
            capture.get("max_packets") is None and
            capture.get("pending_packet_bytes_ceiling") == 33_553_920 and
            capture.get("window") ==
            "launch inception through verified route-owner release or finite release deadline",
            "synthetic capture scope changed")
    direct = proxy.get("direct_socket", {})
    fallback = proxy.get("fallback", {})
    inspection = proxy.get("inspection", {})
    require(proxy.get("address_family") == "ipv4" and
            proxy.get("backend") == "fragcap-native" and
            proxy.get("backend_version") == plan.get("versions", {}).get("fragcap") and
            proxy.get("route_identity") == "direct-socket-v1" and
            proxy.get("routing_scope") == "native" and
            proxy.get("listener") ==
            "exact loopback address; concrete ephemeral port selected after authorization" and
            proxy.get("dns_policy") ==
            "match requested authority before resolution and check every answer" and
            proxy.get("exact_upstream_grants") == [peer] and
            proxy.get("environment_effects") == [] and
            proxy.get("environment_variables") == [] and
            proxy.get("system_proxy_change") is False and
            proxy.get("normalized_bypass_rules") == [] and
            isinstance(direct, dict) and
            exact_keys(direct, "administrator_required candidate_wait_ms "
                       "component_identity component_version final_role "
                       "max_flows max_packets selected_retirement_grace_ms "
                       "target_id tcp udp") and
            direct.get("final_role") == "client" and
            direct.get("administrator_required") is True and
            direct.get("target_id") == 1 and
            direct.get("max_flows") == 256 and
            direct.get("max_packets") == 4096 and
            direct.get("candidate_wait_ms") == 40 and
            direct.get("selected_retirement_grace_ms") == 100 and
            direct.get("component_identity") ==
            "certified WinDivert 2.2.2-A x64 exact SHA-256 set" and
            direct.get("component_version") == "WinDivert-2.2.2-A-x64" and
            direct.get("tcp") is True and direct.get("udp") is True and
            isinstance(fallback, dict) and
            exact_keys(fallback, "game_scope_retry_allowed "
                       "maximum_game_scope_successors packet_capture_allowed") and
            fallback.get("packet_capture_allowed") is False and
            fallback.get("game_scope_retry_allowed") is False and
            fallback.get("maximum_game_scope_successors") == 0 and
            isinstance(inspection, dict) and
            exact_keys(inspection, "effective_scope middleware_handling "
                       "policy_id recommendation_source requested_scope "
                       "unresolved_owner_handling") and
            inspection.get("effective_scope") == "exact-game" and
            inspection.get("middleware_handling") == "blind-relay" and
            inspection.get("policy_id") == "exact-game-v2" and
            inspection.get("requested_scope") == "auto" and
            inspection.get("unresolved_owner_handling") == "blind-relay",
            "synthetic proxy scope changed")
    require(exact_plan_path(artifacts.get("bundle"), case_dir / "bundle") and
            exact_plan_path(artifacts.get("capture"),
                            case_dir / "bundle" / "capture.fcapng") and
            exact_plan_path(artifacts.get("application_jsonl"),
                            case_dir / "bundle" / "application.jsonl") and
            artifacts.get("key_log") is None and
            artifacts.get("client_private_key") is None and
            artifacts.get("client_certificate") is None and
            artifacts.get("har") is None and
            artifacts.get("client_identity_ownership") == "none" and
            artifacts.get("output_access") ==
            "verify actual recipient enumeration and reads after final reconciliation" and
            artifacts.get("preserve_empty_container") is True and
            artifacts.get("retention") == "retain-until-explicit-cleanup" and
            artifacts.get("retention_limits") is None and
            artifacts.get("output_recipient_proof") == "session-shell" and
            trust.get("action") ==
            "use retained installation CA; no session trust mutation" and
            trust.get("store") == "LocalMachine/Root" and
            deadlines == {"capture_prepare_allowance": 30_000,
                          "capture_return_allowance": 5_000,
                          "cleanup": 15_000, "launch": 10_000,
                          "observation": 8_000,
                          "route_owner_release": 120_000,
                          "shutdown": 10_000} and
            plan["cleanup"] == SYNTHETIC_CLEANUP and
            plan.get("phase_budget") == SYNTHETIC_PHASE_BUDGET and
            plan.get("requested_deadlines_milliseconds") ==
            {"launch": 10_000, "observation": 8_000} and
            plan.get("facts", {}).get("target_stable_id") ==
            target.get("stable_id") and
            plan.get("facts", {}).get("possible_protocol") is None and
            plan.get("facts", {}).get("authority") ==
            "append-only directly observed compatibility facts" and
            exact_keys(plan.get("versions", {}), "fragcap proxy") and
            plan.get("refusal_boundaries") == [
                "target or launch authority drift",
                "listener reservation or routing collision",
                "compatibility prerequisite failure",
                "certificate trust mismatch",
                "capture preparation failure"],
            "synthetic output, trust, or deadline changed")


def relay_exact_plan(plan_event: dict, approval_path: Path,
                     request_path: Path, stdin, timeout: float = 120,
                     synthetic: tuple[dict, str, Path] | None = None) -> str:
    """Submit only the emitted ID after an exact answer or synthetic check."""
    plan_id = plan_event.get("plan_id")
    require(isinstance(plan_id, str) and plan_id.startswith("plan-v1:") and
            len(plan_id) == 72 and isinstance(plan_event.get("plan"), dict),
            "product did not emit one complete exact plan")
    require(not approval_path.exists() and not request_path.exists(),
            "old authorization material is present")
    if synthetic is not None:
        prepared, peer, case_dir = synthetic
        validate_synthetic_plan(plan_event, prepared, peer, case_dir)
    request_path.write_text(json.dumps({"plan_id": plan_id,
                                        "plan": plan_event["plan"]},
                                       sort_keys=True) + "\n", encoding="utf-8")
    if synthetic is not None:
        temporary = approval_path.with_name(approval_path.name + ".part")
        require(not temporary.exists(), "old synthetic approval part is present")
        with temporary.open("xb") as output:
            output.write((plan_id + "\n").encode("ascii"))
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, approval_path)
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if approval_path.exists():
            answer = approval_path.read_bytes()
            # File creation can become visible before the writer has flushed
            # its complete answer. Never mistake that transient for consent.
            if len(answer) < len(plan_id) + 1:
                time.sleep(0.05)
                continue
            require(answer in ((plan_id + "\n").encode("ascii"),
                               (plan_id + "\r\n").encode("ascii")),
                    "operator response did not match exact pending plan")
            approval_path.unlink()
            # A text-mode Windows pipe translates LF to CRLF. Fragcap's
            # exact-plan gate accepts the raw LF-terminated identifier only.
            stdin.write((plan_id + "\n").encode("ascii"))
            stdin.flush()
            return plan_id
        time.sleep(0.05)
    raise LoadError("exact plan was not approved before bounded deadline")


def record_synthetic_approval(case_dir: Path, plan_id: str) -> None:
    """Publish a bounded status receipt for the outer observer, not consent."""
    require(re.fullmatch(r"plan-v1:[0-9a-f]{64}", plan_id) is not None,
            "synthetic approval receipt has an invalid exact ID")
    receipt = case_dir / "plan-approved.json"
    temporary = case_dir / "plan-approved.json.part"
    require(not receipt.exists() and not temporary.exists(),
            "old synthetic approval receipt is present")
    with temporary.open("xb") as output:
        output.write((json.dumps({
            "plan_id": plan_id,
            "authority": "preauthorized_synthetic_fixture",
        }, sort_keys=True) + "\n").encode("utf-8"))
        output.flush()
        os.fsync(output.fileno())
    os.replace(temporary, receipt)


def stop_owned(process: subprocess.Popen | None) -> None:
    if process is None or process.poll() is not None:
        return
    process.terminate()
    try:
        process.wait(timeout=3)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=3)


def event_reader(stream, output: queue.Queue, lines: list[dict],
                 non_json_tail: list[str] | None = None) -> None:
    for line in stream:
        try:
            event = json.loads(line)
        except ValueError:
            if non_json_tail is not None:
                non_json_tail.append(line.rstrip()[:512])
                del non_json_tail[:-CLI_TAIL_LINES]
            continue
        lines.append(event)
        output.put(event)


def cli_diagnostic_tail(lines: list[dict], non_json_tail: list[str]) -> str:
    """Keep bounded error context, never the full authorization plan or traffic."""
    fields = ("event", "status", "code", "reason", "message", "error")
    events = []
    for event in lines[-CLI_TAIL_LINES:]:
        if not isinstance(event, dict):
            continue
        events.append({key: value[:512] if isinstance(value, str) else value
                       for key in fields if isinstance(
                           value := event.get(key), (str, int, bool))})
    return json.dumps({"events": events,
                       "stderr": non_json_tail[-CLI_TAIL_LINES:]},
                      ensure_ascii=True)[-CLI_TAIL_CHARS:]


def bounded_case_failure(kind: str, error: Exception, elapsed_ms: int,
                         phases_ms: dict[str, int], product_lines: list[dict],
                         non_json_tail: list[str], processes: dict) -> dict:
    """Keep causal CLI metadata, never an authorization plan or packet body."""
    allowed = ("event", "status", "code", "reason", "message", "error",
               "pid", "role", "stage", "acquired", "captured", "retained",
               "dropped", "queue_dropped", "queue_evicted", "gate_samples",
               "sink_samples", "scope_unresolved_discarded", "scope_discarded")
    summaries = []
    for event in product_lines[-96:]:
        summaries.append({key: value[:512] if isinstance(value, str) else value
                          for key in allowed if isinstance(
                              value := event.get(key), (str, int, bool))})
    names = Counter(str(event.get("event", "unknown"))[:80]
                    for event in product_lines)
    return {"schema": "fragcap-s217-managed-failure-v1", "case": kind,
            "reason": str(error)[:600], "elapsed_ms": elapsed_ms,
            "phase_ms": phases_ms,
            "product_event_counts": dict(names.most_common(32)),
            "product_event_tail": summaries,
            "product_stderr_tail": non_json_tail[-CLI_TAIL_LINES:],
            "owned_process_exit": {name: process.poll() if process else None
                                   for name, process in processes.items()}}


def require_paced_send(ledgers: list[dict], spacing_us: int,
                       slow_count: int) -> None:
    if not spacing_us or not slow_count:
        return
    minimum_us = slow_count * spacing_us * 3 // 4
    require(all(row["ended_us"] - row["started_us"] >= minimum_us
                for row in ledgers),
            "fixture sent its paced portion too quickly")


def wait_target_socket_snapshot(lines: list[dict], process: subprocess.Popen,
                                timeout: float) -> None:
    """Wait for any endpoint publication; this is not exact target proof."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if any(event.get("event") == "filter.endpoint_set" and
               isinstance(event.get("endpoints"), int) and
               event["endpoints"] > 0 for event in lines):
            return
        if process.poll() is not None:
            raise LoadError("product exited before target socket snapshot")
        time.sleep(0.02)
    raise LoadError("product did not publish a socket endpoint")


def wait_socket_refresh_period(process: subprocess.Popen,
                               seconds: float = 1.2) -> None:
    """Keep both bound senders idle across the one-second socket poll cycle."""
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        require(process.poll() is None,
                "product exited before post-bind socket refresh")
        time.sleep(min(0.02, max(0, deadline - time.monotonic())))


def wait_event(events: queue.Queue, name: str, process: subprocess.Popen,
               timeout: float, predicate=None, lines: list[dict] | None = None,
               non_json_tail: list[str] | None = None) -> dict:
    deadline = time.monotonic() + timeout
    exit_seen_at = None
    while time.monotonic() < deadline:
        try:
            event = events.get(timeout=min(0.05, max(0.01, deadline - time.monotonic())))
        except queue.Empty:
            event = None
        if event is not None and event.get("event") == name and (
                predicate is None or predicate(event)):
            return event
        if process.poll() is not None:
            if exit_seen_at is None:
                exit_seen_at = time.monotonic()
            # The stderr reader may still be draining the last pipe bytes.
            if time.monotonic() - exit_seen_at >= 0.25 and events.empty():
                context = cli_diagnostic_tail(lines or [], non_json_tail or [])
                raise LoadError(f"product exited before {name}: "
                                f"{process.returncode}; CLI tail: {context}")
    raise LoadError(f"timed out waiting for {name}")


def await_file(path: Path, timeout: float) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.is_file():
            return
        time.sleep(0.02)
    raise LoadError(f"fixture did not write {path.name}")


def ready_socket(path: Path, peer: str) -> dict:
    receipt = json.loads(path.read_text(encoding="utf-8"))
    require(type(receipt.get("pid")) is int and receipt["pid"] > 0 and
            receipt.get("peer") == peer and
            isinstance(receipt.get("local"), str) and
            receipt["local"].startswith("127.0.0.1:"),
            "fixture ready receipt changed identity or tuple")
    try:
        source_port = int(receipt["local"].rsplit(":", 1)[1])
        peer_port = int(peer.rsplit(":", 1)[1])
    except ValueError as exc:
        raise LoadError("fixture ready receipt has invalid port") from exc
    require(0 < source_port < peer_port <= 65535,
            "loopback sender port did not precede peer for attribution")
    return receipt


def child_env(peer: str, role: str, count: int, spacing_us: int,
              slow_count: int, case_dir: Path, hold_ms: int = 2000) -> dict:
    env = os.environ.copy()
    env.update({"S217_LOAD_PEER": peer, "S217_LOAD_ROLE": role,
                "S217_LOAD_COUNT": str(count),
                "S217_LOAD_SPACING_US": str(spacing_us),
                "S217_LOAD_SLOW_COUNT": str(slow_count),
                "S217_LOAD_HOLD_MS": str(hold_ms),
                "S217_LOAD_GO": str(case_dir / "GO"),
                "S217_LOAD_READY": str(case_dir / f"{role}.ready"),
                "S217_LOAD_LEDGER": str(case_dir / f"{role}.json")})
    return env


class UdpPeer:
    def __init__(self):
        # Leave ample ephemeral-port space below the peer. The fixture clients
        # prove their bound ports are lower before GO, so loopback UDP
        # attribution names each sender rather than this receiver.
        self.sock = None
        for port in range(65_000, 64_000, -1):
            candidate = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                candidate.bind(("127.0.0.1", port))
            except OSError:
                candidate.close()
                continue
            else:
                self.sock = candidate
                break
        require(self.sock is not None,
                "could not bind a high-port loopback peer")
        self.sock.settimeout(0.1)
        self.stop = threading.Event()
        self.received: Counter = Counter()
        self.thread = threading.Thread(target=self._run, name="s217-load-peer")

    @property
    def address(self) -> str:
        return f"127.0.0.1:{self.port}"

    @property
    def port(self) -> int:
        return self.sock.getsockname()[1]

    def start(self) -> None:
        self.thread.start()

    def _run(self) -> None:
        while not self.stop.is_set():
            try:
                data, _ = self.sock.recvfrom(4096)
                if (data.startswith(PREFIX) and len(data) >= 13 and
                        data[8:9] in (b"T", b"U")):
                    self.received[data[8:9]] += 1
            except socket.timeout:
                continue
            except OSError:
                if not self.stop.is_set():
                    raise
                break

    def close(self) -> None:
        self.stop.set()
        self.sock.close()
        self.thread.join(3)
        require(not self.thread.is_alive(), "owned UDP peer did not stop")


def marker_counts(capture: dict, role: bytes) -> Counter:
    found: Counter = Counter()
    for packet in capture["packets"]:
        flow, payload, _sequence, _time, _comment, _hash, _fingerprint = packet[:7]
        if flow[1] != "udp" or not payload.startswith(PREFIX + role):
            continue
        require(len(payload) == 64 and not any(payload[13:]),
                "controlled load marker payload was changed or truncated")
        found[int.from_bytes(payload[9:13], "big")] += 1
    return found


def witness_driver_counters(stats: dict) -> dict:
    """Compare file ISB counters to the driver, not local file retention."""
    keys = ("received", "interface_dropped", "kernel_dropped")
    require(all(type(stats.get(key)) is int and stats[key] >= 0
                for key in keys), "independent Npcap driver stats unavailable")
    return {key: stats[key] for key in keys}


def ordinary_marker_status(sent: int, retained: int, capture_dropped: int,
                           driver_dropped: int) -> dict:
    deficit = sent - retained
    require(0 <= deficit <= capture_dropped + driver_dropped,
            "target marker deficit exceeds named queue/sink/driver loss")
    return {"target_marker_deficit": deficit,
            "target_retention_state": "partial" if deficit else "complete"}


def managed_overload_observed(loss: dict, packet_stage_overload: bool) -> bool:
    """Do not call a scope gap or sink failure a measured overload."""
    return packet_stage_overload or any(
        type(loss.get(field)) is int and loss[field] > 0
        for field in ("buffer_dropped", "kernel_dropped", "interface_dropped"))


def case_status_summary(cases: list[dict]) -> dict:
    counts = Counter(item["status"] for item in cases)
    return {"partial_case_count": counts["partial"],
            "case_status_counts": dict(counts)}


def managed_loss_observed(loss: dict, product_stats: dict) -> bool:
    return (loss.get("state") != "none" or
            any(product_stats[field] > 0 for field in
                ("kernel_dropped", "interface_dropped")))


def named_nonpacket_partial_causes(manifest: dict, bundle: Path) -> dict:
    """Keep a partial process trace distinct from complete packet evidence."""
    partial = []
    for artifact in manifest.get("artifacts", []):
        if artifact.get("required") is not True or artifact.get("role") == "pcapng":
            continue
        require(artifact.get("finalization") == "complete",
                "managed bundle has an unfinalized required nonpacket artifact")
        if artifact.get("completeness") == "partial":
            partial.append(artifact)
        else:
            require(artifact.get("completeness") == "complete",
                    "managed bundle has an unclassified required nonpacket artifact")
    if not partial:
        return {}
    require(len(partial) == 1 and partial[0].get("role") == "process-trace"
            and partial[0].get("path") == "process-trace.jsonl",
            "managed bundle has an unclassified partial nonpacket artifact")
    path = bundle / "process-trace.jsonl"
    reasons = Counter()
    trailer = None
    with path.open(encoding="utf-8") as stream:
        for line in stream:
            record = json.loads(line)
            if record.get("type") == "process-trace.limitation":
                reason, count = record.get("reason"), record.get("count")
                require(isinstance(reason, str) and bool(reason) and
                        type(count) is int and count > 0,
                        "process trace has an unnamed limitation")
                reasons[reason] += count
            elif record.get("type") == "process-trace.trailer":
                require(trailer is None, "process trace has multiple trailers")
                trailer = record
    require(trailer is not None and trailer.get("completeness") == "partial"
            and type(trailer.get("limitations")) is int and
            trailer["limitations"] > 0 and
            sum(reasons.values()) == trailer["limitations"] and
            partial[0].get("correlation", {}).get("unresolved_flow_owners") ==
            trailer.get("unresolved_flow_owners"),
            "process trace partial has no reconciled named cause")
    return {"process-trace": {"limitations": trailer["limitations"],
                              "reasons": dict(reasons)}}


def classify_case_status(observed: dict) -> str:
    if observed.get("case") == "managed":
        require(type(observed.get("managed_measured_loss")) is bool,
                "managed case has no measured-loss classification")
        require(type(observed.get("coverage_gap_observed")) is bool,
                "managed case has no coverage-gap classification")
        if observed["coverage_gap_observed"]:
            require(observed.get("manifest_state") == "partial" and
                    observed.get("pcapng_completeness") == "partial",
                    "managed coverage gap was hidden by its manifest")
        elif not observed["managed_measured_loss"]:
            require(observed.get("pcapng_completeness") == "complete",
                    "managed packet artifact partial has no named cause")
            require(observed.get("manifest_state") == "complete" or
                    (observed.get("manifest_state") == "partial" and
                     bool(observed.get("nonpacket_partial_causes"))),
                    "managed partial bundle has no named nonpacket cause")
    return ("partial" if observed.get("target_retention_state") == "partial" or
            observed.get("witness_loss_state") == "partial" or
            observed.get("managed_measured_loss") is True else "passed")


def native_gate_pass(cases: list[dict]) -> bool:
    return (len(cases) == 3 and
            [item.get("case") for item in cases] ==
            ["ordinary-low", "managed", "ordinary-stress"] and
            all(item["status"] == "passed" for item in cases[:2]) and
            cases[2]["status"] in ("passed", "partial"))


def inspect_packets(raw: Path, product: Path, sent: int, target_pid: int,
                    strict: bool, slow_count: int = 0,
                    expect_product_markers: bool = True,
                    allow_unresolved_target: bool = False,
                    allow_witness_loss: bool = False) -> dict:
    independent = pcapng(raw)
    retained = pcapng(product)
    require(not independent["application"].startswith("fragcap/") and
            retained["application"].startswith("fragcap/"),
            "raw and product provenance is not independent")
    raw_ids = marker_counts(independent, b"T")
    raw_unrelated = marker_counts(independent, b"U")
    target_ids = marker_counts(retained, b"T")
    unrelated_ids = marker_counts(retained, b"U")
    expected = set(range(sent))
    raw_stats = independent["statistics"]
    require(len(raw_stats) == len(independent["interfaces"]) == 1 and
            0 in raw_stats,
            "independent Npcap file lacks one complete statistics block")
    raw_driver = witness_driver_counters(raw_stats[0])
    require(raw_ids and raw_unrelated,
            "independent Npcap witness missed target or unrelated load")
    require(all(ids <= expected and all(count == 1 for count in rows.values())
                for ids, rows in ((set(raw_ids), raw_ids),
                                  (set(raw_unrelated), raw_unrelated))),
            "independent Npcap witness has invalid load marker identities")
    witness_deficit = 2 * sent - sum(raw_ids.values()) - sum(
        raw_unrelated.values())
    if allow_witness_loss:
        require(witness_deficit <= raw_driver["kernel_dropped"] +
                raw_driver["interface_dropped"],
                "independent witness marker deficit exceeds measured driver loss")
    else:
        require(set(raw_ids) == expected and set(raw_unrelated) == expected,
                "independent Npcap witness missed target or unrelated load")
    unresolved_target_packets = 0
    for packet in retained["packets"]:
        _flow, payload, _sequence, _time, comment, _hash, _fingerprint = packet[:7]
        if payload.startswith(PREFIX + b"T"):
            owner = product_owner(comment, target_pid)
            if allow_unresolved_target:
                # Managed routing consumes the target's original datagram.
                # The packet witness may instead see the proxy's upstream
                # egress, whose payload marker does not prove its process.
                require(owner in ("target", "unresolved"),
                        "managed target payload was attributed to another process")
                unresolved_target_packets += owner == "unresolved"
            else:
                require(owner == "target",
                        "target load marker lacks exact target attribution")
        elif payload.startswith(PREFIX + b"U"):
            require(product_owner(comment, target_pid) == "unresolved",
                    "unrelated load marker was falsely target attributed")
    require(all(sequence in expected and count == 1 and
                (allow_witness_loss or count <= raw_ids.get(sequence, 0))
                for sequence, count in target_ids.items()),
            "product duplicated a target marker or invented one")
    require(all(sequence in expected and count == 1
                for sequence, count in unrelated_ids.items()),
            "product duplicated an unrelated marker or invented one")
    if expect_product_markers:
        require(target_ids, "product retained no target load markers")
    if strict:
        require(target_ids == raw_ids,
                "product omitted or duplicated a low-rate target marker")
    if slow_count:
        require(all(target_ids.get(sequence, 0) == raw_ids[sequence]
                    for sequence in range(slow_count)),
                "product omitted a pre-load low-rate managed sentinel")
    product_stats = retained["statistics"]
    require(len(product_stats) == len(retained["interfaces"]) == 1 and
            0 in product_stats and all(
                field in product_stats[0]
                for field in ("received", "kernel_dropped", "interface_dropped")),
            "product pcapng lacks complete native driver statistics")
    if strict:
        require(product_stats[0]["kernel_dropped"] == 0 and
                product_stats[0]["interface_dropped"] == 0,
                "low-rate product capture reported native driver loss")
    return {"sent": sent, "raw_packet_count": len(independent["packets"]),
            "raw_target_markers": len(raw_ids),
            "product_target_markers": len(target_ids),
            "raw_unrelated_markers": len(raw_unrelated),
            "raw_target_marker_deficit": sent - len(raw_ids),
            "raw_unrelated_marker_deficit": sent - len(raw_unrelated),
            "witness_loss_state": "partial" if witness_deficit or any(
                raw_driver[field] for field in
                ("kernel_dropped", "interface_dropped")) else "complete",
            "product_target_without_raw": len(set(target_ids) - set(raw_ids)),
            "product_unrelated_markers": len(unrelated_ids),
            "unrelated_unresolved_retained": len(unrelated_ids),
            "raw_target_packets": sum(raw_ids.values()),
            "product_target_packets": sum(target_ids.values()),
            "product_unresolved_target_payload_packets": unresolved_target_packets,
            "raw_stats": independent["statistics"],
            "product_stats": product_stats,
            "product_provenance": retained["application"]}


def inspect_managed_application(bundle: Path, sent: int, target_pid: int,
                                local: str, peer: str) -> dict:
    """Prove consumed target datagrams on their actual Deep Capture plane."""
    def records(name: str, stream: str) -> tuple[list[dict], dict]:
        with (bundle / name).open(encoding="utf-8") as source:
            lines = [json.loads(line) for line in source]
        require(len(lines) >= 2 and
                lines[0].get("type") in (f"{stream}.header", "lifecycle.header") and
                lines[-1].get("type") in (f"{stream}.trailer", "lifecycle.trailer"),
                f"managed {stream} stream lacks a complete trailer")
        require(lines[-1].get("records", lines[-1].get("accepted_records")) ==
                len(lines) - 2,
                f"managed {stream} stream record count disagrees")
        return lines[1:-1], lines[-1]

    route, route_trailer = records("route.jsonl", "route")
    selected = [item for item in route
                if item.get("type") == "route.event" and
                item.get("fields", {}).get("kind") == "selected"]
    require(len(selected) == 1,
            "managed route lacks one exact target selection")
    original = selected[0]["fields"]["fields"]
    require(original.get("pid") == target_pid and
            original.get("protocol") == "udp" and
            original.get("local") == local and
            original.get("remote") == peer,
            "managed route selected a different process or tuple")
    flow_id = selected[0]["fields"]["flow_id"]
    transfers = [item["fields"]["fields"] for item in route
                 if item.get("type") == "route.event" and
                 item.get("fields", {}).get("kind") == "datagram-transfer" and
                 item["fields"].get("flow_id") == flow_id]
    require(len(transfers) == sent and all(
                item.get("client_datagrams") == 1 and
                item.get("client_to_upstream") == 64 and
                item.get("peer_datagrams") == 0 and
                item.get("upstream_to_client") == 0
                for item in transfers),
            "managed route did not transfer every target datagram")

    application, application_trailer = records("application.jsonl", "application")
    datagrams = [item for item in application
                 if item.get("type") == "generic.udp_datagram"]
    require(len(datagrams) == sent,
            "managed application stream has a target datagram deficit")
    markers: Counter = Counter()
    for item in datagrams:
        require(item.get("direction") == "client-to-upstream" and
                item.get("remote_endpoint") == peer and
                item.get("outcome") == "complete" and
                item.get("payload_encoding") == "base64" and
                item.get("observed_len") == 64 and
                item.get("retained_len") == 64,
                "managed application datagram is incomplete or off-target")
        try:
            payload = base64.b64decode(item["payload"], validate=True)
        except (KeyError, ValueError) as exc:
            raise LoadError("managed application payload is not valid base64") from exc
        require(len(payload) == 64 and payload.startswith(PREFIX + b"T") and
                not any(payload[13:]),
                "managed application contains a changed or unrelated marker")
        markers[int.from_bytes(payload[9:13], "big")] += 1
    require(markers == Counter(range(sent)),
            "managed application omitted or duplicated a target marker")
    require(application_trailer.get("generic_udp_datagrams_observed") == sent and
            application_trailer.get("generic_udp_datagrams_queue_dropped") == 0 and
            application_trailer.get("generic_udp_datagrams_storage_dropped") == 0 and
            application_trailer.get("generic_udp_datagrams_truncated") == 0 and
            application_trailer.get("writer_status") == "complete",
            "managed application trailer does not reconcile complete datagrams")
    correlations = [item for item in application
                    if item.get("type") == "application.correlation"]
    require(len(correlations) == 1 and
            correlations[0].get("connection_owner", {}).get("pid") == target_pid and
            correlations[0].get("direct_route", {}).get("receipt_state") == "consumed" and
            correlations[0].get("direct_route", {}).get(
                "selected_packet_disposition") == "consumed",
            "managed application correlation lacks the exact consumed receipt")
    cleanup = json.loads((bundle / "cleanup.json").read_text(encoding="utf-8"))
    route_result = [item for item in cleanup.get("resources", [])
                    if item.get("resource") == "route"]
    require(len(route_result) == 1 and
            route_result[0].get("status") == "succeeded" and
            f"consumed={sent}, lost=0;" in route_result[0].get("reason", ""),
            "managed signed route cleanup does not reconcile consumed traffic")
    return {"application_target_markers": len(markers),
            "application_target_packets": sum(markers.values()),
            "route_selected_flows": len(selected),
            "route_transfer_events": len(transfers),
            "route_event_records": route_trailer["records"]}


def process_generation(pid: int) -> tuple[str, int]:
    """Read only creation time from the exact PID; never open process memory."""
    class Filetime(ctypes.Structure):
        _fields_ = [("low", ctypes.c_uint32), ("high", ctypes.c_uint32)]

    kernel32 = ctypes.windll.kernel32
    kernel32.OpenProcess.argtypes = [ctypes.c_uint32, ctypes.c_int,
                                     ctypes.c_uint32]
    kernel32.OpenProcess.restype = ctypes.c_void_p
    kernel32.GetProcessTimes.argtypes = [ctypes.c_void_p] + [
        ctypes.POINTER(Filetime)] * 4
    kernel32.GetProcessTimes.restype = ctypes.c_int
    kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
    kernel32.CloseHandle.restype = ctypes.c_int
    handle = kernel32.OpenProcess(0x1000, 0, pid)
    require(bool(handle), "cannot query exact controlled process generation")
    try:
        created, exited, kernel_time, user_time = (
            Filetime(), Filetime(), Filetime(), Filetime())
        ok = kernel32.GetProcessTimes(
            handle, ctypes.byref(created), ctypes.byref(exited),
            ctypes.byref(kernel_time), ctypes.byref(user_time))
        require(bool(ok), "cannot read controlled process creation time")
        value = (created.high << 32) | created.low
        return str(value), (value - 116444736000000000) // 10
    finally:
        kernel32.CloseHandle(handle)


def wait_managed_child_exit(pid: int, generation: str,
                            timeout: float = 18) -> bool:
    """Prove the exact child generation is no longer running, query only."""
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.argtypes = [ctypes.c_uint32, ctypes.c_int,
                                     ctypes.c_uint32]
    kernel32.OpenProcess.restype = ctypes.c_void_p
    kernel32.GetProcessTimes.argtypes = [ctypes.c_void_p] + [
        ctypes.c_void_p] * 4
    kernel32.GetProcessTimes.restype = ctypes.c_int
    kernel32.GetExitCodeProcess.argtypes = [ctypes.c_void_p,
                                            ctypes.POINTER(ctypes.c_uint32)]
    kernel32.GetExitCodeProcess.restype = ctypes.c_int
    kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
    kernel32.CloseHandle.restype = ctypes.c_int
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        handle = kernel32.OpenProcess(0x1000, 0, pid)
        if not handle:
            if ctypes.get_last_error() == 87:  # ERROR_INVALID_PARAMETER: no PID
                return True
            return False  # Access denial or another failure is not absence.
        try:
            class Filetime(ctypes.Structure):
                _fields_ = [("low", ctypes.c_uint32), ("high", ctypes.c_uint32)]

            created, exited, cpu_kernel, cpu_user = (
                Filetime(), Filetime(), Filetime(), Filetime())
            if not kernel32.GetProcessTimes(
                    handle, ctypes.byref(created), ctypes.byref(exited),
                    ctypes.byref(cpu_kernel), ctypes.byref(cpu_user)):
                return False
            actual = str((created.high << 32) | created.low)
            if actual != generation:
                return True  # PID was reused; the exact child exited.
            code = ctypes.c_uint32()
            if not kernel32.GetExitCodeProcess(handle, ctypes.byref(code)):
                return False
            if code.value != 259:  # STILL_ACTIVE
                return True
        finally:
            kernel32.CloseHandle(handle)
        time.sleep(0.05)
    return False


def etw(action: str, plan: dict, name: str, trace: Path,
        output: Path | None = None, pids: list[int] | None = None) -> dict:
    command = [plan["pwsh"], "-NoProfile", "-NonInteractive", "-File",
               str(ETW_HELPER), "-Action", action, "-TraceName", name,
               "-TracePath", str(trace), "-Confirm:$false"]
    if output is not None:
        command += ["-OutputPath", str(output)]
    if pids:
        command += ["-ExpectedPidCsv", ",".join(str(pid) for pid in pids)]
    result = hidden(command, timeout={"Start": 15, "Stop": 25,
                                      "Read": 90, "Query": 15}[action])
    return json.loads(result.stdout.strip().splitlines()[-1])


def new_trace_name() -> str:
    return ("fragcap-field-" +
            hashlib.sha256(str(time.time_ns()).encode("ascii")).hexdigest()[:32] +
            "-net")


def exact_etw(raw: dict, ledgers: list[dict],
              generations: dict[int, tuple[str, int]]) -> dict:
    require(not raw.get("truncated"), "ETW readback was truncated")
    result = {}
    for ledger in ledgers:
        pid = ledger["pid"]
        generation, created_us = generations[pid]
        local = ledger["local"].rsplit(":", 1)
        peer = ledger["peer"].rsplit(":", 1)
        matches = [event for event in raw.get("events", [])
                   if event.get("pid") == pid and
                   event.get("protocol") == "udp" and
                   local[0] in event.get("source_candidates", []) and
                   peer[0] in event.get("destination_candidates", []) and
                   int(local[1]) in event.get("source_port_candidates", []) and
                   int(peer[1]) in event.get("destination_port_candidates", []) and
                   created_us - 999 <= event.get("utc_us", 0) <=
                   ledger["ended_us"] + 1_000_000]
        require(matches, f"ETW lacks exact PID and UDP tuple for {ledger['role']}")
        result[ledger["role"]] = {"pid": pid, "generation": generation,
                                   "local": ledger["local"],
                                   "peer": ledger["peer"],
                                   "etw_events": len(matches)}
    return result


def pre_effect_probe(plan: dict, run_dir: Path) -> dict:
    """Reach and decline the real managed plan before any session effect."""
    bundle = run_dir / "declined-probe-bundle"
    require(not bundle.exists(), "pre-effect probe destination occupied")
    command = [plan["product"], "--json", "deep-capture",
               "s217_load_fixture", "--launch", "--authorize-stdin",
               "--local-db", plan["local_db"],
               "--catalog-db", str(run_dir / "catalog.db"), "--interface",
               plan["adapter"], "--bundle", str(bundle),
               "--wait", "10s", "--duration", "8s"]
    product = subprocess.Popen(command, stdin=subprocess.PIPE,
                               stdout=subprocess.DEVNULL,
                               stderr=subprocess.PIPE, text=True,
                               creationflags=CREATE_NO_WINDOW)
    events: queue.Queue = queue.Queue()
    lines: list[dict] = []
    non_json_tail: list[str] = []
    reader = threading.Thread(target=event_reader,
                              args=(product.stderr, events, lines, non_json_tail),
                              name="s217-load-pre-effect")
    reader.start()
    try:
        event = wait_event(events, "deep_capture.authorization_plan",
                           product, 20, lines=lines,
                           non_json_tail=non_json_tail)
        require(event.get("plan_id", "").startswith("plan-v1:"),
                "pre-effect plan omitted its exact ID")
        product.stdin.close()
        product.wait(timeout=8)
        reader.join(3)
        require(not reader.is_alive(), "pre-effect event stream did not close")
        require(any(row.get("event") == "deep_capture.authorization" and
                    row.get("status") == "closed" for row in lines),
                "pre-effect probe did not record closed authorization")
        require(not bundle.exists() and
                not any(row.get("event") == "deep_capture.launch"
                        for row in lines),
                "pre-effect probe applied a session effect")
        return {"plan_emitted": True, "authorization_closed": True,
                "bundle_absent": True, "launch_absent": True}
    finally:
        stop_owned(product)
        reader.join(3)
        product.stderr.close()


def case(plan: dict, run_dir: Path, kind: str,
         count: int, spacing_us: int, slow_count: int) -> dict:
    """Run one native case. The managed case pauses at its exact plan gate."""
    case_dir = run_dir / kind
    case_dir.mkdir()
    peer = UdpPeer()
    peer.start()
    witness = NpcapWitness(plan["adapter"], case_dir / "raw.pcapng",
                           max_bytes=32 << 20, retain_port=peer.port)
    trace = case_dir / "network.etl"
    etw_out = case_dir / "etw.json"
    trace_name = new_trace_name()
    product = None
    target = None
    unrelated = None
    reader = None
    etw_active = False
    product_lines: list[dict] = []
    product_non_json_tail: list[str] = []
    events: queue.Queue = queue.Queue()
    cleanup_proven = False
    target_pid = None
    target_generation = None
    started = time.monotonic()
    phases_ms: dict[str, int] = {}
    failure: Exception | None = None

    def mark(name: str) -> None:
        phases_ms[name] = round((time.monotonic() - started) * 1000)

    try:
        etw("Start", plan, trace_name, trace)
        etw_active = True
        mark("etw_armed")
        witness.start()
        mark("npcap_armed")
        if kind.startswith("ordinary"):
            command = [plan["product"], "--json", "capture", "--target",
                       "s217_load_fixture", "--local-db", plan["local_db"],
                       "--catalog-db", str(run_dir / "catalog.db"),
                       "--interface", plan["adapter"], "--loopback",
                       "--out", str(case_dir / "product.fcapng"),
                       "--wait", "4s", "--duration", "8s"]
        else:
            command = [plan["product"], "--json", "deep-capture",
                       "s217_load_fixture", "--launch", "--authorize-stdin",
                       "--local-db", plan["local_db"],
                       "--catalog-db", str(run_dir / "catalog.db"), "--interface",
                       plan["adapter"], "--bundle", str(case_dir / "bundle"),
                       "--proxy-allow-destination", peer.address,
                       "--wait", "10s", "--duration", "8s"]
        target_env = child_env(peer.address, "target", count,
                               spacing_us, slow_count, case_dir,
                               hold_ms=12000 if kind == "managed" else 2000)
        product = subprocess.Popen(command, stdin=subprocess.PIPE,
                                   stdout=subprocess.DEVNULL,
                                   stderr=subprocess.PIPE, text=True,
                                   bufsize=1, env=target_env,
                                   creationflags=CREATE_NO_WINDOW)
        reader = threading.Thread(target=event_reader,
                                  args=(product.stderr, events, product_lines,
                                        product_non_json_tail),
                                  name="s217-load-product-events")
        reader.start()
        if kind.startswith("ordinary"):
            wait_event(events, "session.armed", product, 10,
                       lines=product_lines,
                       non_json_tail=product_non_json_tail)
            mark("product_armed")
            target = subprocess.Popen([plan["target"]],
                                      stdin=subprocess.DEVNULL,
                                      stdout=subprocess.PIPE,
                                      stderr=subprocess.PIPE, text=True,
                                      env=target_env,
                                      creationflags=CREATE_NO_WINDOW)
            await_file(case_dir / "target.ready", 4)
            target_ready = ready_socket(case_dir / "target.ready",
                                        peer.address)
            require(target_ready["pid"] == target.pid,
                    "target ready identity changed")
            wait_event(events, "stage.matched", product, 4,
                       lines=product_lines,
                       non_json_tail=product_non_json_tail)
            mark("target_matched")
        else:
            planned = wait_event(events, "deep_capture.authorization_plan",
                                 product, 20, lines=product_lines,
                                 non_json_tail=product_non_json_tail)
            approved_id = relay_exact_plan(
                planned, case_dir / "approved-plan.txt",
                case_dir / "plan-request.json", product.stdin.buffer,
                synthetic=(plan, peer.address, case_dir))
            record_synthetic_approval(case_dir, approved_id)
            mark("plan_authorized")
            wait_event(events, "deep_capture.launch", product, 20,
                       lines=product_lines,
                       non_json_tail=product_non_json_tail)
            await_file(case_dir / "target.ready", 10)
            target_ready = ready_socket(case_dir / "target.ready",
                                        peer.address)
            target = None
        target_pid = target_ready["pid"]
        target_generation = process_generation(target_pid)
        if kind == "managed":
            wait_event(events, "stage.matched", product, 10,
                       lambda event: event.get("pid") == target_pid and
                       event.get("role") in ("client", "target"),
                       lines=product_lines,
                       non_json_tail=product_non_json_tail)
            mark("target_matched")
        unrelated_env = child_env(peer.address, "unrelated", count,
                                  spacing_us, slow_count, case_dir)
        unrelated = subprocess.Popen([plan["unrelated"]],
                                     stdin=subprocess.DEVNULL,
                                     stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, text=True,
                                     env=unrelated_env,
                                     creationflags=CREATE_NO_WINDOW)
        await_file(case_dir / "unrelated.ready", 4)
        unrelated_ready = ready_socket(case_dir / "unrelated.ready",
                                       peer.address)
        require(unrelated_ready["pid"] == unrelated.pid,
                "unrelated ready identity changed")
        unrelated_generation = process_generation(unrelated.pid)
        mark("both_sockets_bound")
        # Both receipts prove exact bound sockets. The endpoint event is only a
        # global count, so hold them through a complete one-second socket poll
        # rather than mistaking the pre-existing peer for target proof.
        wait_target_socket_snapshot(product_lines, product, 5)
        wait_socket_refresh_period(product)
        mark("post_bind_refresh_elapsed")
        (case_dir / "GO").write_text("released\n", encoding="ascii")
        mark("go_released")
        await_file(case_dir / "target.json", 20)
        await_file(case_dir / "unrelated.json", 20)
        ledgers = [json.loads((case_dir / f"{role}.json").read_text())
                   for role in ("target", "unrelated")]
        require(all(row["count"] == count and
                    row["slow_count"] == slow_count for row in ledgers),
                "fixture sent fewer than planned markers")
        require(all(row["local"] == (target_ready if row["role"] == "target"
                                     else unrelated_ready)["local"] and
                    row["peer"] == peer.address for row in ledgers),
                "fixture sent from a different bound socket")
        require_paced_send(ledgers, spacing_us, slow_count)
        mark("send_complete")
        if slow_count:
            deadline = time.monotonic() + 3
            while (min(peer.received[b"T"], peer.received[b"U"]) < slow_count
                   and time.monotonic() < deadline):
                time.sleep(0.02)
            require(min(peer.received[b"T"], peer.received[b"U"]) >= slow_count,
                    "controlled peer missed a low-rate sentinel role")
        if kind.startswith("ordinary"):
            target.wait(timeout=5)
            require(target.returncode == 0,
                    "owned ordinary target failed after sending")
        unrelated.wait(timeout=5)
        require(unrelated.returncode == 0,
                "unrelated load sentinel failed after sending")
        product.wait(timeout=30)
        mark("product_exited")
        require(product.returncode == 0,
                f"product failed in {kind} ({product.returncode})")
        manifest = None
        artifact = None
        if kind == "managed":
            require(wait_managed_child_exit(target_pid, target_generation[0]),
                    "managed exact child generation still runs after Fragcap exit")
            manifest_path = case_dir / "bundle" / "manifest.json"
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            require(manifest.get("mode") == "deep-capture" and
                    manifest.get("state") in ("complete", "partial"),
                    "managed bundle has no settled complete or partial manifest")
            require(manifest.get("cleanup", {}).get("status") == "succeeded",
                    "managed cleanup was not verified")
            artifact = next((a for a in manifest.get("artifacts", [])
                             if a.get("role") == "pcapng"), None)
            require(artifact is not None and artifact.get("completeness") in
                    ("complete", "partial"),
                    "managed pcapng completeness absent")
            cleanup_proven = True
        if reader:
            reader.join(3)
            require(not reader.is_alive(), "product event stream did not close")
        driver = witness.stop()
        etw("Stop", plan, trace_name, trace)
        etw_active = False
        etw("Read", plan, trace_name, trace, etw_out,
            [target_pid, unrelated.pid])
        witness_driver_counters(driver)
        if kind != "ordinary-stress":
            require(driver["kernel_dropped"] == 0 and
                    driver["interface_dropped"] == 0,
                    "low-rate independent Npcap witness reported driver loss")
        identities = exact_etw(json.loads(etw_out.read_text()), ledgers,
                               {target_pid: target_generation,
                                unrelated.pid: unrelated_generation})
        output = (case_dir / "product.fcapng" if kind.startswith("ordinary")
                  else case_dir / "bundle" / "capture.fcapng")
        packet_result = inspect_packets(witness.path, output, count,
                                        target_pid,
                                        strict=kind == "ordinary-low",
                                        expect_product_markers=kind == "ordinary-low",
                                        allow_unresolved_target=kind == "managed",
                                        allow_witness_loss=kind == "ordinary-stress")
        if kind == "managed":
            target_ledger = next(row for row in ledgers
                                 if row["role"] == "target")
            packet_result.update(inspect_managed_application(
                case_dir / "bundle", count, target_pid,
                target_ledger["local"], target_ledger["peer"]))
        require(packet_result["raw_stats"].get(0) ==
                witness_driver_counters(driver),
                "independent Npcap file disagrees with its handle statistics")
        require(driver.get("local_retention_port") == peer.port and
                driver.get("fixture_retained_frames") ==
                packet_result["raw_packet_count"] and
                driver.get("broad_observed_frames") ==
                driver.get("fixture_retained_frames", -1) +
                driver.get("local_fixture_omitted_frames", -1),
                "independent Npcap local retention accounting disagrees")
        diagnostics = [event for event in product_lines if event.get("event") ==
                       "capture.pipeline_diagnostics"]
        if kind.startswith("ordinary"):
            require(diagnostics and all(
                isinstance(event.get(field), int)
                for event in diagnostics
                for field in ("queue_dropped", "queue_evicted",
                              "queue_oversized", "gate_samples",
                              "sink_samples")),
                "ordinary capture lacks complete pipeline diagnostics")
            terminals = [event for event in product_lines
                         if event.get("event") == "session.complete"]
            require(len(terminals) == 1 and terminals[0].get("acquired") is True
                    and isinstance(terminals[0].get("dropped"), int) and
                    type(terminals[0].get("scope_unresolved_admitted")) is int and
                    terminals[0]["scope_unresolved_admitted"] >=
                    packet_result["unrelated_unresolved_retained"],
                    "ordinary capture lacks one acquired terminal count")
            terminal = terminals[0]
            queue_loss = max(event["queue_dropped"] for event in diagnostics)
            require(terminal["dropped"] >= queue_loss,
                    "ordinary terminal loss is less than measured queue loss")
            driver_loss = sum(
                packet_result["product_stats"][0][field]
                for field in ("kernel_dropped", "interface_dropped"))
            packet_result.update(ordinary_marker_status(
                count, packet_result["product_target_markers"],
                terminal["dropped"], driver_loss))
            packet_result["terminal"] = terminal
            packet_result["ordinary_named_loss"] = {
                "queue_dropped": queue_loss,
                "capture_dropped": terminal["dropped"],
                "driver_dropped": driver_loss,
            }
            if kind == "ordinary-low":
                require(terminal["dropped"] == 0 and queue_loss == 0,
                        "low-rate capture reported internal packet loss")
        packet_result.update({"case": kind, "identities": identities,
                              "raw_driver_stats": driver,
                              "peer_received": {role: peer.received[marker]
                                                for role, marker in
                                                (("target", b"T"),
                                                 ("unrelated", b"U"))},
                              "processing_events": diagnostics,
                              "phase_ms": phases_ms,
                              "send_duration_us": {
                                  row["role"]: row["ended_us"] - row["started_us"]
                                  for row in ledgers},
                              "overload_observed": any(
                                  event.get("queue_dropped", 0) > 0
                                  for event in diagnostics) or
                                  (kind.startswith("ordinary") and
                                   packet_result["terminal"]["dropped"] > 0) or any(
                                  packet_result["product_stats"][0][field] > 0
                                  for field in ("kernel_dropped",
                                                "interface_dropped"))})
        if kind == "managed":
            loss = artifact.get("loss", {})
            product_stats = packet_result["product_stats"][0]
            require(loss.get("source_stats_status") == "available" and
                    loss.get("kernel_dropped") == product_stats["kernel_dropped"] and
                    loss.get("interface_dropped") ==
                    product_stats["interface_dropped"],
                    "managed manifest driver loss disagrees with packet artifact")
            measured_loss = managed_loss_observed(loss, product_stats)
            coverage_gap = loss.get("coverage_gaps", 0) > 0
            if measured_loss or coverage_gap:
                require(artifact["completeness"] == "partial" and
                        manifest["state"] == "partial",
                        "managed manifest hid measured loss or coverage gap")
            nonpacket_causes = named_nonpacket_partial_causes(
                manifest, case_dir / "bundle")
            packet_result.update({"manifest_state": manifest["state"],
                                  "pcapng_completeness": artifact["completeness"],
                                  "pcapng_loss": loss,
                                  "nonpacket_partial_causes": nonpacket_causes,
                                  "managed_measured_loss": measured_loss,
                                  "coverage_gap_observed": coverage_gap,
                                  "overload_observed": managed_overload_observed(
                                      loss, packet_result["overload_observed"])})
        return packet_result
    except Exception as exc:
        failure = exc
        raise
    finally:
        if kind.startswith("ordinary"):
            stop_owned(target)
        stop_owned(unrelated)
        stop_owned(product)
        if reader is not None:
            reader.join(3)
        for process in (target, unrelated, product):
            if process is None:
                continue
            for pipe in (process.stdin, process.stdout, process.stderr):
                if pipe is not None and not pipe.closed:
                    pipe.close()
        if witness.thread is not None and witness.thread.is_alive():
            try:
                witness.stop()
            except Exception as exc:
                (case_dir / "UNRESOLVED_NPCAP.txt").write_text(
                    f"Npcap witness cleanup was not verified: {exc}\n",
                    encoding="utf-8")
        if etw_active:
            try:
                etw("Stop", plan, trace_name, trace)
            except Exception as exc:
                (case_dir / "UNRESOLVED_ETW.txt").write_text(
                    f"Network ETW cleanup was not verified: {exc}\n",
                    encoding="utf-8")
        if failure is not None:
            try:
                diagnostic = bounded_case_failure(
                    kind, failure, round((time.monotonic() - started) * 1000),
                    phases_ms, product_lines, product_non_json_tail,
                    {"product": product, "target": target,
                     "unrelated": unrelated})
                (case_dir / "failure-diagnostic.json").write_text(
                    json.dumps(diagnostic, sort_keys=True) + "\n",
                    encoding="utf-8")
            except Exception as diagnostic_error:
                failure.add_note(f"bounded case diagnostic unavailable: {diagnostic_error}")
        peer.close()
        if kind == "managed" and not cleanup_proven and (
                case_dir / "bundle").exists():
            (case_dir / "UNRESOLVED.txt").write_text(
                "Managed session did not prove final cleanup. Preserve its bundle "
                "and run Doctor before any deletion.\n", encoding="utf-8")


def run_window(run_dir: Path) -> dict:
    exact_paths(run_dir, run_dir.parent / "s217-managed-report.json")
    try:
        plan = check_prepared(run_dir)
        require(bool(ctypes.windll.shell32.IsUserAnAdmin()),
                "native run requires one already elevated hidden worker")
        probe = pre_effect_probe(plan, run_dir)
        cases = []
        for kind, count, spacing_us, slow_count in (
                ("ordinary-low", 300, 1_000, 300),
                ("managed", 2_000, 1_000, 2_000),
                ("ordinary-stress", 8_000, 0, 0)):
            try:
                observed = case(plan, run_dir, kind, count, spacing_us,
                                slow_count)
                observed["status"] = classify_case_status(observed)
            except Exception as exc:
                observed = {"case": kind, "status": "inconclusive",
                            "reason": str(exc)}
            cases.append(observed)
            if any((run_dir / kind / marker).exists() for marker in
                   ("UNRESOLVED.txt", "UNRESOLVED_ETW.txt",
                    "UNRESOLVED_NPCAP.txt")):
                break
        passed = native_gate_pass(cases)
        result = {"schema": SCHEMA,
                  "verdict": PASS_VERDICT if passed else "inconclusive",
                  "pre_effect_probe": probe, "cases": cases,
                  "case_count": len(cases),
                  **case_status_summary(cases),
                  "overload_observed": any(
                      item.get("overload_observed", False) for item in cases),
                  "scratch_retained_for_diagnosis": not passed,
                  "managed_recovery_required": (
                      run_dir / "managed" / "UNRESOLVED.txt").exists(),
                  "capture_recovery_required": any(
                      (run_dir / item["case"] / marker).exists()
                      for item in cases for marker in
                      ("UNRESOLVED_ETW.txt", "UNRESOLVED_NPCAP.txt"))}
    except BaseException as exc:
        if (run_dir / "managed" / "UNRESOLVED.txt").exists():
            # Preserve the only recovery authority and retain the original
            # failure in the error returned to the operator.
            raise LoadError(f"{exc}; managed recovery unverified, preserve "
                            f"{run_dir / 'managed' / 'bundle'}") from exc
        try:
            if (run_dir / "WinDivert64.sys").is_file():
                release_owned_driver(run_dir / "WinDivert64.sys")
            cleanup_exact(run_dir)
        except Exception as cleanup_error:
            raise LoadError(f"{exc}; cleanup failed: {cleanup_error}") from exc
        raise
    checkpoint = None
    if passed:
        # Keep the completed case measurements outside the removable run dir
        # before touching a loaded driver file. A crash or Windows file lock
        # must not erase the evidence or turn cleanup into a false pass.
        checkpoint = run_dir.parent / "s217-managed-precleanup.json"
        pending = {**result, "verdict": "pending_cleanup",
                   "scratch_retained_for_diagnosis": True}
        try:
            write_report(checkpoint, pending)
        except (LoadError, OSError) as exc:
            return {**result, "verdict": "inconclusive",
                    "reason": f"precleanup evidence write failed: {exc}",
                    "scratch_retained_for_diagnosis": True}
    if (run_dir / "managed" / "UNRESOLVED.txt").exists():
        return {**result, "verdict": "inconclusive",
                "reason": "managed session cleanup is unresolved; driver remains for recovery",
                "cleanup_unverified": True}
    try:
        driver_cleanup = release_owned_driver(run_dir / "WinDivert64.sys")
        result["driver_cleanup"] = driver_cleanup
        if passed:
            cleanup_exact(run_dir)
    except Exception as exc:
        return {**result, "verdict": "inconclusive",
                "reason": f"owned driver or scratch cleanup failed: {exc}",
                "scratch_retained_for_diagnosis": True,
                "cleanup_unverified": True,
                **({"precleanup_report": str(checkpoint)}
                   if checkpoint is not None else {})}
    if checkpoint is not None:
        result["precleanup_report"] = str(checkpoint)
    return result


def write_report(report: Path, result: dict) -> None:
    require(not report.exists() and not report.is_symlink() and
            report.parent.is_dir(), "exact report destination is occupied")
    temporary = report.with_name(report.name + ".part")
    require(not temporary.exists(), "report temporary path is occupied")
    try:
        temporary.write_text(json.dumps(result, sort_keys=True) + "\n",
                             encoding="utf-8")
        os.replace(temporary, report)
    finally:
        if temporary.exists():
            temporary.unlink()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--phase", choices=("preflight", "prepare", "run"),
                        required=True)
    parser.add_argument("--candidate", type=Path)
    parser.add_argument("--adapter")
    parser.add_argument("--run-dir", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    status = 0
    try:
        exact_paths(args.run_dir, args.report)
        if args.phase != "run":
            require(args.candidate is not None and args.adapter is not None,
                    "preflight and prepare need exact candidate and adapter")
        if args.phase == "preflight":
            result = {"status": "preflight_ready", **preflight(
                args.candidate, args.run_dir, args.report, args.adapter)}
        elif args.phase == "prepare":
            result = prepare(args.candidate, args.run_dir,
                             args.report, args.adapter)
        else:
            result = run_window(args.run_dir)
            if result["verdict"] != "native_stress_pass":
                status = 1
    except (LoadError, InvalidEvidence, OSError, ValueError, KeyError,
            subprocess.TimeoutExpired) as exc:
        result = {"schema": SCHEMA, "verdict": "inconclusive",
                  "reason": str(exc)}
        status = 1
    if args.phase == "run":
        try:
            write_report(args.report, result)
        except (LoadError, OSError) as exc:
            result = {"schema": SCHEMA, "verdict": "inconclusive",
                      "reason": f"report write failed: {exc}"}
            status = 1
    print(json.dumps(result, sort_keys=True),
          file=sys.stderr if status else sys.stdout)
    return status


if __name__ == "__main__":
    raise SystemExit(main())
