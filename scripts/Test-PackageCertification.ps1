# SPDX-License-Identifier: Apache-2.0
<#
.SYNOPSIS
    Certify final fragcap Windows release packages and installer lifecycle behavior.

.DESCRIPTION
    Validates the final portable ZIP, MSI, standalone catalog, and checksum sidecars against the versioned repository contract. It safely inspects archive entries, verifies exact shared bytes, checks PE machine and imports with dumpbin, measures Authenticode state, and runs the packaged native controlled smoke under a constrained environment.

    The script then exercises clean install, repair, exact-byte reinstall, upgrade from the digest-pinned predecessor, downgrade refusal, and uninstall. Windows Installer children are hidden, non-interactive, time-bounded, and locally logged. Runner-specific MSI logs and scratch files are always removed and are never included in the public report.

    This script changes machine installer state, the system PATH through the MSI, and potentially one exact Windows Defender exclusion. Every hard-to-reverse action is guarded by ShouldProcess. Automation must pass -Confirm:$false; -WhatIf previews actions but cannot produce a successful certification report.

.PARAMETER ArtifactDirectory
    Directory containing exactly the candidate ZIP, MSI, catalog.db, and their three .sha256 sidecars. Alias: a

.PARAMETER PredecessorPath
    Path to the separately acquired digest-pinned v0.8.0 MSI used for upgrade and downgrade-refusal cases. Alias: p

.PARAMETER ReportPath
    Destination for the bounded public-safe JSON certification report. Alias: r

.PARAMETER ContractPath
    Package contract path. Defaults to integration/windows-package-contract-v1.json. Alias: c

.PARAMETER DumpbinPath
    Optional explicit dumpbin.exe path. When omitted, Visual Studio Installer discovery is used. Alias: d

.PARAMETER RequireInstallationCa
    Qualify S185 installation CA behavior for newly built candidates. Historical published-package replay omits this switch and retains its original contract.

.PARAMETER PluginSmokePython
    Exact Python 3.12+ executable for the generic installed-MSI plugin CLI smoke. Required with RequireInstallationCa. The disposable protocol peer is a test fixture, not the separately maintained shared host.

.PARAMETER Quiet
    Suppress informational, success, and debug output while preserving warnings and errors. Alias: q

.PARAMETER Silent
    Suppress all logging except genuine errors.

.PARAMETER Help
    Print detailed help. Alias: h

.EXAMPLE
    pwsh -NoLogo -NoProfile -NonInteractive -File scripts/Test-PackageCertification.ps1 -ArtifactDirectory dist -PredecessorPath target/package-certification/fragcap-0.8.0-x86_64.msi -ReportPath dist/certification-report.json -Confirm:$false
    Runs the complete certification against the final candidate artifacts.

.EXAMPLE
    pwsh -NoLogo -NoProfile -File scripts/Test-PackageCertification.ps1 -ArtifactDirectory dist -PredecessorPath predecessor.msi -ReportPath report.json -WhatIf
    Previews installer and cleanup actions. The preview intentionally does not produce a passing report.

.OUTPUTS
    Writes operator progress to the host and one bounded JSON report to ReportPath on success.

.NOTES
    Requires PowerShell 7, administrator rights for per-machine MSI operations, Windows Installer, and Visual Studio dumpbin.exe. Exit 0 means complete certification, exit 1 means an assertion failed, and exit 2 means a prerequisite prevented execution.
#>
[CmdletBinding(SupportsShouldProcess=$true,ConfirmImpact='High',DefaultParameterSetName='Default')]
Param(
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias("a")]
    [string]$ArtifactDirectory,

    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias("p")]
    [string]$PredecessorPath,

    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias("r")]
    [string]$ReportPath,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias("c")]
    [string]$ContractPath = 'integration/windows-package-contract-v1.json',

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias("d")]
    [string]$DumpbinPath = '',

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Switch]$RequireInstallationCa,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [string]$PluginSmokePython = '',

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias("q")]
    [Switch]$Quiet,

    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Switch]$Silent,

    [Parameter(Mandatory=$true,ParameterSetName='HelpText')]
    [Alias("h")]
    [Switch]$Help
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
        $tag = if ($Source) { "[$Source] " } else { '' }
        $label = $Level.ToUpper().PadRight(7)
        $color = switch ($Level) {
            'Info' { 'Gray' }
            'Success' { 'Green' }
            'Warn' { 'Yellow' }
            'Error' { 'Red' }
            'Debug' { 'DarkGray' }
        }
        Write-Host ("{0} {1}{2} {3}" -f $stamp, $tag, $label, $Message) -ForegroundColor $color
    }

    function Resolve-FullLiteralPath {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$Value
        )
        return (Resolve-Path -LiteralPath $Value -ErrorAction Stop).Path
    }

    function Get-Sha256 {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$Path
        )
        return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    }

    function Test-IsLoopbackAddress {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$Address
        )
        $parsed = $null
        if (-not [System.Net.IPAddress]::TryParse($Address, [ref]$parsed)) { return $false }
        return [System.Net.IPAddress]::IsLoopback($parsed) -or $parsed.Equals([System.Net.IPAddress]::Any) -or $parsed.Equals([System.Net.IPAddress]::IPv6Any)
    }

    function Test-IsExactLoopbackAddress {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$Address
        )
        $parsed = $null
        return [System.Net.IPAddress]::TryParse($Address, [ref]$parsed) -and [System.Net.IPAddress]::IsLoopback($parsed)
    }

    function Get-OwnedProcessSnapshot {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)][object[]]$Snapshot,
            [Parameter(Mandatory=$true)][uint32]$RootProcessId,
            [Parameter(Mandatory=$true)][datetime]$RootStartedUtc
        )
        $startedByPid = [System.Collections.Generic.Dictionary[uint32,datetime]]::new()
        $startedByPid.Add($RootProcessId, $RootStartedUtc.ToUniversalTime())
        $descendants = [System.Collections.Generic.List[object]]::new()
        do {
            $added = $false
            foreach ($candidate in $Snapshot) {
                $parentStarted = [datetime]::MinValue
                if (-not $startedByPid.TryGetValue([uint32]$candidate.ParentProcessId,
                        [ref]$parentStarted)) { continue }
                $candidateId = [uint32]$candidate.ProcessId
                if ($startedByPid.ContainsKey($candidateId)) { continue }
                if ($null -eq $candidate.CreationDate) {
                    throw "process.generation-unavailable pid=$candidateId"
                }
                try { $candidateStarted = ([datetime]$candidate.CreationDate).ToUniversalTime() }
                catch { throw "process.generation-unavailable pid=$candidateId" }
                if ($candidateStarted -lt $parentStarted) {
                    # A process left by an earlier holder of the reused parent
                    # PID cannot be a child of this exact process generation.
                    continue
                }
                $startedByPid.Add($candidateId, $candidateStarted)
                $descendants.Add($candidate)
                $added = $true
            }
        } while ($added)
        return [pscustomobject]@{
            process_ids = $startedByPid
            descendants = @($descendants.ToArray())
        }
    }

    function Stop-FailedObservationProcess {
        [CmdletBinding()]
        Param([Parameter(Mandatory=$true)][System.Diagnostics.Process]$Process)
        $exited = $false
        try {
            try {
                if (-not $Process.HasExited) { $Process.Kill($true) }
            } catch {
                # The process may have exited between HasExited and Kill.
            }
            try { $exited = $Process.WaitForExit(5000) } catch { }
        } finally {
            $Process.Dispose()
        }
        if (-not $exited) { throw 'process.generation-unavailable cleanup-unverified' }
    }

    function Invoke-HiddenProcess {
        [CmdletBinding(DefaultParameterSetName='Tokens')]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$FilePath,

            [Parameter(Mandatory=$true,ParameterSetName='Tokens')]
            [string[]]$ArgumentList,

            [Parameter(Mandatory=$true,ParameterSetName='Raw')]
            [string]$RawArgumentLine,

            [Parameter(Mandatory=$true)]
            [ValidateRange(1, 600)]
            [int]$TimeoutSeconds,

            [Parameter(Mandatory=$false)]
            [hashtable]$Environment = @{},

            [Parameter(Mandatory=$false)]
            [string]$ObservedExecutablePath,

            [Parameter(Mandatory=$false)]
            [switch]$AuthorizeDeepCapturePlan
        )
        $start = [System.Diagnostics.ProcessStartInfo]::new()
        $start.FileName = $FilePath
        $start.UseShellExecute = $false
        $start.CreateNoWindow = $true
        $start.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
        $start.RedirectStandardOutput = $true
        $start.RedirectStandardError = $true
        $start.RedirectStandardInput = [bool]$AuthorizeDeepCapturePlan
        if ($PSCmdlet.ParameterSetName -eq 'Raw') {
            $start.Arguments = $RawArgumentLine
        } else {
            foreach ($argument in $ArgumentList) {
                [void]$start.ArgumentList.Add($argument)
            }
        }
        foreach ($name in $Environment.Keys) {
            if ($null -eq $Environment[$name]) { [void]$start.Environment.Remove($name) } else { $start.Environment[$name] = [string]$Environment[$name] }
        }
        $process = [System.Diagnostics.Process]::new()
        $process.StartInfo = $start
        $watch = [System.Diagnostics.Stopwatch]::StartNew()
        if (-not $process.Start()) { throw "could not start process" }
        $rootStartedUtc = $null
        if (-not [string]::IsNullOrEmpty($ObservedExecutablePath)) {
            try { $rootStartedUtc = $process.StartTime.ToUniversalTime() }
            catch {
                Stop-FailedObservationProcess -Process $process
                throw 'process.generation-unavailable root-start'
            }
        }
        $stdoutTask = $process.StandardOutput.ReadToEndAsync()
        $waitTask = $process.WaitForExitAsync()
        $stderrPrefix = [System.Collections.Generic.List[string]]::new()
        if ($AuthorizeDeepCapturePlan) {
            $planId = $null
            do {
                $lineTask = $process.StandardError.ReadLineAsync()
                while (-not $lineTask.IsCompleted) {
                    if ($watch.Elapsed.TotalSeconds -ge $TimeoutSeconds) {
                        try { $process.Kill($true) } catch { Write-ShruggieLog "Timed-out child could not be killed cleanly: $($_.Exception.Message)" -Level Warn -Source Child }
                        throw "process did not emit an authorization plan within $TimeoutSeconds seconds"
                    }
                    [System.Threading.Thread]::Sleep(10)
                }
                $line = $lineTask.GetAwaiter().GetResult()
                if ($null -eq $line) {
                    $diagnostics = if ($stderrPrefix.Count -gt 0) { $stderrPrefix -join "`n" } else { '<none>' }
                    throw "process closed diagnostics before emitting an authorization plan; preceding diagnostics: $diagnostics"
                }
                $stderrPrefix.Add($line)
                if ($stderrPrefix.Count -gt 16 -or ($stderrPrefix -join "`n").Length -gt 262144) { throw 'authorization preamble exceeded its bound' }
                try { $event = $line | ConvertFrom-Json -Depth 32 } catch { $event = $null }
                if ($null -ne $event -and $event.event -ceq 'deep_capture.authorization_plan') { $planId = [string]$event.plan_id }
            } while ([string]::IsNullOrEmpty($planId))
            if ($planId -cnotmatch '^plan-v1:[0-9a-f]{64}$') { throw 'authorization plan emitted an invalid identifier' }
            $process.StandardInput.Write("$planId`n")
            $process.StandardInput.Flush()
            $process.StandardInput.Close()
        }
        $stderrTask = $process.StandardError.ReadToEndAsync()
        $observedPaths = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
        $unexpectedProcessDetails = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
        $observedAddresses = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
        $observationSamples = 0
        if (-not [string]::IsNullOrEmpty($ObservedExecutablePath)) {
            $expectedPath = [System.IO.Path]::GetFullPath($ObservedExecutablePath)
            $systemConsolePath = [System.IO.Path]::GetFullPath((Join-Path ([System.Environment]::SystemDirectory) 'conhost.exe'))
            [void]$observedPaths.Add([System.IO.Path]::GetFullPath($FilePath))
        }
        do {
            if ($watch.Elapsed.TotalSeconds -ge $TimeoutSeconds) {
                try { $process.Kill($true) } catch { Write-ShruggieLog "Timed-out child could not be killed cleanly: $($_.Exception.Message)" -Level Warn -Source Child }
                throw "process exceeded $TimeoutSeconds seconds"
            }
            if (-not [string]::IsNullOrEmpty($ObservedExecutablePath)) {
                try {
                    $snapshot = @(Get-CimInstance -ClassName Win32_Process -Property ProcessId,ParentProcessId,ExecutablePath,CreationDate -ErrorAction Stop)
                    $owned = Get-OwnedProcessSnapshot -Snapshot $snapshot -RootProcessId ([uint32]$process.Id) -RootStartedUtc $rootStartedUtc
                } catch {
                    $observationFailure = $_.Exception.Message
                    Stop-FailedObservationProcess -Process $process
                    throw $observationFailure
                }
                foreach ($candidate in $owned.descendants) {
                    if (-not [string]::IsNullOrEmpty($candidate.ExecutablePath)) {
                        $fullPath = [System.IO.Path]::GetFullPath($candidate.ExecutablePath)
                        [void]$observedPaths.Add($fullPath)
                        if ($fullPath -ine $expectedPath -and $fullPath -ine $systemConsolePath) {
                            $name = [regex]::Replace([System.IO.Path]::GetFileName($fullPath), '[^A-Za-z0-9._-]', '_')
                            if ($name.Length -gt 64) { $name = $name.Substring(0,64) }
                            $started = ([datetime]$candidate.CreationDate).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ss.fffZ')
                            if ($unexpectedProcessDetails.Count -lt 8) {
                                [void]$unexpectedProcessDetails.Add("$name pid=$($candidate.ProcessId) parent=$($candidate.ParentProcessId) started=$started")
                            }
                        }
                    }
                }
                foreach ($connection in @(Get-NetTCPConnection -ErrorAction Stop | Where-Object { $owned.process_ids.ContainsKey([uint32]$_.OwningProcess) })) {
                    [void]$observedAddresses.Add([string]$connection.LocalAddress)
                    [void]$observedAddresses.Add([string]$connection.RemoteAddress)
                }
                foreach ($endpoint in @(Get-NetUDPEndpoint -ErrorAction Stop | Where-Object { $owned.process_ids.ContainsKey([uint32]$_.OwningProcess) })) { [void]$observedAddresses.Add([string]$endpoint.LocalAddress) }
                $observationSamples++
            }
            if (-not $waitTask.IsCompleted) { [System.Threading.Thread]::Sleep(100) }
        } while (-not $waitTask.IsCompleted)
        [void]$waitTask.GetAwaiter().GetResult()
        $process.WaitForExit()
        $watch.Stop()
        # A descendant may hold inherited stdout/stderr open after this exact
        # process exits. Keep the package-certification bound finite.
        $drainWatch = [System.Diagnostics.Stopwatch]::StartNew()
        if (-not $stdoutTask.Wait(5000)) {
            $process.Dispose()
            throw 'child stdout did not close within its finite bound'
        }
        $drainMs = [Math]::Max(1, [int](
            5000 - $drainWatch.ElapsedMilliseconds))
        if (-not $stderrTask.Wait($drainMs)) {
            $process.Dispose()
            throw 'child stderr did not close within its finite bound'
        }
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderrRemainder = $stderrTask.GetAwaiter().GetResult()
        $stderr = if ($stderrPrefix.Count -gt 0) { "$($stderrPrefix -join "`n")`n$stderrRemainder" } else { $stderrRemainder }
        if ($stdout.Length -gt 262144 -or $stderr.Length -gt 262144) { throw 'child output exceeded 256 KiB' }
        $exitCode = [int]$process.ExitCode
        $process.Dispose()
        $observation = $null
        if (-not [string]::IsNullOrEmpty($ObservedExecutablePath)) {
            $systemPaths = @($observedPaths | Where-Object { $_ -ieq $systemConsolePath })
            $unexpectedPaths = @($observedPaths | Where-Object { $_ -ine $expectedPath -and $_ -ine $systemConsolePath })
            $nonLoopbackAddresses = @($observedAddresses | Where-Object { -not (Test-IsLoopbackAddress -Address $_) })
            $loopbackAddresses = @($observedAddresses | Where-Object { Test-IsExactLoopbackAddress -Address $_ })
            $observation = [pscustomobject]@{ samples = $observationSamples; process_paths = @($observedPaths | Sort-Object); system_process_paths = $systemPaths; unexpected_process_paths = $unexpectedPaths; unexpected_process_details = @($unexpectedProcessDetails | Sort-Object); observed_addresses = @($observedAddresses | Sort-Object); non_loopback_addresses = $nonLoopbackAddresses; loopback_observed = $loopbackAddresses.Count -gt 0; complete = $observationSamples -gt 0 }
        }
        return [pscustomobject]@{ ExitCode = $exitCode; Stdout = $stdout; Stderr = $stderr; ElapsedSeconds = [math]::Ceiling($watch.Elapsed.TotalSeconds); Observation = $observation }
    }

    function ConvertTo-MsiRawArgumentLine {
        [CmdletBinding()]
        Param([Parameter(Mandatory=$true)][string[]]$Arguments)
        $rendered = [System.Collections.Generic.List[string]]::new()
        foreach ($argument in $Arguments) {
            if ($argument.Contains('"') -or
                $argument -match '[\x00-\x1F\x7F]') {
                throw 'Windows Installer argument contains a quote or control character'
            }
            if ($argument -cmatch '^([A-Z_][A-Z0-9_]*)=(.*)$') {
                $name = $Matches[1]
                $value = $Matches[2]
                if ($name -ceq 'INSTALLDIR') {
                    if (-not [IO.Path]::IsPathFullyQualified($value)) {
                        throw 'Windows Installer INSTALLDIR must be absolute'
                    }
                    $root = [IO.Path]::GetPathRoot($value)
                    $value = $value.TrimEnd([char]'\')
                    if ($value -ieq $root.TrimEnd([char]'\')) {
                        throw 'Windows Installer INSTALLDIR cannot be a volume root'
                    }
                }
                if ($value -match '\s') {
                    $rendered.Add($name + '="' + $value + '"')
                } else {
                    $rendered.Add($name + '=' + $value)
                }
            } elseif ($argument -match '\s') {
                $rendered.Add('"' + $argument + '"')
            } else {
                $rendered.Add($argument)
            }
        }
        return $rendered -join ' '
    }

    function Invoke-MsiOperation {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$Case,

            [Parameter(Mandatory=$true)]
            [string[]]$Arguments,

            [Parameter(Mandatory=$true)]
            [string]$LogPath,

            [Parameter(Mandatory=$false)]
            [int[]]$AllowedExitCodes = @(0, 3010),

            [Parameter(Mandatory=$false)]
            [ValidateRange(1,600)]
            [int]$TimeoutSeconds = 600
        )
        if (-not $script:TopLevelCmdlet.ShouldProcess(($Arguments -join ' '), "Run hidden Windows Installer case $Case")) { throw "$Case was not executed" }
        $allArguments = @($Arguments) + @('/qn', '/norestart', '/L*V', $LogPath)
        $rawArguments = ConvertTo-MsiRawArgumentLine -Arguments $allArguments
        $result = Invoke-HiddenProcess -FilePath "$env:SystemRoot\System32\msiexec.exe" -RawArgumentLine $rawArguments -TimeoutSeconds $TimeoutSeconds
        if ($AllowedExitCodes -notcontains $result.ExitCode) {
            $logTail = if (Test-Path -LiteralPath $LogPath) {
                $diagnosticLines = @(Get-Content -LiteralPath $LogPath | Select-String -Pattern 'FreshStart|WixQuietExec|Return value 3|error' | Select-Object -Last 80 | ForEach-Object { $_.Line })
                if ($diagnosticLines.Count -gt 0) { $diagnosticLines -join "`n" } else { @(Get-Content -LiteralPath $LogPath -Tail 80) -join "`n" }
            } else {
                'Windows Installer produced no verbose log.'
            }
            throw "$Case exited $($result.ExitCode). Bounded verbose log diagnostics:`n$logTail"
        }
        return $result
    }

    function Get-MsiProperty {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$MsiPath,

            [Parameter(Mandatory=$true)]
            [string]$Name
        )
        $installer = $null
        $database = $null
        $view = $null
        $record = $null
        try {
            $installer = New-Object -ComObject WindowsInstaller.Installer
            $database = $installer.GetType().InvokeMember(
                'OpenDatabase','InvokeMethod',$null,$installer,@($MsiPath,0))
            $query = "SELECT ``Value`` FROM ``Property`` WHERE ``Property``='$Name'"
            $view = $database.GetType().InvokeMember(
                'OpenView','InvokeMethod',$null,$database,@($query))
            [void]$view.GetType().InvokeMember(
                'Execute','InvokeMethod',$null,$view,$null)
            $record = $view.GetType().InvokeMember(
                'Fetch','InvokeMethod',$null,$view,$null)
            if ($null -eq $record) { throw "MSI property $Name is absent" }
            return [string]$record.GetType().InvokeMember(
                'StringData','GetProperty',$null,$record,1)
        } finally {
            try {
                if ($null -ne $view) {
                    [void]$view.GetType().InvokeMember(
                        'Close','InvokeMethod',$null,$view,$null)
                }
            } finally {
                foreach ($object in @($record,$view,$database,$installer)) {
                    if ($null -ne $object -and
                        [Runtime.InteropServices.Marshal]::IsComObject($object)) {
                        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject(
                            $object)
                    }
                }
            }
        }
    }

    function Assert-MsiSourceUnlocked {
        [CmdletBinding()]
        Param([Parameter(Mandatory=$true)][string]$MsiPath)
        $stream = $null
        try {
            $stream = [IO.File]::Open($MsiPath,[IO.FileMode]::Open,
                [IO.FileAccess]::Read,[IO.FileShare]::None)
        } catch {
            throw "MSI metadata preflight retained a source handle: $MsiPath"
        } finally {
            if ($null -ne $stream) { $stream.Dispose() }
        }
    }

    function Get-ProductRegistrationCount {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$ProductCode
        )
        $paths = @("HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$ProductCode", "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$ProductCode")
        return @($paths | Where-Object { Test-Path -LiteralPath $_ }).Count
    }

    function Get-SystemPathCount {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$ExpectedPath
        )
        $machinePath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
        $normalized = $ExpectedPath.TrimEnd('\')
        return @(($machinePath -split ';') | Where-Object { $_.TrimEnd('\') -ieq $normalized }).Count
    }

    function Assert-ExactInstalledFiles {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$InstallDirectory,

            [Parameter(Mandatory=$true)]
            [string]$ReferenceDirectory,

            [Parameter(Mandatory=$true)]
            [string[]]$ExpectedPaths
        )
        $observed = @(Get-ChildItem -LiteralPath $InstallDirectory -Recurse -File | ForEach-Object { [System.IO.Path]::GetRelativePath($InstallDirectory, $_.FullName).Replace('\', '/') } | Sort-Object)
        if (Compare-Object -ReferenceObject @($ExpectedPaths | Sort-Object) -DifferenceObject $observed) { throw "recursive installed file inventory does not match the contract" }
        foreach ($path in $ExpectedPaths) {
            $installed = [System.IO.Path]::Combine($InstallDirectory, $path)
            $reference = [System.IO.Path]::Combine($ReferenceDirectory, $path)
            if ((Get-Sha256 -Path $installed) -ne (Get-Sha256 -Path $reference)) { throw "installed $path differs from the portable package" }
        }
    }

    function Get-ZipContent {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$ZipPath,

            [Parameter(Mandatory=$true)]
            [string]$Destination,

            [Parameter(Mandatory=$true)]
            [object[]]$ExpectedEntries
        )
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [void][System.IO.Directory]::CreateDirectory($Destination)
        $archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
        try {
            $observed = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
            foreach ($entry in $archive.Entries) {
                if ([string]::IsNullOrEmpty($entry.Name) -or $entry.FullName -ne $entry.Name -or [System.IO.Path]::IsPathRooted($entry.FullName) -or $entry.FullName.Contains('..') -or $entry.FullName.Contains('\')) { throw "unsafe ZIP entry $($entry.FullName)" }
                if (-not $observed.Add($entry.FullName)) { throw "duplicate ZIP entry $($entry.FullName)" }
                $expected = @($ExpectedEntries | Where-Object { $_.path -ceq $entry.FullName })
                if ($expected.Count -ne 1) { throw "undeclared ZIP entry $($entry.FullName)" }
                if ($entry.Length -gt [int64]$expected[0].size_ceiling_bytes) { throw "ZIP entry $($entry.FullName) exceeds its size ceiling" }
                $destinationPath = [System.IO.Path]::Combine($Destination, $entry.Name)
                $sourceStream = $entry.Open()
                $destinationStream = [System.IO.File]::Open($destinationPath, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
                try { $sourceStream.CopyTo($destinationStream) } finally { $destinationStream.Dispose(); $sourceStream.Dispose() }
            }
            if ($observed.Count -ne $ExpectedEntries.Count) { throw 'ZIP is missing a required entry' }
        } finally {
            $archive.Dispose()
        }
    }

    function Assert-Unsigned {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$Path
        )
        $signature = Get-AuthenticodeSignature -LiteralPath $Path
        if ($signature.Status -ne 'NotSigned' -or $null -ne $signature.SignerCertificate) { throw "signature state for $([System.IO.Path]::GetFileName($Path)) is not determinately unsigned" }
    }

    function Assert-WinDivertComponent {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)][string]$Directory,
            [Parameter(Mandatory=$true)][pscustomobject]$Identity,
            [Parameter(Mandatory=$true)][string]$Dumper
        )
        foreach ($entry in @(
            @{ name = 'WinDivert.dll'; hash = $Identity.dll_sha256 },
            @{ name = 'WinDivert64.sys'; hash = $Identity.driver_sha256 },
            @{ name = 'WinDivert-LICENSE.txt'; hash = $Identity.license_sha256 },
            @{ name = 'WinDivert-source.zip'; hash = $Identity.source_sha256 }
        )) {
            $path = Join-Path $Directory $entry.name
            if ((Get-Sha256 -Path $path) -cne $entry.hash) { throw "$($entry.name) differs from pinned WinDivert bytes" }
        }
        $dll = Join-Path $Directory 'WinDivert.dll'
        $driver = Join-Path $Directory 'WinDivert64.sys'
        foreach ($path in @($dll, $driver)) {
            $headers = Invoke-HiddenProcess -FilePath $Dumper -ArgumentList @('/headers', $path) -TimeoutSeconds 60
            if ($headers.ExitCode -ne 0 -or $headers.Stdout -notmatch '(?im)^\s*8664 machine \(x64\)') { throw "$([IO.Path]::GetFileName($path)) is not x64 PE machine 8664" }
        }
        Assert-Unsigned -Path $dll
        $signature = Get-AuthenticodeSignature -LiteralPath $driver
        if ($signature.Status -ne 'Valid' -or $null -eq $signature.SignerCertificate -or $signature.SignerCertificate.Thumbprint -cne $Identity.driver_signer_thumbprint) {
            throw 'WinDivert driver Authenticode status or signer differs from pinned release'
        }
    }

    function Get-PeInspection {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$ExecutablePath,

            [Parameter(Mandatory=$true)]
            [string]$Dumper,

            [Parameter(Mandatory=$true)]
            [pscustomobject]$Policy,

            [Parameter(Mandatory=$true)]
            [string]$Surface
        )
        $headers = Invoke-HiddenProcess -FilePath $Dumper -ArgumentList @('/headers', $ExecutablePath) -TimeoutSeconds 60
        $dependencies = Invoke-HiddenProcess -FilePath $Dumper -ArgumentList @('/dependents', $ExecutablePath) -TimeoutSeconds 60
        if ($headers.ExitCode -ne 0 -or $dependencies.ExitCode -ne 0) { throw 'dumpbin could not inspect the packaged executable' }
        if ($headers.Stdout -notmatch '(?im)^\s*8664 machine \(x64\)') { throw 'packaged executable is not x86_64 PE machine 8664' }
        $ordinary = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
        $delayed = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
        $section = ''
        foreach ($line in ($dependencies.Stdout -split "`r?`n")) {
            if ($line -match 'Image has the following dependencies:') { $section = 'ordinary'; continue }
            if ($line -match 'Image has the following delay load dependencies:') { $section = 'delayed'; continue }
            if ($line -match '^\s+([A-Za-z0-9_.-]+\.dll)\s*$') {
                $name = $Matches[1].ToLowerInvariant()
                if ($section -eq 'ordinary') { [void]$ordinary.Add($name) }
                if ($section -eq 'delayed') { [void]$delayed.Add($name) }
            }
        }
        $expectedOrdinary = @($Policy.ordinary | Sort-Object)
        $expectedDelayed = @($Policy.delayed | Sort-Object)
        $observedOrdinary = @($ordinary | Sort-Object)
        if (Compare-Object -ReferenceObject $expectedOrdinary -DifferenceObject $observedOrdinary) {
            throw "ordinary PE imports differ from the closed allowlist; expected [$($expectedOrdinary -join ', ')]; observed [$($observedOrdinary -join ', ')]"
        }
        if (Compare-Object -ReferenceObject $expectedDelayed -DifferenceObject @($delayed | Sort-Object)) { throw 'delayed PE imports differ from the closed allowlist' }
        Assert-Unsigned -Path $ExecutablePath
        $version = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($ExecutablePath)
        return [pscustomobject]@{ surface = $Surface; machine = '8664'; ordinary_imports = $expectedOrdinary; delayed_imports = $expectedDelayed; file_version = $version.FileVersion; product_version = $version.ProductVersion; product_name = $version.ProductName; original_filename = $version.OriginalFilename; signature = 'not_signed'; complete = $true }
    }

    function Invoke-Fragcap {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$Executable,

            [Parameter(Mandatory=$true)]
            [string[]]$Arguments,

            [Parameter(Mandatory=$true)]
            [hashtable]$Environment,

            [Parameter(Mandatory=$false)]
            [int[]]$AllowedExitCodes = @(0),

            [Parameter(Mandatory=$false)]
            [switch]$ObserveTreeAndNetwork,

            [Parameter(Mandatory=$false)]
            [switch]$AuthorizeDeepCapturePlan,
            [Parameter(Mandatory=$false)]
            [ValidateRange(1, 600)]
            [int]$TimeoutSeconds = 60
        )
        $observedPath = if ($ObserveTreeAndNetwork) { $Executable } else { $null }
        $result = Invoke-HiddenProcess -FilePath $Executable -ArgumentList $Arguments -TimeoutSeconds $TimeoutSeconds -Environment $Environment -ObservedExecutablePath $observedPath -AuthorizeDeepCapturePlan:$AuthorizeDeepCapturePlan
        if ($AllowedExitCodes -notcontains $result.ExitCode) { throw "fragcap $($Arguments -join ' ') exited $($result.ExitCode): $($result.Stderr)" }
        return $result
    }

    function Assert-DirectRouteHelp {
        Param([string]$Executable, [hashtable]$Environment)
        $help = (Invoke-Fragcap -Executable $Executable -Arguments @('deep-capture', '--help') -Environment $Environment).Stdout
        $normalizedHelp = $help -replace '\s+', ' '
        $requiredHelp = @('Auto selects the exact final game.', '--launcher-proxy', '--direct-route')
        foreach ($required in $requiredHelp) {
            if (-not $normalizedHelp.Contains($required)) { throw "packaged Deep Capture help omits $required" }
        }
        foreach ($retired in @('--calibrate', '--calibration-protocol', '--launch-case')) {
            if ($normalizedHelp.Contains($retired)) { throw "packaged Deep Capture help still exposes $retired" }
        }
        $bundleHelp = (Invoke-Fragcap -Executable $Executable -Arguments @('bundle', '--help') -Environment $Environment).Stdout
        if (-not $bundleHelp.Contains('debug-report')) { throw 'packaged bundle help omits debug-report' }
    }

    function Get-ValidatedSmokeSessionEvidence {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [string]$Stderr,

            [Parameter(Mandatory=$true)]
            [string]$SurfaceRoot,

            [Parameter(Mandatory=$true)]
            [string]$ValidationManifest
        )
        $eventFile = Join-Path $SurfaceRoot 'events.ndjson'
        $summaryFile = Join-Path $SurfaceRoot 'session-evidence.json'
        [System.IO.File]::WriteAllText($eventFile, $Stderr, [System.Text.UTF8Encoding]::new($false))
        try {
            $validation = Invoke-HiddenProcess -FilePath 'cargo.exe' -ArgumentList @('run', '--quiet', '--manifest-path', $ValidationManifest, '--', 'package-certification', 'validate-smoke-events', $eventFile, $summaryFile) -TimeoutSeconds 60
            if ($validation.ExitCode -ne 0) {
                $predicateDiagnostics = ([string]$validation.Stderr).Trim()
                if ([string]::IsNullOrEmpty($predicateDiagnostics)) { throw 'structured-events.invalid' }
                if (($predicateDiagnostics -split "`r?`n").Count -gt 16 -or [System.Text.Encoding]::UTF8.GetByteCount($predicateDiagnostics) -gt 1024) { throw 'structured-events.diagnostic-overflow' }
                throw $predicateDiagnostics
            }
            if (-not (Test-Path -LiteralPath $summaryFile)) { throw 'structured-events.invalid' }
            return Get-Content -Raw -LiteralPath $summaryFile | ConvertFrom-Json -Depth 16 -ErrorAction Stop
        } finally {
            Remove-Item -LiteralPath $eventFile -Force -ErrorAction SilentlyContinue
        }
    }

    function Get-SmokePredicateFailures {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [pscustomobject]$Observation,

            [Parameter(Mandatory=$true)]
            [bool]$FirewallInstalled
        )
        $failures = [System.Collections.Generic.List[string]]::new()
        if (-not $FirewallInstalled) { $failures.Add('firewall.not-installed') }
        if (-not $Observation.complete -or $Observation.samples -lt 1) { $failures.Add('observation.incomplete') }
        if ($Observation.process_paths.Count -lt 1) { $failures.Add('process.none') }
        if ($Observation.unexpected_process_paths.Count -ne 0) { $failures.Add('process.unexpected') }
        if ($Observation.non_loopback_addresses.Count -ne 0) { $failures.Add('network.non-loopback') }
        if ($failures.Count -gt 16) { throw 'smoke predicate diagnostic count exceeded its bound' }
        return @($failures)
    }

    function Invoke-ControlledSmoke {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [ValidateSet('portable','installed')]
            [string]$Surface,

            [Parameter(Mandatory=$true)]
            [string]$Executable,

            [Parameter(Mandatory=$true)]
            [string]$ScratchRoot,

            [Parameter(Mandatory=$true)]
            [hashtable]$BaseEnvironment,

            [Parameter(Mandatory=$true)]
            [string]$ValidationManifest,

            [Parameter(Mandatory=$true)]
            [bool]$RequireExactGameInspectionScope,

            [Parameter(Mandatory=$true)]
            [bool]$LegacyCalibrationReplay
        )
        $surfaceRoot = Join-Path $ScratchRoot "smoke-$Surface"
        $profile = Join-Path $surfaceRoot 'User'
        $environment = $BaseEnvironment.Clone()
        $environment.APPDATA = Join-Path $profile 'AppData\Roaming'
        $environment.LOCALAPPDATA = Join-Path $profile 'AppData\Local'
        $environment.FRAGCAP_STORAGE_ROOT = Join-Path $profile '.fragcap'
        $environment.FRAGCAP_CONTROLLED_TARGET_EXECUTABLE = $Executable
        [void][System.IO.Directory]::CreateDirectory($environment.APPDATA)
        [void][System.IO.Directory]::CreateDirectory($environment.LOCALAPPDATA)
        $localDb = Join-Path $surfaceRoot 'local.db'
        $bundle = Join-Path $surfaceRoot 'bundle'
        $targetHandle = 'package_certification'
        [void](Invoke-Fragcap -Executable $Executable -Arguments @('targets', 'add', 'Package Certification', '--db', $localDb, '--anchor', 'package:certification', '--exe', $Executable, '--handle', $targetHandle, '--socket-holder', 'yes') -Environment $environment)
        $firewallRuleName = "fragcap-package-certification-$Surface-$([guid]::NewGuid().ToString('N'))"
        if (-not $script:TopLevelCmdlet.ShouldProcess($Executable, "Block non-loopback $Surface smoke traffic for the exact packaged executable")) { throw "$Surface smoke network containment was not established" }
        [void](New-NetFirewallRule -Name $firewallRuleName -DisplayName $firewallRuleName -Direction Outbound -Action Block -Program $Executable -RemoteAddress @('Internet','LocalSubnet') -Profile Any -Enabled True -ErrorAction Stop)
        $firewallInstalled = $true
        [void]$script:SmokeFirewallRules.Add($firewallRuleName)
        try {
            try {
                $scopeArguments = if ($RequireExactGameInspectionScope) { @('--inspect-scope', 'game') } else { @() }
                $legacyArguments = if ($LegacyCalibrationReplay) { @('--calibrate', 'reachability', '--calibration-protocol', 'routing', '--launch-case', 'direct-exe-warm') } else { @() }
                $arguments = @('--json', 'deep-capture', $targetHandle, '--launch') + $scopeArguments + $legacyArguments + @('--duration', '5s', '--wait', '7s', '--authorize-stdin', '--controlled-target', '--local-db', $localDb, '--bundle', $bundle)
                $smoke = Invoke-Fragcap -Executable $Executable -Arguments $arguments -Environment $environment -ObserveTreeAndNetwork -AuthorizeDeepCapturePlan
            } catch {
                if ($_.Exception.Message -match '^process\.generation-unavailable(?: |$)') {
                    throw "$Surface smoke predicates failed: $($_.Exception.Message)"
                }
                throw "$Surface smoke predicates failed: invocation.failed"
            }
            try {
                $sessionEvidence = Get-ValidatedSmokeSessionEvidence -Stderr $smoke.Stderr -SurfaceRoot $surfaceRoot -ValidationManifest $ValidationManifest
            } catch {
                $predicateDiagnostics = [string]$_.Exception.Message
                if ([System.Text.Encoding]::UTF8.GetByteCount($predicateDiagnostics) -gt 1024) { $predicateDiagnostics = 'structured-events.diagnostic-overflow' }
                throw "$Surface smoke predicates failed: $predicateDiagnostics"
            }
            $failures = @(Get-SmokePredicateFailures -Observation $smoke.Observation -FirewallInstalled $firewallInstalled)
            if ($failures.Count -ne 0) {
                $diagnostic = "$Surface smoke predicates failed: $($failures -join ',')"
                if ($failures -contains 'process.unexpected') {
                    $details = @($smoke.Observation.unexpected_process_details | Select-Object -First 3)
                    if ($details.Count -eq 0) { $details = @('identity unavailable') }
                    $diagnostic += "; unexpected process details: $($details -join '; ')"
                }
                if ([System.Text.Encoding]::UTF8.GetByteCount($diagnostic) -gt 1024) { throw 'smoke predicate diagnostic exceeded its byte bound' }
                throw $diagnostic
            }
            $socketObservation = [ordered]@{ samples = $smoke.Observation.samples; observed_product_process_count = $smoke.Observation.process_paths.Count - $smoke.Observation.system_process_paths.Count; observed_system_process_count = $smoke.Observation.system_process_paths.Count; observed_endpoint_count = $smoke.Observation.observed_addresses.Count; observed_non_loopback_attempt_count = $smoke.Observation.non_loopback_addresses.Count; loopback_socket_observed = $smoke.Observation.loopback_observed }
            return [ordered]@{ surface = $Surface; executable_sha256 = Get-Sha256 -Path $Executable; backend = 'fragcap-native'; network = 'loopback-only'; firewall_containment = 'outbound-non-loopback-blocked'; process_observation = 'complete'; structured_reachability = 'proxy-started-and-reached-client'; session_evidence = $sessionEvidence; socket_observation = $socketObservation; cleanup = 'reconciled'; complete = $true }
        } finally {
            if ($script:TopLevelCmdlet.ShouldProcess($firewallRuleName, "Remove $Surface package-certification smoke firewall rule")) {
                Remove-NetFirewallRule -Name $firewallRuleName -ErrorAction Stop
                [void]$script:SmokeFirewallRules.Remove($firewallRuleName)
            }
        }
    }

    function Invoke-InstalledSlowTiming {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)][string]$Executable,
            [Parameter(Mandatory=$true)][bool]$LegacyCalibrationReplay
        )
        # This case runs only on the isolated certification account. Read its
        # real documented defaults back instead of supplying path overrides.
        $roaming = [System.Environment]::GetFolderPath('ApplicationData')
        $local = [System.Environment]::GetFolderPath('LocalApplicationData')
        $profile = [System.Environment]::GetFolderPath('UserProfile')
        if ([string]::IsNullOrEmpty($roaming) -or [string]::IsNullOrEmpty($local) -or
            [System.IO.Path]::GetFullPath($env:APPDATA) -ine [System.IO.Path]::GetFullPath($roaming) -or
            [System.IO.Path]::GetFullPath($env:LOCALAPPDATA) -ine [System.IO.Path]::GetFullPath($local)) {
            throw 'installed slow timing requires the runner account actual default data paths'
        }
        $dataRoot = Join-Path $profile '.fragcap\roaming'
        if (Test-Path -LiteralPath $dataRoot) { throw 'installed slow timing requires an absent default data root' }
        $environment = @{ Path = "$env:SystemRoot\System32;$env:SystemRoot"; APPDATA = $roaming; LOCALAPPDATA = $local; FRAGCAP_STORAGE_ROOT = $null; FRAGCAP_CONTROLLED_TARGET_EXECUTABLE = $Executable; FRAGCAP_CONTROLLED_TARGET_CHAIN_DELAY_MS = '50000'; FRAGCAP_CONTROLLED_TARGET_HOLD_MS = '125000'; FRAGCAP_SESSION_DIR = $null; FRAGCAP_CATALOG_DB = $null; HTTP_PROXY = $null; HTTPS_PROXY = $null; ALL_PROXY = $null }
        $targetHandle = 'package_certification'
        [void](Invoke-Fragcap -Executable $Executable -Arguments @('targets', 'add', 'Package Certification', '--anchor', 'package:certification', '--exe', $Executable, '--handle', $targetHandle, '--socket-holder', 'yes') -Environment $environment)
        $expectedDb = Join-Path $dataRoot 'local.db'
        $expectedSessions = Join-Path $dataRoot 'sessions'
        if ((Resolve-Path -LiteralPath $expectedDb -ErrorAction Stop).Path -ine [System.IO.Path]::GetFullPath($expectedDb)) { throw 'installed slow timing local store did not resolve to the documented default' }
        $firewallRuleName = "fragcap-package-certification-slow-$([guid]::NewGuid().ToString('N'))"
        if (-not $script:TopLevelCmdlet.ShouldProcess($Executable, 'Block non-loopback installed slow-session traffic')) { throw 'installed slow timing network containment was not established' }
        [void](New-NetFirewallRule -Name $firewallRuleName -DisplayName $firewallRuleName -Direction Outbound -Action Block -Program $Executable -RemoteAddress @('Internet','LocalSubnet') -Profile Any -Enabled True -ErrorAction Stop)
        [void]$script:SmokeFirewallRules.Add($firewallRuleName)
        try {
            $legacyArguments = if ($LegacyCalibrationReplay) { @('--calibrate', 'reachability', '--calibration-protocol', 'routing', '--launch-case', 'direct-exe-warm') } else { @() }
            $arguments = @('--json', 'deep-capture', $targetHandle, '--launch', '--inspect-scope', 'game') + $legacyArguments + @('--duration', '2m', '--wait', '2m', '--authorize-stdin', '--controlled-target')
            $run = Invoke-Fragcap -Executable $Executable -Arguments $arguments -Environment $environment -ObserveTreeAndNetwork -AuthorizeDeepCapturePlan -TimeoutSeconds 240
            if ($run.ElapsedSeconds -lt 168 -or $run.ElapsedSeconds -gt 215) { throw 'installed slow timing did not retain the two-minute post-handoff observation span' }
            $records = @($run.Stderr -split "`r?`n" | Where-Object { $_.Trim().Length -gt 0 } | ForEach-Object { $_ | ConvertFrom-Json -Depth 32 -ErrorAction Stop })
            $plan = @($records | Where-Object { $_.event -ceq 'deep_capture.authorization_plan' })
            $terminal = @($records | Where-Object { $_.event -ceq 'deep_capture.complete' })
            if ($plan.Count -ne 1 -or $terminal.Count -ne 1) { throw 'installed slow timing lacked one plan and terminal record' }
            $effective = $plan[0].plan.deadlines_milliseconds
            $requested = $plan[0].plan.requested_deadlines_milliseconds
            if ($requested.launch -ne 120000 -or $effective.launch -ne 120000 -or $requested.observation -ne 120000 -or $effective.observation -ne 120000 -or $effective.capture_return_allowance -ne 5000) { throw 'installed slow timing authorization bounds differ from the requested values' }
            if ($terminal[0].status -cne 'complete' -or $terminal[0].launch_duration_ms -ne 120000 -or $terminal[0].observation_duration_ms -ne 120000) { throw 'installed slow timing terminal bounds or outcome differ from the plan' }
            $bundle = [string]$plan[0].plan.artifacts.bundle
            $canonicalBundle = (Resolve-Path -LiteralPath $bundle -ErrorAction Stop).Path
            $canonicalSessions = (Resolve-Path -LiteralPath $expectedSessions -ErrorAction Stop).Path
            if (-not $canonicalBundle.StartsWith("$canonicalSessions\", [System.StringComparison]::OrdinalIgnoreCase)) { throw 'installed slow timing bundle escaped the documented default sessions root' }
            $manifest = Get-Content -Raw -LiteralPath (Join-Path $canonicalBundle 'manifest.json') | ConvertFrom-Json -Depth 32 -ErrorAction Stop
            $cleanup = Get-Content -Raw -LiteralPath (Join-Path $canonicalBundle 'cleanup.json') | ConvertFrom-Json -Depth 32 -ErrorAction Stop
            if ($manifest.state -cne 'complete' -or $manifest.deadlines_milliseconds.effective_observation -ne 120000 -or $manifest.deadlines_milliseconds.effective_launch -ne 120000) { throw 'installed slow timing manifest did not finalize the exact bounds' }
            if (-not (Test-Path -LiteralPath (Join-Path $canonicalBundle 'capture.fcapng')) -or -not (Test-Path -LiteralPath (Join-Path $canonicalBundle 'application.jsonl')) -or -not (Test-Path -LiteralPath (Join-Path $canonicalBundle 'process-trace.jsonl'))) { throw 'installed slow timing bundle omitted a required artifact' }
            $unreconciled = @($cleanup.resources | Where-Object { @('succeeded', 'not-needed') -cnotcontains $_.status -and -not ($_.resource -ceq 'bundle-evidence' -and $_.status -ceq 'retained') })
            if ($cleanup.status -cne 'succeeded' -or $unreconciled.Count -ne 0) { throw "installed slow timing cleanup did not reconcile all resources: $(@($unreconciled | ForEach-Object { "$($_.resource)=$($_.status)" }) -join ',')" }
            if (@($cleanup.resources | Where-Object { $_.resource -ceq 'native-proxy-listener' -and $_.status -ceq 'succeeded' }).Count -ne 1) { throw 'installed slow timing did not release its exact proxy listener' }
            $failures = @(Get-SmokePredicateFailures -Observation $run.Observation -FirewallInstalled $true)
            if ($failures.Count -ne 0) { throw "installed slow timing containment failed: $($failures -join ',')" }
            Write-ShruggieLog 'Installed two-minute session used the account default store and session root, then finalized exact artifacts and cleanup.' -Level Success -Source SlowTiming
        } finally {
            if ($script:TopLevelCmdlet.ShouldProcess($firewallRuleName, 'Remove installed slow-session firewall rule')) {
                Remove-NetFirewallRule -Name $firewallRuleName -ErrorAction Stop
                [void]$script:SmokeFirewallRules.Remove($firewallRuleName)
            }
        }
    }

    function Invoke-DefaultStorageReadback {
        [CmdletBinding()]
        Param([Parameter(Mandatory=$true)][string]$Executable, [Parameter(Mandatory=$true)][string]$ScratchRoot)
        $profile = [System.Environment]::GetFolderPath('UserProfile')
        $expected = Join-Path $profile '.fragcap\roaming\local.db'
        $ordinary = @{ Path = "$env:SystemRoot\System32;$env:SystemRoot"; APPDATA = [System.Environment]::GetFolderPath('ApplicationData'); LOCALAPPDATA = [System.Environment]::GetFolderPath('LocalApplicationData'); FRAGCAP_STORAGE_ROOT = $null; FRAGCAP_LOCAL_DB = $null; FRAGCAP_CATALOG_DB = $null; FRAGCAP_SESSION_DIR = $null }
        $altered = $ordinary.Clone()
        $altered.APPDATA = Join-Path $ScratchRoot 'other-host\AppData\Roaming'
        $altered.LOCALAPPDATA = Join-Path $ScratchRoot 'other-host\AppData\Local'
        $marker = 'S192 storage readback'
        [void](Invoke-Fragcap -Executable $Executable -Arguments @('targets', 'add', $marker, '--handle', 's192_storage_readback', '--exe', $Executable, '--socket-holder', 'yes') -Environment $ordinary)
        $listing = Invoke-Fragcap -Executable $Executable -Arguments @('--json', 'targets', 'list') -Environment $altered
        $listingRows = @($listing.Stdout -split "`r?`n" | Where-Object { $_.Trim().Length -gt 0 } | ForEach-Object { $_ | ConvertFrom-Json -Depth 16 -ErrorAction Stop })
        $targetLists = @($listingRows | Where-Object { $_.event -ceq 'targets.list' })
        if ($targetLists.Count -ne 1 -or @($targetLists[0].targets | Where-Object { $_.name -ceq $marker -and $_.handle -ceq 's192_storage_readback' }).Count -ne 1) {
            $observedNames = @($targetLists | ForEach-Object { $_.targets } | ForEach-Object { $_.name }) -join ', '
            throw "altered AppData process did not read the ordinary process target from the shared default (observed names: $observedNames)"
        }
        $doctor = Invoke-Fragcap -Executable $Executable -Arguments @('--json', 'doctor') -Environment $altered -AllowedExitCodes @(0, 1)
        $rows = @($doctor.Stdout -split "`r?`n" | Where-Object { $_.Trim().Length -gt 0 } | ForEach-Object { $_ | ConvertFrom-Json -Depth 16 -ErrorAction Stop })
        $local = @($rows | Where-Object { $null -ne $_.PSObject.Properties['name'] -and $_.name -ceq 'local storage' })
        if ($local.Count -ne 1 -or $local[0].storage.selected -ine $expected -or $local[0].storage.existence -cne 'present' -or $local[0].storage.redirected -ne $false -or -not ([string]$local[0].storage.effective).EndsWith('\.fragcap\roaming\local.db', [System.StringComparison]::OrdinalIgnoreCase)) {
            throw 'opened-handle Doctor destination disagrees with the independent default-store readback'
        }
        Write-ShruggieLog 'Independent ordinary and altered-AppData processes read one current-user default store.' -Level Success -Source Storage
    }

    function Test-UserFixture {
        [CmdletBinding()]
        Param(
            [Parameter(Mandatory=$true)]
            [hashtable]$Digests
        )
        foreach ($path in $Digests.Keys) {
            if (-not (Test-Path -LiteralPath $path) -or (Get-Sha256 -Path $path) -ne $Digests[$path]) { throw 'installer changed user-owned fixture state' }
        }
    }

#_______________________________________________________________________________
## Declare Variables and Arrays

    $ThisScriptPath = $MyInvocation.MyCommand.Path
    $script:LogQuiet = [bool]$Quiet
    $script:LogSilent = [bool]$Silent
    $script:TopLevelCmdlet = $PSCmdlet
    $scratch = $null
    $seededDefender = $false
    $installDirectory = $null
    $currentProductCode = $null
    $predecessorProductCode = $null
    $script:SmokeFirewallRules = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)

#_______________________________________________________________________________
## Execute Operations

    if (($Help) -or ($PSCmdlet.ParameterSetName -eq 'HelpText')) {
        Get-Help $ThisScriptPath -Detailed
        exit 0
    }
    Assert-PSVersion
    $ErrorActionPreference = 'Stop'
    Set-StrictMode -Version Latest
    try {
        if (-not $IsWindows) { Write-ShruggieLog 'Package certification requires Windows.' -Level Error -Source Preflight; exit 2 }
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { Write-ShruggieLog 'Package certification requires an administrator runner.' -Level Error -Source Preflight; exit 2 }
        if ($RequireInstallationCa -and [string]::IsNullOrWhiteSpace($PluginSmokePython)) { throw 'new candidate certification requires an exact Python path for installed plugin smoke' }
        $pluginPython = if ([string]::IsNullOrWhiteSpace($PluginSmokePython)) { $null } else { Resolve-FullLiteralPath -Value $PluginSmokePython }
        $artifactRoot = Resolve-FullLiteralPath -Value $ArtifactDirectory
        $predecessor = Resolve-FullLiteralPath -Value $PredecessorPath
        $contractFile = Resolve-FullLiteralPath -Value $ContractPath
        $reportFile = [System.IO.Path]::GetFullPath($ReportPath)
        $contractBytes = [System.IO.File]::ReadAllBytes($contractFile)
        $contract = [System.Text.Encoding]::UTF8.GetString($contractBytes) | ConvertFrom-Json -Depth 32
        $hasWinDivert = $null -ne $contract.PSObject.Properties['windivert']
        if (-not $hasWinDivert -and [string]::IsNullOrEmpty($env:FRAGCAP_REVIEW_ARTIFACTS)) { throw 'current package contract lacks the signed WinDivert component' }
        if ($contract.schema_version -ne 1) { throw 'unsupported package contract schema' }
        $controlledSmokeProperty = $contract.PSObject.Properties['controlled_smoke']
        $requireExactGameInspectionScope = $null -ne $controlledSmokeProperty
        if ($requireExactGameInspectionScope -and
            ($contract.controlled_smoke.inspection_scope -cne 'exact-game' -or
             $contract.controlled_smoke.middleware_handling -cne 'blind-relay' -or
             $contract.controlled_smoke.inspection_policy_id -cnotin @('exact-game-v1', 'exact-game-v2'))) {
            throw 'unsupported controlled smoke contract'
        }
        $contractRepositoryRoot = [System.IO.Path]::GetFullPath((Join-Path (Split-Path -Parent $contractFile) '..'))
        $validationManifest = Resolve-FullLiteralPath -Value (Join-Path $contractRepositoryRoot 'xtask\Cargo.toml')
        if ((Get-Sha256 -Path $predecessor) -ne $contract.predecessor.sha256 -or (Get-Item -LiteralPath $predecessor).Length -ne $contract.predecessor.size_bytes) { throw 'predecessor MSI does not match the pinned identity' }
        if ([string]::IsNullOrEmpty($DumpbinPath)) {
            $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
            if (-not (Test-Path -LiteralPath $vswhere)) { Write-ShruggieLog 'Visual Studio Installer discovery is unavailable.' -Level Error -Source Preflight; exit 2 }
            $found = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe'
            $DumpbinPath = @($found | Select-Object -Last 1)[0]
        }
        $dumper = Resolve-FullLiteralPath -Value $DumpbinPath
        $candidateMsi = @(Get-ChildItem -LiteralPath $artifactRoot -File -Filter 'fragcap-*-x86_64.msi')
        $candidateZip = @(Get-ChildItem -LiteralPath $artifactRoot -File -Filter 'fragcap-*-x86_64-pc-windows-msvc.zip')
        $catalog = @(Get-ChildItem -LiteralPath $artifactRoot -File -Filter 'catalog.db')
        if ($candidateMsi.Count -ne 1 -or $candidateZip.Count -ne 1 -or $catalog.Count -ne 1) { throw 'artifact directory must contain exactly one MSI, one portable ZIP, and catalog.db' }
        $primary = @($candidateZip[0], $candidateMsi[0], $catalog[0])
        $allFiles = @(Get-ChildItem -LiteralPath $artifactRoot -File)
        if ($allFiles.Count -ne 6) { throw 'artifact directory must contain exactly three primary artifacts and three checksum sidecars before reporting' }
        foreach ($file in $primary) {
            $sidecar = "$($file.FullName).sha256"
            if (-not (Test-Path -LiteralPath $sidecar)) { throw "missing checksum sidecar for $($file.Name)" }
            $line = ([System.IO.File]::ReadAllText($sidecar, [System.Text.Encoding]::UTF8)).TrimEnd("`r", "`n")
            if ($line -cnotmatch '^([0-9a-f]{64})  ([^/\\]+)$' -or $Matches[2] -cne $file.Name -or $Matches[1] -cne (Get-Sha256 -Path $file.FullName)) { throw "invalid checksum sidecar for $($file.Name)" }
        }
        foreach ($artifact in $contract.primary_artifacts) {
            $match = switch ($artifact.id) { 'portable-zip' { $candidateZip[0] } 'windows-msi' { $candidateMsi[0] } 'standalone-catalog' { $catalog[0] } }
            if ($match.Length -gt [int64]$artifact.size_ceiling_bytes) { throw "$($artifact.id) exceeds its size ceiling" }
        }
        $scratch = Join-Path ([System.IO.Path]::GetTempPath()) ("fragcap-package-{0}" -f [guid]::NewGuid().ToString('N'))
        [void][System.IO.Directory]::CreateDirectory($scratch)
        $zipRoot = Join-Path $scratch 'zip'
        Get-ZipContent -ZipPath $candidateZip[0].FullName -Destination $zipRoot -ExpectedEntries $contract.shared_entries
        if ($hasWinDivert) {
          Assert-WinDivertComponent -Directory $zipRoot -Identity $contract.windivert -Dumper $dumper
          foreach ($case in 'missing','wrong-architecture','altered-signature') {
            $negativeRoot = Join-Path $scratch "windivert-negative-$case"
            [void][System.IO.Directory]::CreateDirectory($negativeRoot)
            foreach ($name in 'WinDivert.dll','WinDivert64.sys','WinDivert-LICENSE.txt','WinDivert-source.zip') { Copy-Item -LiteralPath (Join-Path $zipRoot $name) -Destination (Join-Path $negativeRoot $name) }
            $driverPath = Join-Path $negativeRoot 'WinDivert64.sys'
            if ($case -eq 'missing') { Remove-Item -LiteralPath $driverPath }
            else {
                $mutated = [System.IO.File]::ReadAllBytes($driverPath)
                if ($case -eq 'wrong-architecture') {
                    $peOffset = [BitConverter]::ToInt32($mutated, 0x3c)
                    $mutated[$peOffset + 4] = 0x4c
                    $mutated[$peOffset + 5] = 0x01
                } else { $mutated[$mutated.Length - 1] = $mutated[$mutated.Length - 1] -bxor 1 }
                [System.IO.File]::WriteAllBytes($driverPath, $mutated)
            }
            $rejected = $false
            try { Assert-WinDivertComponent -Directory $negativeRoot -Identity $contract.windivert -Dumper $dumper }
            catch { $rejected = $true }
            if (-not $rejected) { throw "WinDivert $case mutation was accepted" }
          }
        }
        if ((Get-Sha256 -Path (Join-Path $zipRoot 'catalog.db')) -ne (Get-Sha256 -Path $catalog[0].FullName)) { throw 'standalone catalog differs from portable package catalog' }
        $zipExe = Join-Path $zipRoot 'fragcap.exe'
        Assert-Unsigned -Path $candidateMsi[0].FullName
        $zipPe = Get-PeInspection -ExecutablePath $zipExe -Dumper $dumper -Policy $contract.pe_imports -Surface 'portable-zip'
        $testProfile = Join-Path $scratch 'User'
        $cleanEnvironment = @{ Path = "$env:SystemRoot\System32;$env:SystemRoot"; APPDATA = (Join-Path $testProfile 'AppData\Roaming'); LOCALAPPDATA = (Join-Path $testProfile 'AppData\Local'); FRAGCAP_STORAGE_ROOT = (Join-Path $testProfile '.fragcap'); FRAGCAP_CONTROLLED_TARGET_EXECUTABLE = $zipExe; HTTP_PROXY = $null; HTTPS_PROXY = $null; ALL_PROXY = $null }
        [void][System.IO.Directory]::CreateDirectory($cleanEnvironment.APPDATA)
        [void][System.IO.Directory]::CreateDirectory($cleanEnvironment.LOCALAPPDATA)
        $buildResult = Invoke-Fragcap -Executable $zipExe -Arguments @('__build-identity') -Environment $cleanEnvironment
        $buildIdentity = $buildResult.Stdout | ConvertFrom-Json
        $legacyCalibrationReplay = (-not [string]::IsNullOrEmpty($env:FRAGCAP_REVIEW_ARTIFACTS)) -and ([version]$buildIdentity.version -lt [version]'0.11.2')
        if (-not $legacyCalibrationReplay) {
            Assert-DirectRouteHelp -Executable $zipExe -Environment $cleanEnvironment
        }
        $legacyStorageReplay = (-not [string]::IsNullOrEmpty($env:FRAGCAP_REVIEW_ARTIFACTS)) -and ($buildIdentity.version -ceq '0.10.13')
        $fixtureRoamingRoot = if ($legacyStorageReplay) { Join-Path $cleanEnvironment.APPDATA 'fragcap' } else { Join-Path $cleanEnvironment.FRAGCAP_STORAGE_ROOT 'roaming' }
        $fixtureLocalRoot = if ($legacyStorageReplay) { Join-Path $cleanEnvironment.LOCALAPPDATA 'fragcap' } else { Join-Path $cleanEnvironment.FRAGCAP_STORAGE_ROOT 'local' }
        if (-not $buildIdentity.official -or $buildIdentity.target -ne $contract.release_identity.target -or $buildIdentity.architecture -ne $contract.release_identity.architecture -or $buildIdentity.deep_capture_backend -ne $contract.release_identity.deep_capture_backend -or (Compare-Object -ReferenceObject @($contract.release_identity.features | Sort-Object) -DifferenceObject @($buildIdentity.features | Sort-Object))) { throw 'packaged binary build identity differs from the release contract' }
        $expectedMsiName = "fragcap-$($buildIdentity.version)-x86_64.msi"
        $expectedZipName = "fragcap-$($buildIdentity.version)-x86_64-pc-windows-msvc.zip"
        if ($candidateMsi[0].Name -cne $expectedMsiName -or $candidateZip[0].Name -cne $expectedZipName) { throw 'artifact filename disagrees with packaged binary version' }
        $versionInfo = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($zipExe)
        if ($versionInfo.FileVersion -ne "$($buildIdentity.version).0" -or $versionInfo.ProductVersion -ne $buildIdentity.version -or $versionInfo.ProductName -ne 'fragcap' -or $versionInfo.OriginalFilename -ne 'fragcap.exe') { throw 'PE version resource disagrees with build identity' }
        $doctor = Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'doctor') -Environment $cleanEnvironment -AllowedExitCodes @(0, 1)
        if ($doctor.Stdout -notmatch 'fragcap-native') { throw 'packaged Doctor output does not expose the native backend' }
        if ($hasWinDivert) {
            $componentChecks = @($doctor.Stdout -split "`r?`n" | Where-Object { $_.Trim().Length -gt 0 } | ForEach-Object { $_ | ConvertFrom-Json -Depth 16 -ErrorAction Stop } | Where-Object { $null -ne $_.PSObject.Properties['name'] -and $_.name -eq 'WinDivert component' })
            if ($componentChecks.Count -ne 1 -or $componentChecks[0].status -ne 'ok' -or $componentChecks[0].detail -notmatch 'driver load and policy compatibility unverified') { throw 'packaged Doctor does not report exact static WinDivert readiness' }
        }
        if ($null -eq (Get-Command New-NetFirewallRule -ErrorAction SilentlyContinue) -or $null -eq (Get-Command Remove-NetFirewallRule -ErrorAction SilentlyContinue)) { Write-ShruggieLog 'Windows Firewall observation controls are unavailable.' -Level Error -Source Preflight; exit 2 }
        $portableSmoke = Invoke-ControlledSmoke -Surface 'portable' -Executable $zipExe -ScratchRoot $scratch -BaseEnvironment $cleanEnvironment -ValidationManifest $validationManifest -RequireExactGameInspectionScope $requireExactGameInspectionScope -LegacyCalibrationReplay $legacyCalibrationReplay
        $portableSmokeLocalDb = Join-Path $scratch 'smoke-portable\local.db'
        $portableSmokeBundle = Join-Path $scratch 'smoke-portable\bundle'
        $installDirectory = Join-Path $scratch 'installed'
        $captureFixture = if ($legacyStorageReplay) { Join-Path $cleanEnvironment.LOCALAPPDATA 'fragcap\captures\preserved.fcapng' } else { Join-Path $cleanEnvironment.FRAGCAP_STORAGE_ROOT 'local\captures\preserved.fcapng' }
        $userFixturePaths = [ordered]@{
            'capture' = $captureFixture
            'deep-capture-bundle' = Join-Path $fixtureRoamingRoot 'sessions\preserved\manifest.json'
            'extcap-registration' = Join-Path $cleanEnvironment.APPDATA 'Wireshark\extcap\fragcap.exe'
            'local-database' = Join-Path $fixtureRoamingRoot 'local.db'
            'writable-catalog' = Join-Path $fixtureRoamingRoot 'catalog.db'
        }
        $expectedFileFixtureNames = @($contract.user_owned_fixtures | Where-Object { $_ -ne 'preexisting-defender-exclusion' } | Sort-Object)
        if (Compare-Object -ReferenceObject $expectedFileFixtureNames -DifferenceObject @($userFixturePaths.Keys | Sort-Object)) { throw 'user-owned fixture path map does not cover the contract' }
        if ($RequireInstallationCa) {
            $preS185Roaming = Join-Path $env:APPDATA 'fragcap'
            $preS185Local = Join-Path $env:LOCALAPPDATA 'fragcap'
            if ((Test-Path -LiteralPath $preS185Roaming) -or (Test-Path -LiteralPath $preS185Local)) { throw 'S185 cutover certification requires initially absent runner data roots' }
            [void][System.IO.Directory]::CreateDirectory($preS185Roaming)
            [void][System.IO.Directory]::CreateDirectory($preS185Local)
            [System.IO.File]::WriteAllText((Join-Path $preS185Roaming 'old-settings.json'), 'pre-S185 cutover fixture', [System.Text.UTF8Encoding]::new($false))
            [System.IO.File]::WriteAllText((Join-Path $preS185Local 'old-cache.bin'), 'pre-S185 cutover fixture', [System.Text.UTF8Encoding]::new($false))
        }
        $userDigests = @{}
        $defenderAvailable = $null -ne (Get-Command Get-MpPreference -ErrorAction SilentlyContinue) -and $null -ne (Get-Command Add-MpPreference -ErrorAction SilentlyContinue)
        if ($defenderAvailable) {
            $alreadyExcluded = @((Get-MpPreference).ExclusionPath) -contains $installDirectory
            if (-not $alreadyExcluded -and $PSCmdlet.ShouldProcess($installDirectory, 'Seed exact pre-existing administrator-owned Defender exclusion')) {
                Add-MpPreference -ExclusionPath $installDirectory
                $seededDefender = @((Get-MpPreference).ExclusionPath) -contains $installDirectory
            }
        }
        $currentProductCode = Get-MsiProperty -MsiPath $candidateMsi[0].FullName -Name 'ProductCode'
        $predecessorProductCode = Get-MsiProperty -MsiPath $predecessor -Name 'ProductCode'
        if ((Get-MsiProperty -MsiPath $candidateMsi[0].FullName -Name 'ProductName') -cne 'fragcap' -or (Get-MsiProperty -MsiPath $candidateMsi[0].FullName -Name 'ProductVersion') -cne $buildIdentity.version -or (Get-MsiProperty -MsiPath $candidateMsi[0].FullName -Name 'Manufacturer') -cne 'ShruggieTech' -or (Get-MsiProperty -MsiPath $candidateMsi[0].FullName -Name 'UpgradeCode') -cne '{7F3A2C4E-1D9B-4A6E-9C58-2B0E7D4F6A13}') { throw 'MSI metadata disagrees with the certified release identity' }
        Assert-MsiSourceUnlocked -MsiPath $candidateMsi[0].FullName
        Assert-MsiSourceUnlocked -MsiPath $predecessor
        $lifecycle = [System.Collections.Generic.List[object]]::new()
        $clean = Invoke-MsiOperation -Case 'clean-install' -Arguments @('/i', $candidateMsi[0].FullName, "INSTALLDIR=$installDirectory\") -LogPath (Join-Path $scratch 'clean-install.log')
        if ($RequireInstallationCa -and ((Test-Path -LiteralPath $preS185Roaming) -or (Test-Path -LiteralPath $preS185Local))) { throw 'first S185 installation left canonical pre-S185 user state' }
        foreach ($name in $userFixturePaths.Keys) {
            $path = $userFixturePaths[$name]
            [void][System.IO.Directory]::CreateDirectory([System.IO.Path]::GetDirectoryName($path))
            [System.IO.File]::WriteAllText($path, "S185 current user fixture: $name", [System.Text.UTF8Encoding]::new($false))
            $userDigests[$path] = Get-Sha256 -Path $path
        }
        if ($RequireInstallationCa) {
            $caStatus = (Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'ca', 'status') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json -Depth 16
            if ($caStatus.state -cne 'ready' -or [string]::IsNullOrWhiteSpace($caStatus.fingerprint)) { throw 'clean install did not provision one readable installation CA' }
            $installationCaFingerprint = [string]$caStatus.fingerprint
            [void](Invoke-Fragcap -Executable $zipExe -Arguments @('ca', 'rollback-install', '--msi-transaction', $currentProductCode) -Environment $cleanEnvironment)
            $committedStatus = (Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'ca', 'status') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json -Depth 16
            if ($committedStatus.state -cne 'ready' -or $committedStatus.fingerprint -cne $installationCaFingerprint) { throw 'a committed MSI creation receipt was still armed after clean install' }
        }
        Assert-ExactInstalledFiles -InstallDirectory $installDirectory -ReferenceDirectory $zipRoot -ExpectedPaths @($contract.shared_entries.path)
        if ((Get-ProductRegistrationCount -ProductCode $currentProductCode) -ne 1 -or (Get-SystemPathCount -ExpectedPath $installDirectory) -ne 1) { throw 'clean install did not create one exact product and PATH entry' }
        Test-UserFixture -Digests $userDigests
        if ($seededDefender -and -not (@((Get-MpPreference).ExclusionPath) -contains $installDirectory)) { throw 'clean install removed the pre-existing Defender exclusion' }
        $lifecycle.Add([pscustomobject]@{ id = 'clean-install'; terminal = 'passed'; cleanup = 'reconciled'; elapsed_seconds = [int]$clean.ElapsedSeconds; complete = $true })
        $installedExecutable = Join-Path $installDirectory 'fragcap.exe'
        $installedSmoke = Invoke-ControlledSmoke -Surface 'installed' -Executable $installedExecutable -ScratchRoot $scratch -BaseEnvironment $cleanEnvironment -ValidationManifest $validationManifest -RequireExactGameInspectionScope $requireExactGameInspectionScope -LegacyCalibrationReplay $legacyCalibrationReplay
        if ($RequireInstallationCa) {
            $pluginFixture = Join-Path $PSScriptRoot 'tests/Test-InstalledPluginHost.py'
            $pluginSmoke = Invoke-HiddenProcess -FilePath $pluginPython -ArgumentList @($pluginFixture, '--fragcap', $installedExecutable, '--python', $pluginPython, '--scratch-root', $scratch, '--expected-sha256', (Get-Sha256 -Path $zipExe)) -TimeoutSeconds 120 -Environment $cleanEnvironment
            if ($pluginSmoke.ExitCode -ne 0) { throw "installed plugin CLI smoke failed: $($pluginSmoke.Stderr.Substring(0, [math]::Min(300, $pluginSmoke.Stderr.Length)))" }
            $pluginSummary = $pluginSmoke.Stdout | ConvertFrom-Json -Depth 8
            if ($pluginSummary.fixture -cne 'installed_plugin_cli' -or $pluginSummary.status -cne 'passed' -or $pluginSummary.events -ne 1 -or -not $pluginSummary.ready -or -not $pluginSummary.wrong_stop_refused -or -not $pluginSummary.exact_stop -or $pluginSummary.terminal -cne 'complete' -or $pluginSummary.bulk_archives -ne 0) { throw 'installed plugin CLI smoke summary did not reconcile' }
            Write-ShruggieLog 'Installed MSI plugin CLI: READY, one streamed event, exact stop, and complete terminal verified.' -Level Success -Source PluginSmoke
        }
        if ($PSCmdlet.ShouldProcess((Join-Path $installDirectory 'NOTICE'), 'Delete owned file before repair')) { Remove-Item -LiteralPath (Join-Path $installDirectory 'NOTICE') -Force }
        if ($PSCmdlet.ShouldProcess((Join-Path $installDirectory 'LICENSE'), 'Alter owned file before repair')) { [System.IO.File]::WriteAllText((Join-Path $installDirectory 'LICENSE'), 'altered', [System.Text.UTF8Encoding]::new($false)) }
        $repair = Invoke-MsiOperation -Case 'repair' -Arguments @('/fa', $candidateMsi[0].FullName) -LogPath (Join-Path $scratch 'repair.log')
        if ($RequireInstallationCa) {
            $caStatus = (Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'ca', 'status') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json -Depth 16
            if ($caStatus.state -cne 'ready' -or $caStatus.fingerprint -cne $installationCaFingerprint) { throw 'MSI repair changed the installation CA' }
            [void](Invoke-Fragcap -Executable $zipExe -Arguments @('ca', 'rollback-install', '--msi-transaction', $currentProductCode) -Environment $cleanEnvironment)
            $afterRepairRollback = (Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'ca', 'status') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json -Depth 16
            if ($afterRepairRollback.state -cne 'ready' -or $afterRepairRollback.fingerprint -cne $installationCaFingerprint) { throw 'same-product repair rollback removed a reused installation CA' }
        }
        Assert-ExactInstalledFiles -InstallDirectory $installDirectory -ReferenceDirectory $zipRoot -ExpectedPaths @($contract.shared_entries.path)
        Test-UserFixture -Digests $userDigests
        $lifecycle.Add([pscustomobject]@{ id = 'repair'; terminal = 'passed'; cleanup = 'reconciled'; elapsed_seconds = [int]$repair.ElapsedSeconds; complete = $true })
        $reinstall = Invoke-MsiOperation -Case 'same-version-reinstall' -Arguments @('/i', $candidateMsi[0].FullName, "INSTALLDIR=$installDirectory\") -LogPath (Join-Path $scratch 'reinstall.log')
        if ($RequireInstallationCa) {
            $caStatus = (Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'ca', 'status') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json -Depth 16
            if ($caStatus.state -cne 'ready' -or $caStatus.fingerprint -cne $installationCaFingerprint) { throw 'MSI reinstall changed the installation CA' }
        }
        Assert-ExactInstalledFiles -InstallDirectory $installDirectory -ReferenceDirectory $zipRoot -ExpectedPaths @($contract.shared_entries.path)
        if ((Get-ProductRegistrationCount -ProductCode $currentProductCode) -ne 1 -or (Get-SystemPathCount -ExpectedPath $installDirectory) -ne 1) { throw 'same-version reinstall duplicated product state' }
        Test-UserFixture -Digests $userDigests
        $lifecycle.Add([pscustomobject]@{ id = 'same-version-reinstall'; terminal = 'passed'; cleanup = 'reconciled'; elapsed_seconds = [int]$reinstall.ElapsedSeconds; complete = $true })
        [void](Invoke-MsiOperation -Case 'reset-before-upgrade' -Arguments @('/x', $candidateMsi[0].FullName) -LogPath (Join-Path $scratch 'reset.log'))
        if ((Get-ProductRegistrationCount -ProductCode $currentProductCode) -ne 0 -or (Get-SystemPathCount -ExpectedPath $installDirectory) -ne 0) { throw 'reset before upgrade left candidate-owned state' }
        if ($seededDefender) {
            if (-not (@((Get-MpPreference).ExclusionPath) -contains $installDirectory)) { throw 'uninstall removed a pre-existing administrator-owned Defender exclusion' }
            if ($PSCmdlet.ShouldProcess($installDirectory, 'Remove the certification-seeded Defender exclusion before owned-effect testing')) { Remove-MpPreference -ExclusionPath $installDirectory; $seededDefender = $false }
        }
        [void](Invoke-MsiOperation -Case 'install-predecessor' -Arguments @('/i', $predecessor, "INSTALLDIR=$installDirectory\") -LogPath (Join-Path $scratch 'predecessor.log'))
        $upgrade = Invoke-MsiOperation -Case 'upgrade' -Arguments @('/i', $candidateMsi[0].FullName, "INSTALLDIR=$installDirectory\") -LogPath (Join-Path $scratch 'upgrade.log')
        Assert-ExactInstalledFiles -InstallDirectory $installDirectory -ReferenceDirectory $zipRoot -ExpectedPaths @($contract.shared_entries.path)
        if ((Get-ProductRegistrationCount -ProductCode $currentProductCode) -ne 1 -or (Get-ProductRegistrationCount -ProductCode $predecessorProductCode) -ne 0) { throw 'upgrade did not replace the predecessor product exactly' }
        Test-UserFixture -Digests $userDigests
        $lifecycle.Add([pscustomobject]@{ id = 'upgrade'; terminal = 'passed'; cleanup = 'reconciled'; elapsed_seconds = [int]$upgrade.ElapsedSeconds; complete = $true })
        $downgradeWatch = [System.Diagnostics.Stopwatch]::StartNew()
        [void](Invoke-MsiOperation -Case 'downgrade-refusal' -Arguments @('/i', $predecessor, "INSTALLDIR=$installDirectory\") -LogPath (Join-Path $scratch 'downgrade.log') -AllowedExitCodes @(1603, 1638))
        $downgradeWatch.Stop()
        if ((Get-ProductRegistrationCount -ProductCode $currentProductCode) -ne 1 -or (Get-ProductRegistrationCount -ProductCode $predecessorProductCode) -ne 0) { throw 'older predecessor was not refused without changing the current product' }
        Assert-ExactInstalledFiles -InstallDirectory $installDirectory -ReferenceDirectory $zipRoot -ExpectedPaths @($contract.shared_entries.path)
        Test-UserFixture -Digests $userDigests
        $lifecycle.Add([pscustomobject]@{ id = 'downgrade-refusal'; terminal = 'refused_as_expected'; cleanup = 'reconciled'; elapsed_seconds = [int][math]::Ceiling($downgradeWatch.Elapsed.TotalSeconds); complete = $true })
        $installedExecutable = Join-Path $installDirectory 'fragcap.exe'
        Import-Module (Join-Path $PSScriptRoot 'InstalledFieldTest.psm1') -Force
        $fieldProvenance = Get-FieldMsiProvenance -Executable $installedExecutable
        if ($fieldProvenance.state -ne 'msi_registered_path') {
            throw "installed field-test provenance disagrees with certified MSI: $($fieldProvenance.reason)"
        }
        $installedPe = Get-PeInspection -ExecutablePath $installedExecutable -Dumper $dumper -Policy $contract.pe_imports -Surface 'installed-msi'
        $installedIdentity = (Invoke-Fragcap -Executable $installedExecutable -Arguments @('__build-identity') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json
        if (-not $legacyCalibrationReplay) {
            Assert-DirectRouteHelp -Executable $installedExecutable -Environment $cleanEnvironment
        }
        if (($installedIdentity | ConvertTo-Json -Compress) -cne ($buildIdentity | ConvertTo-Json -Compress)) { throw 'installed executable identity differs from the portable executable identity' }
        $uninstall = Invoke-MsiOperation -Case 'uninstall' -Arguments @('/x', $candidateMsi[0].FullName) -LogPath (Join-Path $scratch 'uninstall.log')
        if ((Test-Path -LiteralPath $installDirectory) -or (Get-ProductRegistrationCount -ProductCode $currentProductCode) -ne 0 -or (Get-SystemPathCount -ExpectedPath $installDirectory) -ne 0) { throw 'uninstall left installer-owned files, registration, or PATH state' }
        $markerPath = 'HKLM:\Software\ShruggieTech\fragcap'
        $marker = Get-ItemProperty -LiteralPath $markerPath -Name 'FRAGCAP_DEFENDER_EXCLUSION_OWNER' -ErrorAction SilentlyContinue
        if ($null -ne $marker -and $marker.FRAGCAP_DEFENDER_EXCLUSION_OWNER) { throw 'uninstall left the Defender ownership marker' }
        if ($defenderAvailable -and (@((Get-MpPreference).ExclusionPath) -contains $installDirectory)) { throw 'uninstall left an installer-owned Defender exclusion' }
        Test-UserFixture -Digests $userDigests
        $lifecycle.Add([pscustomobject]@{ id = 'uninstall'; terminal = 'passed'; cleanup = 'reconciled'; elapsed_seconds = [int]$uninstall.ElapsedSeconds; complete = $true })
        [void](Invoke-MsiOperation -Case 'fresh-start-test-install' -Arguments @('/i', $candidateMsi[0].FullName, "INSTALLDIR=$installDirectory\") -LogPath (Join-Path $scratch 'fresh-start-install.log'))
        $installedExecutable = Join-Path $installDirectory 'fragcap.exe'
        $freshStartReport = Join-Path $scratch 'fresh-start-report.json'
        $roamingRoot = $fixtureRoamingRoot
        $localRoot = $fixtureLocalRoot
        $freshStartPreview = Invoke-Fragcap -Executable $installedExecutable -Arguments @('--json', 'fresh-start', '--scope', 'current-user', '--preview', '--installer-adapter', '--roaming-root', $roamingRoot, '--local-root', $localRoot) -Environment $cleanEnvironment
        $freshStartInventory = $freshStartPreview.Stdout | ConvertFrom-Json -Depth 32
        $freshStart = Invoke-Fragcap -Executable $installedExecutable -Arguments @('--json', 'fresh-start', '--scope', 'current-user', '--installer-adapter', '--roaming-root', $roamingRoot, '--local-root', $localRoot, '--confirm', $freshStartInventory.inventory_id, '--yes', '--report', $freshStartReport) -Environment $cleanEnvironment -AllowedExitCodes @(0, 1)
        $freshStartResult = $freshStart.Stdout | ConvertFrom-Json -Depth 32
        if ($freshStart.ExitCode -ne 0 -or $freshStartResult.status -cne 'complete' -or -not (Test-Path -LiteralPath $freshStartReport)) {
            $freshStartDetail = $freshStartResult | ConvertTo-Json -Depth 32 -Compress
            throw "confirmed current-user fresh start did not produce a complete report: $freshStartDetail"
        }
        if ((Test-Path -LiteralPath $roamingRoot) -or (Test-Path -LiteralPath $localRoot)) { throw 'confirmed current-user fresh start left canonical fragcap data' }
        if (-not (Test-Path -LiteralPath $userFixturePaths['extcap-registration'])) { throw 'fresh start removed independently managed Wireshark extcap registration' }
        if (-not (Test-Path -LiteralPath $portableSmokeLocalDb) -or -not (Test-Path -LiteralPath $portableSmokeBundle)) { throw 'fresh start removed custom database or bundle paths' }
        $msiStorageRoot = if ($legacyStorageReplay) { Join-Path ([System.Environment]::GetFolderPath('UserProfile')) 'AppData' } else { Join-Path ([System.Environment]::GetFolderPath('UserProfile')) '.fragcap' }
        $msiRoamingRoot = if ($legacyStorageReplay) { Join-Path $msiStorageRoot 'Roaming\fragcap' } else { Join-Path $msiStorageRoot 'roaming' }
        $msiLocalRoot = if ($legacyStorageReplay) { Join-Path $msiStorageRoot 'Local\fragcap' } else { Join-Path $msiStorageRoot 'local' }
        if ((Test-Path -LiteralPath $msiRoamingRoot) -or (Test-Path -LiteralPath $msiLocalRoot)) { throw 'MSI fresh-start certification requires initially absent runner data roots' }
        if ($RequireInstallationCa) { Invoke-InstalledSlowTiming -Executable $installedExecutable -LegacyCalibrationReplay $legacyCalibrationReplay }
        if (-not $legacyStorageReplay) { Invoke-DefaultStorageReadback -Executable $installedExecutable -ScratchRoot $scratch }
        [void][System.IO.Directory]::CreateDirectory($msiRoamingRoot)
        [void][System.IO.Directory]::CreateDirectory($msiLocalRoot)
        [System.IO.File]::WriteAllText((Join-Path $msiRoamingRoot 'settings.json'), 'MSI fresh-start fixture', [System.Text.UTF8Encoding]::new($false))
        [System.IO.File]::WriteAllText((Join-Path $msiLocalRoot 'cache.bin'), 'MSI fresh-start fixture', [System.Text.UTF8Encoding]::new($false))
        [void](Invoke-MsiOperation -Case 'fresh-start-test-uninstall' -Arguments @('/x', $candidateMsi[0].FullName, 'FRAGCAP_FRESH_START=1', 'FRAGCAP_FRESH_START_SCOPE=current-user') -LogPath (Join-Path $scratch 'fresh-start-uninstall.log'))
        if ((Test-Path -LiteralPath $msiRoamingRoot) -or (Test-Path -LiteralPath $msiLocalRoot) -or (Get-ProductRegistrationCount -ProductCode $currentProductCode) -ne 0 -or (Test-Path -LiteralPath $installDirectory)) { throw 'MSI fresh-start uninstall did not remove exact initiating-user and installer-owned state' }
        [void](Invoke-MsiOperation -Case 'clean-reinstall-after-fresh-start' -Arguments @('/i', $candidateMsi[0].FullName, "INSTALLDIR=$installDirectory\") -LogPath (Join-Path $scratch 'clean-reinstall.log'))
        $cleanLocalDb = Join-Path $fixtureRoamingRoot 'local.db'
        $cleanListing = Invoke-Fragcap -Executable (Join-Path $installDirectory 'fragcap.exe') -Arguments @('targets', 'list') -Environment $cleanEnvironment
        if ($cleanListing.Stdout -match 'S131 user-owned fixture' -or -not (Test-Path -LiteralPath $cleanLocalDb)) { throw 'clean reinstall restored prior local target state' }
        [void](Invoke-MsiOperation -Case 'clean-reinstall-final-uninstall' -Arguments @('/x', $candidateMsi[0].FullName) -LogPath (Join-Path $scratch 'clean-reinstall-uninstall.log'))
        if ($RequireInstallationCa) {
            $caStatus = (Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'ca', 'status') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json -Depth 16
            if ($caStatus.state -cne 'ready' -or $caStatus.fingerprint -cne $installationCaFingerprint) { throw 'ordinary uninstall revoked or changed the installation CA' }
            [void](Invoke-Fragcap -Executable $zipExe -Arguments @('ca', 'remove', '--fingerprint', $installationCaFingerprint, '--yes') -Environment $cleanEnvironment)
            $caAfterRemove = (Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'ca', 'status') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json -Depth 16
            if ($caAfterRemove.state -cne 'not-provisioned') { throw 'explicit CA removal did not clear the exact installation identity' }
            $rollbackTransaction = '{' + [guid]::NewGuid().ToString() + '}'
            $wrongTransaction = '{' + [guid]::NewGuid().ToString() + '}'
            [void](Invoke-Fragcap -Executable $zipExe -Arguments @('ca', 'install', '--msi-transaction', $rollbackTransaction) -Environment $cleanEnvironment)
            $rollbackReady = (Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'ca', 'status') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json -Depth 16
            if ($rollbackReady.state -cne 'ready' -or $rollbackReady.fingerprint -ceq $installationCaFingerprint) { throw 'separate rollback fixture did not create one new installation CA' }
            [void](Invoke-Fragcap -Executable $zipExe -Arguments @('ca', 'rollback-install', '--msi-transaction', $wrongTransaction) -Environment $cleanEnvironment)
            $rollbackRetained = (Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'ca', 'status') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json -Depth 16
            if ($rollbackRetained.state -cne 'ready' -or $rollbackRetained.fingerprint -cne $rollbackReady.fingerprint) { throw 'unrelated MSI transaction removed or changed the installation CA' }
            [void](Invoke-Fragcap -Executable $zipExe -Arguments @('ca', 'rollback-install', '--msi-transaction', $rollbackTransaction) -Environment $cleanEnvironment)
            $rollbackAbsent = (Invoke-Fragcap -Executable $zipExe -Arguments @('--json', 'ca', 'status') -Environment $cleanEnvironment).Stdout | ConvertFrom-Json -Depth 16
            if ($rollbackAbsent.state -cne 'not-provisioned') { throw 'exact MSI transaction rollback left a trusted root or signer' }
        }
        if ((Get-ProductRegistrationCount -ProductCode $currentProductCode) -ne 0 -or (Test-Path -LiteralPath $installDirectory)) { throw 'fresh-start clean-reinstall proof left installer-owned state' }
        $artifactRows = @(
            [pscustomobject]@{ id = 'portable-zip'; filename = $candidateZip[0].Name; size_bytes = $candidateZip[0].Length; sha256 = Get-Sha256 -Path $candidateZip[0].FullName; signature = 'not_applicable'; complete = $true },
            [pscustomobject]@{ id = 'windows-msi'; filename = $candidateMsi[0].Name; size_bytes = $candidateMsi[0].Length; sha256 = Get-Sha256 -Path $candidateMsi[0].FullName; signature = 'not_signed'; complete = $true },
            [pscustomobject]@{ id = 'standalone-catalog'; filename = $catalog[0].Name; size_bytes = $catalog[0].Length; sha256 = Get-Sha256 -Path $catalog[0].FullName; signature = 'not_applicable'; complete = $true },
            [pscustomobject]@{ id = 'portable-zip-checksum'; filename = "$($candidateZip[0].Name).sha256"; size_bytes = (Get-Item -LiteralPath "$($candidateZip[0].FullName).sha256").Length; sha256 = Get-Sha256 -Path "$($candidateZip[0].FullName).sha256"; signature = 'not_applicable'; complete = $true },
            [pscustomobject]@{ id = 'windows-msi-checksum'; filename = "$($candidateMsi[0].Name).sha256"; size_bytes = (Get-Item -LiteralPath "$($candidateMsi[0].FullName).sha256").Length; sha256 = Get-Sha256 -Path "$($candidateMsi[0].FullName).sha256"; signature = 'not_applicable'; complete = $true },
            [pscustomobject]@{ id = 'standalone-catalog-checksum'; filename = "$($catalog[0].Name).sha256"; size_bytes = (Get-Item -LiteralPath "$($catalog[0].FullName).sha256").Length; sha256 = Get-Sha256 -Path "$($catalog[0].FullName).sha256"; signature = 'not_applicable'; complete = $true }
        )
        $entryRows = @($contract.shared_entries | ForEach-Object { $entryFile = Get-Item -LiteralPath (Join-Path $zipRoot $_.path); [pscustomobject]@{ path = $_.path; role = $_.role; size_bytes = $entryFile.Length; sha256 = Get-Sha256 -Path $entryFile.FullName; signature = $_.signature; complete = $true } })
        $reportIdentity = [ordered]@{ product = $contract.release_identity.product; target = $contract.release_identity.target; architecture = $contract.release_identity.architecture; pe_machine = $contract.release_identity.pe_machine; features = @($contract.release_identity.features); deep_capture_backend = $contract.release_identity.deep_capture_backend }
        $report = [ordered]@{ schema_version = 4; contract_sha256 = Get-Sha256 -Path $contractFile; release_identity = $reportIdentity; build_identity = $buildIdentity; artifacts = $artifactRows; entries = $entryRows; pe_inspections = @($zipPe, $installedPe); smokes = @($portableSmoke, $installedSmoke); lifecycle = @($lifecycle); fresh_start = [ordered]@{ preserve_by_default = $true; current_user_cleanup = $true; custom_paths_preserved = $true; deep_capture_reconciled = $true; clean_reinstall = $true; complete = $true }; findings = @(); complete = $true }
        $json = $report | ConvertTo-Json -Depth 16
        if ([System.Text.Encoding]::UTF8.GetByteCount($json) -gt [int]$contract.report_limits.max_report_bytes) { throw 'certification report exceeds its byte bound' }
        [void][System.IO.Directory]::CreateDirectory([System.IO.Path]::GetDirectoryName($reportFile))
        [System.IO.File]::WriteAllText($reportFile, "$json`n", [System.Text.UTF8Encoding]::new($false))
        Write-ShruggieLog 'Final package bytes and installer lifecycle are certified.' -Level Success -Source Complete
        exit 0
    } catch {
        Write-ShruggieLog "$($_.Exception.Message) [$($_.InvocationInfo.ScriptLineNumber)]" -Level Error -Source Certification
        exit 1
    } finally {
        foreach ($smokeFirewallRuleName in @($script:SmokeFirewallRules)) {
            if ($PSCmdlet.ShouldProcess($smokeFirewallRuleName, 'Remove package-certification smoke firewall rule during final cleanup')) { try { Remove-NetFirewallRule -Name $smokeFirewallRuleName -ErrorAction Stop; [void]$script:SmokeFirewallRules.Remove($smokeFirewallRuleName) } catch { Write-ShruggieLog "Firewall cleanup failed: $($_.Exception.Message)" -Level Warn -Source Cleanup } }
        }
        foreach ($cleanupProductCode in @($currentProductCode, $predecessorProductCode) | Where-Object { $_ } | Select-Object -Unique) {
            if ((Get-ProductRegistrationCount -ProductCode $cleanupProductCode) -gt 0 -and $PSCmdlet.ShouldProcess($cleanupProductCode, 'Uninstall registered certification product during final cleanup')) {
                try {
                    $cleanupResult = Invoke-HiddenProcess -FilePath "$env:SystemRoot\System32\msiexec.exe" -ArgumentList @('/x', $cleanupProductCode, '/qn', '/norestart') -TimeoutSeconds 600
                    if (@(0, 1605, 3010) -notcontains $cleanupResult.ExitCode) { Write-ShruggieLog "Cleanup uninstall for $cleanupProductCode exited $($cleanupResult.ExitCode)." -Level Warn -Source Cleanup }
                } catch { Write-ShruggieLog "Cleanup uninstall for $cleanupProductCode failed: $($_.Exception.Message)" -Level Warn -Source Cleanup }
            }
        }
        if ($installDirectory) {
            $cleanupMarkerPath = 'HKLM:\Software\ShruggieTech\fragcap'
            $cleanupMarker = Get-ItemProperty -LiteralPath $cleanupMarkerPath -Name 'FRAGCAP_DEFENDER_EXCLUSION_OWNER' -ErrorAction SilentlyContinue
            if ($null -ne $cleanupMarker -and $cleanupMarker.FRAGCAP_DEFENDER_EXCLUSION_OWNER -eq $installDirectory -and $PSCmdlet.ShouldProcess($installDirectory, 'Remove exact installer-owned Defender state during final cleanup')) {
                try {
                    Remove-MpPreference -ExclusionPath $installDirectory -ErrorAction SilentlyContinue
                    if (-not (@((Get-MpPreference).ExclusionPath) -contains $installDirectory)) { Remove-ItemProperty -LiteralPath $cleanupMarkerPath -Name 'FRAGCAP_DEFENDER_EXCLUSION_OWNER' -Force -ErrorAction SilentlyContinue }
                } catch { Write-ShruggieLog "Installer-owned Defender cleanup failed: $($_.Exception.Message)" -Level Warn -Source Cleanup }
            }
        }
        if ($seededDefender -and $installDirectory -and $PSCmdlet.ShouldProcess($installDirectory, 'Remove certification-seeded Defender exclusion during final cleanup')) { try { Remove-MpPreference -ExclusionPath $installDirectory -ErrorAction SilentlyContinue } catch { Write-ShruggieLog "Defender cleanup failed: $($_.Exception.Message)" -Level Warn -Source Cleanup } }
        if ($scratch -and (Test-Path -LiteralPath $scratch) -and $PSCmdlet.ShouldProcess($scratch, 'Remove package-certification scratch directory')) { Remove-Item -LiteralPath $scratch -Recurse -Force -ErrorAction SilentlyContinue }
    }

#_______________________________________________________________________________
## End of script
