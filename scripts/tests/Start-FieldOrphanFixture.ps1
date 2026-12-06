# SPDX-License-Identifier: Apache-2.0

# Invoked only by the opt-in elevated Windows CI fixture. Its parent first
# proves that no `fragcap-cli` ETW session exists. It starts one exact process
# trace and waits to be terminated, modeling a crashed session controller.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot '..\InstalledFieldOrphan.psm1') -Force
$module = Get-Module InstalledFieldOrphan
$handle = & $module {
    Initialize-FieldEtwQuery
    [FieldEtwQuery]::StartFixture()
}
[Console]::Out.WriteLine("ARMED:$handle")
[Console]::Out.Flush()
Start-Sleep -Seconds 90
