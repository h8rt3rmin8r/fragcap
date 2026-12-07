# SPDX-License-Identifier: Apache-2.0
<#
.SYNOPSIS
    Run no-game fixtures for the installed field-test runner.
.DESCRIPTION
    Exercises network port order, READY, delayed events, pcapng readback,
    trace ownership, and cleanup using synthetic events and local sockets.
    A hidden unelevated worker handshake proves retry and shutdown behavior.
    No installed product or target application is launched.
.PARAMETER Help
    Print this help. Alias: h
.PARAMETER NativeEtw
    In an already-elevated Windows runner, exercise a real bounded ETW session.
.EXAMPLE
    .\Test-InstalledFieldTest.ps1
    Run the full no-game fixture matrix.
.EXAMPLE
    pwsh -NoProfile -NonInteractive -File .\Test-InstalledFieldTest.ps1
    Run the fixtures in continuous integration.
#>
[CmdletBinding(SupportsShouldProcess=$false,ConfirmImpact='None',DefaultParameterSetName='Default')]
Param(
    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Switch]$NativeEtw,

    [Parameter(Mandatory=$true,ParameterSetName='HelpText')]
    [Alias('h')][Switch]$Help
)
#_______________________________________________________________________________
## Declare Functions

    function Assert-FieldFixture {
        [CmdletBinding()]
        Param([bool]$Condition, [string]$Message)
        if (-not $Condition) { throw $Message }
    }

    function Test-FieldRunnerLogBinding {
        [CmdletBinding()]
        Param()
        $runner = Join-Path $PSScriptRoot '..\Invoke-InstalledFieldTest.ps1'
        $tokens = $null
        $parseErrors = $null
        $ast = [Management.Automation.Language.Parser]::ParseFile(
            $runner,[ref]$tokens,[ref]$parseErrors)
        Assert-FieldFixture (@($parseErrors).Count -eq 0) `
            'field runner has syntax errors'
        $definitions = @($ast.FindAll({ param($node)
            $node -is [Management.Automation.Language.FunctionDefinitionAst] -and
            $node.Name -ceq 'Write-ShruggieLog'
        },$true))
        Assert-FieldFixture ($definitions.Count -eq 1) `
            'field runner logging function is ambiguous'
        . ([scriptblock]::Create($definitions[0].Extent.Text))
        $script:LogQuiet = $false
        $script:LogSilent = $false
        $ready = Write-ShruggieLog 'READY: fixture' -Level Success 6>&1 |
            Out-String
        $errorLine = Write-ShruggieLog 'synthetic field failure' `
            -Level Error 6>&1 | Out-String
        Assert-FieldFixture ($ready -match 'SUCCESS.*READY: fixture' -and
            $errorLine -match 'ERROR.*synthetic field failure') `
            'field runner READY or error log binding failed'
    }

    function Test-FieldRunnerEarlyFailureSummary {
        [CmdletBinding()]
        Param()
        $runner = Join-Path $PSScriptRoot '..\Invoke-InstalledFieldTest.ps1'
        $source = [IO.File]::ReadAllText($runner)
        $pipeCreation = '        $pipe = New-FieldPipe $name'
        $pipeDisposal = '            try { $pipe.Dispose() }'
        $workerStart = '        $child = Start-FieldWorker $name'
        $directWorker = '        if (Test-FieldElevated) {'
        Assert-FieldFixture ($source.Split($pipeCreation).Count -eq 2 -and
            $source.Split($pipeDisposal).Count -eq 2 -and
            $source.Split($workerStart).Count -eq 2 -and
            $source.Split($directWorker).Count -eq 2) `
            'field-runner failure injection points changed'
        $scripts = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
        $source = $source.Replace('Join-Path $PSScriptRoot',
            "Join-Path '$($scripts.Replace("'","''"))'")
        foreach ($fault in @('pipe','worker-and-pipe-disposal')) {
            $copy = Join-Path ([IO.Path]::GetTempPath()) (
                'fragcap-field-fixture-' + [guid]::NewGuid().ToString('N') +
                '.ps1')
            $pidPath = [IO.Path]::ChangeExtension($copy,'.pid')
            if ($fault -eq 'pipe') {
                $mutated = $source.Replace($pipeCreation,
                    "        throw 'synthetic pipe creation failed'")
            } else {
                $pidLiteral = $pidPath.Replace("'","''")
                $afterWorker = "$workerStart`n" +
                    "        [IO.File]::WriteAllText('$pidLiteral',[string]`$child.Id)`n" +
                    "        throw 'synthetic post-start failure'"
                $mutated = $source.Replace($directWorker,
                    '        if ($true) {').Replace($workerStart,
                    $afterWorker).Replace($pipeDisposal,
                    "            try { throw 'synthetic pipe disposal failed' }")
            }
            [IO.File]::WriteAllText($copy,$mutated,
                [Text.UTF8Encoding]::new($false))
            $info = [Diagnostics.ProcessStartInfo]::new(
                (Get-Command pwsh -ErrorAction Stop).Source)
            $info.UseShellExecute = $false
            $info.CreateNoWindow = $true
            $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
            $info.RedirectStandardOutput = $true
            $info.RedirectStandardError = $true
            foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive',
                    '-File',$copy,'-InstalledExe',
                    (Get-Command pwsh -ErrorAction Stop).Source,
                    '-TargetId','1','-WaitSeconds','1',
                    '-DurationSeconds','1')) {
                [void]$info.ArgumentList.Add($arg)
            }
            $child = [Diagnostics.Process]::new()
            $child.StartInfo = $info
            try {
                Assert-FieldFixture $child.Start() `
                    'field-runner failure fixture did not start'
                $stdout = $child.StandardOutput.ReadToEndAsync()
                $stderr = $child.StandardError.ReadToEndAsync()
                if (-not $child.WaitForExit(10000)) {
                    $child.Kill($true)
                    [void]$child.WaitForExit(5000)
                    throw 'field-runner failure fixture exceeded ten seconds'
                }
                $childOutput = $stdout.GetAwaiter().GetResult()
                $lines = @($childOutput -split "`r?`n" |
                    Where-Object { $_.StartsWith('{') })
                $expectedFailure = if ($fault -eq 'pipe') {
                    'synthetic pipe creation failed'
                } else { 'synthetic pipe disposal failed' }
                Assert-FieldFixture ($child.ExitCode -eq 1 -and
                    $lines.Count -eq 1 -and
                    $childOutput -match [regex]::Escape($expectedFailure)) `
                    "field-runner $fault failure lost its bounded summary: $($stderr.GetAwaiter().GetResult())"
                $summary = ConvertFrom-Json $lines[0] -AsHashtable
                Assert-FieldFixture ($summary.event -eq 'field.summary' -and
                    $summary.verdict -eq 'incomplete' -and
                    -not $summary.armed -and
                    $summary.owned_residue -eq 'uncertain') `
                    "field-runner $fault failure reported a false outcome"
                if ($fault -ne 'pipe') {
                    Assert-FieldFixture ([IO.File]::Exists($pidPath)) `
                        'synthetic worker did not report its PID'
                    $workerPid = [int][IO.File]::ReadAllText($pidPath)
                    Assert-FieldFixture ($null -eq (Get-Process `
                        -Id $workerPid -ErrorAction SilentlyContinue)) `
                        'pipe disposal failure skipped exact-worker cleanup'
                }
            } finally {
                if (-not $child.HasExited) {
                    $child.Kill($true)
                    [void]$child.WaitForExit(5000)
                }
                $child.Dispose()
                [IO.File]::Delete($copy)
                if ([IO.File]::Exists($pidPath)) {
                    [IO.File]::Delete($pidPath)
                }
            }
        }
    }

    function Test-FieldHiddenReadBound {
        [CmdletBinding()]
        Param()
        $runner = Join-Path $PSScriptRoot '..\Invoke-InstalledFieldTest.ps1'
        $tokens = $null
        $parseErrors = $null
        $ast = [Management.Automation.Language.Parser]::ParseFile(
            $runner,[ref]$tokens,[ref]$parseErrors)
        Assert-FieldFixture (@($parseErrors).Count -eq 0) `
            'field runner has syntax errors'
        $definitions = @($ast.FindAll({ param($node)
            $node -is [Management.Automation.Language.FunctionDefinitionAst] -and
            $node.Name -ceq 'Invoke-FieldHiddenRead'
        },$true))
        Assert-FieldFixture ($definitions.Count -eq 1) `
            'hidden-read function is ambiguous'
        . ([scriptblock]::Create($definitions[0].Extent.Text))
        $pwsh = (Get-Command pwsh -ErrorAction Stop).Source
        $ordinary = Invoke-FieldHiddenRead $pwsh @('-NoLogo','-NoProfile',
            '-NonInteractive','-Command','Write-Output fixture-read') 5000
        Assert-FieldFixture ($ordinary.exit_code -eq 0 -and
            $ordinary.stdout.Trim() -eq 'fixture-read') `
            'ordinary hidden read failed'
        $scriptPath = Join-Path ([IO.Path]::GetTempPath()) (
            'fragcap-held-output-' + [guid]::NewGuid().ToString('N') +
            '.ps1')
        $pidPath = [IO.Path]::ChangeExtension($scriptPath,'.pid')
        [IO.File]::WriteAllText($scriptPath,@'
param([string]$PidPath)
$info = [Diagnostics.ProcessStartInfo]::new((Get-Command pwsh).Source)
$info.UseShellExecute = $false
$info.CreateNoWindow = $true
$info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive',
        '-Command','Start-Sleep -Seconds 15')) {
    [void]$info.ArgumentList.Add($arg)
}
$child = [Diagnostics.Process]::Start($info)
[IO.File]::WriteAllText($PidPath,[string]$child.Id)
$child.Dispose()
'@,[Text.UTF8Encoding]::new($false))
        try {
            $watch = [Diagnostics.Stopwatch]::StartNew()
            $bounded = $false
            try {
                [void](Invoke-FieldHiddenRead $pwsh @('-NoLogo',
                    '-NoProfile','-NonInteractive','-File',$scriptPath,
                    '-PidPath',$pidPath) 5000)
            } catch {
                $bounded = $_.Exception.Message -match
                    'output remained open after process exit'
            }
            Assert-FieldFixture ($bounded -and
                $watch.Elapsed.TotalSeconds -lt 12 -and
                [IO.File]::Exists($pidPath)) `
                'inherited output handles escaped the hidden-read drain bound'
        } finally {
            if ([IO.File]::Exists($pidPath)) {
                $heldPid = [int][IO.File]::ReadAllText($pidPath)
                $held = Get-Process -Id $heldPid -ErrorAction SilentlyContinue
                if ($null -ne $held) {
                    $held.Kill($true)
                    [void]$held.WaitForExit(5000)
                    $held.Dispose()
                }
                [IO.File]::Delete($pidPath)
            }
            [IO.File]::Delete($scriptPath)
        }
    }

    function Read-FieldFixturePipe {
        [CmdletBinding()]
        Param($Reader, [int]$TimeoutMs)
        $read = $Reader.ReadLineAsync()
        if (-not $read.Wait($TimeoutMs)) {
            throw 'hidden worker fixture reply timed out'
        }
        if ($null -eq $read.Result) {
            throw 'hidden worker fixture pipe closed'
        }
        return ConvertFrom-Json $read.Result -AsHashtable
    }

    function Test-FieldWorkerPipe {
        [CmdletBinding()]
        Param()
        $runner = Join-Path $PSScriptRoot '..\Invoke-InstalledFieldTest.ps1'
        $tokens = $null
        $parseErrors = $null
        $ast = [Management.Automation.Language.Parser]::ParseFile(
            $runner,[ref]$tokens,[ref]$parseErrors)
        Assert-FieldFixture (@($parseErrors).Count -eq 0) `
            'field runner has syntax errors'
        foreach ($name in @('Read-FieldMessage',
                'Get-FieldWorkerIdentityMismatch')) {
            $definitions = @($ast.FindAll({ param($node)
                $node -is [Management.Automation.Language.FunctionDefinitionAst] -and
                $node.Name -ceq $name
            },$true))
            Assert-FieldFixture ($definitions.Count -eq 1) `
                "field runner $name function is ambiguous"
            . ([scriptblock]::Create($definitions[0].Extent.Text))
        }
        $instant = '2026-12-06T20:00:00.1234567Z'
        $syntheticLine = '{"created_at":"' + $instant +
            '","received_at":"' + $instant +
            '","observed_at":"' + $instant + '"}'
        $syntheticReader = [IO.StringReader]::new($syntheticLine)
        try {
            $synthetic = Read-FieldMessage $syntheticReader `
                @{ task = $null } ([pscustomobject]@{ HasExited = $false }) `
                5000
            foreach ($key in @('created_at','received_at','observed_at')) {
                Assert-FieldFixture ($synthetic[$key] -is [string] -and
                    $synthetic[$key] -ceq $instant) `
                    "worker $key lost canonical UTC string form"
            }
        } finally { $syntheticReader.Dispose() }
        $name = 'fragcap-fixture-' + [guid]::NewGuid().ToString('N')
        $pipe = New-FieldPipe $name
        $info = [System.Diagnostics.ProcessStartInfo]::new(
            (Get-Command pwsh).Source)
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
        $info.RedirectStandardError = $true
        $info.RedirectStandardOutput = $true
        foreach ($arg in @('-NoProfile','-NonInteractive','-File',
                (Join-Path $PSScriptRoot '..\Invoke-InstalledFieldTest.ps1'),
                '-Worker','-PipeName',$name)) {
            [void]$info.ArgumentList.Add($arg)
        }
        $child = [System.Diagnostics.Process]::new()
        $child.StartInfo = $info
        try {
            Assert-FieldFixture $child.Start() 'hidden worker did not start'
            if (-not $pipe.WaitForConnectionAsync().Wait(10000)) {
                if (-not $child.HasExited) {
                    $child.Kill($true)
                    [void]$child.WaitForExit(5000)
                }
                throw ('hidden worker did not connect: ' +
                    $child.StandardError.ReadToEnd())
            }
            $reader = [System.IO.StreamReader]::new(
                $pipe, [System.Text.Encoding]::UTF8, $false, 4096, $true)
            $writer = [System.IO.StreamWriter]::new(
                $pipe, [System.Text.UTF8Encoding]::new($false), 4096,
                $true)
            $writer.AutoFlush = $true
            try {
                $hello = Read-FieldMessage $reader `
                    @{ task = $null } $child 5000
                Assert-FieldFixture ($hello.kind -eq 'hello') `
                    'worker hello kind mismatch'
                Assert-FieldFixture ($hello.pid -eq $child.Id) `
                    'worker hello PID mismatch'
                Assert-FieldFixture ($hello.nonce -eq $name) `
                    'worker hello nonce mismatch'
                $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
                Assert-FieldFixture ($hello.sid -eq $sid) `
                    'worker hello account mismatch'
                $created = $child.StartTime.ToUniversalTime().ToString('o')
                Assert-FieldFixture ($hello.created_at -is [string] -and
                    $hello.created_at -ceq $created) `
                    'worker hello creation time mismatch'
                $workerPath = [IO.Path]::GetFullPath(
                    (Get-FieldProcessImagePath $child.Id))
                Assert-FieldFixture ([string]::Equals($workerPath,
                    [IO.Path]::GetFullPath([string]$hello.path),
                    [StringComparison]::OrdinalIgnoreCase)) `
                    'worker hello image path mismatch'
                $principal = [Security.Principal.WindowsPrincipal]::new(
                    [Security.Principal.WindowsIdentity]::GetCurrent())
                $elevated = $principal.IsInRole(
                    [Security.Principal.WindowsBuiltInRole]::Administrator)
                Assert-FieldFixture ([bool]$hello.elevated -eq $elevated) `
                    'worker hello elevation mismatch'
                $identity = @{
                    ProcessId = $child.Id
                    ExpectedElevated = $elevated
                    Nonce = $name
                    Sid = $sid
                    CreatedAt = $created
                    Path = $workerPath
                }
                Assert-FieldFixture ($null -eq
                    (Get-FieldWorkerIdentityMismatch -Hello $hello @identity)) `
                    'production worker identity validator rejected a real hello'
                foreach ($case in @('created_at','path','elevation','sid')) {
                    $wrong = $hello.Clone()
                    switch ($case) {
                        'created_at' {
                            $wrong['created_at'] =
                                ([datetime]::Parse($created)).AddTicks(1).
                                ToString('o')
                        }
                        'path' { $wrong['path'] = 'C:\synthetic\wrong.exe' }
                        'elevation' { $wrong['elevated'] = -not $elevated }
                        'sid' { $wrong['sid'] = 'S-1-0-0' }
                    }
                    Assert-FieldFixture ((Get-FieldWorkerIdentityMismatch `
                        -Hello $wrong @identity) -eq $case) `
                        "production worker identity validator accepted $case drift"
                }
                $bad = @{
                    op = 'preflight'; sid = 'S-1-0-0'
                    executable = 'C:\synthetic\fragcap.exe'
                } | ConvertTo-Json -Compress
                $writer.WriteLine($bad)
                $first = Read-FieldFixturePipe $reader 5000
                Assert-FieldFixture ($first.kind -eq 'failure') `
                    'worker did not classify failed preflight'
                $writer.WriteLine($bad)
                $second = Read-FieldFixturePipe $reader 5000
                Assert-FieldFixture ($second.kind -eq 'failure' -and
                    -not $child.HasExited) `
                    'worker did not survive a preflight failure'
                $capture = @{
                    op='capture'; executable=(Get-Command pwsh).Source
                    target_id='1'; wait_seconds=1; duration_seconds=1
                    out=$null; application_log_path=$null
                    allow_retry=$true
                    installed_sha256=(Get-FileHash -LiteralPath `
                        (Get-Command pwsh).Source -Algorithm SHA256).Hash
                    installed_length=(Get-Item -LiteralPath `
                        (Get-Command pwsh).Source).Length
                }
                $wrong = $capture.Clone()
                $wrong.installed_sha256 = '00' * 32
                $writer.WriteLine(($wrong | ConvertTo-Json -Compress))
                $identityFailure = Read-FieldFixturePipe $reader 5000
                Assert-FieldFixture ($identityFailure.kind -eq 'failure' `
                    -and $identityFailure.op -eq 'capture' -and
                    $identityFailure.reason -match 'hash changed') `
                    'changed installed candidate started after preflight'
                foreach ($attempt in 1..2) {
                    $capture.allow_retry = ($attempt -eq 1)
                    $writer.WriteLine(($capture | ConvertTo-Json -Compress))
                    $started = Read-FieldFixturePipe $reader 5000
                    $terminal = $null
                    $diagnosticCount = 0
                    for ($messageIndex = 0; $messageIndex -lt 6;
                            $messageIndex++) {
                        $message = Read-FieldFixturePipe $reader 5000
                        if ($message.kind -eq 'capture_diagnostic') {
                            $diagnosticCount++
                            Assert-FieldFixture ($message.line.Length -le 512) `
                                'pre-arm diagnostic exceeded its line bound'
                            continue
                        }
                        $terminal = $message
                        break
                    }
                    Assert-FieldFixture ($started.kind -eq 'started' -and
                        $diagnosticCount -gt 0 -and
                        $terminal.kind -eq 'terminal' -and
                        $terminal.ready -eq $false -and
                        $terminal.retryable -eq ($attempt -eq 1)) `
                        'same-worker pre-arm retry contract failed'
                }
                $writer.WriteLine('{"op":"quit"}')
                Assert-FieldFixture $child.WaitForExit(5000) `
                    'hidden worker did not shut down'
                Assert-FieldFixture ($child.ExitCode -eq 0) `
                    'hidden worker exited with an error'
            } finally { $reader.Dispose(); $writer.Dispose() }
        } finally {
            if (-not $child.HasExited) {
                $child.Kill($true)
                [void]$child.WaitForExit(5000)
            }
            $child.Dispose()
            $pipe.Dispose()
        }
    }

    function Test-FieldNativeNetworkTrace {
        [CmdletBinding()]
        Param()
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        if (-not $principal.IsInRole(
            [Security.Principal.WindowsBuiltInRole]::Administrator)) {
            throw 'native ETW fixture requires an already-elevated runner'
        }
        $id = [guid]::NewGuid().ToString('N')
        $name = "fragcap-field-$id-net"
        $path = [System.IO.Path]::Combine(
            [System.IO.Path]::GetTempPath(), "$name.etl")
        $trace = $null
        try {
            $trace = Start-FieldNetworkTrace $name $path 16
            $fixture = Invoke-FieldSocketFixture
            [System.Threading.Thread]::Sleep(2000)
            [void](Stop-FieldNetworkTrace $trace)
            $readback = Read-FieldNetworkTrace $trace $fixture
            $schemas = @($readback.event_schemas | ForEach-Object {
                '{0}/v{1}/t{2}/o{3}/p{4}x{5}' -f $_.event_id,
                    $_.version, $_.task, $_.opcode, $_.properties,
                    $_.count
            }) -join ','
            Assert-FieldFixture ($readback.status -eq 'fixture_proven') `
                (("native ETW fixture: {0}; raw={1}; provider={2}; " +
                 "shape={3}; protocol={4}; missing={5}; parse_failures={6}; " +
                 "schemas={7}; omitted_schema_events={8}") -f
                 $readback.status, $readback.first_window_events,
                 $readback.provider_events, $readback.shape_events,
                 $readback.protocol_events,
                 ($readback.fixture.missing -join ','),
                 $readback.fixture.parse_failures, $schemas,
                 $readback.omitted_schema_events)
        } finally {
            if ($null -ne $trace -and $trace.active) {
                [void](Stop-FieldNetworkTrace $trace)
            }
            if ($null -ne $trace -and -not $trace.active -and
                [System.IO.File]::Exists($path)) {
                [System.IO.File]::Delete($path)
            }
        }
    }

#_______________________________________________________________________________
## Declare Variables and Arrays

    $ThisScriptPath = $MyInvocation.MyCommand.Path
    $ErrorActionPreference = 'Stop'

#_______________________________________________________________________________
## Execute Operations

    if (($Help) -or ($PSCmdlet.ParameterSetName -eq 'HelpText')) {
        Get-Help $ThisScriptPath -Detailed
        exit 0
    }
    Import-Module (Join-Path $PSScriptRoot `
        '..\InstalledFieldProcess.psm1') -Force
    Import-Module (Join-Path $PSScriptRoot `
        '..\InstalledFieldTest.psm1') -Force
    try {
        $notFragcap = Get-FieldMsiProvenance (Get-Command pwsh).Source
        Assert-FieldFixture ($notFragcap.state -eq 'unverified') `
            'unrelated executable was called MSI-installed Fragcap'
        $socket = Invoke-FieldSocketFixture
        Assert-FieldFixture $socket.passed 'local socket fixture failed'
        $selfWatch = Start-FieldExitWatch -ProcessId $PID `
            -ExpectedImage 'pwsh.exe'
        try {
            Assert-FieldFixture ($null -eq
                (Read-FieldExitWatch $selfWatch)) `
                'live exact process was marked exited'
        } finally { $selfWatch.process.Dispose() }
        $identityPath = [IO.Path]::GetTempFileName()
        $identityLease = $null
        try {
            [IO.File]::WriteAllText($identityPath, 'candidate-a')
            $expectedHash = (Get-FileHash -LiteralPath $identityPath `
                -Algorithm SHA256).Hash
            $expectedLength = (Get-Item -LiteralPath $identityPath).Length
            [IO.File]::WriteAllText($identityPath, 'candidate-b')
            $replaced = $false
            try {
                $identityLease = New-FieldExecutableLease $identityPath `
                    $expectedHash $expectedLength
            } catch {
                $replaced = $_.Exception.Message -match 'hash changed'
            }
            Assert-FieldFixture ($replaced -and $null -eq $identityLease) `
                'replacement between preflight and launch was accepted'
            [IO.File]::WriteAllText($identityPath, 'candidate-a')
            $identityLease = New-FieldExecutableLease $identityPath `
                $expectedHash $expectedLength
            Assert-FieldExecutableLease $identityLease
            $writeBlocked = $false
            try { [IO.File]::WriteAllText($identityPath, 'candidate-b') }
            catch [IO.IOException] { $writeBlocked = $true }
            Assert-FieldFixture $writeBlocked `
                'installed executable lease allowed an in-place update'
            Assert-FieldExecutableLease $identityLease
        } finally {
            if ($null -ne $identityLease) {
                $identityLease.stream.Dispose()
            }
            [IO.File]::Delete($identityPath)
        }
        $probeInfo = [System.Diagnostics.ProcessStartInfo]::new(
            (Get-Command pwsh).Source)
        $probeInfo.UseShellExecute = $false
        $probeInfo.CreateNoWindow = $true
        $probeInfo.WindowStyle =
            [System.Diagnostics.ProcessWindowStyle]::Hidden
        $probeInfo.RedirectStandardOutput = $true
        $probeInfo.RedirectStandardError = $true
        foreach ($arg in @('-NoProfile','-NonInteractive','-Command',
                'exit 0')) {
            [void]$probeInfo.ArgumentList.Add($arg)
        }
        $probeProcess = [System.Diagnostics.Process]::new()
        $probeProcess.StartInfo = $probeInfo
        $probeLease = New-FieldExecutableLease $probeInfo.FileName `
            (Get-FileHash -LiteralPath $probeInfo.FileName `
                -Algorithm SHA256).Hash `
            (Get-Item -LiteralPath $probeInfo.FileName).Length
        try {
            Assert-FieldFixture $probeProcess.Start() `
                'read-only process-exit fixture did not start'
            Assert-FieldExecutableLease $probeLease
            [void]$probeProcess.WaitForExit(5000)
            Assert-FieldFixture (-not (Test-FieldLiveCapture `
                -ProcessId $probeProcess.Id `
                -CreatedAt $probeProcess.StartTime.ToUniversalTime().ToString('o') `
                -Path $probeProcess.StartInfo.FileName)) `
                'exited child passed controller READY recheck'
            $exitWatch = [pscustomobject]@{
                process = $probeProcess
                observed_exit_at = $null
            }
            Assert-FieldFixture ($null -ne
                (Read-FieldExitWatch $exitWatch)) `
                'read-only process-exit poll missed exact child'
        } finally {
            if (-not $probeProcess.HasExited) {
                $probeProcess.Kill($true)
                [void]$probeProcess.WaitForExit(5000)
            }
            $probeLease.stream.Dispose()
            $probeProcess.Dispose()
        }
        $selfProcess = [System.Diagnostics.Process]::GetCurrentProcess()
        try {
            $selfBorn = $selfProcess.StartTime.ToUniversalTime().ToString('o')
            $selfPath = Get-FieldProcessImagePath $selfProcess.Id
            Assert-FieldFixture ([System.IO.Path]::GetFullPath($selfPath).Equals(
                [System.IO.Path]::GetFullPath((Get-Command pwsh).Source),
                [System.StringComparison]::OrdinalIgnoreCase)) `
                'query-limited process path differs from current executable'
            Assert-FieldFixture (Test-FieldLiveCapture `
                -ProcessId $selfProcess.Id -CreatedAt $selfBorn `
                -Path $selfPath) `
                'live exact process failed controller READY recheck'
            Assert-FieldFixture (-not (Test-FieldLiveCapture `
                -ProcessId $selfProcess.Id -CreatedAt $selfBorn `
                -Path 'C:\unrelated.exe')) `
                'different executable passed controller READY recheck'
        } finally { $selfProcess.Dispose() }
        $socketStart = [datetimeoffset]::Parse($socket.started_at,
            [Globalization.CultureInfo]::InvariantCulture)
        Assert-FieldFixture ($socketStart -le [datetimeoffset]::UtcNow -and
            $socketStart -ge [datetimeoffset]::UtcNow.AddMinutes(-5)) `
            'socket fixture did not retain its start time for ETL readback'
        $records = @(
            @{
                protocol = 'tcp'; pid = 77
                local_port_bytes = [byte[]]@(0xC3,0x51)
                remote_port_bytes = [byte[]]@(0x01,0xBB)
            },
            @{
                protocol = 'udp'; pid = 77
                local_port_bytes = [byte[]]@(0xD4,0x31)
                remote_port_bytes = [byte[]]@(0x01,0xBB)
            }
        )
        $etw = Test-FieldEtwFixture $records 77
        Assert-FieldFixture ($etw.passed -and
            $etw.tcp.local_port -eq 50001 -and
            $etw.udp.local_port -eq 54321 -and
            $etw.tcp.remote_port -eq 443) `
            'TCP/UDP ETW port byte order was swapped'
        $missing = Test-FieldEtwFixture @($records[0]) 77
        Assert-FieldFixture (-not $missing.passed -and
            $missing.missing -contains 'udp' -and
            $missing.parse_failures -eq 0) `
            'missing event was confused with parse failure'
        $empty = Test-FieldEtwFixture @() 77
        Assert-FieldFixture (-not $empty.passed -and
            $empty.missing.Count -eq 2 -and
            $empty.parse_failures -eq 0) `
            'empty ETW fixture was rejected or misclassified'
        $malformed = Test-FieldEtwFixture @(
            @{protocol='tcp';pid=77;local_port_bytes=[byte[]]@(1);
              remote_port_bytes=[byte[]]@(1,2)}) 77
        Assert-FieldFixture (-not $malformed.passed -and
            $malformed.parse_failures -eq 1) `
            'invalid ETW port was not a parse failure'
        $other = Test-FieldEtwFixture $records 78
        Assert-FieldFixture (-not $other.passed -and
            $other.parse_failures -eq 0) `
            'other PID events entered exact-PID fixture'
        $observed = @(
            @{protocol='tcp';pid=77;sport=0x51C3;dport=0xBB01},
            @{protocol='udp';pid=77;sport=0x31D4;dport=0xBB01}
        )
        $realShape = Test-FieldEtwObservedEvents $observed 77 `
            50001 443 54321 443
        Assert-FieldFixture ($realShape.passed -and
            $realShape.tcp_port_form -eq 'network_order' -and
            $realShape.udp_port_form -eq 'network_order') `
            'observed ETW ports were not converted from network order'
        $observedMissing = Test-FieldEtwObservedEvents `
            @($observed[0]) 77 50001 443 54321 443
        Assert-FieldFixture (-not $observedMissing.passed -and
            $observedMissing.missing -contains 'udp') `
            'observed ETW missing UDP was accepted'
        $observedEmpty = Test-FieldEtwObservedEvents @() 77 `
            50001 443 54321 443
        Assert-FieldFixture (-not $observedEmpty.passed -and
            $observedEmpty.missing.Count -eq 2 -and
            $observedEmpty.parse_failures -eq 0) `
            'empty observed ETW window was rejected or misclassified'
        $observedBad = Test-FieldEtwObservedEvents @(
            @{protocol='tcp';pid=77;sport='bad';dport=443}) `
            77 50001 443 54321 443
        Assert-FieldFixture ($observedBad.parse_failures -eq 1) `
            'observed ETW parse failure was hidden'

        $provider = 'Microsoft-Windows-Kernel-Network'
        $tcpProperties = @(foreach ($value in @(77,1,0,0,443,50001)) {
            [pscustomobject]@{ Value = $value }
        })
        $udpProperties = @(foreach ($value in @(77,1,0,0,443,54321)) {
            [pscustomobject]@{ Value = $value }
        })
        $tcpRecord = [pscustomobject]@{
            ProviderName = $provider; Id = 10
            TaskDisplayName = $null; OpcodeDisplayName = $null
            Properties = $tcpProperties
        }
        $udpRecord = [pscustomobject]@{
            ProviderName = $provider; Id = 42
            TaskDisplayName = $null; OpcodeDisplayName = $null
            Properties = $udpProperties
        }
        $decodedRecords = @(
            (ConvertFrom-FieldEtwObservedRecord $tcpRecord $provider),
            (ConvertFrom-FieldEtwObservedRecord $udpRecord $provider)
        )
        $idBased = Test-FieldEtwObservedEvents $decodedRecords 77 `
            50001 443 54321 443
        Assert-FieldFixture ($idBased.passed -and
            $decodedRecords[0].protocol -eq 'tcp' -and
            $decodedRecords[1].protocol -eq 'udp') `
            'provider event IDs with empty display metadata lost TCP/UDP'
        foreach ($id in @(10,11,26,27)) {
            $tcpRecord.Id = $id
            Assert-FieldFixture ((ConvertFrom-FieldEtwObservedRecord `
                $tcpRecord $provider).protocol -eq 'tcp') `
                "TCP send/receive event ID $id was not recognized"
        }
        foreach ($id in @(42,43,58,59)) {
            $udpRecord.Id = $id
            Assert-FieldFixture ((ConvertFrom-FieldEtwObservedRecord `
                $udpRecord $provider).protocol -eq 'udp') `
                "UDP send/receive event ID $id was not recognized"
        }
        $tcpRecord.TaskDisplayName = 'TCP'
        $tcpRecord.OpcodeDisplayName = 'UDP'
        foreach ($id in @(12,49,999)) {
            $tcpRecord.Id = $id
            Assert-FieldFixture ($null -eq
                (ConvertFrom-FieldEtwObservedRecord $tcpRecord $provider)) `
                "non-payload ID $id was classified from misleading metadata"
        }
        $tcpRecord.Id = 10
        $tcpRecord.ProviderName = 'unrelated-provider'
        Assert-FieldFixture ($null -eq
            (ConvertFrom-FieldEtwObservedRecord $tcpRecord $provider)) `
            'unrelated provider was classified from a matching event ID'
        $tcpRecord.ProviderName = $provider
        $tcpRecord.Properties = @($tcpProperties[0..4])
        Assert-FieldFixture ($null -eq
            (ConvertFrom-FieldEtwObservedRecord $tcpRecord $provider)) `
            'short event shape was classified without both ports'

        $delayed = ConvertFrom-FieldApplicationLogLine `
            '2026-12-06T10:00:00Z event completed' `
            ([datetimeoffset]'2026-12-06T10:00:12Z')
        Assert-FieldFixture ($delayed.timestamp_status -eq 'parsed' -and
            $delayed.delivery_delay_ms -eq 12000) `
            'application log source time was conflated with receipt'
        $unknown = ConvertFrom-FieldApplicationLogLine `
            'event without timestamp' ([datetimeoffset]::UtcNow)
        Assert-FieldFixture ($unknown.timestamp_status -eq 'unknown' -and
            $null -eq $unknown.source_at) `
            'unknown application timestamp was invented'
        $noZone = ConvertFrom-FieldApplicationLogLine `
            '{"ts":"2026-12-06T10:00:00","event":"done"}' `
            ([datetimeoffset]::UtcNow)
        Assert-FieldFixture ($noZone.timestamp_status -eq 'unknown') `
            'timezone-less JSON timestamp was called unambiguous'
        $jsonTime = ConvertFrom-FieldApplicationLogLine `
            '{"ts":"2026-12-06T10:00:00Z","event":"done"}' `
            ([datetimeoffset]'2026-12-06T10:00:12Z')
        Assert-FieldFixture ($jsonTime.timestamp_status -eq 'parsed' -and
            $jsonTime.delivery_delay_ms -eq 12000) `
            'valid JSON source timestamp was lost to date coercion'
        $logPath = [System.IO.Path]::GetTempFileName()
        $rotatedPath = "$logPath.old"
        $tail = $null
        try {
            [System.IO.File]::WriteAllText($logPath, "old line`n")
            $tail = New-FieldApplicationTail $logPath
            Assert-FieldFixture (@(Read-FieldApplicationTail $tail).Count `
                -eq 0) 'existing application log history was replayed'
            [System.IO.File]::AppendAllText($logPath,
                "2026-12-06T10:00:00Z delayed`n")
            $rows = @(Read-FieldApplicationTail $tail)
            Assert-FieldFixture ($rows.Count -eq 1 -and
                $rows[0].timestamp_status -eq 'parsed' -and
                $rows[0].delivery_delay_ms -gt 1000) `
                'live application log tail lost delayed source time'
            [System.IO.File]::AppendAllText($logPath,
                (('2026-12-06T10:00:00Z later' + "`n") * 512))
            while ($tail.stream.Position -lt $tail.stream.Length) {
                [void](Read-FieldApplicationTail $tail)
            }
            Assert-FieldFixture ($tail.seen_lines -eq 513 -and
                $tail.last.Count -eq 256 -and
                $tail.omitted_lines -eq 1) `
                'bounded application log did not retain first and late phases'
            [System.IO.File]::Move($logPath, $rotatedPath)
            [System.IO.File]::WriteAllText($logPath,
                "2026-12-06T10:01:00Z replacement`n")
            [void](Read-FieldApplicationTail $tail)
            Assert-FieldFixture ($tail.last.Count -eq 256 -and
                $tail.last[$tail.last.Count - 1].source_at -eq
                    '2026-12-06T10:01:00.0000000+00:00' -and
                $tail.omitted_lines -ge 2) `
                'application log rotation silently lost new source lines'
        } finally {
            if ($null -ne $tail -and $null -ne $tail.stream) {
                $tail.stream.Dispose()
            }
            [System.IO.File]::Delete($logPath)
            [System.IO.File]::Delete($rotatedPath)
        }

        $result = New-FieldResult 'C:\synthetic\fragcap.exe' '77' 10 20
        $result.fixture = 'passed'
        $result.startup = 'passed'
        Assert-FieldFixture (-not (Test-FieldReady $result $true)) `
            'created process was mistaken for READY'
        $armed = ConvertFrom-FieldEvent `
            '{"ts":"2026-12-06T10:00:00Z","event":"session.armed"}' `
            ([datetimeoffset]'2026-12-06T10:00:12Z')
        Add-FieldEvent $result $armed
        Assert-FieldFixture ($armed.delivery_delay_ms -eq 12000) `
            'source and receipt times were conflated'
        Assert-FieldFixture (Test-FieldReady $result $true) `
            'live armed child was not READY'
        Assert-FieldFixture (-not (Test-FieldReady $result $false)) `
            'stale arm from exited child was READY'
        Add-FieldEvent $result (ConvertFrom-FieldEvent `
            '{"event":"stage.matched","role":"launcher","pid":76}')
        Assert-FieldFixture (-not $result.acquired) `
            'launcher-only match was mistaken for final client'
        Add-FieldEvent $result (ConvertFrom-FieldEvent `
            '{"event":"stage.matched","role":"client","pid":77}')
        Add-FieldEvent $result (ConvertFrom-FieldEvent `
            '{"event":"session.complete","stop_reason":"duration-reached","packets":3,"attributed":1,"dropped":0,"watching_discarded":0,"discarded_out_of_window":0,"scope_discarded":2,"scope_unresolved_discarded":0,"direction_discarded":0,"direction_unknown_discarded":0}')
        $result.cleanup = 'passed'
        $result.exit_code = 0
        $result.capture_attempts = 1
        $result.worker_exited = $true
        $result.capture_child_exited = $true
        $fieldSummary = Get-FieldSummary $result
        Assert-FieldFixture ($fieldSummary.event -eq 'field.summary' -and
            $fieldSummary.armed -and $fieldSummary.acquired -and
            $fieldSummary.stop_reason -eq 'duration-reached' -and
            $fieldSummary.zero_sink -and
            $fieldSummary.owned_residue -eq 'none' -and
            $fieldSummary.artifact -eq 'unavailable' -and
            $fieldSummary.verdict -eq 'partial' -and
            $fieldSummary.capture_exit_code -eq 0 -and
            $fieldSummary.capture_attempts -eq 1 -and
            -not $fieldSummary.Contains('target_id') -and
            -not $fieldSummary.Contains('executable')) `
            'bounded field summary did not preserve its public contract'
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'partial') `
            'zero sink was mistaken for packet readback'

        $owner = @{
            name='fragcap-fixture';nonce='abc';pid=77
            created_at='2026-12-06T10:00:00Z';path='C:\fixture.exe'
        }
        Assert-FieldFixture ((Test-FieldTraceOwner $owner $owner $false) `
            -eq 'owned_orphan') 'exact orphan trace was missed'
        $unrelated = $owner.Clone()
        $unrelated.nonce = 'other'
        Assert-FieldFixture ((Test-FieldTraceOwner $owner $unrelated $false) `
            -eq 'unrelated') 'unrelated trace would be stopped'
        $uncertain = $owner.Clone()
        [void]$uncertain.Remove('created_at')
        Assert-FieldFixture ((Test-FieldTraceOwner $owner $uncertain $false) `
            -eq 'uncertain') 'uncertain trace was promoted'

        $header = [Convert]::FromHexString(
            '0A0D0D0A1C0000004D3C2B1A01000000FFFFFFFFFFFFFFFF1C000000')
        $headerOnly = Test-FieldPcapngBytes $header
        Assert-FieldFixture ($headerOnly.status -eq 'header_only') `
            'header-only pcapng was accepted'
        $packetBlock = [Convert]::FromHexString(
            '06000000240000000000000000000000000000000400000004000000' +
            '0102030424000000')
        $interfaceBlock = [Convert]::FromHexString(
            '010000001400000001000000FFFF000014000000')
        $withPacket = Test-FieldPcapngBytes `
            ($header + $interfaceBlock + $packetBlock)
        Assert-FieldFixture ($withPacket.status -eq 'packets' -and
            $withPacket.packets -eq 1) 'packet readback failed'
        $temporary = [System.IO.Path]::GetTempFileName()
        try {
            [System.IO.File]::WriteAllBytes($temporary, $header)
            $fileHead = Test-FieldPcapngFile $temporary
            Assert-FieldFixture ($fileHead.status -eq 'header_only') `
                'header-only native file was accepted'
            [System.IO.File]::WriteAllBytes($temporary,
                ($header + $interfaceBlock + $packetBlock))
            $filePacket = Test-FieldPcapngFile $temporary
            Assert-FieldFixture ($filePacket.status -eq 'packets' -and
                $filePacket.packets -eq 1) `
                'native file packet readback failed'
        } finally {
            [System.IO.File]::Delete($temporary)
            Assert-FieldFixture (-not [System.IO.File]::Exists($temporary)) `
                'owned fixture file cleanup failed'
        }
        $result.zero_sink = $false
        $result.artifact = $withPacket.status
        $result.artifact_packets = 1
        $result.exit_code = 0
        $result.trace_requested = $true
        $result.trace_status = 'fixture_proven'
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'partial') `
            '12-second event lag was called complete'
        $result.timing_delay_ms = 0
        $result.zero_sink = $true
        Assert-FieldFixture ((Get-FieldLifecycleGrade $result) -eq
            'complete' -and
            (Get-FieldPacketGrade $result) -eq 'unavailable' -and
            (Get-FieldVerdict $result) -eq 'partial') `
            'healthy zero-sink lifecycle was erased by packet readback limit'
        $result.zero_sink = $false
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'complete') `
            'complete synthetic readback was not classified'
        $result.trace_requested = $false
        $result.trace_status = 'not_run'
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'complete') `
            'optional ETW trace was made mandatory'
        $result.trace_requested = $true
        $result.trace_status = 'fixture_proven'
        $result.application_log_requested = $true
        $result.application_log_omitted = 1
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'partial') `
            'truncated requested application log was called complete'
        $result.application_log_omitted = 0
        $result.loss = 1
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'partial') `
            'observed capture loss was promoted to complete'
        $result.loss = 0
        $result.artifact_packets = 2
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'partial') `
            'pcapng packet count mismatch was promoted to complete'
        $result.artifact_packets = 1
        $result.exit_code = 3
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'incomplete') `
            'failed installed CLI was promoted to success'
        $result.exit_code = 0
        $result.cleanup = 'uncertain'
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'incomplete') `
            'cleanup failure was promoted to success'
        $result.cleanup = 'passed'
        $result.event_overflow = $true
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'partial') `
            'event cap was promoted to success'
        $result.event_overflow = $false
        $result.runner_error = $true
        Assert-FieldFixture ((Get-FieldVerdict $result) -eq 'incomplete' -and
            (Get-FieldSummary $result).verdict -eq 'incomplete' -and
            $result.cleanup -eq 'passed') `
            'a caught runner failure was overwritten by healthy evidence'
        $result.runner_error = $false
        Reset-FieldAttempt $result
        Assert-FieldFixture (-not $result.armed -and
            -not $result.acquired -and -not $result.complete_event -and
            $null -eq $result.stop_reason -and
            $null -eq $result.packets -and
            $result.phases.Count -eq 0) `
            'pre-arm retry retained stale attempt evidence'

        Test-FieldRunnerLogBinding
        Test-FieldRunnerEarlyFailureSummary
        Test-FieldHiddenReadBound
        Test-FieldWorkerPipe
        if ($NativeEtw) { Test-FieldNativeNetworkTrace }
        Write-Host 'OK: installed field-test no-game fixtures passed'
        exit 0
    } catch {
        Write-Error "field-test fixture failed: $($_.Exception.Message); $($_.ScriptStackTrace)"
        exit 1
    }

#_______________________________________________________________________________
## End of script
