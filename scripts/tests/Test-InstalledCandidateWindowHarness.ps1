# SPDX-License-Identifier: Apache-2.0
<#
.SYNOPSIS
    Exercise the installed-candidate worker without starting an installation.
.DESCRIPTION
    Loads the exact helper functions from Invoke-InstalledCandidateWindow.ps1,
    checks that MSI property reads release their file handles on success and
    failure, checks the hidden child startup watchdog against disposable
    PowerShell children, and starts Windows Installer only with a nonexistent
    MSI source to verify its spaced INSTALLDIR quoting. No installation or
    product process is launched.
#>
[CmdletBinding()]
Param(
    [Parameter(Mandatory=$true)][string[]]$MsiPaths,
    [Parameter(Mandatory=$true)][string]$ScratchRoot
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$worker = Join-Path $PSScriptRoot 'Invoke-InstalledCandidateWindow.ps1'
$tokens = $null
$parseErrors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile(
    $worker,[ref]$tokens,[ref]$parseErrors)
if (@($parseErrors).Count -ne 0) { throw 'installed-candidate worker has syntax errors' }
foreach ($name in @('Assert-WindowCondition','Invoke-WindowChild',
        'Assert-WindowTimeoutOrder',
        'Get-WindowDiagnosticTail',
        'Get-WindowMsiProperty','Assert-WindowMsiUnlocked',
        'Get-WindowPathProjection','Assert-WindowPathRestored',
        'Assert-WindowInstallerQuiescent','Assert-WindowMsiResult',
        'Invoke-WindowMsi')) {
    $definition = @($ast.FindAll({ param($node)
        $node -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $node.Name -ceq $name
    }, $true))
    if ($definition.Count -ne 1) { throw "expected exactly one $name helper" }
    . ([scriptblock]::Create($definition[0].Extent.Text))
}

$invalidTimeoutRejected = $false
try { Assert-WindowTimeoutOrder 8 4 }
catch {
    $invalidTimeoutRejected = $_.Exception.Message -match
        'wait shorter than duration'
}
if (-not $invalidTimeoutRejected) {
    throw 'duration shorter than acquisition wait passed no-game preflight'
}
Assert-WindowTimeoutOrder 8 20

$diagnostic = Get-WindowDiagnosticTail (
    "field startup failed`nAt C:\Users\fixture\private.ps1:9 char:3`n" +
    "target 4242`nsecret injected-secret`nhttps://example.invalid/private") `
    @('C:\Users\fixture','injected-secret') '4242'
if ($diagnostic -notmatch 'field startup failed' -or
    $diagnostic -match 'fixture|private|4242|injected-secret|example\.invalid' -or
    $diagnostic -notmatch '<local-path>' -or
    $diagnostic -notmatch '<local-path>:9 char:3' -or
    $diagnostic -notmatch '<redacted>' -or
    $diagnostic -notmatch '<target-id>|<url>') {
    throw 'field diagnostic projection did not retain the failure while redacting private values'
}
$pathError = Get-WindowDiagnosticTail `
    'could not resolve from C:\private\game: two candidate clients' `
    @() ''
if ($pathError -notmatch '<local-path>: two candidate clients' -or
    $pathError -match 'C:\\private|game') {
    throw 'field diagnostic path redaction hid the reason after the path'
}
$longDiagnostic = Get-WindowDiagnosticTail (('x' * 5000) + ' final failure')
if ($longDiagnostic.Length -gt 4110 -or
    -not $longDiagnostic.StartsWith('<truncated> ') -or
    -not $longDiagnostic.EndsWith('final failure')) {
    throw 'field diagnostic tail is not bounded'
}

$publicDir = 'C:\Program Files\fragcap'
$candidateDir = 'C:\Program Files\fragcap-s216-test'
$pathBefore = 'C:\One;C:\Program Files\fragcap\;;C:\Two'
$pathRestored = 'C:\One;;C:\Two;C:\Program Files\fragcap\'
Assert-WindowPathRestored $pathBefore $pathRestored `
    $publicDir $candidateDir
foreach ($badPath in @(
        'C:\One;;C:\Different;C:\Program Files\fragcap\',
        'C:\One;;C:\Two;C:\Program Files\fragcap\;C:\Program Files\fragcap-s216-test\',
        'C:\One;;C:\Two;C:\Program Files\fragcap\;C:\Program Files\fragcap\',
        'C:\One;;C:\Two',
        'C:\Two;;C:\One;C:\Program Files\fragcap\')) {
    $rejected = $false
    try {
        Assert-WindowPathRestored $pathBefore $badPath `
            $publicDir $candidateDir
    } catch { $rejected = $true }
    if (-not $rejected) {
        throw 'PATH restoration check accepted installer or foreign drift'
    }
}

foreach ($path in $MsiPaths) {
    if (-not [IO.Path]::IsPathFullyQualified($path) -or
        -not [IO.File]::Exists($path)) {
        throw "MSI fixture must be an existing absolute path: $path"
    }
    $code = Get-WindowMsiProperty $path 'ProductCode'
    if ($code -notmatch '^\{[0-9A-Fa-f-]{36}\}$') {
        throw "MSI ProductCode was malformed: $path"
    }
    Assert-WindowMsiUnlocked $path
    $missingPropertyRejected = $false
    try { [void](Get-WindowMsiProperty $path 'NoSuchHarnessProperty') }
    catch { $missingPropertyRejected = $true }
    if (-not $missingPropertyRejected) {
        throw "missing MSI property was accepted: $path"
    }
    Assert-WindowMsiUnlocked $path
}

if (-not [IO.Path]::IsPathFullyQualified($ScratchRoot) -or
    -not [IO.Directory]::Exists($ScratchRoot)) {
    throw 'scratch root must be an existing absolute directory'
}
$scratch = Join-Path $ScratchRoot ('harness-' + [guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($scratch)
$childScript = Join-Path $scratch 'child.ps1'
$pidPath = Join-Path $scratch 'pid.txt'
$evidencePath = Join-Path $scratch 'started.txt'
$msiLogPath = Join-Path $scratch 'installer.log'
$missingMsi = Join-Path $scratch 'missing.msi'
$missingMsiLog = Join-Path $scratch 'missing-msi.log'
$retainedParent = Join-Path $scratch 'retained-parent.ps1'
$retainedChild = Join-Path $scratch 'retained-child.ps1'
$retainedPid = Join-Path $scratch 'retained.pid'
[IO.File]::WriteAllText($childScript, @'
param([string]$PidPath,[string]$EvidencePath,[switch]$WriteEvidence)
[IO.File]::WriteAllText($PidPath,[string]$PID)
if ($WriteEvidence) { [IO.File]::WriteAllText($EvidencePath,'ready') }
Start-Sleep -Seconds 8
'@, [Text.UTF8Encoding]::new($false))
[IO.File]::WriteAllText($retainedChild,
    'Start-Sleep -Seconds 9', [Text.UTF8Encoding]::new($false))
[IO.File]::WriteAllText($retainedParent, @'
param([string]$ChildScript,[string]$PidPath)
$info = [Diagnostics.ProcessStartInfo]::new((Get-Command pwsh).Source)
$info.UseShellExecute = $false
$info.CreateNoWindow = $true
$info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
foreach ($argument in @('-NoLogo','-NoProfile','-NonInteractive',
        '-File',$ChildScript)) { [void]$info.ArgumentList.Add($argument) }
$child = [Diagnostics.Process]::Start($info)
try {
    [IO.File]::WriteAllText($PidPath,
        "$($child.Id)|$($child.StartTime.ToUniversalTime().ToString('o'))")
} finally { $child.Dispose() }
'@, [Text.UTF8Encoding]::new($false))
$pwsh = (Get-Command pwsh -ErrorAction Stop).Source
try {
    Assert-WindowInstallerQuiescent
    $rootRejected = $false
    try { Invoke-WindowMsi $missingMsi 'C:\' $missingMsiLog }
    catch {
        $rootRejected = $_.Exception.Message -match
            'target must not be a volume root'
    }
    $quoteRejected = $false
    try {
        Invoke-WindowMsi $missingMsi `
            'C:\Program Files\fragcap-s216-test"' $missingMsiLog
    } catch {
        $quoteRejected = $_.Exception.Message -match
            'no quotes or control characters'
    }
    if (-not $rootRejected -or -not $quoteRejected -or
        [IO.File]::Exists($missingMsiLog)) {
        throw 'invalid MSI install paths were not rejected before effects'
    }
    $script:WindowMsiOutcomeUncertain = $false
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $missingRejected = $false
    try {
        Invoke-WindowMsi $missingMsi `
            'C:\Program Files\fragcap-s216-test' $missingMsiLog
    } catch {
        $missingRejected = $_.Exception.Message -match
            'Windows Installer returned 1619'
    }
    if (-not $missingRejected -or
        $script:WindowMsiOutcomeUncertain -or
        $watch.Elapsed.TotalSeconds -ge 5 -or
        -not [IO.File]::Exists($missingMsiLog)) {
        throw 'spaced MSI INSTALLDIR command line did not promptly reject and log the missing source'
    }
    [IO.File]::Delete($missingMsiLog)

    $missingLogRejected = $false
    try {
        Assert-WindowMsiResult ([pscustomobject]@{ exit_code = 0 }) `
            $msiLogPath
    } catch { $missingLogRejected = $true }
    if (-not $missingLogRejected) {
        throw 'successful MSI exit without a log was accepted'
    }
    [IO.File]::WriteAllText($msiLogPath,'fixture',
        [Text.UTF8Encoding]::new($false))
    Assert-WindowMsiResult ([pscustomobject]@{ exit_code = 0 }) `
        $msiLogPath
    $failedMsiRejected = $false
    try {
        Assert-WindowMsiResult ([pscustomobject]@{ exit_code = 1603 }) `
            $msiLogPath
    } catch { $failedMsiRejected = $true }
    if (-not $failedMsiRejected) {
        throw 'failed MSI exit was accepted'
    }

    $watch = [Diagnostics.Stopwatch]::StartNew()
    $stalled = $false
    try {
        [void](Invoke-WindowChild $pwsh @('-NoLogo','-NoProfile',
            '-NonInteractive','-File',$childScript,'-PidPath',$pidPath,
            '-EvidencePath',$evidencePath) 10 `
            -StartupEvidencePath $evidencePath -StartupSeconds 1)
    } catch {
        $stalled = $_.Exception.Message -match
            'produced no startup evidence within 1 seconds'
    }
    if (-not $stalled -or $watch.Elapsed.TotalSeconds -ge 5) {
        throw 'missing startup evidence did not stop the child promptly'
    }
    if (-not [IO.File]::Exists($pidPath)) {
        throw 'disposable child did not report its PID'
    }
    $childPid = [int][IO.File]::ReadAllText($pidPath)
    if ($null -ne (Get-Process -Id $childPid -ErrorAction SilentlyContinue)) {
        throw 'startup watchdog left the disposable child running'
    }

    [IO.File]::Delete($pidPath)
    $watch.Restart()
    $ready = Invoke-WindowChild $pwsh @('-NoLogo','-NoProfile',
        '-NonInteractive','-File',$childScript,'-PidPath',$pidPath,
        '-EvidencePath',$evidencePath,'-WriteEvidence') 10 `
        -StartupEvidencePath $evidencePath -StartupSeconds 2
    if ($ready.exit_code -ne 0 -or
        -not [IO.File]::Exists($evidencePath) -or
        $watch.Elapsed.TotalSeconds -lt 7) {
        throw 'startup evidence did not preserve normal child completion'
    }
    $watch.Restart()
    $retainedRejected = $false
    try {
        [void](Invoke-WindowChild $pwsh @('-NoLogo','-NoProfile',
            '-NonInteractive','-File',$retainedParent,
            '-ChildScript',$retainedChild,'-PidPath',$retainedPid) 2)
    } catch {
        $retainedRejected = $_.Exception.Message -match
            '(?:stdout|stderr) did not close within its finite bound'
    }
    if (-not $retainedRejected -or $watch.Elapsed.TotalSeconds -ge 8) {
        throw 'inherited output pipe did not stop the hidden child promptly'
    }
    Write-Output 'installed-candidate no-install harness passed'
} finally {
    try {
        if ([IO.File]::Exists($retainedPid)) {
            $identity = [IO.File]::ReadAllText($retainedPid).Split('|')
            try {
                $owned = [Diagnostics.Process]::GetProcessById([int]$identity[0])
                try {
                    if ($owned.StartTime.ToUniversalTime().ToString('o') -eq
                        $identity[1] -and -not $owned.WaitForExit(12000)) {
                        $owned.Kill($true)
                        [void]$owned.WaitForExit(5000)
                    }
                } finally { $owned.Dispose() }
            } catch [ArgumentException] { }
        }
    } finally {
        foreach ($path in @($childScript,$pidPath,$evidencePath,
                $msiLogPath,$missingMsiLog,$retainedParent,
                $retainedChild,$retainedPid)) {
            if ([IO.File]::Exists($path)) { [IO.File]::Delete($path) }
        }
        [IO.Directory]::Delete($scratch)
    }
}
