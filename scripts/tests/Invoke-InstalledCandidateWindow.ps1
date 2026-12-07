# SPDX-License-Identifier: Apache-2.0
<#
.SYNOPSIS
    Qualify an MSI-installed Capture candidate in one no-game window.
.DESCRIPTION
    Run from an already elevated, hidden PowerShell 7 process. This script
    temporarily replaces the registered public MSI with an exact candidate,
    runs the maintained installed field runner against an existing inactive
    target, and restores the original MSI in a finally block. It never starts
    Steam, a game, or the declared target. No target store override, packet
    output, report file, network trace, or fresh-start option is supplied.

    Both MSI logs use exact, preapproved paths with existing parent directories.
    Logs remain available after failure. Windows Installer, Capture, and the
    field runner are hidden and bounded. A no-game acquisition timeout is an
    expected incomplete field verdict, not a successful capture.
.PARAMETER CandidateMsi
    Exact candidate MSI path. Alias: c.
.PARAMETER CandidateMsiSha256
    Expected SHA-256 of the candidate MSI. Alias: m.
.PARAMETER CandidateExeSha256
    Expected SHA-256 of the candidate's installed executable. Alias: e.
.PARAMETER PublicMsi
    Exact original release MSI path for restoration. Alias: p.
.PARAMETER PublicMsiSha256
    Expected SHA-256 of the original release MSI. Alias: n.
.PARAMETER InstalledExe
    Currently registered public executable path. Alias: i.
.PARAMETER OriginalExeSha256
    Expected SHA-256 of the currently installed public executable. Alias: o.
.PARAMETER CandidateInstallDir
    Exact approved, initially absent candidate installation directory. Alias: d.
.PARAMETER CandidateLogPath
    Exact approved, initially absent candidate MSI log file. Alias: a.
.PARAMETER RestoreLogPath
    Exact approved, initially absent restore MSI log file. Alias: b.
.PARAMETER TargetId
    Durable stable ID (not the displayed list position) of an already
    registered, inactive target. Alias: t.
.PARAMETER TargetExecutable
    Exact executable in that target's single resolved launch entry. It must be
    installed but not running before installation or arming. Alias: x.
.PARAMETER WaitSeconds
    Bounded target acquisition wait, default 8 seconds. Alias: w.
.PARAMETER DurationSeconds
    Bounded Capture duration from arm, default 20 seconds. It must exceed the
    acquisition wait so a missing target ends by acquisition timeout. Alias: u.
.PARAMETER Loopback
    Include the loopback adapter for a controlled no-game fixture. This does
    not qualify ordinary default adapter selection.
.PARAMETER PreflightOnly
    Run all read-only checks and exit before elevation or MSI effects. Alias: f.
.PARAMETER Help
    Show this help. Alias: h.
.EXAMPLE
    .\Invoke-InstalledCandidateWindow.ps1 -Help
    Review the effect and required exact path arguments.
.EXAMPLE
    .\Invoke-InstalledCandidateWindow.ps1 -CandidateMsi $candidate `
        -CandidateMsiSha256 $candidateHash -CandidateExeSha256 $exeHash `
        -PublicMsi $release -PublicMsiSha256 $releaseHash `
        -InstalledExe $installed -OriginalExeSha256 $installedHash `
        -CandidateInstallDir $approvedInstall `
        -CandidateLogPath $approvedCandidateLog `
        -RestoreLogPath $approvedRestoreLog -TargetId $id `
        -TargetExecutable $absentExe
    Run the approved single-window no-game test.
#>
[CmdletBinding(SupportsShouldProcess=$true,ConfirmImpact='Low',DefaultParameterSetName='Default')]
Param(
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('c')][string]$CandidateMsi,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('m')][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$CandidateMsiSha256,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('e')][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$CandidateExeSha256,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('p')][string]$PublicMsi,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('n')][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$PublicMsiSha256,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('i')][string]$InstalledExe,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('o')][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$OriginalExeSha256,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('d')][string]$CandidateInstallDir,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('a')][string]$CandidateLogPath,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('b')][string]$RestoreLogPath,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('t')][ValidatePattern('^[0-9]+$')][string]$TargetId,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('x')][string]$TargetExecutable,
    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias('w')][ValidateRange(3,60)][int]$WaitSeconds = 8,
    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias('u')][ValidateRange(1,60)][int]$DurationSeconds = 20,
    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Switch]$Loopback,
    [Parameter(Mandatory=$false,ParameterSetName='Default')]
    [Alias('f')][Switch]$PreflightOnly,
    [Parameter(Mandatory=$true,ParameterSetName='HelpText')]
    [Alias('h')][Switch]$Help
)
#_______________________________________________________________________________
## Declare Functions

    function Assert-WindowCondition {
        [CmdletBinding()]
        Param([bool]$Condition, [string]$Message)
        if (-not $Condition) { throw $Message }
    }

    function Assert-WindowTimeoutOrder {
        [CmdletBinding()]
        Param([int]$WaitSeconds, [int]$DurationSeconds)
        Assert-WindowCondition ($WaitSeconds -lt $DurationSeconds) `
            'no-game acquisition timeout requires wait shorter than duration'
    }

    function Assert-WindowHash {
        [CmdletBinding()]
        Param([string]$Path, [string]$Expected, [string]$Label)
        Assert-WindowCondition ([System.IO.File]::Exists($Path)) `
            "$Label is absent"
        $actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
        Assert-WindowCondition ($actual -ieq $Expected) `
            "$Label SHA-256 differs from the approved value"
    }

    function Get-WindowDiagnosticTail {
        [CmdletBinding()]
        Param([AllowEmptyString()][string]$Text,
            [string[]]$SensitiveValues = @(),
            [string]$TargetId = '')
        if ([string]::IsNullOrEmpty($Text)) { return '' }
        # The field child is already bounded. Keep only a short diagnostic
        # projection in the window result, with local paths and target identity
        # removed before taking the tail (which could otherwise split a secret).
        $clean = [regex]::Replace($Text,
            '(?im)(?:[a-z]:\\|\\\\)[^\r\n]*?(?=:\s|:\d+\s+char:\d+|\r?$)',
            '<local-path>')
        foreach ($value in @($SensitiveValues | Where-Object { $_ } |
                Sort-Object { $_.Length } -Descending)) {
            $clean = $clean.Replace($value, '<redacted>')
        }
        if ($TargetId) {
            $clean = [regex]::Replace($clean,
                '(?<!\d)' + [regex]::Escape($TargetId) + '(?!\d)',
                '<target-id>')
        }
        $clean = [regex]::Replace($clean,
            '(?i)\b(?:https?|steam)://\S+', '<url>')
        if ($clean.Length -gt 4096) {
            return '<truncated> ' + $clean.Substring($clean.Length - 4096)
        }
        return $clean
    }

    function Invoke-WindowChild {
        [CmdletBinding()]
        Param([string]$FilePath, [string[]]$Arguments, [int]$TimeoutSeconds,
            [string]$StartupEvidencePath, [int]$StartupSeconds = 0,
            [string]$RawArguments)
        $info = [System.Diagnostics.ProcessStartInfo]::new($FilePath)
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
        $info.RedirectStandardOutput = $true
        $info.RedirectStandardError = $true
        if ($PSBoundParameters.ContainsKey('RawArguments')) {
            Assert-WindowCondition (($null -eq $Arguments -or
                $Arguments.Count -eq 0) -and
                -not [string]::IsNullOrWhiteSpace($RawArguments)) `
                'raw child arguments cannot be mixed with argument-list values'
            $info.Arguments = $RawArguments
        } else {
            foreach ($argument in $Arguments) {
                [void]$info.ArgumentList.Add($argument)
            }
        }
        $child = [System.Diagnostics.Process]::new()
        $child.StartInfo = $info
        $watch = [System.Diagnostics.Stopwatch]::StartNew()
        try {
            if ($StartupEvidencePath) {
                Assert-WindowCondition ($StartupSeconds -gt 0 -and
                    $StartupSeconds -lt $TimeoutSeconds) `
                    'startup evidence needs a shorter positive bound'
            }
            Assert-WindowCondition $child.Start() 'hidden child failed to start'
            $out = $child.StandardOutput.ReadToEndAsync()
            $err = $child.StandardError.ReadToEndAsync()
            if ($StartupEvidencePath) {
                while (-not [System.IO.File]::Exists($StartupEvidencePath) -and
                    -not $child.HasExited -and
                    $watch.Elapsed.TotalSeconds -lt $StartupSeconds) {
                    [void]$child.WaitForExit(100)
                }
                if (-not [System.IO.File]::Exists($StartupEvidencePath) -and
                    -not $child.HasExited) {
                    try { $child.Kill($true) }
                    catch { if (-not $child.HasExited) { throw } }
                    [void]$child.WaitForExit(5000)
                    throw "hidden child produced no startup evidence within $StartupSeconds seconds"
                }
            }
            $remaining = [Math]::Max(1, [int](
                $TimeoutSeconds * 1000 - $watch.ElapsedMilliseconds))
            if (-not $child.WaitForExit($remaining)) {
                try { $child.Kill($true) }
                catch { if (-not $child.HasExited) { throw } }
                [void]$child.WaitForExit(5000)
                throw 'hidden child exceeded its finite bound'
            }
            # A descendant can retain an inherited output pipe after the exact
            # child exits. Do not let that keep this maintenance window open.
            $drainWatch = [System.Diagnostics.Stopwatch]::StartNew()
            if (-not $out.Wait(5000)) {
                throw 'hidden child stdout did not close within its finite bound'
            }
            $drainMs = [Math]::Max(1, [int](
                5000 - $drainWatch.ElapsedMilliseconds))
            if (-not $err.Wait($drainMs)) {
                throw 'hidden child stderr did not close within its finite bound'
            }
            return [pscustomobject]@{
                exit_code = $child.ExitCode
                stdout = $out.GetAwaiter().GetResult()
                stderr = $err.GetAwaiter().GetResult()
            }
        } finally { $child.Dispose() }
    }

    function Get-WindowMsiProperty {
        [CmdletBinding()]
        Param([string]$Path, [string]$Name)
        $installer = $null
        $database = $null
        $view = $null
        $record = $null
        try {
            $installer = New-Object -ComObject WindowsInstaller.Installer
            $database = $installer.GetType().InvokeMember(
                'OpenDatabase','InvokeMethod',$null,$installer,@($Path,0))
            $query = "SELECT ``Value`` FROM ``Property`` WHERE ``Property``='$Name'"
            $view = $database.GetType().InvokeMember(
                'OpenView','InvokeMethod',$null,$database,@($query))
            [void]$view.GetType().InvokeMember(
                'Execute','InvokeMethod',$null,$view,$null)
            $record = $view.GetType().InvokeMember(
                'Fetch','InvokeMethod',$null,$view,$null)
            Assert-WindowCondition ($null -ne $record) `
                'MSI identity property is absent'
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

    function Assert-WindowMsiUnlocked {
        [CmdletBinding()]
        Param([string]$Path)
        $stream = $null
        try {
            $stream = [System.IO.File]::Open($Path,
                [System.IO.FileMode]::Open,
                [System.IO.FileAccess]::Read,
                [System.IO.FileShare]::None)
        } catch {
            throw "MSI identity preflight could not obtain an exclusive read handle: $Path"
        } finally {
            if ($null -ne $stream) { $stream.Dispose() }
        }
    }

    function Test-WindowProductRegistered {
        [CmdletBinding()]
        Param([string]$ProductCode)
        foreach ($root in @(
                'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall',
                'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall')) {
            if (Test-Path -LiteralPath (Join-Path $root $ProductCode)) {
                return $true
            }
        }
        return $false
    }

    function Assert-WindowInstallerQuiescent {
        [CmdletBinding()]
        Param()
        # A timed-out client may leave a service-side transaction behind.
        # Check twice before reading state or starting a restoration MSI.
        foreach ($sample in 1..2) {
            $service = @(Get-CimInstance Win32_Service -Filter `
                "Name = 'msiserver'" -ErrorAction Stop)
            Assert-WindowCondition ($service.Count -eq 1) `
                'Windows Installer service identity is unavailable'
            $serverPid = [int]$service[0].ProcessId
            $clients = @(Get-CimInstance Win32_Process -Filter `
                "Name = 'msiexec.exe'" -ErrorAction Stop |
                Where-Object { [int]$_.ProcessId -ne $serverPid })
            Assert-WindowCondition ($clients.Count -eq 0) `
                'Windows Installer client remains active'
            foreach ($name in @('_MSIExecute','Global\_MSIExecute')) {
                $mutex = $null
                try {
                    $mutex = [System.Threading.Mutex]::OpenExisting($name)
                } catch [System.Threading.WaitHandleCannotBeOpenedException] {
                    continue
                }
                try {
                    $acquired = $mutex.WaitOne(0)
                    Assert-WindowCondition $acquired `
                        'Windows Installer execution mutex remains held'
                    $mutex.ReleaseMutex()
                } catch [System.Threading.AbandonedMutexException] {
                    $mutex.ReleaseMutex()
                    throw 'Windows Installer execution mutex was abandoned'
                } finally {
                    $mutex.Dispose()
                }
            }
            if ($sample -eq 1) {
                [System.Threading.Thread]::Sleep(250)
            }
        }
    }

    function Get-WindowCaState {
        [CmdletBinding()]
        Param([string]$Executable)
        $read = Invoke-WindowChild $Executable @('--json','ca','status') 30
        Assert-WindowCondition ($read.exit_code -in @(0,1)) `
            'installation CA status probe failed'
        $data = $read.stdout | ConvertFrom-Json -AsHashtable
        Assert-WindowCondition ($null -ne $data.state) `
            'installation CA state is absent'
        return [pscustomobject]@{
            state = $data.state
            fingerprint = $data.fingerprint
        }
    }

    function Get-WindowDefaultSessions {
        [CmdletBinding()]
        Param([string]$Executable)
        $read = Invoke-WindowChild $Executable @('doctor','--json') 60
        $rows = @($read.stdout -split "`r?`n" | Where-Object { $_ } |
            ForEach-Object {
                try { ConvertFrom-Json $_ -AsHashtable }
                catch { $null }
            } | Where-Object {
                $_ -is [hashtable] -and $_.ContainsKey('storage')
            })
        $session = @($rows | Where-Object {
            $_.name -eq 'session storage location'
        })
        Assert-WindowCondition ($session.Count -eq 1 -and
            $session[0].storage.source -eq 'current-user default' -and
            $session[0].storage.redirected -eq $false) `
            'Doctor did not prove default session storage'
        $path = [string]$session[0].storage.selected
        Assert-WindowCondition ([System.IO.Path]::IsPathFullyQualified($path)) `
            'default session storage path is unavailable'
        $items = @()
        if ([System.IO.Directory]::Exists($path)) {
            $items = @(Get-ChildItem -LiteralPath $path -Force |
                ForEach-Object { $_.Name } | Sort-Object)
        }
        return [pscustomobject]@{ path = $path; items = @($items) }
    }

    function Assert-WindowTargetAbsent {
        [CmdletBinding()]
        Param([string]$Executable, [string]$Id, [string]$ExpectedPath)
        $read = Invoke-WindowChild $Executable `
            @('--json','targets','export','--id',$Id) 30
        Assert-WindowCondition ($read.exit_code -eq 0) `
            'selected stored target could not be exported'
        $entries = @(ConvertFrom-Json $read.stdout -AsHashtable)
        Assert-WindowCondition ($entries.Count -eq 1 -and
            [string]$entries[0].stable_id -eq $Id) `
            'selected target stable ID did not resolve exactly'
        $launch = @()
        if ($entries[0].ContainsKey('launch_entries') -and
            $null -ne $entries[0].launch_entries) {
            $launch = @($entries[0].launch_entries)
        }
        $declared = if ($launch.Count -eq 1 -and
            $launch[0].ContainsKey('executable') -and
            $launch[0].executable) {
            [string]$launch[0].executable
        } else {
            [string]$entries[0].executable_hint
        }
        Assert-WindowCondition (-not [string]::IsNullOrWhiteSpace($declared)) `
            'selected target has no executable evidence'
        if (-not [System.IO.Path]::IsPathFullyQualified($declared)) {
            $root = [string]$entries[0].install_root
            Assert-WindowCondition ([System.IO.Path]::IsPathFullyQualified($root)) `
                'relative target executable has no absolute install root'
            $root = [System.IO.Path]::GetFullPath($root).TrimEnd(
                [char[]]@('\','/')) + '\'
            $declared = [System.IO.Path]::GetFullPath(
                (Join-Path $root $declared))
            Assert-WindowCondition ($declared.StartsWith($root,
                [StringComparison]::OrdinalIgnoreCase)) `
                'relative target executable escapes its install root'
        }
        $resolved = [System.IO.Path]::GetFullPath($declared)
        Assert-WindowCondition (
            $resolved -ieq
            [System.IO.Path]::GetFullPath($ExpectedPath) -and
            [System.IO.File]::Exists($ExpectedPath)) `
            'selected target executable does not match the installed file'
        $image = [System.IO.Path]::GetFileName($ExpectedPath)
        $running = @(Get-CimInstance Win32_Process -Filter `
            "Name = '$($image.Replace("'","''"))'")
        foreach ($process in $running) {
            Assert-WindowCondition (-not [string]::IsNullOrWhiteSpace(
                $process.ExecutablePath)) `
                'same-named process has an unknown executable path'
            Assert-WindowCondition (
                [System.IO.Path]::GetFullPath($process.ExecutablePath) -ine
                [System.IO.Path]::GetFullPath($ExpectedPath)) `
                'selected target process is already active'
        }
    }

    function Get-WindowHostState {
        [CmdletBinding()]
        Param([string]$Executable)
        $provenance = Get-FieldMsiProvenance $Executable
        $defender = @((Get-MpPreference -ErrorAction Stop).ExclusionPath |
            Sort-Object -Unique)
        $ownership = Get-ItemProperty -LiteralPath `
            'HKLM:\Software\ShruggieTech\fragcap' `
            -Name FRAGCAP_DEFENDER_EXCLUSION_OWNER `
            -ErrorAction SilentlyContinue
        $marker = if ($null -ne $ownership -and
            $null -ne $ownership.PSObject.Properties[
                'FRAGCAP_DEFENDER_EXCLUSION_OWNER']) {
            $ownership.FRAGCAP_DEFENDER_EXCLUSION_OWNER
        } else { $null }
        return [pscustomobject]@{
            product = $provenance.product_code
            registration = $provenance.state
            registered_path = $provenance.component_path
            exe_hash = (Get-FileHash -LiteralPath $Executable `
                -Algorithm SHA256).Hash
            ca = Get-WindowCaState $Executable
            path = [Environment]::GetEnvironmentVariable('Path','Machine')
            defender = @($defender)
            defender_marker = $marker
            sessions = Get-WindowDefaultSessions $Executable
        }
    }

    function Get-WindowPathProjection {
        [CmdletBinding()]
        Param([string]$MachinePath, [string]$PublicDir,
            [string]$CandidateDir)
        $foreign = [System.Collections.Generic.List[string]]::new()
        $publicCount = 0
        $candidateCount = 0
        $publicKey = $PublicDir.TrimEnd([char]'\')
        $candidateKey = $CandidateDir.TrimEnd([char]'\')
        foreach ($segment in $MachinePath.Split([char]';')) {
            $key = $segment.TrimEnd([char]'\')
            if ([string]::Equals($key,$publicKey,
                    [StringComparison]::OrdinalIgnoreCase)) {
                $publicCount++
            } elseif ([string]::Equals($key,$candidateKey,
                    [StringComparison]::OrdinalIgnoreCase)) {
                $candidateCount++
            } else {
                $foreign.Add($segment)
            }
        }
        return [pscustomobject]@{
            foreign = @($foreign)
            public_count = $publicCount
            candidate_count = $candidateCount
        }
    }

    function Assert-WindowPathRestored {
        [CmdletBinding()]
        Param([string]$BeforePath, [string]$AfterPath,
            [string]$PublicDir, [string]$CandidateDir)
        $before = Get-WindowPathProjection $BeforePath $PublicDir $CandidateDir
        $after = Get-WindowPathProjection $AfterPath $PublicDir $CandidateDir
        Assert-WindowCondition ($before.public_count -eq 1 -and
            $before.candidate_count -eq 0 -and
            $after.public_count -eq 1 -and
            $after.candidate_count -eq 0) `
            'machine PATH has missing, duplicate, or candidate installer entries'
        Assert-WindowCondition ($before.foreign.Count -eq
            $after.foreign.Count) `
            'machine PATH gained or lost a non-installer entry'
        for ($index = 0; $index -lt $before.foreign.Count; $index++) {
            Assert-WindowCondition ([string]::Equals(
                $before.foreign[$index],$after.foreign[$index],
                [StringComparison]::Ordinal)) `
                'machine PATH changed a non-installer entry or its order'
        }
    }

    function Assert-WindowRestored {
        [CmdletBinding()]
        Param($Before, $After, [string]$ExpectedHash,
            [string]$CandidateInstallDir)
        Assert-WindowCondition ($After.registration -eq 'msi_registered_path' `
            -and $After.product -ieq $Before.product -and
            $After.registered_path -ieq $Before.registered_path -and
            $After.exe_hash -ieq $ExpectedHash) `
            'public MSI registration or executable was not restored'
        Assert-WindowCondition ($After.ca.state -eq $Before.ca.state -and
            $After.ca.fingerprint -eq $Before.ca.fingerprint) `
            'installation CA state differs after restoration'
        Assert-WindowPathRestored $Before.path $After.path `
            ([System.IO.Path]::GetDirectoryName($Before.registered_path)) `
            $CandidateInstallDir
        Assert-WindowCondition ($After.defender_marker -eq
            $Before.defender_marker -and
            (@($After.defender) -join "`n") -ceq
            (@($Before.defender) -join "`n")) `
            'Defender exclusions or ownership marker differ after restoration'
        Assert-WindowCondition ($After.sessions.path -ieq
            $Before.sessions.path -and
            (@($After.sessions.items) -join "`n") -ceq
            (@($Before.sessions.items) -join "`n")) `
            'native session storage gained an unexpected entry'
    }

    function Invoke-WindowMsi {
        [CmdletBinding()]
        Param([string]$Msi, [string]$InstallDir, [string]$LogPath)
        foreach ($path in @($Msi,$InstallDir,$LogPath)) {
            Assert-WindowCondition ([System.IO.Path]::IsPathFullyQualified(
                $path) -and $path -notmatch '[\x00-\x1F"]') `
                'Windows Installer paths must be absolute and have no quotes or control characters'
        }
        $installValue = $InstallDir.TrimEnd([char]'\')
        $rootValue = [System.IO.Path]::GetPathRoot(
            $InstallDir).TrimEnd([char]'\')
        Assert-WindowCondition ($installValue -ine $rootValue) `
            'Windows Installer target must not be a volume root'
        # The hidden missing-MSI fixture reached its log only with value-only
        # quoting. ArgumentList quoted the whole INSTALLDIR= element when the
        # path contained a space and stalled before log creation.
        $rawArguments = '/i "' + $Msi + '" INSTALLDIR="' +
            $installValue + '" /qn /norestart /L*V "' + $LogPath + '"'
        try {
            $result = Invoke-WindowChild `
                -FilePath "$env:SystemRoot\System32\msiexec.exe" `
                -TimeoutSeconds 600 -RawArguments $rawArguments `
                -StartupEvidencePath $LogPath -StartupSeconds 30
        } catch {
            $script:WindowMsiOutcomeUncertain = $true
            $service = (Get-Service -Name msiserver -ErrorAction SilentlyContinue).Status
            throw "Windows Installer launch failed (service=$service): $($_.Exception.Message)"
        }
        Assert-WindowMsiResult $result $LogPath
    }

    function Assert-WindowMsiResult {
        [CmdletBinding()]
        Param([pscustomobject]$Result, [string]$LogPath)
        Assert-WindowCondition ($result.exit_code -eq 0) `
            "Windows Installer returned $($result.exit_code)"
        $log = [System.IO.FileInfo]::new($LogPath)
        Assert-WindowCondition ($log.Exists -and $log.Length -gt 0) `
            'Windows Installer returned success without a nonempty verbose log'
    }

#_______________________________________________________________________________
## Declare Variables and Arrays

    $ThisScriptPath = $MyInvocation.MyCommand.Path
    $ErrorActionPreference = 'Stop'
    $candidateAttempted = $false
    $fieldPassed = $false
    $restored = $false
    $failure = $null
    $restoreFailure = $null
    $before = $null
    $candidateCode = $null
    $stage = 'parameter-preflight'
    $failureLine = $null
    $fieldDiagnostic = $null
    $installerQuiescent = $false
    $script:WindowMsiOutcomeUncertain = $false

#_______________________________________________________________________________
## Execute Operations

    if (($Help) -or ($PSCmdlet.ParameterSetName -eq 'HelpText')) {
        Get-Help $ThisScriptPath -Detailed
        exit 0
    }
    Set-StrictMode -Version Latest
    Import-Module (Join-Path $PSScriptRoot `
        '..\InstalledFieldTest.psm1') -Force
    try {
        Assert-WindowTimeoutOrder $WaitSeconds $DurationSeconds
        foreach ($name in @('FRAGCAP_STORAGE_ROOT','FRAGCAP_LOCAL_DB',
                'FRAGCAP_CATALOG_DB','FRAGCAP_SESSION_DIR',
                'FRAGCAP_PROFILE_DIR')) {
            Assert-WindowCondition (-not [Environment]::GetEnvironmentVariable(
                $name)) 'Fragcap storage override prevents default-path proof'
        }
        foreach ($path in @($CandidateMsi,$PublicMsi,$InstalledExe,
                $CandidateInstallDir,$CandidateLogPath,$RestoreLogPath,
                $TargetExecutable)) {
            Assert-WindowCondition ([System.IO.Path]::IsPathFullyQualified($path)) `
                'all approved paths must be absolute'
        }
        Assert-WindowCondition ($CandidateInstallDir -ine
            [System.IO.Path]::GetDirectoryName($InstalledExe) -and
            -not [System.IO.Directory]::Exists($CandidateInstallDir) -and
            [System.IO.Directory]::Exists(
                [System.IO.Path]::GetDirectoryName($CandidateInstallDir))) `
            'candidate install directory is not isolated and initially absent'
        foreach ($log in @($CandidateLogPath,$RestoreLogPath)) {
            Assert-WindowCondition (-not [System.IO.File]::Exists($log) -and
                [System.IO.Directory]::Exists(
                    [System.IO.Path]::GetDirectoryName($log))) `
                'MSI log path must be new under an existing approved directory'
        }
        Assert-WindowCondition ($CandidateLogPath -ine $RestoreLogPath) `
            'MSI log paths must differ'
        $stage = 'hash-preflight'
        Assert-WindowHash $CandidateMsi $CandidateMsiSha256 'candidate MSI'
        Assert-WindowHash $PublicMsi $PublicMsiSha256 'public MSI'
        Assert-WindowHash $InstalledExe $OriginalExeSha256 `
            'installed public executable'
        $stage = 'process-preflight'
        $active = @(Get-CimInstance Win32_Process -Filter `
            "Name = 'fragcap.exe'")
        Assert-WindowCondition ($active.Count -eq 0) `
            'Fragcap is already active'
        Assert-WindowInstallerQuiescent
        $stage = 'public-install-preflight'
        $before = Get-WindowHostState $InstalledExe
        Assert-WindowCondition ($before.registration -eq
            'msi_registered_path' -and
            $before.registered_path -ieq $InstalledExe) `
            'public executable is not the registered MSI component'
        $stage = 'msi-identity-preflight'
        $publicCode = Get-WindowMsiProperty $PublicMsi 'ProductCode'
        $candidateCode = Get-WindowMsiProperty $CandidateMsi 'ProductCode'
        Assert-WindowMsiUnlocked $PublicMsi
        Assert-WindowMsiUnlocked $CandidateMsi
        Assert-WindowCondition ($publicCode -ieq $before.product -and
            $candidateCode -ine $publicCode) `
            'MSI product identities are not the expected replacement pair'
        $stage = 'target-preflight'
        Assert-WindowTargetAbsent $InstalledExe $TargetId $TargetExecutable
        if ($PreflightOnly) {
            Write-Output '{"event":"installed_candidate.preflight","passed":true,"effects":"skipped"}'
            exit 0
        }
        if (-not $PSCmdlet.ShouldProcess('registered Fragcap installation',
                'Replace with exact candidate, test, and restore public MSI')) {
            Write-Output '{"event":"installed_candidate.preflight","passed":true,"effects":"skipped"}'
            exit 0
        }
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        Assert-WindowCondition ($principal.IsInRole(
            [Security.Principal.WindowsBuiltInRole]::Administrator)) `
            'this maintenance window requires an already elevated worker'
        $stage = 'candidate-install'
        $candidateAttempted = $true
        Invoke-WindowMsi $CandidateMsi $CandidateInstallDir `
            $CandidateLogPath
        $candidateExe = Join-Path $CandidateInstallDir 'fragcap.exe'
        Assert-WindowHash $candidateExe $CandidateExeSha256 `
            'installed candidate executable'
        $candidateState = Get-FieldMsiProvenance $candidateExe
        Assert-WindowCondition ($candidateState.state -eq
            'msi_registered_path' -and
            $candidateState.product_code -ieq $candidateCode) `
            'candidate MSI component registration is unproven'
        $stage = 'candidate-target-check'
        Assert-WindowTargetAbsent $candidateExe $TargetId $TargetExecutable
        $shell = (Get-Command pwsh -ErrorAction Stop).Source
        $stage = 'installed-field-runner'
        $fieldArgs = @('-NoLogo','-NoProfile',
            '-NonInteractive','-File',
            (Join-Path $PSScriptRoot '..\Invoke-InstalledFieldTest.ps1'),
            '-InstalledExe',$candidateExe,'-TargetId',$TargetId,
            '-WaitSeconds',[string]$WaitSeconds,
            '-DurationSeconds',[string]$DurationSeconds)
        if ($Loopback) { $fieldArgs += '-Loopback' }
        $field = Invoke-WindowChild $shell $fieldArgs `
            ($WaitSeconds + $DurationSeconds + 180)
        $summaries = @($field.stdout -split "`r?`n" | Where-Object {
            $_.TrimStart().StartsWith('{')
        } | ForEach-Object {
            try { ConvertFrom-Json $_ -AsHashtable }
            catch { $null }
        } | Where-Object { $null -ne $_ -and
            $_.event -eq 'field.summary' })
        $ready = $field.stdout -match 'READY: start the target normally'
        $compactSummary = if ($summaries.Count -eq 1) {
            $source = $summaries[0]
            [ordered]@{
                fixture = $source.fixture
                startup = $source.startup
                armed = $source.armed
                acquired = $source.acquired
                stop_reason = $source.stop_reason
                cleanup = $source.cleanup
                zero_sink = $source.zero_sink
                artifact = $source.artifact
                packet_readback = $source.packet_readback
                verdict = $source.verdict
                owned_residue = $source.owned_residue
                capture_exit_code = $source.capture_exit_code
                capture_attempts = $source.capture_attempts
            }
        } else { $null }
        $fieldDiagnostic = [ordered]@{
            child_exit_code = $field.exit_code
            ready_seen = [bool]$ready
            summary_count = $summaries.Count
            summary = $compactSummary
            stdout_tail = Get-WindowDiagnosticTail $field.stdout @(
                $TargetExecutable,$CandidateInstallDir,$candidateExe,
                $InstalledExe,$PublicMsi,$CandidateMsi,$env:USERPROFILE,
                $env:USERNAME) $TargetId
            stderr_tail = Get-WindowDiagnosticTail $field.stderr @(
                $TargetExecutable,$CandidateInstallDir,$candidateExe,
                $InstalledExe,$PublicMsi,$CandidateMsi,$env:USERPROFILE,
                $env:USERNAME) $TargetId
        }
        Assert-WindowCondition ($field.exit_code -eq 1 -and $ready -and
            $summaries.Count -eq 1) `
            'field runner did not produce one bounded READY and summary'
        $summary = $summaries[0]
        Assert-WindowCondition ($summary.fixture -eq 'passed' -and
            $summary.startup -eq 'passed' -and $summary.armed -eq $true -and
            $summary.acquired -eq $false -and
            $summary.stop_reason -eq 'acquisition-timeout' -and
            $summary.cleanup -eq 'passed' -and
            $summary.zero_sink -eq $true -and
            $summary.artifact -eq 'unavailable' -and
            $summary.packet_readback -eq 'unavailable' -and
            $summary.verdict -eq 'incomplete' -and
            $summary.owned_residue -eq 'none') `
            'no-game field result differs from the expected timeout'
        Assert-WindowCondition (@(Get-CimInstance Win32_Process -Filter `
            "Name = 'fragcap.exe'").Count -eq 0) `
            'Capture child remained after field closeout'
        $fieldPassed = $true
    } catch {
        $failure = $_.Exception.Message
        if ($_.ScriptStackTrace -match 'line (\d+)') {
            $failureLine = [int]$Matches[1]
        }
    } finally {
        if ($candidateAttempted) {
            try {
                Assert-WindowInstallerQuiescent
                $installerQuiescent = $true
                Assert-WindowCondition (-not $script:WindowMsiOutcomeUncertain) `
                    'Windows Installer client outcome is unresolved and restoration is withheld'
                try {
                    $current = Get-WindowHostState $InstalledExe
                    Assert-WindowRestored $before $current `
                        $OriginalExeSha256 $CandidateInstallDir
                    Assert-WindowInstallerQuiescent
                    $restored = $true
                } catch {
                    Assert-WindowInstallerQuiescent
                    Invoke-WindowMsi $PublicMsi `
                        ([System.IO.Path]::GetDirectoryName($InstalledExe)) `
                        $RestoreLogPath
                    Assert-WindowInstallerQuiescent
                    $after = Get-WindowHostState $InstalledExe
                    Assert-WindowRestored $before $after `
                        $OriginalExeSha256 $CandidateInstallDir
                    Assert-WindowInstallerQuiescent
                    $restored = $true
                }
            } catch { $restoreFailure = $_.Exception.Message }
        }
    }
    $residualPaths = [System.Collections.Generic.List[string]]::new()
    if ($candidateAttempted -and $restored) {
        try {
            Assert-WindowCondition (-not (Test-WindowProductRegistered `
                $candidateCode)) `
                'candidate MSI product remains registered after restoration'
            if ([System.IO.Directory]::Exists($CandidateInstallDir)) {
                $children = @(Get-ChildItem -LiteralPath `
                    $CandidateInstallDir -Force)
                Assert-WindowCondition ($children.Count -eq 0) `
                    'candidate install directory retained unexpected files'
                if ($PSCmdlet.ShouldProcess($CandidateInstallDir,
                        'Remove empty candidate install directory')) {
                    Remove-Item -LiteralPath $CandidateInstallDir -Force
                }
            }
            Assert-WindowCondition (-not [System.IO.Directory]::Exists(
                $CandidateInstallDir)) `
                'candidate install directory remains after restoration'
            if ($fieldPassed -and -not $failure -and
                -not $restoreFailure) {
                foreach ($log in @($CandidateLogPath,$RestoreLogPath)) {
                    if ([System.IO.File]::Exists($log)) {
                        if ($PSCmdlet.ShouldProcess($log,
                                'Remove exact owned MSI log')) {
                            Remove-Item -LiteralPath $log -Force
                        }
                    }
                    Assert-WindowCondition (-not [System.IO.File]::Exists(
                        $log)) 'exact MSI log cleanup failed'
                }
            }
        } catch {
            if (-not $failure) { $failure = $_.Exception.Message }
        }
    }
    foreach ($path in @($CandidateInstallDir,$CandidateLogPath,
            $RestoreLogPath)) {
        if ([System.IO.File]::Exists($path) -or
            [System.IO.Directory]::Exists($path)) {
            $residualPaths.Add($path)
        }
    }
    Write-Output (([ordered]@{
        event = 'installed_candidate.window'
        candidate_attempted = $candidateAttempted
        field_timeout_proven = $fieldPassed
        public_install_restored = $restored
        installer_quiescent = $installerQuiescent
        failure = $failure
        failure_stage = $(if ($failure) { $stage } else { $null })
        failure_line = $(if ($failure) { $failureLine } else { $null })
        field_diagnostic = $fieldDiagnostic
        restore_failure = $restoreFailure
        residual_paths = @($residualPaths)
    }) | ConvertTo-Json -Compress)
    if ($restoreFailure -or $failure -or -not $fieldPassed -or
        -not $restored) { exit 1 }
    exit 0

#_______________________________________________________________________________
## End of script
