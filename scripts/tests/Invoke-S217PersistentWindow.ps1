# SPDX-License-Identifier: Apache-2.0
# One bounded Administrator window for repeated, hash-pinned S217 attempts.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Start', 'Worker')][string]$Action,
    [Parameter(Mandatory)][string]$Spool,
    [Parameter(Mandatory)][string]$PythonExe,
    [Parameter(Mandatory)][string]$ExpectedWrapper,
    [Parameter(Mandatory)][string]$ExpectedBroker,
    [Parameter(Mandatory)][string]$ExpectedLauncher,
    [Parameter(Mandatory)][string]$ExpectedAdmission,
    [Parameter(Mandatory)][string]$ExpectedManaged,
    [Parameter(Mandatory)][string]$CandidateSha,
    [ValidateRange(0, 99)][int]$Attempt = 0,
    [string]$RecoveryJournal,
    [string]$ExpectedRecoveryJournal,
    [string]$ExpectedRecoveryHelper,
    [string]$ExpectedTraceStatusHelper,
    [string]$ExpectedTraceRecoveryModule,
    [ValidateRange(1, 6)][int]$MaxJobs = 6,
    [ValidateRange(1, 7200)][int]$TtlSeconds = 7200,
    [switch]$DryRun,
    [switch]$Probe,
    [switch]$ProbeWorkerFailure
)

$ErrorActionPreference = 'Stop'
$scriptPath = $MyInvocation.MyCommand.Path
$scriptDir = Split-Path -Parent $scriptPath
$broker = Join-Path $scriptDir 's217_persistent_worker.py'
$launcher = Join-Path $scriptDir 'launch_s217_combined_window.py'
$admission = Join-Path $scriptDir 'run_s217_native_window.py'
$managed = Join-Path $scriptDir 's217_managed_load.py'
$recoveryHelper = Join-Path $scriptDir 'Invoke-S217ProductTraceOwner.ps1'
$traceStatusHelper = Join-Path $scriptDir 'Invoke-S217ProductTraceStatus.ps1'
$traceRecoveryModule = Join-Path $scriptDir '..\InstalledFieldOrphan.psm1'
$recoveryResult = Join-Path $Spool 'trace-recovery-result.json'
$pwsh = 'C:\Program Files\PowerShell\7\pwsh.exe'
$consentReady = Join-Path $Spool 'consent.ready'
$consentGo = Join-Path $Spool 'consent.go'
$brokerReady = Join-Path $Spool 'ready.json'
$workerResult = Join-Path $Spool 'worker-result.json'
$workerError = Join-Path $Spool 'worker-error.json'

function Assert-ExactBinding {
    $target = [IO.Path]::GetFullPath((Join-Path $scriptDir '..\..\target'))
    $expectedRoot = Join-Path $target 's217-persistent-window'
    $spoolPath = [IO.Path]::GetFullPath($Spool)
    if ([IO.Path]::GetDirectoryName($spoolPath) -ine $expectedRoot -or
        [IO.Path]::GetFileName($spoolPath) -cnotmatch '^[0-9a-f]{32}$') {
        throw 'persistent window requires an exact nonce spool under target'
    }
    foreach ($path in @($target, $expectedRoot, $spoolPath,
            (Join-Path $spoolPath 'requests'),
            (Join-Path $spoolPath 'results'))) {
        $item = Get-Item -LiteralPath $path -Force -ErrorAction Stop
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw 'persistent window refuses a reparse point'
        }
    }
    foreach ($pair in @(
        @($scriptPath, $ExpectedWrapper), @($broker, $ExpectedBroker),
        @($launcher, $ExpectedLauncher), @($admission, $ExpectedAdmission),
        @($managed, $ExpectedManaged),
        @($recoveryHelper, $ExpectedRecoveryHelper),
        @($traceStatusHelper, $ExpectedTraceStatusHelper),
        @($traceRecoveryModule, $ExpectedTraceRecoveryModule))) {
        if ($pair[1] -cnotmatch '^[0-9a-f]{64}$' -or
            (Get-FileHash -LiteralPath $pair[0] -Algorithm SHA256).Hash -ine
                $pair[1]) {
            throw ('S217 persistent source changed: ' +
                [IO.Path]::GetFileName($pair[0]))
        }
    }
    if ($CandidateSha -cnotmatch '^[0-9a-f]{64}$' -or
        -not [IO.Path]::IsPathFullyQualified($PythonExe) -or
        [IO.Path]::GetFileName($PythonExe) -ine 'python.exe' -or
        -not [IO.File]::Exists($PythonExe) -or
        -not [IO.File]::Exists($pwsh)) {
        throw 'persistent window executable or candidate binding is invalid'
    }
}

function Assert-RecoveryBinding {
    $values = @($RecoveryJournal, $ExpectedRecoveryJournal)
    $present = @($values | Where-Object {
        -not [string]::IsNullOrWhiteSpace($_) })
    if ($present.Count -eq 0) { return $false }
    if ($present.Count -ne 2 -or $Attempt -le 0 -or
        -not [IO.Path]::IsPathFullyQualified($RecoveryJournal)) {
        throw 'exact trace recovery binding is incomplete'
    }
    $target = [IO.Path]::GetFullPath((Join-Path $scriptDir '..\..\target'))
    $nativeRoot = Join-Path $target 's217-native-window'
    $journal = [IO.Path]::GetFullPath($RecoveryJournal)
    $priorCase = [IO.Path]::GetDirectoryName($journal)
    $priorRun = [IO.Path]::GetDirectoryName($priorCase)
    $priorAttemptDir = [IO.Path]::GetDirectoryName($priorRun)
    $priorAttempt = [IO.Path]::GetFileName($priorAttemptDir)
    if ($priorAttempt -cnotmatch '^attempt-[0-9]{2}$' -or
        [int]$priorAttempt.Substring(8) -ge $Attempt -or
        $journal -ine (Join-Path (Join-Path (Join-Path (Join-Path `
            $nativeRoot $priorAttempt) 's217-native-window') `
            'ipv4-tcp-idle') 'product-etw-owner.journal')) {
        throw 'trace recovery requires an exact earlier S217 first-case journal'
    }
    foreach ($path in @($target, $nativeRoot, $priorAttemptDir, $priorRun,
            $priorCase, $journal)) {
        $item = Get-Item -LiteralPath $path -Force -ErrorAction Stop
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw 'trace recovery refuses a reparse point'
        }
    }
    if ($ExpectedRecoveryJournal -cnotmatch '^[0-9a-f]{64}$' -or
        (Get-FileHash -LiteralPath $journal -Algorithm SHA256).Hash -ine
            $ExpectedRecoveryJournal) {
        throw 'exact trace recovery journal changed after preparation'
    }
    if ([IO.File]::Exists($recoveryResult) -or
        [IO.File]::Exists($recoveryResult + '.part')) {
        throw 'trace recovery result path is occupied'
    }
    return $true
}

function Invoke-HiddenRecoveryHelper([string]$Helper, [string[]]$Arguments) {
    $info = [Diagnostics.ProcessStartInfo]::new($pwsh)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    foreach ($arg in @('-NoLogo', '-NoProfile', '-NonInteractive', '-File',
            $Helper) + $Arguments) {
        [void]$info.ArgumentList.Add($arg)
    }
    $child = [Diagnostics.Process]::Start($info)
    if ($null -eq $child) { throw 'hidden trace recovery helper did not start' }
    try {
        $child.StandardInput.Close()
        $stdoutTask = $child.StandardOutput.ReadToEndAsync()
        $stderrTask = $child.StandardError.ReadToEndAsync()
        if (-not $child.WaitForExit(30000)) {
            $child.Kill($true)
            [void]$child.WaitForExit(3000)
            throw 'hidden trace recovery helper exceeded 30 seconds'
        }
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        $lines = @($stdout -split "`n" | Where-Object { $_.Trim() })
        if ($lines.Count -eq 0) {
            throw ('trace recovery helper gave no JSON: ' +
                $stderr.Substring([Math]::Max(0, $stderr.Length - 300)))
        }
        $value = $lines[-1] | ConvertFrom-Json -ErrorAction Stop
        if ([string]::IsNullOrWhiteSpace([string]$value.status)) {
            throw 'trace recovery helper gave no typed status'
        }
        return @{ status=[string]$value.status; helper_exit=$child.ExitCode;
            reason=[string]$value.reason }
    } finally {
        $child.Dispose()
    }
}

function Write-RecoveryResult([hashtable]$Result) {
    $part = $recoveryResult + '.part'
    if ([IO.File]::Exists($part) -or [IO.File]::Exists($recoveryResult)) {
        throw 'trace recovery result path is occupied'
    }
    [IO.File]::WriteAllText($part,
        ($Result | ConvertTo-Json -Compress -Depth 5) + "`n",
        [Text.UTF8Encoding]::new($false))
    [IO.File]::Move($part, $recoveryResult)
}

function Wait-ForMarker([string]$Marker, [Diagnostics.Process]$Child,
        [int]$Seconds) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while (-not [IO.File]::Exists($Marker)) {
        if ($Child.HasExited) {
            $detail = ''
            if ([IO.File]::Exists($workerError)) {
                $detail = [IO.File]::ReadAllText($workerError)
                $detail = $detail.Substring([Math]::Max(0,
                    $detail.Length - 1000))
            }
            throw ('persistent worker exited before marker: ' + $Marker +
                ' code=' + $Child.ExitCode + ' ' + $detail)
        }
        if ($watch.Elapsed.TotalSeconds -ge $Seconds) {
            throw ('persistent worker did not reach marker within ' +
                $Seconds + ' seconds: ' + $Marker)
        }
        Start-Sleep -Milliseconds 100
    }
}

function Write-WorkerError([string]$Message, [int]$Line,
        [int]$Column, [string]$CommandName) {
    $target = [IO.Path]::GetFullPath((Join-Path $scriptDir '..\..\target'))
    $expectedRoot = Join-Path $target 's217-persistent-window'
    $spoolPath = [IO.Path]::GetFullPath($Spool)
    if ([IO.Path]::GetDirectoryName($spoolPath) -ine $expectedRoot -or
        [IO.Path]::GetFileName($spoolPath) -cnotmatch '^[0-9a-f]{32}$' -or
        -not [IO.Directory]::Exists($spoolPath) -or
        [IO.File]::Exists($workerError)) {
        return
    }
    $item = Get-Item -LiteralPath $spoolPath -Force -ErrorAction Stop
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        return
    }
    $part = $workerError + '.part'
    if ([IO.File]::Exists($part)) { return }
    $bounded = $Message.Substring(0, [Math]::Min(1000, $Message.Length))
    $boundedCommand = $CommandName.Substring(0,
        [Math]::Min(80, $CommandName.Length))
    [IO.File]::WriteAllText($part,
        (@{ status='worker_error'; reason=$bounded;
            script=[IO.Path]::GetFileName($scriptPath);
            line=$Line; column=$Column; command=$boundedCommand } |
            ConvertTo-Json -Compress) + "`n",
        [Text.UTF8Encoding]::new($false))
    [IO.File]::Move($part, $workerError)
}

try {
    if ($DryRun -and $Probe) {
        throw 'select exactly one no-effect persistent mode'
    }
    if ($ProbeWorkerFailure -and (-not $DryRun -or $Probe)) {
        throw 'worker failure probe requires dry run only'
    }
    Assert-ExactBinding
    $recoveryBound = Assert-RecoveryBinding
    if ($Action -eq 'Start') {
        foreach ($path in @($consentReady, $consentGo, $brokerReady,
                $workerError,
                $workerResult, (Join-Path $Spool 'closed.json'))) {
            if ([IO.File]::Exists($path)) {
                throw 'persistent window requires an unused spool'
            }
        }
        $info = [Diagnostics.ProcessStartInfo]::new($pwsh)
        $info.UseShellExecute = $true
        $info.Verb = if ($DryRun -or $Probe) { 'open' } else { 'runas' }
        $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
        # Exercise a real child-side hash failure before consent READY.
        $workerExpectedBroker = if ($ProbeWorkerFailure) {
            '0000000000000000000000000000000000000000000000000000000000000000'
        } else { $ExpectedBroker }
        $args = @('-NoLogo', '-NoProfile', '-NonInteractive', '-File',
            $scriptPath, '-Action', 'Worker', '-Spool', $Spool,
            '-PythonExe', $PythonExe,
            '-ExpectedWrapper', $ExpectedWrapper,
            '-ExpectedBroker', $workerExpectedBroker,
            '-ExpectedLauncher', $ExpectedLauncher,
            '-ExpectedAdmission', $ExpectedAdmission,
            '-ExpectedManaged', $ExpectedManaged,
            '-ExpectedRecoveryHelper', $ExpectedRecoveryHelper,
            '-ExpectedTraceStatusHelper', $ExpectedTraceStatusHelper,
            '-ExpectedTraceRecoveryModule', $ExpectedTraceRecoveryModule,
            '-CandidateSha', $CandidateSha,
            '-Attempt', [string]$Attempt,
            '-MaxJobs', [string]$MaxJobs,
            '-TtlSeconds', [string]$TtlSeconds)
        if ($recoveryBound) {
            $args += @('-RecoveryJournal', $RecoveryJournal,
                '-ExpectedRecoveryJournal', $ExpectedRecoveryJournal)
        }
        if ($DryRun) { $args += '-DryRun' }
        if ($Probe) { $args += '-Probe' }
        if ($ProbeWorkerFailure) { $args += '-ProbeWorkerFailure' }
        foreach ($arg in $args) { [void]$info.ArgumentList.Add($arg) }
        $child = [Diagnostics.Process]::Start($info)
        if ($null -eq $child) { throw 'Windows supplied no persistent worker' }
        try {
            # A late consent after this timeout cannot start the broker.
            Wait-ForMarker $consentReady $child 300
            if ([IO.File]::ReadAllText($consentReady) -cne $ExpectedBroker) {
                throw 'persistent worker consent marker is not hash-bound'
            }
            [IO.File]::WriteAllText($consentGo, $ExpectedBroker,
                [Text.UTF8Encoding]::new($false))
            Wait-ForMarker $brokerReady $child 90
            @{ status='ready'; worker_pid=$child.Id; spool=$Spool;
                max_jobs=$MaxJobs; ttl_seconds=$TtlSeconds } |
                ConvertTo-Json -Compress
            [Console]::Out.Flush()
            # Keep the launcher's job ownership alive until the broker closes.
            # A detached child can be killed when the command runner exits.
            if (-not $child.WaitForExit(7350000)) {
                throw 'persistent worker exceeded its bounded lifetime'
            }
            exit $child.ExitCode
        } finally {
            $child.Dispose()
        }
    }

    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    $isAdmin = $principal.IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)
    if ($isAdmin -eq [bool]($DryRun -or $Probe)) {
        throw 'persistent worker elevation does not match requested mode'
    }
    [IO.File]::WriteAllText($consentReady, $ExpectedBroker,
        [Text.UTF8Encoding]::new($false))
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while (-not [IO.File]::Exists($consentGo)) {
        if ($watch.Elapsed.TotalSeconds -ge 130) {
            throw 'persistent worker received no parent GO after consent'
        }
        Start-Sleep -Milliseconds 100
    }
    if ([IO.File]::ReadAllText($consentGo) -cne $ExpectedBroker) {
        throw 'persistent worker parent GO token did not match'
    }
    Assert-ExactBinding
    if ($recoveryBound) {
        if (-not (Assert-RecoveryBinding)) {
            throw 'trace recovery binding changed after parent GO'
        }
        if ($DryRun -or $Probe) {
            Write-RecoveryResult @{
                status='dry_run_verified'; effects='none'
                journal_sha256=$ExpectedRecoveryJournal
            }
        } else {
            $result = Invoke-HiddenRecoveryHelper $recoveryHelper @(
                '-Action', 'Recover', '-JournalPath', $RecoveryJournal)
            if ($result.status -in @('recovered', 'not_found') -and
                $result.helper_exit -eq 0) {
                $after = Invoke-HiddenRecoveryHelper $traceStatusHelper @()
                $result['post_status'] = $after.status
                $result['post_helper_exit'] = $after.helper_exit
            }
            Write-RecoveryResult $result
            if ($result.status -notin @('recovered', 'not_found') -or
                $result.helper_exit -ne 0 -or
                $result.post_status -cne 'absent' -or
                $result.post_helper_exit -ne 0) {
                throw ('trace recovery did not prove absence: ' +
                    ($result | ConvertTo-Json -Compress -Depth 5))
            }
        }
    }
    $info = [Diagnostics.ProcessStartInfo]::new($PythonExe)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $args = @('-B', $broker, 'serve', '--spool', $Spool,
        '--python', $PythonExe,
        '--expected-self', $ExpectedBroker,
        '--expected-launcher', $ExpectedLauncher,
        '--expected-admission', $ExpectedAdmission,
        '--expected-managed', $ExpectedManaged,
        '--expected-recovery-helper', $ExpectedRecoveryHelper,
        '--expected-trace-status-helper', $ExpectedTraceStatusHelper,
        '--expected-trace-recovery-module', $ExpectedTraceRecoveryModule,
        '--candidate-sha', $CandidateSha,
        '--max-jobs', [string]$MaxJobs,
        '--ttl-seconds', [string]$TtlSeconds)
    if ($DryRun) { $args += '--dry-run' }
    if ($Probe) { $args += '--probe' }
    foreach ($arg in $args) { [void]$info.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($info)
    if ($null -eq $child) { throw 'hidden persistent broker did not start' }
    try {
        $child.StandardInput.Close()
        $stdoutTask = $child.StandardOutput.ReadToEndAsync()
        $stderrTask = $child.StandardError.ReadToEndAsync()
        if (-not $child.WaitForExit(7350000)) {
            $child.Kill($true)
            [void]$child.WaitForExit(3000)
            throw 'persistent broker exceeded its bounded worker window'
        }
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        [IO.File]::WriteAllText($workerResult,
            (@{ exit_code=$child.ExitCode; stdout_tail=$stdout.Substring(
                    [Math]::Max(0, $stdout.Length - 600));
                stderr_tail=$stderr.Substring(
                    [Math]::Max(0, $stderr.Length - 600)) } |
                ConvertTo-Json -Compress) + "`n",
            [Text.UTF8Encoding]::new($false))
        exit $child.ExitCode
    } finally {
        $child.Dispose()
    }
} catch {
    if ($Action -eq 'Worker') {
        try {
            Write-WorkerError $_.Exception.Message `
                ([int]$_.InvocationInfo.ScriptLineNumber) `
                ([int]$_.InvocationInfo.OffsetInLine) `
                ([string]$_.InvocationInfo.MyCommand.Name)
        } catch { }
    }
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
} finally {
    if ($Action -eq 'Worker') {
        foreach ($path in @($consentReady, $consentGo)) {
            if ([IO.File]::Exists($path)) {
                [IO.File]::Delete($path)
            }
        }
    }
}
