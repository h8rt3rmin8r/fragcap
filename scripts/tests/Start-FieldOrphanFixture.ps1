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
try {
    $shape = 'not_observed'
    $identity = $null
    $verifiedIdentity = $null
    $providers = @()
    for ($attempt = 0; $attempt -lt 6; $attempt++) {
        try {
            $identity = $null
            $providers = @()
            $identity = & $module { Get-FieldTraceIdentity }
            if ($null -eq $identity -or
                [string]$identity.handle -cne [string]$handle) {
                throw 'helper-owned trace handle did not match its queried identity'
            }
            $providers = @(& $module { Get-FieldTraceProviderSet })
            $shape = & $module {
                param($trace,$set) Test-FieldTraceShape $trace $set
            } $identity $providers
        } catch {
            $shape = "query_error:$($_.Exception.GetType().Name)"
        }
        if ($shape -eq 'verified') {
            $verifiedIdentity = $identity
            break
        }
        if ($attempt -lt 5) { Start-Sleep -Milliseconds 100 }
    }
    if ($shape -ne 'verified') {
        $observed = if ($null -eq $identity) { 'none' } else {
            'guid={0},handle={1},mode={2},clock={3}' -f
                $identity.guid,$identity.handle,$identity.mode,$identity.clock
        }
        $providerSummary = @($providers | Select-Object -First 4 |
            ForEach-Object {
                '{0}/{1}/{2}' -f $_.guid,$_.keyword,$_.level
            }) -join ','
        throw (('helper-owned trace shape is {0} after six bounded reads; ' +
            'observed={1}; providers={2} [{3}]') -f
            $shape,$observed,$providers.Count,$providerSummary)
    }
    [Console]::Out.WriteLine("ARMED:${handle}:$($identity.guid)")
    [Console]::Out.Flush()
} catch {
    $primary = $_.Exception.Message
    if ($null -eq $verifiedIdentity) {
        throw "helper qualification failed: $primary; cleanup refused without verified trace identity"
    }
    try {
        $latest = & $module { Get-FieldTraceIdentity }
        $enabled = @(& $module { Get-FieldTraceProviderSet })
        $proof = & $module {
            param($trace,$set,$exactHandle,$exactGuid)
            Test-FieldFixtureArmedTrace $trace $set $exactHandle $exactGuid
        } $latest $enabled ([string]$handle) $verifiedIdentity.guid
        if ($proof -ne 'verified') {
            throw "cleanup refused after trace identity changed: $proof"
        }
        & $module {
            param($exactHandle)
            [FieldEtwQuery]::Stop([ulong]$exactHandle)
        } $handle
    } catch {
        throw "helper qualification failed: $primary; cleanup failed or refused: $($_.Exception.Message)"
    }
    throw "helper qualification failed: $primary; exact trace stopped"
}
Start-Sleep -Seconds 90
