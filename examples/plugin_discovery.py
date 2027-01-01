# SPDX-License-Identifier: Apache-2.0
"""Read one available event from an installed v2 plugin without starting it.

Run with Python 3.12+ and websockets 17.3. An event may be buffered history.
This example neither controls the producer nor interprets event freshness.
"""

from __future__ import annotations

import argparse
from contextlib import contextmanager
import ctypes as ct
import json
import os
from pathlib import Path
import re
import socket
import stat
import time
import uuid

from websockets.exceptions import WebSocketException
from websockets.sync.client import connect


IDENTITY = ("plugin_id", "host_session_id", "run_id")
FIELDS = {*IDENTITY, "version", "stream_version", "consumer_url", "token_file", "generation"}
INVALID_HANDLE = ct.c_void_p(-1).value


def plugin_directory(plugin_id: str) -> Path:
    if (not re.fullmatch(r"[A-Za-z0-9_.-]{1,64}", plugin_id) or plugin_id.endswith(".")
            or plugin_id.split(".")[0].upper() in {"CON", "NUL", "PRN", "AUX"}
            or re.fullmatch(r"(?i)(?:COM|LPT)[1-9]", plugin_id.split(".")[0])):
        raise ValueError("invalid plugin ID")
    if "FRAGCAP_STORAGE_ROOT" in os.environ:
        local = Path(os.environ["FRAGCAP_STORAGE_ROOT"]) / "local"
    elif os.name == "nt":
        # Resolve FOLDERID_Profile from this account exactly as Fragcap does.
        folder = uuid.UUID("5e6c858f-0e22-4760-9afe-ea3317b67173").bytes_le
        profile = ct.c_wchar_p()
        if ct.windll.shell32.SHGetKnownFolderPath(folder, 0, None, ct.byref(profile)):
            raise OSError("profile unavailable")
        try:
            local = Path(profile.value) / ".fragcap" / "local"
        finally:
            ct.windll.ole32.CoTaskMemFree(profile)
    else:
        local = Path(os.environ.get("LOCALAPPDATA", "")) / "fragcap"
    if not local.is_absolute() or ".." in local.parts:
        raise ValueError("absolute storage root required")
    return local / "plugins" / plugin_id


def _plain(path: Path, *, directory: bool = False) -> os.stat_result:
    info = path.lstat()
    expected = stat.S_ISDIR if directory else stat.S_ISREG
    if (not expected(info.st_mode) or (not directory and info.st_nlink > 1)
            or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
        raise ValueError("unexpected path type")
    return info


def _private_directory(path: Path) -> bool:
    info = _plain(path, directory=True)
    if os.name != "nt":
        return info.st_uid == os.getuid() and not info.st_mode & 0o077
    # Match the protected account and SYSTEM DACL used by the supervisor.
    security = ct.windll.advapi32
    needed = ct.c_ulong()
    user = ct.create_string_buffer(256)
    if not security.GetTokenInformation(ct.c_void_p(-4), 1, user, len(user), ct.byref(needed)):
        return False
    descriptor = ct.create_string_buffer(65536)
    if not security.GetFileSecurityW(str(path), 5, descriptor, len(descriptor), ct.byref(needed)):
        return False
    sid, sddl = ct.c_wchar_p(), ct.c_wchar_p()
    try:
        if not security.ConvertSidToStringSidW(ct.c_void_p.from_buffer(user), ct.byref(sid)):
            return False
        if not security.ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor, 1, 5, ct.byref(sddl), None):
            return False
        expected = f"O:{sid.value}D:P(A;OICI;FA;;;{sid.value})(A;OICI;FA;;;SY)"
        return sddl.value == expected
    finally:
        ct.windll.kernel32.LocalFree(sid)
        ct.windll.kernel32.LocalFree(sddl)


def _held(lock: Path) -> bool:
    if _plain(lock).st_size:
        return False
    if os.name == "nt":
        kernel = ct.WinDLL("kernel32", use_last_error=True)
        kernel.CreateFileW.restype = ct.c_void_p
        # GENERIC_READ, share all, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT.
        handle = kernel.CreateFileW(str(lock), 0x80000000, 7, None, 3, 0x00200000, None)
        if handle == INVALID_HANDLE:
            return ct.get_last_error() == 32  # ERROR_SHARING_VIOLATION only.
        kernel.CloseHandle(ct.c_void_p(handle))
        return False
    import fcntl

    with lock.open("rb") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
    return False


def _unique(pairs: list) -> dict:
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate field")
    return result


def _read(path: Path, limit: int) -> bytes:
    before = _plain(path)
    with path.open("rb") as stream:
        if not os.path.samestat(before, os.fstat(stream.fileno())):
            raise ValueError("file replaced")
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError("oversized file")
    return data


def descriptor(path: Path, plugin_id: str) -> dict:
    row = json.loads(_read(path, 4096).decode("utf-8"), object_pairs_hook=_unique)
    if (not isinstance(row, dict) or row.keys() != FIELDS
            or type(row["version"]) is not int or row["version"] != 1
            or type(row["stream_version"]) is not int or row["stream_version"] != 2
            or row["plugin_id"] != plugin_id or row["token_file"] != "runs/access.token"
            or row["generation"] != path.stem or not re.fullmatch(r"[a-f0-9]{32}\.json", path.name)
            or not all(isinstance(row[k], str) and row[k] for k in IDENTITY)
            or not isinstance(row["consumer_url"], str)
            or not re.fullmatch(r"ws://127\.0\.0\.1:[0-9]{1,5}", row["consumer_url"])
            or not 1 <= int(row["consumer_url"].rsplit(":", 1)[1]) <= 65535):
        raise ValueError("invalid descriptor")
    return row


def scan(plugin: Path) -> dict | None:
    """Find one live owner. A missing, partial or ambiguous listing gives no authority."""
    directory = plugin / "discovery"
    try:
        for parent in [plugin.parents[2], plugin.parents[1], plugin.parent, plugin]:
            _plain(parent, directory=True)
        if not _private_directory(directory):
            return None
        result = None
        # The supervisor bounds recovery to 32 generations with up to two files each.
        with os.scandir(directory) as entries:
            for index, entry in enumerate(entries):
                if index >= 64:
                    return None
                if not re.fullmatch(r"[a-f0-9]{32}\.json", entry.name):
                    continue
                path = Path(entry.path)
                if _held(path.with_suffix(".lock")):
                    if result is not None:
                        return None
                    result = descriptor(path, plugin.name)
        return result
    except (OSError, ValueError, RecursionError):
        return None


@contextmanager
def notifications(plugin: Path):
    """Arm before scanning. Timed rescans also cover absent directories and lost changes."""
    if os.name != "nt":
        yield time.sleep
        return
    kernel = ct.WinDLL("kernel32", use_last_error=True)
    kernel.FindFirstChangeNotificationW.restype = ct.c_void_p
    handle = kernel.FindFirstChangeNotificationW(str(plugin), True, 0x13)
    if handle == INVALID_HANDLE:
        yield time.sleep
        return
    watch = ct.c_void_p(handle)

    def changed(seconds: float) -> bool:
        result = kernel.WaitForSingleObject(watch, max(1, int(seconds * 1000)))
        if result == 258:  # WAIT_TIMEOUT
            return False
        if result != 0 or not kernel.FindNextChangeNotification(watch):
            raise OSError("notification unavailable")
        return True

    try:
        yield changed
    finally:
        kernel.FindCloseChangeNotification(watch)


def wait_for_session(plugin: Path, changed, timeout: float = 30) -> dict:
    deadline = time.monotonic() + timeout
    while (session := scan(plugin)) is None:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("no active plugin")
        changed(min(1.0, remaining))
    return session


def _token(plugin: Path) -> str:
    _plain(plugin / "runs", directory=True)
    token = _read(plugin / "runs" / "access.token", 256).decode("ascii").strip()
    if not re.fullmatch(r"[A-Za-z0-9_-]{32,128}", token):
        raise ValueError("invalid local token")
    return token


@contextmanager
def subscribe(plugin: Path, session: dict):
    """Authenticate on the checked loopback socket and confirm the first v2 event."""
    if not isinstance(session, dict) or scan(plugin) != session:
        raise ValueError("session replaced")
    url = session["consumer_url"]
    # A preconnected socket disables redirect following. Never forward a token.
    with socket.create_connection(("127.0.0.1", int(url.rsplit(":", 1)[1])), timeout=5) as sock:
        with connect(url, sock=sock, proxy=None, compression=None, open_timeout=5,
                     close_timeout=2, max_size=8 << 20) as ws:
            token = _token(plugin)
            if scan(plugin) != session:
                raise ValueError("session replaced")
            ws.send(json.dumps({"version": 2, "type": "subscribe", "token": token,
                                "host_session_id": session["host_session_id"],
                                "run_id": session["run_id"]}))
            reply = json.loads(ws.recv(timeout=5), object_pairs_hook=_unique)
            if (not isinstance(reply, dict) or type(reply.get("version")) is not int
                    or reply["version"] != 2
                    or any(reply.get(k) != session[k] for k in IDENTITY)
                    or reply.get("type") != "event" or type(reply.get("seq")) is not int
                    or reply["seq"] < 0 or not isinstance(reply.get("event"), dict)
                    or type(reply["event"].get("seq")) is not int
                    or reply["event"]["seq"] != reply["seq"]
                    or type(reply.get("next_cursor")) is not int
                    or reply["next_cursor"] != reply["seq"] + 1
                    or scan(plugin) != session):
                raise ValueError("no matching event")
            yield ws, reply


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plugin_id")
    try:
        plugin = plugin_directory(parser.parse_args().plugin_id)
        with notifications(plugin) as changed:
            session = wait_for_session(plugin, changed)
        with subscribe(plugin, session) as (_, reply):
            print(json.dumps({"status": "received", "seq": reply["seq"]}))
    except (OSError, ValueError, WebSocketException, RecursionError):
        raise SystemExit("No verified event. Rediscover the session and retry.") from None


if __name__ == "__main__":
    main()
