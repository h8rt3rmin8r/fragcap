# SPDX-License-Identifier: Apache-2.0
<#
.SYNOPSIS
    Record or reconcile one exact S217-owned Fragcap process ETW session.
.DESCRIPTION
    Record uses the repository's installed-field journal contract to bind the
    fixed-name trace GUID, handle, provider, and mode to the exact live product
    PID, process generation, image path, and SHA-256. Recover may stop only the
    journal-bound handle after that owner has exited and no other fragcap.exe
    process is running. Missing or changed proof is reported, never guessed.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Record','Recover')][string]$Action,
    [Parameter(Mandatory)][string]$JournalPath,
    [int]$CapturePid,
    [string]$CapturePath,
    [string]$CaptureSha256
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
try {
    Import-Module (Join-Path $PSScriptRoot '..\InstalledFieldOrphan.psm1') `
        -ErrorAction Stop
    if (-not [IO.Path]::IsPathFullyQualified($JournalPath)) {
        throw 'product trace journal path must be absolute'
    }
    if ($Action -eq 'Record') {
        if ($CapturePid -le 0 -or -not [IO.Path]::IsPathFullyQualified($CapturePath) -or
            $CaptureSha256 -notmatch '^[0-9a-fA-F]{64}$') {
            throw 'exact live product identity is required to record ETW ownership'
        }
        $process = Get-Process -Id $CapturePid -ErrorAction Stop
        $started = ([datetimeoffset]$process.StartTime).ToUniversalTime().ToString('o')
        $result = Write-FieldOwnerJournal -JournalPath $JournalPath `
            -CapturePid $CapturePid -CaptureCreatedAt $started `
            -CapturePath $CapturePath -CaptureSha256 $CaptureSha256
    } else {
        if (-not [IO.File]::Exists($JournalPath)) {
            $result = [pscustomobject]@{
                status='refused'; reason='exact_owner_journal_absent'
            }
        } else {
            # Any other Fragcap process may be using this fixed ETW name.
            # The existing journal recovery also rechecks the exact trace
            # handle, GUID, shape, provider set, and owner generation.
            $others = @(Get-Process -Name fragcap -ErrorAction SilentlyContinue)
            if ($others.Count -ne 0) {
                $result = [pscustomobject]@{
                    status='refused'; reason='another_fragcap_process_is_running'
                    process_count=$others.Count
                }
            } else {
                $result = Invoke-FieldOrphanRecovery -JournalPath $JournalPath
            }
        }
    }
    $result | ConvertTo-Json -Compress -Depth 5
    exit 0
} catch {
    [pscustomobject]@{ status='error'; reason=$_.Exception.Message } |
        ConvertTo-Json -Compress -Depth 3
    exit 2
}
