# SPDX-License-Identifier: Apache-2.0
<#
.SYNOPSIS
    Verify the package-certification Windows Installer command line.
.DESCRIPTION
    Exercises the production argument builder and hidden process runner with a
    guaranteed nonexistent MSI. It writes and removes two small logs beneath
    the given scratch root. No package or installed product is changed.
.PARAMETER ScratchRoot
    Existing directory for two short, disposable Windows Installer logs.
    Alias: s
.PARAMETER MsiPath
    Existing MSI whose metadata handle lifetime is checked without installing.
    Alias: m
.PARAMETER Help
    Print detailed help.
    Alias: h
.EXAMPLE
    $msi = (Resolve-Path .\dist\fragcap-current-x86_64.msi).Path
    .\Test-PackageCertificationMsiCommand.ps1 -s $env:TEMP -m $msi
    Verify the command line on a Windows package-certification runner.
.EXAMPLE
    .\Test-PackageCertificationMsiCommand.ps1 -Help
    Read the fixture contract without starting Windows Installer.
#>
[CmdletBinding(SupportsShouldProcess=$false,ConfirmImpact='None',
    DefaultParameterSetName='Default')]
Param(
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('s')][string]$ScratchRoot,

    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('m')][string]$MsiPath,

    [Parameter(Mandatory=$true,ParameterSetName='HelpText')]
    [Alias('h')][switch]$Help
)
#_______________________________________________________________________________
## Declare Functions

#_______________________________________________________________________________
## Declare Variables and Arrays

    $ThisScriptPath = $MyInvocation.MyCommand.Path
    $ErrorActionPreference = 'Stop'
    Set-StrictMode -Version Latest

#_______________________________________________________________________________
## Execute Operations

    if ($Help -or $PSCmdlet.ParameterSetName -eq 'HelpText') {
        Get-Help $ThisScriptPath -Detailed
        exit 0
    }
    if (-not [IO.Path]::IsPathFullyQualified($ScratchRoot) -or
        -not [IO.Directory]::Exists($ScratchRoot)) {
        throw 'scratch root must be an existing absolute directory'
    }
    if (-not [IO.Path]::IsPathFullyQualified($MsiPath) -or
        -not [IO.File]::Exists($MsiPath)) {
        throw 'MSI path must be an existing absolute file'
    }

    $source = Join-Path $PSScriptRoot '..\Test-PackageCertification.ps1'
    $tokens = $null
    $parseErrors = $null
    $ast = [Management.Automation.Language.Parser]::ParseFile(
        $source,[ref]$tokens,[ref]$parseErrors)
    if (@($parseErrors).Count -ne 0) {
        throw 'package-certification script has syntax errors'
    }
    foreach ($name in @('Get-OwnedProcessSnapshot','Stop-FailedObservationProcess',
            'Invoke-HiddenProcess','ConvertTo-MsiRawArgumentLine',
            'Invoke-MsiOperation','Get-MsiProperty',
            'Assert-MsiSourceUnlocked')) {
        $definitions = @($ast.FindAll({ param($node)
            $node -is
                [Management.Automation.Language.FunctionDefinitionAst] -and
            $node.Name -ceq $name
        }, $true))
        if ($definitions.Count -ne 1) {
            throw "expected exactly one $name helper"
        }
        . ([scriptblock]::Create($definitions[0].Extent.Text))
    }

    $rootStarted = [datetime]::UtcNow
    $snapshot = @(
        [pscustomobject]@{ ProcessId = 20; ParentProcessId = 10; CreationDate = $rootStarted.AddSeconds(-10) },
        [pscustomobject]@{ ProcessId = 21; ParentProcessId = 20; CreationDate = $rootStarted.AddSeconds(-9) },
        [pscustomobject]@{ ProcessId = 30; ParentProcessId = 10; CreationDate = $rootStarted.AddSeconds(1) },
        [pscustomobject]@{ ProcessId = 31; ParentProcessId = 30; CreationDate = $rootStarted.AddSeconds(2) },
        [pscustomobject]@{ ProcessId = 40; ParentProcessId = 999; CreationDate = $rootStarted.AddSeconds(1) }
    )
    $owned = Get-OwnedProcessSnapshot -Snapshot $snapshot -RootProcessId 10 -RootStartedUtc $rootStarted
    $descendantIds = @($owned.descendants | ForEach-Object { $_.ProcessId } | Sort-Object)
    if (($descendantIds -join ',') -cne '30,31' -or
        -not $owned.process_ids.ContainsKey([uint32]10)) {
        throw 'process snapshot confused a stale parent PID with the exact root generation'
    }
    $missingStartRejected = $false
    try {
        [void](Get-OwnedProcessSnapshot -Snapshot @(
            [pscustomobject]@{ ProcessId = 50; ParentProcessId = 10; CreationDate = $null }
        ) -RootProcessId 10 -RootStartedUtc $rootStarted)
    } catch {
        $missingStartRejected = $_.Exception.Message -eq 'process.generation-unavailable pid=50'
    }
    if (-not $missingStartRejected) {
        throw 'process snapshot accepted a child without generation evidence'
    }
    $stopInfo = [Diagnostics.ProcessStartInfo]::new((Get-Command pwsh).Source)
    $stopInfo.UseShellExecute = $false
    $stopInfo.CreateNoWindow = $true
    $stopInfo.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    foreach ($argument in @('-NoLogo','-NoProfile','-NonInteractive',
            '-Command','Start-Sleep -Seconds 9')) {
        [void]$stopInfo.ArgumentList.Add($argument)
    }
    $stopChild = [Diagnostics.Process]::Start($stopInfo)
    $stopPid = $stopChild.Id
    $stopStarted = $stopChild.StartTime.ToUniversalTime()
    $stopWatch = [Diagnostics.Stopwatch]::StartNew()
    try {
        Stop-FailedObservationProcess -Process $stopChild
        if ($stopWatch.Elapsed.TotalSeconds -ge 5) {
            throw 'failed-observation child did not stop promptly'
        }
        try {
            $stillRunning = [Diagnostics.Process]::GetProcessById($stopPid)
            try {
                if ($stillRunning.StartTime.ToUniversalTime() -eq $stopStarted) {
                    throw 'failed-observation child remained alive'
                }
            } finally { $stillRunning.Dispose() }
        } catch [ArgumentException] { }
    } finally {
        try {
            $possiblyRunning = [Diagnostics.Process]::GetProcessById($stopPid)
            try {
                if ($possiblyRunning.StartTime.ToUniversalTime() -eq $stopStarted) {
                    $possiblyRunning.Kill($true)
                    [void]$possiblyRunning.WaitForExit(5000)
                }
            } finally { $possiblyRunning.Dispose() }
        } catch [ArgumentException] { }
    }

    $productCode = Get-MsiProperty -MsiPath $MsiPath -Name 'ProductCode'
    if ($productCode -notmatch '^\{[0-9A-Fa-f-]{36}\}$') {
        throw 'MSI ProductCode is malformed'
    }
    Assert-MsiSourceUnlocked -MsiPath $MsiPath
    $missingPropertyRejected = $false
    try { [void](Get-MsiProperty -MsiPath $MsiPath `
        -Name 'NoSuchS216FixtureProperty') }
    catch { $missingPropertyRejected = $true }
    if (-not $missingPropertyRejected) {
        throw 'missing MSI property was accepted'
    }
    Assert-MsiSourceUnlocked -MsiPath $MsiPath

    $example = ConvertTo-MsiRawArgumentLine -Arguments @('/i',
        'C:\scratch path\candidate.msi',
        'INSTALLDIR=C:\Program Files\fragcap-s216-test\',
        '/qn','/norestart','/L*V','C:\scratch path\install.log')
    $expected = '/i "C:\scratch path\candidate.msi" ' +
        'INSTALLDIR="C:\Program Files\fragcap-s216-test" ' +
        '/qn /norestart /L*V "C:\scratch path\install.log"'
    if ($example -cne $expected) {
        throw 'Windows Installer property value quoting differs from contract'
    }
    $badQuoteRejected = $false
    try {
        [void](ConvertTo-MsiRawArgumentLine -Arguments @(
            'INSTALLDIR=C:\bad"value'))
    } catch { $badQuoteRejected = $true }
    if (-not $badQuoteRejected) {
        throw 'embedded Windows Installer quote was accepted'
    }
    $badControlRejected = $false
    try {
        [void](ConvertTo-MsiRawArgumentLine -Arguments @(
            ('INSTALLDIR=C:\bad' + [char]10 + 'value')))
    } catch { $badControlRejected = $true }
    if (-not $badControlRejected) {
        throw 'Windows Installer control character was accepted'
    }
    $rootRejected = $false
    try {
        [void](ConvertTo-MsiRawArgumentLine -Arguments @('INSTALLDIR=C:\'))
    } catch { $rootRejected = $true }
    if (-not $rootRejected) {
        throw 'volume-root Windows Installer path was accepted'
    }

    $script:TopLevelCmdlet = [pscustomobject]@{}
    $script:TopLevelCmdlet | Add-Member -MemberType ScriptMethod `
        -Name ShouldProcess -Value { param($target,$action) return $true }
    $nonce = [guid]::NewGuid().ToString('N')
    $missingMsi = Join-Path $ScratchRoot "missing-$nonce.msi"
    $quotedLog = Join-Path $ScratchRoot "quoted-$nonce.log"
    $tokenLog = Join-Path $ScratchRoot "tokens-$nonce.log"
    $retainedParent = Join-Path $ScratchRoot "retained-parent-$nonce.ps1"
    $retainedChild = Join-Path $ScratchRoot "retained-child-$nonce.ps1"
    $retainedPid = Join-Path $ScratchRoot "retained-$nonce.pid"
    if ([IO.File]::Exists($missingMsi) -or
        [IO.File]::Exists($quotedLog) -or
        [IO.File]::Exists($tokenLog)) {
        throw 'invalid-MSI fixture paths already exist'
    }
    try {
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $quoted = Invoke-MsiOperation -Case 'invalid-msi-quoted-value' `
            -Arguments @('/i',$missingMsi,
                'INSTALLDIR=C:\Program Files\fragcap-s216-test\') `
            -LogPath $quotedLog -AllowedExitCodes @(1619) -TimeoutSeconds 15
        if ($quoted.ExitCode -ne 1619 -or
            $watch.Elapsed.TotalSeconds -ge 15 -or
            -not [IO.File]::Exists($quotedLog) -or
            ([IO.FileInfo]$quotedLog).Length -eq 0) {
            throw 'quoted-value MSI fixture did not exit and log promptly'
        }

        $tokenized = Invoke-HiddenProcess -FilePath `
            "$env:SystemRoot\System32\msiexec.exe" `
            -ArgumentList @('/i',$missingMsi,'/qn','/norestart',
            '/L*V',$tokenLog) -TimeoutSeconds 15
        if ($tokenized.ExitCode -ne 1619 -or
            -not [IO.File]::Exists($tokenLog) -or
            ([IO.FileInfo]$tokenLog).Length -eq 0) {
            throw 'tokenized MSI fixture regressed'
        }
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
        $watch.Restart()
        $retainedRejected = $false
        try {
            [void](Invoke-HiddenProcess -FilePath `
                (Get-Command pwsh).Source -ArgumentList @(
                '-NoLogo','-NoProfile','-NonInteractive','-File',
                $retainedParent,'-ChildScript',$retainedChild,
                '-PidPath',$retainedPid) -TimeoutSeconds 2)
        } catch {
            $retainedRejected = $_.Exception.Message -match
                '(?:stdout|stderr) did not close within its finite bound'
        }
        if (-not $retainedRejected -or $watch.Elapsed.TotalSeconds -ge 8) {
            throw 'inherited output pipe outlived the package child bound'
        }
        Write-Output 'OK: package-certification MSI command fixture passed'
    } finally {
        try {
            if ([IO.File]::Exists($retainedPid)) {
                $identity = [IO.File]::ReadAllText($retainedPid).Split('|')
                try {
                    $owned = [Diagnostics.Process]::GetProcessById(
                        [int]$identity[0])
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
            foreach ($path in @($quotedLog,$tokenLog,$retainedParent,
                    $retainedChild,$retainedPid)) {
                if ([IO.File]::Exists($path)) { [IO.File]::Delete($path) }
            }
        }
    }

#_______________________________________________________________________________
## End of script
