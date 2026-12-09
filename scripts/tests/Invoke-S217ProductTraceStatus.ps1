# SPDX-License-Identifier: Apache-2.0
<#
.SYNOPSIS
    Query only the fixed-name Fragcap process ETW session.
.DESCRIPTION
    This hidden helper invokes the existing ControlTraceW QUERY contract for
    `fragcap-cli`. It never starts or stops an ETW session. A present or
    unqueryable session blocks an S217 native case before its effects.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
try {
    Import-Module (Join-Path $PSScriptRoot '..\InstalledFieldOrphan.psm1') `
        -ErrorAction Stop
    $state = Test-FieldFixedTraceAbsent
    if ($state.status -notin @('absent','present','error')) {
        throw 'fixed-name ETW query returned an unknown status'
    }
    $state | ConvertTo-Json -Compress -Depth 3
    exit $(if ($state.status -eq 'error') { 2 } else { 0 })
} catch {
    [pscustomobject]@{ status='error'; reason=$_.Exception.Message } |
        ConvertTo-Json -Compress -Depth 3
    exit 2
}
