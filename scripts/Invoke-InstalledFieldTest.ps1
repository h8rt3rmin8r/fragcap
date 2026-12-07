# SPDX-License-Identifier: Apache-2.0
<#
.SYNOPSIS
    Qualify an installed Fragcap Capture session without controlling a target.

.DESCRIPTION
    Starts one hidden, noninteractive elevated worker and checks a local socket
    and event-decoder fixture before arming the installed Fragcap executable.
    READY means the installed CLI emitted session.armed on stderr and its exact
    process was still live. The operator starts and controls the target normally.

    The runner never selects a custom Fragcap store or a packet output path.
    Supply -Out only after agreeing to that exact path for an installed field
    test. Without -Out, the native Capture command has no file sink, so packet
    readback is unavailable and the final verdict cannot be complete.
    -ReportPath is also optional and must be an operator-approved exact path.
    No report or other scratch file is created by default. This script does not
    launch a game, install a driver, change trust, or record packet contents.

.PARAMETER InstalledExe
    Absolute path to the installed fragcap.exe. Alias: e

.PARAMETER TargetId
    Durable ID of a target already registered in the native store. Alias: t

.PARAMETER WaitSeconds
    Maximum seconds to acquire the target. Default: 180. Alias: w

.PARAMETER DurationSeconds
    Maximum seconds of capture from arm. Default: 3600. Alias: d

.PARAMETER Loopback
    Include the loopback adapter for a controlled local fixture. Ordinary
    installed field runs leave this off and use normal adapter selection.

.PARAMETER Out
    Exact operator-approved packet output file. No path is chosen by default.
    The parent directory must already exist. Alias: o

.PARAMETER ReportPath
    Exact operator-approved optional JSON report file. Alias: r

.PARAMETER TracePath
    Exact approved ETL path for independent network event tracing. The worker
    uses it for a short fixture, then replaces only its own stopped fixture
    file with the bounded field trace. No trace is started by default.

.PARAMETER TraceMaxMiB
    Maximum ETL size in MiB. Default: 256. A full buffer makes the run partial.

.PARAMETER ApplicationLogPath
    Optional exact approved application log to tail. Only unambiguous ISO 8601
    timestamps are interpreted; no line text is retained in the report.

.PARAMETER RecoveryJournalPath
    Optional exact approved owner journal for fixed-name Fragcap ETW recovery.

.PARAMETER Quiet
    Suppress informational lines while retaining warnings and errors. Alias: q

.PARAMETER Silent
    Suppress warnings too, while retaining errors.

.PARAMETER Help
    Print this help. Alias: h

.EXAMPLE
    .\Invoke-InstalledFieldTest.ps1 -InstalledExe 'C:\Program Files\fragcap\fragcap.exe' -TargetId 42
    Arm a bounded no-output observation and report its limits in the terminal.

.EXAMPLE
    .\Invoke-InstalledFieldTest.ps1 -InstalledExe 'C:\Program Files\fragcap\fragcap.exe' -TargetId 42 -Out 'D:\approved\capture.fcapng' -DurationSeconds 7200
    Retain packets at an exact path approved for this installed test.
#>
[CmdletBinding(SupportsShouldProcess=$true,ConfirmImpact='Low',DefaultParameterSetName='Default')]
Param(
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('e')][string]$InstalledExe,

    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('t')][ValidatePattern('^[0-9]+$')][string]$TargetId,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias('w')][ValidateRange(1,7200)][int]$WaitSeconds = 180,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias('d')][ValidateRange(1,43200)][int]$DurationSeconds = 3600,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Switch]$Loopback,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias('o')][string]$Out,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias('r')][string]$ReportPath,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [string]$TracePath,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [ValidateRange(16,4096)][int]$TraceMaxMiB = 256,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [string]$ApplicationLogPath,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [string]$RecoveryJournalPath,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias('q')][Switch]$Quiet,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Switch]$Silent,

    [Parameter(Mandatory=$true,ParameterSetName='HelpText')]
    [Alias('h')][Switch]$Help,

    [Parameter(Mandatory=$true,ParameterSetName='Worker')]
    [Switch]$Worker,

    [Parameter(Mandatory=$true,ParameterSetName='Worker')]
    [string]$PipeName
)
#_______________________________________________________________________________
## Declare Functions

    function Assert-PSVersion {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$false)]
            [version]$Minimum = '7.0'
        )
        $current = $PSVersionTable.PSVersion
        if ($current -lt $Minimum) {
            Write-Host ("ALERT: PowerShell {0}+ required; running {1}. Relaunch with 'pwsh'." -f $Minimum, $current) -ForegroundColor Red
            exit 2
        }
    }

    function Write-ShruggieLog {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true,Position=0)]
            [string]$Message,

            [Parameter(Mandatory=$false)]
            [ValidateSet('Info','Success','Warn','Error','Debug')]
            [string]$Level = 'Info',

            [Parameter(Mandatory=$false)]
            [string]$Source = $null
        )
        if ($script:LogSilent -and $Level -ne 'Error') { return }
        if ($script:LogQuiet -and (@('Info','Success','Debug') -contains $Level)) { return }

        $stamp = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss.fff')
        $tag   = if ($Source) { "[$Source] " } else { '' }
        $label = $Level.ToUpper().PadRight(7)
        $color = switch ($Level) {
            'Info'    { 'Gray' }
            'Success' { 'Green' }
            'Warn'    { 'Yellow' }
            'Error'   { 'Red' }
            'Debug'   { 'DarkGray' }
        }
        Write-Host ("{0} {1}{2} {3}" -f $stamp, $tag, $label, $Message) -ForegroundColor $color
    }

    function Register-FieldCloseoutFailure {
        [CmdletBinding()]
        Param([Parameter(Mandatory=$true)]$Result,
            [Parameter(Mandatory=$true)][string]$Step,
            [Parameter(Mandatory=$true)][System.Exception]$Failure)
        $Result.runner_error = $true
        $Result.cleanup = 'uncertain'
        $Result['verdict'] = 'incomplete'
        $message = "field closeout $Step failed: $($Failure.Message)"
        $Result.limitations.Add($message)
        try { Write-ShruggieLog $message -Level Error } catch {}
    }

    function Send-FieldMessage {
        [CmdletBinding()]
        Param($Writer, [hashtable]$Message)
        $Writer.WriteLine(($Message | ConvertTo-Json -Depth 12 -Compress))
    }

    function Get-FieldWorkerIdentityMismatch {
        [CmdletBinding()]
        Param($Hello, [int]$ProcessId, [bool]$ExpectedElevated,
            [string]$Nonce, [string]$Sid, [string]$CreatedAt,
            [string]$Path)
        if ($null -eq $Hello -or
            $Hello -isnot [System.Collections.IDictionary] -or
            $Hello['kind'] -cne 'hello') { return 'kind' }
        if ($Hello['pid'] -isnot [ValueType] -or
            $Hello['pid'] -ne $ProcessId) { return 'pid' }
        if ($Hello['elevated'] -isnot [bool] -or
            $Hello['elevated'] -ne $ExpectedElevated) {
            return 'elevation'
        }
        if ($Hello['nonce'] -cne $Nonce) { return 'nonce' }
        if ($Hello['sid'] -cne $Sid) { return 'sid' }
        try {
            $expected = [datetimeoffset]::Parse($CreatedAt,
                [Globalization.CultureInfo]::InvariantCulture,
                [Globalization.DateTimeStyles]::RoundtripKind).
                UtcDateTime.Ticks
            $actualValue = $Hello['created_at']
            $actual = if ($actualValue -is [datetime]) {
                $actualValue.ToUniversalTime().Ticks
            } elseif ($actualValue -is [datetimeoffset]) {
                $actualValue.UtcDateTime.Ticks
            } elseif ($actualValue -is [string]) {
                [datetimeoffset]::Parse($actualValue,
                    [Globalization.CultureInfo]::InvariantCulture,
                    [Globalization.DateTimeStyles]::RoundtripKind).
                    UtcDateTime.Ticks
            } else { return 'created_at' }
            if ($actual -ne $expected) { return 'created_at' }
        } catch { return 'created_at' }
        if ($Hello['path'] -isnot [string]) { return 'path' }
        try {
            $expectedPath = [System.IO.Path]::GetFullPath($Path)
            $actualPath = [System.IO.Path]::GetFullPath($Hello['path'])
            if (-not $expectedPath.Equals($actualPath,
                    [System.StringComparison]::OrdinalIgnoreCase)) {
                return 'path'
            }
        } catch { return 'path' }
        return $null
    }

    function Read-FieldMessage {
        [CmdletBinding()]
        Param($Reader, $Pending, $Process, [int]$TimeoutMs)
        if ($null -eq $Pending.task) {
            $Pending.task = $Reader.ReadLineAsync()
        }
        $clock = [System.Diagnostics.Stopwatch]::StartNew()
        while (-not $Pending.task.Wait(100)) {
            if ($Process.HasExited) { throw 'hidden worker exited before reply' }
            if ($clock.ElapsedMilliseconds -ge $TimeoutMs) { return $null }
        }
        $line = $Pending.task.Result
        $Pending.task = $null
        if ($null -eq $line) { throw 'hidden worker pipe closed' }
        try {
            $message = ConvertFrom-Json -InputObject $line -AsHashtable
            # PowerShell 7.0-7.6 may turn ISO JSON strings into DateTime.
            # Keep the worker protocol's timestamps as canonical UTC strings
            # before later identity, liveness, and lag comparisons.
            if ($message -is [System.Collections.IDictionary]) {
                foreach ($key in @('created_at','received_at','observed_at')) {
                    if (-not ($message.Keys -contains $key)) { continue }
                    $value = $message[$key]
                    if ($value -is [datetime]) {
                        $message[$key] =
                            $value.ToUniversalTime().ToString('o')
                    } elseif ($value -is [datetimeoffset]) {
                        $message[$key] =
                            $value.ToUniversalTime().ToString('o')
                    }
                }
            }
            return $message
        }
        catch { throw 'hidden worker sent malformed JSON' }
    }

    function Invoke-FieldHiddenRead {
        [CmdletBinding()]
        Param([string]$Executable, [string[]]$Arguments,
            [int]$TimeoutMs = 30000)
        $info = [System.Diagnostics.ProcessStartInfo]::new($Executable)
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
        $info.RedirectStandardOutput = $true
        $info.RedirectStandardError = $true
        foreach ($argument in $Arguments) {
            [void]$info.ArgumentList.Add($argument)
        }
        $process = [System.Diagnostics.Process]::new()
        $process.StartInfo = $info
        try {
            if (-not $process.Start()) { throw 'hidden command did not start' }
            $stdout = $process.StandardOutput.ReadToEndAsync()
            $stderr = $process.StandardError.ReadToEndAsync()
            if (-not $process.WaitForExit($TimeoutMs)) {
                $process.Kill($true)
                [void]$process.WaitForExit(5000)
                throw 'hidden command exceeded its finite bound'
            }
            $drain = [System.Threading.Tasks.Task]::WhenAll(
                [System.Threading.Tasks.Task[]]@($stdout,$stderr))
            if (-not $drain.Wait(5000)) {
                throw 'hidden command output remained open after process exit'
            }
            $outText = $stdout.GetAwaiter().GetResult()
            $errText = $stderr.GetAwaiter().GetResult()
            if ($outText.Length -gt 262144 -or
                $errText.Length -gt 262144) {
                throw 'hidden command output exceeded 256 KiB'
            }
            return [pscustomobject]@{
                exit_code = $process.ExitCode
                stdout = $outText
                stderr = $errText
            }
        } finally { $process.Dispose() }
    }

    function Invoke-FieldPreflight {
        [CmdletBinding()]
        Param([hashtable]$Request)
        $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        if ($sid -ne $Request.sid) {
            throw 'elevated worker uses a different Windows account'
        }
        $recovery = Invoke-FieldOrphanRecovery `
            -JournalPath $Request.recovery_journal_path
        if ($recovery.status -notin @('not_requested',
                'not_found','recovered')) {
            throw "fixed-name ETW recovery refused: $($recovery.reason)"
        }
        foreach ($name in @('FRAGCAP_STORAGE_ROOT','FRAGCAP_LOCAL_DB',
                'FRAGCAP_CATALOG_DB','FRAGCAP_SESSION_DIR',
                'FRAGCAP_PROFILE_DIR')) {
            if ([Environment]::GetEnvironmentVariable($name)) {
                throw "storage override $name prevents default-path proof"
            }
        }
        $path = [System.IO.Path]::GetFullPath($Request.executable)
        if (-not [System.IO.Path]::IsPathFullyQualified($path) -or
            -not [System.IO.File]::Exists($path)) {
            throw 'installed executable is not an existing absolute file'
        }
        $item = Get-Item -LiteralPath $path
        $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
        $provenance = Get-FieldMsiProvenance $path
        if ($provenance.state -ne 'msi_registered_path') {
            throw "MSI registered path evidence is $($provenance.reason)"
        }
        $version = Invoke-FieldHiddenRead $path @('--version')
        if ($version.exit_code -ne 0 -or
            $version.stdout -notmatch '^fragcap [0-9]') {
            throw 'installed executable version probe failed'
        }
        $doctor = Invoke-FieldHiddenRead $path @('doctor','--json') 60000
        $storage = @($doctor.stdout -split "`r?`n" |
            Where-Object { $_ } | ForEach-Object {
                try { ConvertFrom-Json -InputObject $_ -AsHashtable }
                catch { $null }
            } | Where-Object { $null -ne $_ -and $null -ne $_.storage })
        $local = @($storage | Where-Object {
            $_.name -eq 'local storage'
        })
        $sessions = @($storage | Where-Object {
            $_.name -eq 'session storage location'
        })
        if ($local.Count -ne 1 -or $sessions.Count -ne 1) {
            throw 'Doctor did not disclose native storage locations'
        }
        foreach ($row in @($local[0], $sessions[0])) {
            if ($row.storage.source -ne 'current-user default' -or
                $row.storage.redirected -eq $true) {
                throw 'Doctor disclosed non-default or redirected storage'
            }
        }
        if ($local[0].storage.existence -ne 'present' -or
            -not $local[0].storage.effective) {
            throw 'native target store effective path is not proven'
        }
        $trace = $null
        $traceFixture = $null
        try {
            if ($Request.trace_path) {
                $trace = Start-FieldNetworkTrace `
                    -Name $Request.trace_name `
                    -LiteralPath $Request.trace_path `
                    -MaxMiB $Request.trace_max_mib
            }
            $fixture = Invoke-FieldSocketFixture
            if ($null -ne $trace) {
                [System.Threading.Thread]::Sleep(2000)
                $ended = [datetimeoffset]::UtcNow
                [void](Stop-FieldNetworkTrace $trace)
                $traceFixture = Read-FieldNetworkTrace $trace $fixture
                if ($traceFixture.status -ne 'fixture_proven') {
                    throw "native ETW fixture is $($traceFixture.status)"
                }
                $elapsed = ($ended -
                    [datetimeoffset]::Parse($trace.started_at)).TotalSeconds
                $projected = ($traceFixture.bytes / [math]::Max(1,$elapsed)) *
                    ($Request.wait_seconds + $Request.duration_seconds + 90)
                if ($projected -gt ($Request.trace_max_mib *
                    1048576 * 0.8)) {
                    throw 'measured ETW rate exceeds 80% of trace cap'
                }
                # This is the stopped fixture file created under this exact
                # worker. The approved path is then reused for the live trace.
                [System.IO.File]::Delete($Request.trace_path)
                $trace = Start-FieldNetworkTrace `
                    -Name $Request.trace_name `
                    -LiteralPath $Request.trace_path `
                    -MaxMiB $Request.trace_max_mib
                # Keep a second exact fixture in the field trace so final
                # readback proves the restarted session actually recorded.
                $fixture = Invoke-FieldSocketFixture
            }
        } catch {
            if ($null -ne $trace -and $trace.active) {
                try { [void](Stop-FieldNetworkTrace $trace) }
                catch { throw "ETW cleanup uncertain: $($_.Exception.Message)" }
            }
            throw
        }
        return [ordered]@{
            fixture = 'passed'
            fixture_detail = $fixture
            orphan_recovery = $recovery
            trace_fixture = $traceFixture
            trace_owner = $trace
            installed_sha256 = $hash.ToLowerInvariant()
            installed_version = $version.stdout.Trim()
            installed_length = $item.Length
            installed_provenance = $provenance
            account_sid = $sid
            storage = @($local[0].storage, $sessions[0].storage)
            privilege = 'administrator'
        }
    }

    function Invoke-FieldCapture {
        [CmdletBinding()]
        Param([hashtable]$Request, $Writer, $TraceOwner, $TraceFixture)
        $info = [System.Diagnostics.ProcessStartInfo]::new(
            $Request.executable)
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
        $info.RedirectStandardOutput = $true
        $info.RedirectStandardError = $true
        foreach ($argument in @('capture','--id',
                [string]$Request.target_id,'--wait',
                "$($Request.wait_seconds)s",'--duration',
                "$($Request.duration_seconds)s",'--json')) {
            [void]$info.ArgumentList.Add($argument)
        }
        if ($Request.loopback) {
            [void]$info.ArgumentList.Add('--loopback')
        }
        if ($Request.out) {
            [void]$info.ArgumentList.Add('--out')
            [void]$info.ArgumentList.Add($Request.out)
        }
        $process = [System.Diagnostics.Process]::new()
        $process.StartInfo = $info
        $forced = $false
        $ready = $false
        $stderrDone = $false
        $stdoutDone = $false
        $events = 0
        $overflow = $false
        $diagnostics = 0
        $startedProcess = $false
        $lease = $null
        $exitWatches = @{}
        $tail = if ($Request.application_log_path) {
            New-FieldApplicationTail $Request.application_log_path
        } else { $null }
        try {
            if ($null -ne $tail) {
                [void](Read-FieldApplicationTail $tail)
            }
            $lease = New-FieldExecutableLease `
                -LiteralPath $Request.executable `
                -ExpectedSha256 $Request.installed_sha256 `
                -ExpectedLength $Request.installed_length
            if (-not $process.Start()) { throw 'Capture child did not start' }
            $startedProcess = $true
            $started = $process.StartTime.ToUniversalTime().ToString('o')
            Send-FieldMessage $Writer @{
                kind = 'started'; pid = $process.Id
                created_at = $started; path = $Request.executable
            }
            $errorRead = $process.StandardError.ReadLineAsync()
            $outputRead = $process.StandardOutput.ReadLineAsync()
            $clock = [System.Diagnostics.Stopwatch]::StartNew()
            $limit = ($Request.wait_seconds +
                $Request.duration_seconds + 90) * 1000
            while ($clock.ElapsedMilliseconds -lt $limit) {
                $busy = $false
                if (-not $stderrDone -and $errorRead.IsCompleted) {
                    $busy = $true
                    $line = $errorRead.Result
                    if ($null -eq $line) { $stderrDone = $true }
                    else {
                        $receipt = [datetimeoffset]::UtcNow
                        $event = ConvertFrom-FieldEvent $line $receipt
                        if ($null -ne $event) {
                            if ($event.event -eq 'stage.matched' -and
                                $event.data.role -in @('target','client') -and
                                $event.data.pid -is [ValueType] -and
                                $event.data.proc -is [string]) {
                                try {
                                    $watch = Start-FieldExitWatch `
                                        -ProcessId ([int]$event.data.pid) `
                                        -ExpectedImage $event.data.proc
                                    $exitWatches[[string]$watch.pid] = $watch
                                    Send-FieldMessage $Writer @{
                                        kind = 'exit_watch'
                                        pid = $watch.pid
                                        created_at = $watch.created_at
                                        path = $watch.path
                                    }
                                } catch {
                                    Send-FieldMessage $Writer @{
                                        kind = 'exit_watch_unavailable'
                                        pid = $event.data.pid
                                        reason = $_.Exception.Message
                                    }
                                }
                            }
                            if ($events -lt 4096) {
                                Send-FieldMessage $Writer @{
                                    kind = 'event'; line = $line
                                    received_at = $event.received_at
                                }
                            } else { $overflow = $true }
                            $events++
                            if ($event.event -eq 'session.armed' -and
                                -not $process.HasExited) {
                                Assert-FieldExecutableLease $lease
                                $imagePath = Get-FieldProcessImagePath `
                                    $process.Id
                                if (-not [string]::Equals($imagePath,
                                        $lease.path,
                                        [StringComparison]::OrdinalIgnoreCase)) {
                                    throw 'armed Capture child image differs from installed executable'
                                }
                                if ($Request.recovery_journal_path) {
                                    [void](Write-FieldOwnerJournal `
                                        -JournalPath $Request.recovery_journal_path `
                                        -CapturePid $process.Id `
                                        -CaptureCreatedAt $started `
                                        -CapturePath $Request.executable `
                                        -CaptureSha256 $Request.installed_sha256)
                                }
                                $ready = $true
                                Send-FieldMessage $Writer @{
                                    kind = 'ready'; pid = $process.Id
                                    created_at = $started
                                    at = $receipt.ToString('o')
                                    installed_sha256 = $Request.installed_sha256
                                }
                            }
                        } elseif (-not $ready -and $diagnostics -lt 4) {
                            Send-FieldMessage $Writer @{
                                kind = 'capture_diagnostic'
                                stream = 'stderr'
                                line = $line.Substring(0,
                                    [math]::Min($line.Length, 512))
                            }
                            $diagnostics++
                        }
                        $errorRead = $process.StandardError.ReadLineAsync()
                    }
                }
                if (-not $stdoutDone -and $outputRead.IsCompleted) {
                    $busy = $true
                    if ($null -eq $outputRead.Result) {
                        $stdoutDone = $true
                    } else {
                        if (-not $ready -and $diagnostics -lt 4) {
                            $line = $outputRead.Result
                            Send-FieldMessage $Writer @{
                                kind = 'capture_diagnostic'
                                stream = 'stdout'
                                line = $line.Substring(0,
                                    [math]::Min($line.Length, 512))
                            }
                            $diagnostics++
                        }
                        $outputRead = $process.StandardOutput.ReadLineAsync()
                    }
                }
                if ($process.HasExited -and $stderrDone -and $stdoutDone) {
                    break
                }
                if ($null -ne $tail) {
                    foreach ($entry in @(Read-FieldApplicationTail $tail)) {
                        Send-FieldMessage $Writer @{
                            kind = 'application_log'; data = $entry
                        }
                    }
                }
                foreach ($watch in @($exitWatches.Values)) {
                    if ($null -ne $watch.observed_exit_at) { continue }
                    try {
                        $at = Read-FieldExitWatch $watch
                        if ($null -ne $at) {
                            Send-FieldMessage $Writer @{
                                kind = 'os_exit_observed'
                                pid = $watch.pid
                                created_at = $watch.created_at
                                path = $watch.path
                                observed_at = $at
                            }
                        }
                    } catch {
                        Send-FieldMessage $Writer @{
                            kind = 'exit_watch_unavailable'
                            pid = $watch.pid
                            reason = $_.Exception.Message
                        }
                        $watch.observed_exit_at = 'unavailable'
                    }
                }
                if (-not $busy) {
                    [System.Threading.Thread]::Sleep(25)
                }
            }
            if ($null -ne $tail) {
                foreach ($entry in @(Read-FieldApplicationTail $tail)) {
                    Send-FieldMessage $Writer @{
                        kind = 'application_log'; data = $entry
                    }
                }
            }
            if (-not $process.HasExited) {
                if ($process.CloseMainWindow()) {
                    [void]$process.WaitForExit(2000)
                }
                if (-not $process.HasExited) {
                    $process.Kill($true)
                    [void]$process.WaitForExit(5000)
                    $forced = $true
                }
            }
            $artifact = 'unavailable'
            $artifactPackets = $null
            if ($Request.out) {
                $readback = Test-FieldPcapngFile $Request.out
                $artifact = $readback.status
                $artifactPackets = $readback.packets
            }
            $retryable = (-not $ready -and -not $forced -and
                (-not $Request.out -or
                    -not [System.IO.File]::Exists($Request.out)))
            $retryRecovery = $null
            if ($retryable) {
                $retryRecovery = Invoke-FieldOrphanRecovery `
                    -JournalPath $Request.recovery_journal_path
                $retryable = $retryRecovery.status -in @(
                    'not_requested','not_found','recovered')
            }
            $traceReadback = $null
            if ($null -ne $TraceOwner -and
                (-not $retryable -or -not $Request.allow_retry)) {
                $traceEndFixture = Invoke-FieldSocketFixture
                [void](Stop-FieldNetworkTrace $TraceOwner)
                $traceReadback = Read-FieldNetworkTrace `
                    $TraceOwner $TraceFixture $traceEndFixture
            }
            $fixedTrace = Test-FieldFixedTraceAbsent
            $fixedRecovery = $null
            if ($process.HasExited -and
                $fixedTrace.status -eq 'present' -and
                $Request.recovery_journal_path) {
                $fixedRecovery = Invoke-FieldOrphanRecovery `
                    -JournalPath $Request.recovery_journal_path
                $fixedTrace = Test-FieldFixedTraceAbsent
            }
            Send-FieldMessage $Writer @{
                kind = 'terminal'
                exit_code = $(if ($process.HasExited) {
                    $process.ExitCode
                } else { $null })
                ready = $ready
                forced = $forced
                cleanup = $(if ($process.HasExited -and -not $forced -and
                        $fixedTrace.status -eq 'absent') {
                    'passed'
                } else { 'uncertain' })
                fixed_trace = $fixedTrace
                fixed_recovery = $fixedRecovery
                event_overflow = $overflow
                artifact = $artifact
                artifact_packets = $artifactPackets
                trace = $traceReadback
                retryable = ($retryable -and $Request.allow_retry)
                retry_recovery = $retryRecovery
                application_log = $(if ($null -ne $tail) {
                    @{
                        bytes = $tail.bytes
                        lines = $tail.seen_lines
                        omitted = $tail.omitted_lines
                        late = $tail.last.ToArray()
                    }
                } else { $null })
            }
        } finally {
            foreach ($watch in @($exitWatches.Values)) {
                $watch.process.Dispose()
            }
            if ($null -ne $tail -and $null -ne $tail.stream) {
                $tail.stream.Dispose()
            }
            try {
                if ($startedProcess -and -not $process.HasExited) {
                    $process.Kill($true)
                    [void]$process.WaitForExit(5000)
                }
            } finally {
                if ($null -ne $lease) { $lease.stream.Dispose() }
                $process.Dispose()
            }
        }
    }

    function Invoke-FieldWorker {
        [CmdletBinding()]
        Param([string]$Name)
        Import-Module (Join-Path $PSScriptRoot 'InstalledFieldProcess.psm1')
        Import-Module (Join-Path $PSScriptRoot 'InstalledFieldTest.psm1')
        Import-Module (Join-Path $PSScriptRoot 'InstalledFieldOrphan.psm1')
        $traceOwner = $null
        $traceFixture = $null
        $pipe = [System.IO.Pipes.NamedPipeClientStream]::new(
            '.', $Name, [System.IO.Pipes.PipeDirection]::InOut)
        try {
            try { $pipe.Connect(30000) }
            catch {
                $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
                throw "worker pipe connect failed for SID $sid : $($_.Exception.Message)"
            }
            $reader = [System.IO.StreamReader]::new(
                $pipe, [System.Text.Encoding]::UTF8, $false, 4096, $true)
            $writer = [System.IO.StreamWriter]::new(
                $pipe, [System.Text.UTF8Encoding]::new($false), 4096,
                $true)
            $writer.AutoFlush = $true
            try {
                Send-FieldMessage $writer @{
                    kind = 'hello'; pid = $PID
                    sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
                    elevated = Test-FieldElevated
                    nonce = $Name
                    created_at = (Get-Process -Id $PID).StartTime.ToUniversalTime().ToString('o')
                    path = Get-FieldProcessImagePath $PID
                }
                while ($true) {
                    $line = $reader.ReadLine()
                    if ($null -eq $line) { break }
                    try { $request = ConvertFrom-Json $line -AsHashtable }
                    catch { throw 'controller command is malformed' }
                    try {
                        switch ($request.op) {
                            'preflight' {
                                $detail = Invoke-FieldPreflight $request
                                $traceOwner = $detail.trace_owner
                                $traceFixture = $detail.fixture_detail
                                Send-FieldMessage $writer @{
                                    kind = 'preflight'; ok = $true
                                    detail = $detail
                                }
                            }
                            'capture' {
                                Invoke-FieldCapture $request $writer `
                                    $traceOwner $traceFixture
                            }
                            'quit' { return }
                            default { throw 'unknown worker command' }
                        }
                    } catch {
                        Send-FieldMessage $writer @{
                            kind = 'failure'; op = $request.op
                            reason = $_.Exception.Message
                        }
                    }
                }
            } finally { $reader.Dispose(); $writer.Dispose() }
        } finally {
            if ($null -ne $traceOwner -and $traceOwner.active) {
                try { [void](Stop-FieldNetworkTrace $traceOwner) }
                catch { Write-Error "ETW cleanup uncertain: $_" }
            }
            $pipe.Dispose()
        }
    }

    function Test-FieldElevated {
        [CmdletBinding()]
        Param()
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        return $principal.IsInRole(
            [Security.Principal.WindowsBuiltInRole]::Administrator)
    }

    function Start-FieldWorker {
        [CmdletBinding()]
        Param([string]$Name)
        $shell = (Get-Command pwsh -ErrorAction Stop).Source
        $info = [System.Diagnostics.ProcessStartInfo]::new($shell)
        if (Test-FieldElevated) {
            # Hosted Windows CI often already runs elevated. A direct child
            # preserves the exact account and avoids an interactive UAC gate.
            $info.UseShellExecute = $false
            $info.CreateNoWindow = $true
            $info.RedirectStandardOutput = $true
            $info.RedirectStandardError = $true
        } else {
            $info.UseShellExecute = $true
            $info.Verb = 'runas'
        }
        $info.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
        foreach ($argument in @('-NoLogo','-NoProfile','-NonInteractive',
                '-File',$ThisScriptPath,'-Worker','-PipeName',$Name)) {
            [void]$info.ArgumentList.Add($argument)
        }
        return [System.Diagnostics.Process]::Start($info)
    }

#_______________________________________________________________________________
## Declare Variables and Arrays

    $ThisScriptPath = $MyInvocation.MyCommand.Path
    $script:LogQuiet = $false
    $script:LogSilent = $false
    $ErrorActionPreference = 'Stop'

#_______________________________________________________________________________
## Execute Operations

    if (($Help) -or ($PSCmdlet.ParameterSetName -eq 'HelpText')) {
        Get-Help $ThisScriptPath -Detailed
        exit 0
    }
    Assert-PSVersion
    if ($Worker) {
        Invoke-FieldWorker $PipeName
        exit 0
    }
    if ($Quiet) { $script:LogQuiet = $true }
    if ($Silent) { $script:LogSilent = $true }
    Import-Module (Join-Path $PSScriptRoot 'InstalledFieldProcess.psm1')
    Import-Module (Join-Path $PSScriptRoot 'InstalledFieldTest.psm1')
    if (-not [System.IO.Path]::IsPathFullyQualified($InstalledExe) -or
        -not [System.IO.File]::Exists($InstalledExe)) {
        Write-ShruggieLog 'InstalledExe must name an existing absolute file.' -Level Error
        exit 2
    }
    $installed = [System.IO.Path]::GetFullPath($InstalledExe)
    foreach ($path in @($Out, $ReportPath, $TracePath,
            $ApplicationLogPath, $RecoveryJournalPath)) {
        if (-not $path) { continue }
        if (-not [System.IO.Path]::IsPathFullyQualified($path) -or
            -not [System.IO.Directory]::Exists(
                [System.IO.Path]::GetDirectoryName($path))) {
            Write-ShruggieLog 'Output paths must have an existing absolute parent.' -Level Error
            exit 2
        }
    }
    if ($Out -and [System.IO.File]::Exists($Out)) {
        Write-ShruggieLog 'Out already exists; use a new exact path.' -Level Error
        exit 2
    }
    if ($ReportPath -and [System.IO.File]::Exists($ReportPath)) {
        Write-ShruggieLog 'ReportPath already exists; use a new exact path.' -Level Error
        exit 2
    }
    if ($TracePath -and [System.IO.File]::Exists($TracePath)) {
        Write-ShruggieLog 'TracePath already exists; use a new exact path.' -Level Error
        exit 2
    }
    $destinations = @($Out, $ReportPath, $TracePath) |
        Where-Object { $_ } | ForEach-Object {
            [System.IO.Path]::GetFullPath($_)
        }
    if (@($destinations | Select-Object -Unique).Count -ne
        $destinations.Count) {
        Write-ShruggieLog 'Output, report, and trace paths must differ.' -Level Error
        exit 2
    }
    if ($ApplicationLogPath -and $destinations -contains
        [System.IO.Path]::GetFullPath($ApplicationLogPath)) {
        Write-ShruggieLog `
            'ApplicationLogPath must differ from output destinations.' -Level Error
        exit 2
    }
    if ($RecoveryJournalPath -and @($Out,$ReportPath,$TracePath,
            $ApplicationLogPath) | Where-Object {
                $_ -and [System.IO.Path]::GetFullPath($_).Equals(
                    [System.IO.Path]::GetFullPath($RecoveryJournalPath),
                    [System.StringComparison]::OrdinalIgnoreCase)
            }) {
        Write-ShruggieLog 'Recovery journal path must be separate.' -Level Error
        exit 2
    }
    if ($Out -and $ReportPath -and
        [System.IO.Path]::GetFullPath($Out).Equals(
            [System.IO.Path]::GetFullPath($ReportPath),
            [System.StringComparison]::OrdinalIgnoreCase)) {
        Write-ShruggieLog 'Out and ReportPath must differ.' -Level Error
        exit 2
    }
    $result = New-FieldResult $installed $TargetId `
        $WaitSeconds $DurationSeconds $Out
    $result.trace_requested = [bool]$TracePath
    $result.application_log_requested = [bool]$ApplicationLogPath
    $result['application_log_path'] = $ApplicationLogPath
    $result['application_log'] = [System.Collections.Generic.List[object]]::new()
    $result['exit_observations'] = [System.Collections.Generic.List[object]]::new()
    if (-not $PSCmdlet.ShouldProcess($installed,
        'Start one hidden installed field-test worker')) { exit 0 }
    $name = 'fragcap-field-' + [guid]::NewGuid().ToString('N')
    $pipe = $null
    $child = $null
    try {
        $pipe = New-FieldPipe $name
        $child = Start-FieldWorker $name
        $connected = $pipe.WaitForConnectionAsync()
        if (-not $connected.Wait(45000)) {
            throw 'worker did not connect after the elevation prompt'
        }
        $reader = [System.IO.StreamReader]::new(
            $pipe, [System.Text.Encoding]::UTF8, $false, 4096, $true)
        $writer = [System.IO.StreamWriter]::new(
            $pipe, [System.Text.UTF8Encoding]::new($false), 4096,
            $true)
        $writer.AutoFlush = $true
        $pending = @{ task = $null }
        try {
            $hello = Read-FieldMessage $reader $pending $child 5000
            $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
            $workerBorn = $child.StartTime.ToUniversalTime().ToString('o')
            $workerPath = [System.IO.Path]::GetFullPath(
                (Get-FieldProcessImagePath $child.Id))
            $mismatch = Get-FieldWorkerIdentityMismatch `
                -Hello $hello -ProcessId $child.Id `
                -ExpectedElevated $true -Nonce $name -Sid $sid `
                -CreatedAt $workerBorn -Path $workerPath
            if ($mismatch) {
                throw "worker identity or elevation could not be verified ($mismatch)"
            }
            $result['worker'] = @{
                pid = $hello.pid
                created_at = $hello.created_at
                path = $hello.path
                nonce = $hello.nonce
            }
            $request = @{
                op = 'preflight'; executable = $installed; sid = $sid
                trace_path = $TracePath
                trace_name = "$name-net"
                trace_max_mib = $TraceMaxMiB
                wait_seconds = $WaitSeconds
                duration_seconds = $DurationSeconds
                recovery_journal_path = $RecoveryJournalPath
            }
            $preflight = $null
            $preflightAttempts = if ($TracePath) { 1 } else { 3 }
            for ($attempt = 1; $attempt -le $preflightAttempts;
                    $attempt++) {
                Send-FieldMessage $writer $request
                $preflight = Read-FieldMessage $reader $pending $child 90000
                if ($null -ne $preflight -and
                    $preflight.kind -eq 'preflight' -and $preflight.ok) {
                    break
                }
                if ($attempt -lt $preflightAttempts) {
                    [System.Threading.Thread]::Sleep(200)
                }
            }
            if ($null -eq $preflight -or
                $preflight.kind -ne 'preflight' -or -not $preflight.ok) {
                throw "worker preflight failed: $($preflight.reason)"
            }
            $result.fixture = 'passed'
            $result['installed'] = $preflight.detail
            $result['orphan_recovery'] = $preflight.detail.orphan_recovery
            if ($TracePath) {
                $result['trace_fixture'] = $preflight.detail.trace_fixture
                $result['trace_path'] = $TracePath
            }
            $result.startup = 'passed'
            Write-ShruggieLog 'Fixture passed; arming installed Capture.'
            $captureRequest = @{
                op = 'capture'; executable = $installed
                target_id = $TargetId; wait_seconds = $WaitSeconds
                duration_seconds = $DurationSeconds; out = $Out
                loopback = [bool]$Loopback
                application_log_path = $ApplicationLogPath
                allow_retry = $true
                recovery_journal_path = $RecoveryJournalPath
                installed_sha256 = $preflight.detail.installed_sha256
                installed_length = $preflight.detail.installed_length
            }
            Send-FieldMessage $writer $captureRequest
            $terminal = $null
            $captureAttempts = 1
            $result['capture_attempts'] = $captureAttempts
            $limitMs = ($WaitSeconds + $DurationSeconds + 120) * 1000
            $clock = [System.Diagnostics.Stopwatch]::StartNew()
            while ($clock.ElapsedMilliseconds -lt $limitMs) {
                $message = Read-FieldMessage $reader $pending $child 1000
                if ($null -eq $message) { continue }
                switch ($message.kind) {
                    'started' { $result['capture_child'] = $message }
                    'event' {
                        $at = [datetimeoffset]::Parse($message.received_at)
                        $event = ConvertFrom-FieldEvent $message.line $at
                        if ($null -ne $event) {
                            Add-FieldEvent $result $event
                            if (-not $result.armed -and
                                $event.event -eq 'error' -and
                                $event.data.message -is [string]) {
                                Write-ShruggieLog `
                                    "Capture pre-arm error: $($event.data.message)" `
                                    -Level Error
                            }
                            if ($event.event -eq 'stage.exited' -and
                                $event.data.pid -is [ValueType]) {
                                $result.exit_observations.Add(@{
                                    kind = 'stage_exited'
                                    pid = [int]$event.data.pid
                                    source_at = $event.source_at
                                    received_at = $event.received_at
                                })
                            }
                        }
                    }
                    'capture_diagnostic' {
                        if (-not $result.armed) {
                            Write-ShruggieLog `
                                "Capture pre-arm $($message.stream): $($message.line)" `
                                -Level Error
                        }
                    }
                    'application_log' {
                        $result.application_log.Add($message.data)
                        if ($message.data.timestamp_status -eq 'unknown') {
                            $result.timing_uncertain = $true
                        } elseif ($message.data.delivery_delay_ms -gt
                            $result.timing_delay_ms) {
                            $result.timing_delay_ms =
                                $message.data.delivery_delay_ms
                        }
                    }
                    'exit_watch' {
                        $result.exit_observations.Add($message)
                    }
                    'os_exit_observed' {
                        $result.exit_observations.Add($message)
                    }
                    'exit_watch_unavailable' {
                        $result.exit_observations.Add($message)
                    }
                    'ready' {
                        if (-not $result.armed -or
                            $message.pid -ne $result.capture_child.pid -or
                            $message.created_at -ne
                            $result.capture_child.created_at -or
                            $message.installed_sha256 -ne
                            $preflight.detail.installed_sha256) {
                            throw 'worker READY lacks exact live armed child'
                        }
                        if (-not (Test-FieldLiveCapture `
                            -ProcessId ([int]$message.pid) `
                            -CreatedAt $result.capture_child.created_at `
                            -Path $result.capture_child.path)) {
                            throw 'Capture child exited or changed before READY display'
                        }
                        Write-ShruggieLog `
                            'READY: start the target normally; no further prompts.' `
                            -Level Success
                    }
                    'terminal' {
                        if ($message.retryable -and
                            $captureAttempts -lt 3) {
                            $result.limitations.Add(
                                "Pre-arm Capture attempt $captureAttempts exited; retrying in the same worker.")
                            $captureAttempts++
                            $result.capture_attempts = $captureAttempts
                            Reset-FieldAttempt $result
                            [void]$result.Remove('capture_child')
                            $captureRequest.allow_retry =
                                ($captureAttempts -lt 3)
                            Send-FieldMessage $writer $captureRequest
                        } else { $terminal = $message; break }
                    }
                    'failure' {
                        if ($message.op -eq 'capture' -and
                            -not $result.Contains('capture_child') -and
                            $captureAttempts -lt 3) {
                            $captureAttempts++
                            $result.capture_attempts = $captureAttempts
                            Reset-FieldAttempt $result
                            $captureRequest.allow_retry =
                                ($captureAttempts -lt 3)
                            Send-FieldMessage $writer $captureRequest
                        } else { throw "worker: $($message.reason)" }
                    }
                }
                if ($null -ne $terminal) { break }
            }
            if ($null -eq $terminal) {
                throw 'worker did not finish within the finite session bound'
            }
            $result.artifact = $terminal.artifact
            $result['artifact_packets'] = $terminal.artifact_packets
            $result['exit_lags'] =
                [System.Collections.Generic.List[object]]::new()
            foreach ($stageExit in @($result.exit_observations |
                    Where-Object { $_.kind -eq 'stage_exited' })) {
                $observed = @($result.exit_observations |
                    Where-Object {
                        $_.kind -eq 'os_exit_observed' -and
                        $_.pid -eq $stageExit.pid
                    } | Select-Object -Last 1)
                if ($observed.Count -ne 1) {
                    $result.timing_uncertain = $true
                    continue
                }
                $osTime = [datetimeoffset]::Parse(
                    $observed[0].observed_at)
                $result.exit_lags.Add(@{
                    pid = $stageExit.pid
                    os_observed_at = $observed[0].observed_at
                    stage_source_at = $stageExit.source_at
                    stage_received_at = $stageExit.received_at
                    source_after_os_ms = $(if ($stageExit.source_at) {
                        [math]::Round((([datetimeoffset]::Parse(
                            $stageExit.source_at)) - $osTime).
                            TotalMilliseconds, 3)
                    } else { $null })
                    receipt_after_os_ms = [math]::Round((
                        ([datetimeoffset]::Parse(
                            $stageExit.received_at)) - $osTime).
                        TotalMilliseconds, 3)
                })
                $lag = $result.exit_lags[$result.exit_lags.Count - 1]
                if ($lag.source_after_os_ms -gt $result.timing_delay_ms) {
                    $result.timing_delay_ms = $lag.source_after_os_ms
                }
                if ($lag.receipt_after_os_ms -gt $result.timing_delay_ms) {
                    $result.timing_delay_ms = $lag.receipt_after_os_ms
                }
            }
            $result['application_log_summary'] = $terminal.application_log
            if ($ApplicationLogPath) {
                $result.application_log_omitted =
                    [long]$terminal.application_log.omitted
                foreach ($entry in @($terminal.application_log.late)) {
                    $result.application_log.Add($entry)
                    if ($entry.timestamp_status -eq 'unknown') {
                        $result.timing_uncertain = $true
                    } elseif ($entry.delivery_delay_ms -gt
                        $result.timing_delay_ms) {
                        $result.timing_delay_ms =
                            $entry.delivery_delay_ms
                    }
                }
            }
            if ($TracePath) {
                $result['trace_readback'] = $terminal.trace
                $result.trace_status = $terminal.trace.status
            }
            $result.cleanup = $terminal.cleanup
            $result['fixed_trace'] = $terminal.fixed_trace
            $result['fixed_recovery'] = $terminal.fixed_recovery
            $result.event_overflow = [bool]$terminal.event_overflow
            $result['exit_code'] = $terminal.exit_code
            $result.installed_lifecycle = Get-FieldLifecycleGrade $result
            $result.packet_readback = Get-FieldPacketGrade $result
            $result['verdict'] = Get-FieldVerdict $result
            if ($result.zero_sink) {
                $result.limitations.Add(
                    'No --out sink was requested; packet readback unavailable.')
            }
            if ($terminal.forced) {
                $result.limitations.Add(
                    'The exact Capture child needed forced termination.')
            }
            Write-ShruggieLog "Field verdict: $($result.verdict); packets: $($result.packets); artifact: $($result.artifact)." -Level Info
            Send-FieldMessage $writer @{ op = 'quit' }
        } finally { $reader.Dispose(); $writer.Dispose() }
    } catch {
        $result.limitations.Add($_.Exception.Message)
        $result.runner_error = $true
        $result['verdict'] = 'incomplete'
        Write-ShruggieLog $_.Exception.Message -Level Error
    } finally {
        if ($null -ne $pipe) {
            try { $pipe.Dispose() }
            catch { Register-FieldCloseoutFailure $result 'pipe disposal' `
                $_.Exception }
        }
        if ($null -ne $child) {
            try {
                if (-not $child.WaitForExit(5000)) {
                    if ($PSCmdlet.ShouldProcess(
                        "worker PID $($child.Id)",
                        'Stop exact owned hidden worker')) {
                        $child.Kill($true)
                        [void]$child.WaitForExit(5000)
                    }
                }
            } catch {
                Register-FieldCloseoutFailure $result 'worker stop' `
                    $_.Exception
            }
            try {
                if ($child.HasExited) { $result['worker_exited'] = $true }
                else { $result.cleanup = 'uncertain' }
            } catch {
                Register-FieldCloseoutFailure $result 'worker exit check' `
                    $_.Exception
            }
            try { $child.Dispose() }
            catch { Register-FieldCloseoutFailure $result 'worker disposal' `
                $_.Exception }
        }
        if ($result.Contains('capture_child')) {
            try {
                $observed = [System.Diagnostics.Process]::GetProcessById(
                    [int]$result.capture_child.pid)
                try {
                    if ($observed.StartTime.ToUniversalTime().ToString('o') `
                        -eq $result.capture_child.created_at) {
                        $result.cleanup = 'uncertain'
                        $result.limitations.Add(
                            'The exact Capture child remains alive after worker exit.')
                    }
                } finally { $observed.Dispose() }
            } catch [System.ArgumentException] {
                $result['capture_child_exited'] = $true
            } catch {
                $result.cleanup = 'uncertain'
                $result.limitations.Add(
                    'Capture child exit could not be independently checked.')
            }
        }
        try {
            $result.installed_lifecycle = Get-FieldLifecycleGrade $result
            $result.packet_readback = Get-FieldPacketGrade $result
            $result['verdict'] = Get-FieldVerdict $result
        } catch {
            Register-FieldCloseoutFailure $result 'grading' $_.Exception
        }
        try {
            if ($ReportPath -and $PSCmdlet.ShouldProcess(
                $ReportPath, 'Write exact optional field-test report')) {
                $json = $result | ConvertTo-Json -Depth 12
                [System.IO.File]::WriteAllText($ReportPath,
                    "$json`n", [System.Text.UTF8Encoding]::new($false))
            }
        } catch {
            Register-FieldCloseoutFailure $result 'report write' `
                $_.Exception
        }
    }
    # This bounded public projection permits readback without a report file.
    # It contains no target name, identifier, executable path, or packet data.
    try {
        Write-Output ((Get-FieldSummary $result) | ConvertTo-Json -Compress)
    } catch {
        # Even a summary projection defect must leave a bounded, unmistakably
        # incomplete record for the parent worker to classify.
        Write-Output ([ordered]@{
            event = 'field.summary'; fixture = $result.fixture
            startup = $result.startup; armed = [bool]$result.armed
            acquired = [bool]$result.acquired
            stop_reason = $result.stop_reason; cleanup = 'uncertain'
            zero_sink = [bool]$result.zero_sink; artifact = $result.artifact
            packet_readback = 'incomplete'; installed_lifecycle = 'incomplete'
            verdict = 'incomplete'; owned_residue = 'uncertain'
        } | ConvertTo-Json -Compress)
        $result.runner_error = $true
        $result['verdict'] = 'incomplete'
    }
    if ($result.verdict -ne 'complete') { exit 1 }
    exit 0

#_______________________________________________________________________________
## End of script
