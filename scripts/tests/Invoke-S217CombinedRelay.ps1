# SPDX-License-Identifier: Apache-2.0
# S217 one-window relay. Both parent and elevated worker run PowerShell 7
# hidden; only the elevated worker starts Python, with no console and with
# redirected noninteractive I/O. The Python worker retains the exact native
# suite plan and writes its compact report in the approved target directory.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$AdmissionRunDir,
    [Parameter(Mandatory)][string]$ManagedRunDir,
    [Parameter(Mandatory)][string]$CombinedReport,
    [Parameter(Mandatory)][string]$RelayNonce,
    [Parameter(Mandatory)][string]$PythonExe,
    [Parameter(Mandatory)][string]$ExpectedRelay,
    [Parameter(Mandatory)][string]$ExpectedSelf,
    [Parameter(Mandatory)][string]$ExpectedAdmission,
    [Parameter(Mandatory)][string]$ExpectedManaged,
    [string]$RecoveryJournal,
    [string]$ExpectedRecoveryJournal,
    [string]$ExpectedRecoveryHelper,
    [string]$ExpectedTraceStatusHelper,
    [string]$ExpectedTraceRecoveryModule,
    [string]$RecoveryDriver,
    [string]$ExpectedRecoveryDriver,
    [switch]$Worker,
    [switch]$DryRun,
    [string]$ProbePath,
    [string]$ProbeRecoveryJson,
    [int]$GateTimeoutSeconds = 130
)

$ErrorActionPreference = 'Stop'
$pwsh = 'C:\Program Files\PowerShell\7\pwsh.exe'
$scriptPath = $MyInvocation.MyCommand.Path
$pythonScript = Join-Path $PSScriptRoot 'launch_s217_combined_window.py'
$recoveryHelper = Join-Path $PSScriptRoot 'Invoke-S217ProductTraceOwner.ps1'
$traceStatusHelper = Join-Path $PSScriptRoot 'Invoke-S217ProductTraceStatus.ps1'
$traceRecoveryModule = Join-Path $PSScriptRoot '..\InstalledFieldOrphan.psm1'
$recoveryResultPath = Join-Path (Split-Path -Parent $ManagedRunDir) `
    's217-trace-recovery-result.json'
$recoveryBound = $false
$recoveryPhase = 'binding'

function Assert-RecoveryBinding {
    $values = @($RecoveryJournal, $ExpectedRecoveryJournal,
        $ExpectedRecoveryHelper, $ExpectedTraceStatusHelper,
        $ExpectedTraceRecoveryModule)
    $present = @($values | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    if ($present.Count -eq 0) { return $false }
    if ($present.Count -ne 5 -or $ExpectedRecoveryJournal -notmatch '^[0-9a-fA-F]{64}$' -or
        $ExpectedRecoveryHelper -notmatch '^[0-9a-fA-F]{64}$' -or
        $ExpectedTraceStatusHelper -notmatch '^[0-9a-fA-F]{64}$' -or
        $ExpectedTraceRecoveryModule -notmatch '^[0-9a-fA-F]{64}$') {
        throw 'exact recovery inputs must be complete SHA-256-bound values'
    }
    $target = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..\target'))
    $nativeRoot = Join-Path $target 's217-native-window'
    $managedPath = [IO.Path]::GetFullPath($ManagedRunDir)
    $managedRoot = [IO.Path]::GetDirectoryName(
        [IO.Path]::GetDirectoryName($managedPath))
    $attempt = [IO.Path]::GetFileName(
        [IO.Path]::GetDirectoryName($managedPath))
    if ([IO.Path]::GetFileName($managedPath) -ine 's217-managed-window' -or
        $attempt -notmatch '^attempt-[0-9]{2}$' -or
        $managedRoot -ine (Join-Path $target 's217-managed-window')) {
        throw 'recovery requires a fresh nested approved managed run'
    }
    $admissionPath = [IO.Path]::GetFullPath($AdmissionRunDir)
    $expectedAdmission = Join-Path (Join-Path $nativeRoot $attempt) `
        's217-native-window'
    if ($admissionPath -ine $expectedAdmission) {
        throw 'recovery requires the matching fresh native run'
    }
    if (-not [IO.Path]::IsPathFullyQualified($RecoveryJournal)) {
        throw 'recovery journal must be exact and absolute'
    }
    $journalPath = [IO.Path]::GetFullPath($RecoveryJournal)
    $priorCase = [IO.Path]::GetDirectoryName($journalPath)
    $priorRun = [IO.Path]::GetDirectoryName($priorCase)
    $priorAttemptDir = [IO.Path]::GetDirectoryName($priorRun)
    $priorAttempt = [IO.Path]::GetFileName($priorAttemptDir)
    $priorRoot = [IO.Path]::GetDirectoryName($priorAttemptDir)
    $exactJournal = Join-Path (Join-Path (Join-Path (Join-Path `
        $nativeRoot $priorAttempt) 's217-native-window') 'ipv4-tcp-idle') `
        'product-etw-owner.journal'
    if ($priorAttempt -notmatch '^attempt-[0-9]{2}$' -or
        [int]$priorAttempt.Substring(8) -ge [int]$attempt.Substring(8) -or
        $priorRoot -ine $nativeRoot -or $journalPath -ine $exactJournal) {
        throw 'recovery journal is outside a prior exact S217 first case'
    }
    foreach ($path in @($target, (Join-Path $target 's217-native-window'),
            $priorAttemptDir, $priorRun, $priorCase, $journalPath,
            (Join-Path $nativeRoot $attempt), $admissionPath,
            (Join-Path $target 's217-managed-window'),
            (Split-Path -Parent $ManagedRunDir), $ManagedRunDir)) {
        $item = Get-Item -LiteralPath $path -Force -ErrorAction Stop
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw 'exact recovery refuses a reparse point'
        }
    }
    if (-not [IO.File]::Exists($recoveryHelper) -or
        -not [IO.File]::Exists($traceStatusHelper) -or
        -not [IO.File]::Exists($traceRecoveryModule) -or
        (Get-FileHash -LiteralPath $RecoveryJournal -Algorithm SHA256).Hash -ine
            $ExpectedRecoveryJournal -or
        (Get-FileHash -LiteralPath $recoveryHelper -Algorithm SHA256).Hash -ine
            $ExpectedRecoveryHelper -or
        (Get-FileHash -LiteralPath $traceStatusHelper -Algorithm SHA256).Hash -ine
            $ExpectedTraceStatusHelper -or
        (Get-FileHash -LiteralPath $traceRecoveryModule -Algorithm SHA256).Hash -ine
            $ExpectedTraceRecoveryModule) {
        throw 'exact recovery journal or helper changed after preparation'
    }
    if ([IO.File]::Exists($recoveryResultPath) -or
        [IO.File]::Exists($recoveryResultPath + '.part')) {
        throw 'exact recovery result path is already occupied'
    }
    return $true
}

function Assert-DriverRecoveryBinding {
    if (-not $RecoveryDriver -and -not $ExpectedRecoveryDriver) { return $false }
    if (-not $RecoveryDriver -or
        $ExpectedRecoveryDriver -cnotmatch '^[0-9a-fA-F]{64}$' -or
        -not [IO.Path]::IsPathFullyQualified($RecoveryDriver)) {
        throw 'driver recovery requires exact path and SHA-256'
    }
    $target = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..\target'))
    $root = Join-Path $target 's217-managed-window'
    $current = [IO.Path]::GetFullPath($ManagedRunDir)
    $currentAttempt = [IO.Path]::GetFileName(
        [IO.Path]::GetDirectoryName($current))
    $prior = [IO.Path]::GetFullPath($RecoveryDriver)
    $priorRun = [IO.Path]::GetDirectoryName($prior)
    $priorAttemptDir = [IO.Path]::GetDirectoryName($priorRun)
    $priorAttempt = [IO.Path]::GetFileName($priorAttemptDir)
    if ([IO.Path]::GetFileName($current) -ine 's217-managed-window' -or
        $currentAttempt -notmatch '^attempt-[0-9]{2}$' -or
        [IO.Path]::GetDirectoryName([IO.Path]::GetDirectoryName($current)) -ine $root -or
        $priorAttempt -notmatch '^attempt-[0-9]{2}$' -or
        [int]$priorAttempt.Substring(8) -ge [int]$currentAttempt.Substring(8) -or
        $prior -ine (Join-Path (Join-Path $priorAttemptDir `
            's217-managed-window') 'WinDivert64.sys') -or
        [IO.Path]::GetDirectoryName($priorAttemptDir) -ine $root) {
        throw 'driver recovery requires an earlier exact managed attempt'
    }
    foreach ($path in @($target, $root, $priorAttemptDir, $priorRun, $prior,
            (Split-Path -Parent $ManagedRunDir), $ManagedRunDir)) {
        $item = Get-Item -LiteralPath $path -Force -ErrorAction Stop
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw 'driver recovery refuses a reparse point'
        }
    }
    if ((Get-FileHash -LiteralPath $prior -Algorithm SHA256).Hash -ine
            $ExpectedRecoveryDriver) {
        throw 'driver recovery file changed after preparation'
    }
    return $true
}

function Invoke-HiddenJsonHelper([string]$Helper, [string[]]$Arguments) {
    $info = [Diagnostics.ProcessStartInfo]::new($pwsh)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    foreach ($argument in @('-NoLogo', '-NoProfile', '-NonInteractive', '-File',
            $Helper) + $Arguments) {
        [void]$info.ArgumentList.Add($argument)
    }
    $child = [Diagnostics.Process]::Start($info)
    if ($null -eq $child) { throw 'hidden exact recovery helper did not start' }
    try {
        $child.StandardInput.Close()
        $stdoutTask = $child.StandardOutput.ReadToEndAsync()
        $stderrTask = $child.StandardError.ReadToEndAsync()
        if (-not $child.WaitForExit(30000)) {
            $child.Kill($true)
            [void]$child.WaitForExit(3000)
            throw 'hidden exact recovery helper exceeded its 30-second bound'
        }
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        $lines = @($stdout -split "`n" | Where-Object { $_.Trim() })
        if ($lines.Count -eq 0) {
            throw ('hidden exact recovery helper gave no JSON: ' +
                $stderr.Substring([Math]::Max(0, $stderr.Length - 300)))
        }
        $value = $lines[-1] | ConvertFrom-Json -ErrorAction Stop
        $status = $value.PSObject.Properties['status']
        if ($null -eq $status -or [string]::IsNullOrWhiteSpace([string]$status.Value)) {
            throw 'hidden exact recovery helper gave no typed status'
        }
        $result = @{ status=[string]$status.Value; helper_exit=$child.ExitCode }
        foreach ($field in @('reason', 'session_guid')) {
            $property = $value.PSObject.Properties[$field]
            if ($null -ne $property -and $null -ne $property.Value) {
                $result[$field] = [string]$property.Value
            }
        }
        return $result
    } finally {
        $child.Dispose()
    }
}

function Write-RecoveryResult([hashtable]$Result) {
    $temporary = $recoveryResultPath + '.part'
    if ([IO.File]::Exists($temporary) -or [IO.File]::Exists($recoveryResultPath)) {
        throw 'exact recovery result path is already occupied'
    }
    [IO.File]::WriteAllText($temporary,
        ($Result | ConvertTo-Json -Compress -Depth 5) + "`n",
        [Text.UTF8Encoding]::new($false))
    [IO.File]::Move($temporary, $recoveryResultPath)
}

try {
    if ((Get-FileHash -LiteralPath $scriptPath -Algorithm SHA256).Hash -ne
            $ExpectedRelay) {
        throw 'S217 relay source changed after launch'
    }
    if (-not (Test-Path -LiteralPath $pwsh -PathType Leaf)) {
        throw 'Exact PowerShell 7 executable is unavailable'
    }
    if (-not (Test-Path -LiteralPath $PythonExe -PathType Leaf) -or
            [IO.Path]::GetFileName($PythonExe) -ine 'python.exe') {
        throw 'Exact hidden Python executable is unavailable'
    }
    if ($ProbePath -and -not $DryRun) {
        throw 'The relay probe is permitted only without elevation'
    }
    if ($ProbeRecoveryJson -and (-not $DryRun -or -not $ProbePath -or
            $RecoveryJournal)) {
        throw 'recovery-result probe requires a no-effect child probe'
    }
    if ($GateTimeoutSeconds -lt 1 -or $GateTimeoutSeconds -gt 130 -or
            (-not $DryRun -and $GateTimeoutSeconds -ne 130)) {
        throw 'S217 relay gate timeout override is invalid'
    }
    if ($RelayNonce -cnotmatch '^[0-9a-f]{32}$') {
        throw 'S217 relay nonce is invalid'
    }
    $recoveryBound = Assert-RecoveryBinding
    $driverRecoveryBound = Assert-DriverRecoveryBinding
    $readyPath = Join-Path $ManagedRunDir "relay-$RelayNonce.ready"
    $goPath = Join-Path $ManagedRunDir "relay-$RelayNonce.go"
    $startedPath = Join-Path $ManagedRunDir "relay-$RelayNonce.started"

    if (-not $Worker) {
        $info = [System.Diagnostics.ProcessStartInfo]::new($pwsh)
        $info.UseShellExecute = $true
        $info.Verb = if ($DryRun) { 'open' } else { 'runas' }
        $info.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
        foreach ($argument in @(
            '-NoLogo', '-NoProfile', '-NonInteractive', '-File', $scriptPath,
            '-AdmissionRunDir', $AdmissionRunDir,
            '-ManagedRunDir', $ManagedRunDir,
            '-CombinedReport', $CombinedReport,
            '-RelayNonce', $RelayNonce,
            '-PythonExe', $PythonExe,
            '-ExpectedRelay', $ExpectedRelay,
            '-ExpectedSelf', $ExpectedSelf,
            '-ExpectedAdmission', $ExpectedAdmission,
            '-ExpectedManaged', $ExpectedManaged,
            '-Worker'
        )) {
            [void]$info.ArgumentList.Add($argument)
        }
        if ($DryRun) { [void]$info.ArgumentList.Add('-DryRun') }
        if ($recoveryBound) {
            foreach ($argument in @(
                '-RecoveryJournal', $RecoveryJournal,
                '-ExpectedRecoveryJournal', $ExpectedRecoveryJournal,
                '-ExpectedRecoveryHelper', $ExpectedRecoveryHelper,
                '-ExpectedTraceStatusHelper', $ExpectedTraceStatusHelper,
                '-ExpectedTraceRecoveryModule', $ExpectedTraceRecoveryModule
            )) {
                [void]$info.ArgumentList.Add($argument)
            }
        }
        if ($driverRecoveryBound) {
            foreach ($argument in @(
                '-RecoveryDriver', $RecoveryDriver,
                '-ExpectedRecoveryDriver', $ExpectedRecoveryDriver
            )) {
                [void]$info.ArgumentList.Add($argument)
            }
        }
        if ($ProbeRecoveryJson) {
            [void]$info.ArgumentList.Add('-ProbeRecoveryJson')
            [void]$info.ArgumentList.Add($ProbeRecoveryJson)
        }
        if ($ProbePath) {
            [void]$info.ArgumentList.Add('-ProbePath')
            [void]$info.ArgumentList.Add($ProbePath)
        }
        if ($DryRun) {
            [void]$info.ArgumentList.Add('-GateTimeoutSeconds')
            [void]$info.ArgumentList.Add([string]$GateTimeoutSeconds)
        }
        $child = [System.Diagnostics.Process]::Start($info)
        if ($null -eq $child) { throw 'Windows supplied no relay worker process' }
        try {
            if (-not $child.WaitForExit(1800000)) {
                $child.Kill($true)
                [void]$child.WaitForExit(3000)
                throw 'S217 relay worker exceeded its 30-minute bound'
            }
            exit $child.ExitCode
        } finally {
            $child.Dispose()
        }
    }

    # No native suite may start until the launcher has seen this exact
    # elevated worker and returned the nonce-scoped GO token. If UAC resolves
    # after the parent times out, this worker exits without starting Python.
    [IO.File]::WriteAllText($readyPath, $ExpectedSelf,
        [Text.UTF8Encoding]::new($false))
    $gate = [Diagnostics.Stopwatch]::StartNew()
    while (-not [IO.File]::Exists($goPath)) {
        if ($gate.Elapsed.TotalSeconds -ge $GateTimeoutSeconds) {
            throw 'S217 relay received no parent GO after UAC'
        }
        Start-Sleep -Milliseconds 100
    }
    if ([IO.File]::ReadAllText($goPath) -cne $ExpectedSelf) {
        throw 'S217 relay parent GO token did not match exact source'
    }

    if ($ProbeRecoveryJson) {
        $value = $ProbeRecoveryJson | ConvertFrom-Json -ErrorAction Stop
        $status = $value.PSObject.Properties['status']
        if ($null -eq $status -or [string]::IsNullOrWhiteSpace([string]$status.Value)) {
            throw 'recovery-result probe has no typed status'
        }
        $result = @{ status=[string]$status.Value; effects='none' }
        $reason = $value.PSObject.Properties['reason']
        if ($null -ne $reason) { $result['reason'] = [string]$reason.Value }
        Write-RecoveryResult $result
        if ($result.status -notin @('recovered', 'not_found')) {
            throw ('simulated exact trace recovery refused: ' +
                $result.status + ' ' + $result.reason)
        }
    } elseif ($recoveryBound -and -not $DryRun) {
        if (-not (Assert-RecoveryBinding)) {
            throw 'exact recovery binding changed after parent GO'
        }
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        if (-not $principal.IsInRole(
                [Security.Principal.WindowsBuiltInRole]::Administrator)) {
            throw 'exact trace recovery requires the elevated worker'
        }
        $recoveryPhase = 'exact_helper'
        $result = Invoke-HiddenJsonHelper $recoveryHelper @(
            '-Action', 'Recover', '-JournalPath', $RecoveryJournal)
        if ($result.status -in @('recovered', 'not_found') -and
            $result.helper_exit -eq 0) {
            $recoveryPhase = 'post_stop_query'
            $after = Invoke-HiddenJsonHelper $traceStatusHelper @()
            $result['post_status'] = $after.status
            $result['post_helper_exit'] = $after.helper_exit
        }
        Write-RecoveryResult $result
        if ($result.status -notin @('recovered', 'not_found') -or
            $result.helper_exit -ne 0 -or $result.post_status -cne 'absent' -or
            $result.post_helper_exit -ne 0) {
            throw ('exact trace recovery did not prove absence: ' +
                ($result | ConvertTo-Json -Compress -Depth 5))
        }
    }

    if ($driverRecoveryBound -and -not (Assert-DriverRecoveryBinding)) {
        throw 'driver recovery binding changed after parent GO'
    }

    $info = [System.Diagnostics.ProcessStartInfo]::new($PythonExe)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $arguments = if ($ProbePath) {
        @('-B', '-c',
          'from pathlib import Path; import sys; Path(sys.argv[1]).write_text("child-started", encoding="utf-8"); raise SystemExit(7)',
          $ProbePath)
    } else {
        @(
            '-B', $pythonScript,
            '--phase', $(if ($DryRun) { 'worker-dry-run' } else { 'worker' }),
            '--admission-run-dir', $AdmissionRunDir,
            '--managed-run-dir', $ManagedRunDir,
            '--combined-report', $CombinedReport,
            '--expected-self', $ExpectedSelf,
            '--expected-admission', $ExpectedAdmission,
            '--expected-managed', $ExpectedManaged
        )
    }
    if ($recoveryBound -and -not $DryRun -and -not $ProbePath) {
        $arguments += '--expect-trace-recovery'
    }
    if ($driverRecoveryBound -and -not $ProbePath) {
        $arguments += @('--recover-driver', $RecoveryDriver)
    }
    foreach ($argument in $arguments) {
        [void]$info.ArgumentList.Add($argument)
    }
    $child = [System.Diagnostics.Process]::Start($info)
    if ($null -eq $child) { throw 'Windows supplied no Python worker process' }
    try {
        [IO.File]::WriteAllText($startedPath, $ExpectedSelf,
            [Text.UTF8Encoding]::new($false))
        $child.StandardInput.Close()
        $stdoutTask = $child.StandardOutput.ReadToEndAsync()
        $stderrTask = $child.StandardError.ReadToEndAsync()
        if (-not $child.WaitForExit(1800000)) {
            $child.Kill($true)
            [void]$child.WaitForExit(3000)
            throw 'S217 Python worker exceeded its 30-minute bound'
        }
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        if ($child.ExitCode -ne 0) {
            throw ('S217 Python worker exited ' + $child.ExitCode + ': ' +
                $stdout.Substring([Math]::Max(0, $stdout.Length - 600)) + ' ' +
                $stderr.Substring([Math]::Max(0, $stderr.Length - 600)))
        }
        exit 0
    } finally {
        $child.Dispose()
    }
} catch {
    if ($Worker -and $recoveryBound -and -not $DryRun -and
        -not [IO.File]::Exists($recoveryResultPath)) {
        try {
            Write-RecoveryResult @{
                status='error'; phase=$recoveryPhase
                reason=$_.Exception.Message
            }
        } catch { }
    }
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
} finally {
    if ($Worker -and $RelayNonce -cmatch '^[0-9a-f]{32}$') {
        foreach ($marker in @($readyPath, $goPath, $startedPath)) {
            if ($marker -and [IO.File]::Exists($marker)) {
                [IO.File]::Delete($marker)
            }
        }
    }
}
