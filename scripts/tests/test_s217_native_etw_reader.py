#!/usr/bin/env python3
"""No-elevation acceptance for the bounded S217 ETW readback path."""
from __future__ import annotations

import json
import subprocess
import sys
import unittest
from pathlib import Path


HERE = Path(__file__).resolve().parent
HELPER = HERE / "Invoke-S217NativeEtw.ps1"
PWSH = Path(r"C:\Program Files\PowerShell\7\pwsh.exe")


@unittest.skipUnless(sys.platform == "win32" and PWSH.is_file(),
                     "PowerShell 7 on Windows is required")
class NativeEtwReaderTests(unittest.TestCase):
    def test_late_fixture_survives_twenty_thousand_unrelated_records(self) -> None:
        result = subprocess.run(
            [str(PWSH), "-NoLogo", "-NoProfile", "-NonInteractive",
             "-File", str(HELPER), "-SelfTest"],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, timeout=15,
            creationflags=subprocess.CREATE_NO_WINDOW,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr[-1000:])
        lines = [line for line in result.stdout.splitlines() if line.strip()]
        self.assertTrue(lines, result.stderr[-1000:])
        report = json.loads(lines[-1])
        self.assertEqual(report["status"], "streamed_reader_verified")
        self.assertEqual(report["unrelated_before_fixture"], 20050)
        self.assertTrue(report["matching_bound_verified"])
        self.assertTrue(report["tcp_lifecycle_verified"])
        self.assertTrue(report["parse_failures_visible"])
        self.assertTrue(report["timestamp_precision_verified"])
        self.assertTrue(report["exact_session_query_verified"])
        self.assertEqual(report["effects"], "none")


if __name__ == "__main__":
    unittest.main()
