# SPDX-License-Identifier: Apache-2.0

# No-game fixture. Default uses an injected stop and never controls ETW.
# -NativeOrphan is opt-in for an already elevated disposable Windows CI runner.
[CmdletBinding()]
Param([switch]$NativeOrphan)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$modulePath = Join-Path $PSScriptRoot '..\InstalledFieldOrphan.psm1'
Import-Module -Name $modulePath -Force
$module = Get-Module InstalledFieldOrphan
$repo = [IO.Path]::GetFullPath(
    (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path)
$root = [IO.Path]::GetFullPath(
    (Join-Path $repo 'target\s216-orphan-fixture'))
if (-not $root.StartsWith(
        ($repo + [IO.Path]::DirectorySeparatorChar),
        [StringComparison]::OrdinalIgnoreCase)) {
    throw 'orphan fixture root escapes the checkout'
}
$targetParent = Join-Path $repo 'target'
if ([IO.Directory]::Exists($targetParent) -and
    ([IO.File]::GetAttributes($targetParent) -band
        [IO.FileAttributes]::ReparsePoint) -ne 0) {
    throw 'orphan fixture parent is a reparse point'
}
if ([IO.Directory]::Exists($root) -or [IO.File]::Exists($root)) {
    throw 'orphan fixture root already exists; refusing to reuse or delete it'
}
[IO.Directory]::CreateDirectory($root) | Out-Null
if (([IO.File]::GetAttributes($root) -band
     [IO.FileAttributes]::ReparsePoint) -ne 0) {
    throw 'orphan fixture root is a reparse point'
}
$journalPath = Join-Path $root 'owner.journal'
$nativeOwnedResidual = $false

function Assert-Field([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw $Message }
}

function Invoke-NativeFieldOrphanFixture {
    $principal = [Security.Principal.WindowsPrincipal]::new(
        [Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole(
            [Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw '-NativeOrphan requires an already elevated Windows CI worker'
    }
    $before = Test-FieldFixedTraceAbsent
    if ($before.status -ne 'absent') {
        throw "native fixture refuses a preexisting or unqueryable fragcap-cli trace: $($before.status)"
    }
    [IO.File]::Delete($journalPath) # The synthetic fixture owns this exact file.
    $helper = Join-Path $PSScriptRoot 'Start-FieldOrphanFixture.ps1'
    $pwsh = (Get-Command pwsh).Source
    $info = [Diagnostics.ProcessStartInfo]::new($pwsh)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive',
            '-File',$helper)) {
        [void]$info.ArgumentList.Add($arg)
    }
    $child = [Diagnostics.Process]::new()
    $child.StartInfo = $info
    $owned = $null
    $startedChild = $false
    $fixtureCompleted = $false
    try {
        if (-not $child.Start()) { throw 'native orphan helper did not start' }
        $startedChild = $true
        $lineRead = $child.StandardOutput.ReadLineAsync()
        if (-not $lineRead.Wait(15000)) {
            throw 'native orphan helper did not arm in 15 seconds'
        }
        $line = $lineRead.Result
        if ($line -notmatch '^ARMED:[0-9]+$' -or $child.HasExited) {
            throw "native orphan helper failed before journal: $line"
        }
        $owned = & $module { Get-FieldTraceIdentity }
        $providers = @(& $module { Get-FieldTraceProviderSet })
        $shape = & $module {
            param($trace,$set) Test-FieldTraceShape $trace $set
        } $owned $providers
        if ($shape -ne 'verified') {
            throw "native orphan helper trace identity is $shape"
        }
        $expectedHandle = $line.Substring(6)
        if ($owned.handle -cne $expectedHandle) {
            throw 'native orphan helper handle differs from observed trace'
        }
        $record = Write-FieldOwnerJournal -JournalPath $journalPath `
            -CapturePid $child.Id `
            -CaptureCreatedAt (([datetimeoffset]$child.StartTime).ToUniversalTime().ToString('o')) `
            -CapturePath $pwsh `
            -CaptureSha256 (Get-FileHash -LiteralPath $pwsh -Algorithm SHA256).Hash
        Assert-Field ($record.status -eq 'recorded') `
            'native fixture owner journal was not recorded'
        $child.Kill()
        if (-not $child.WaitForExit(10000)) {
            throw 'native orphan helper did not exit after exact-PID kill'
        }
        $recovery = Invoke-FieldOrphanRecovery -JournalPath $journalPath
        Assert-Field ($recovery.status -eq 'recovered') `
            "native orphan recovery failed: $($recovery.status) $($recovery.reason)"
        $after = Test-FieldFixedTraceAbsent
        Assert-Field ($after.status -eq 'absent') `
            'native orphan trace remains after exact-handle recovery'
        $fixtureCompleted = $true
        Write-Output 'Installed field native orphan: exact provider, journal, owner exit, handle stop, and absence passed'
    } finally {
        if ($startedChild -and -not $child.HasExited) {
            $child.Kill()
            [void]$child.WaitForExit(10000)
        }
        $child.Dispose()
        if (-not $fixtureCompleted) {
            $current = Test-FieldFixedTraceAbsent
            if ($current.status -eq 'present' -and $null -ne $owned -and
                $current.session_guid -ieq $owned.guid) {
                try {
                    $latest = & $module { Get-FieldTraceIdentity }
                    $enabled = @(& $module { Get-FieldTraceProviderSet })
                    $shape = & $module {
                        param($trace,$set) Test-FieldTraceShape $trace $set
                    } $latest $enabled
                    if ($shape -eq 'verified' -and
                        $latest.guid -ieq $owned.guid -and
                        $latest.handle -ceq $owned.handle) {
                        & $module {
                            param($handle)
                            Initialize-FieldEtwQuery
                            [FieldEtwQuery]::Stop([ulong]$handle)
                        } $owned.handle
                    }
                } catch {
                    Write-Warning "exact owned fixture cleanup failed: $($_.Exception.Message)"
                }
            }
            $terminal = Test-FieldFixedTraceAbsent
            if ($terminal.status -ne 'absent') {
                $script:nativeOwnedResidual = $true
                throw "native fixture left an unverified fixed-name trace: $($terminal.status)"
            }
        }
    }
}

$sessionGuid = 'f73b3403-3b71-4273-909b-59d8dd5d3ff0'
$providerGuid = '151f55dc-467d-471f-83b5-5f889d46ff66'
$session = [pscustomobject]@{
    name = 'fragcap-cli'
    guid = $sessionGuid
    handle = '31415'
    mode = [uint32]0x02000100
    clock = 2
}
$providers = @([pscustomobject]@{
    guid = $providerGuid
    keyword = [ulong]1
    level = 4
})
$owner = @{
    schema = 1
    state = 'active'
    run_nonce = '0123456789ABCDEF0123456789ABCDEF'
    recorded_at = '2026-12-06T00:00:00.0000000+00:00'
    session_name = 'fragcap-cli'
    session_guid = $sessionGuid
    session_handle = '31415'
    provider_guid = $providerGuid
    capture_pid = 48317
    capture_created_at = '2026-12-06T00:00:00.0000000+00:00'
    capture_path = 'C:\Program Files\fragcap\fragcap.exe'
    capture_sha256 = ('a' * 64)
}

try {
    $absentCheck = Test-FieldFixedTraceAbsent -ReadSession { return $null }
    $presentCheck = Test-FieldFixedTraceAbsent -ReadSession {
        return [pscustomobject]@{ guid='f73b3403-3b71-4273-909b-59d8dd5d3ff0' }
    }
    $errorCheck = Test-FieldFixedTraceAbsent -ReadSession {
        throw 'query failed'
    }
    Assert-Field ($absentCheck.status -eq 'absent' -and
        $presentCheck.status -eq 'present' -and
        $errorCheck.status -eq 'error') `
        'fixed-name terminal check did not distinguish absent/present/error'

    $abi = & $module {
        Initialize-FieldEtwQuery
        [FieldEtwQuery]::AbiContract()
    }
    Assert-Field ([IntPtr]::Size -eq 8 -and $abi.size -eq 120 -and
        $abi.guidOffset -eq 24 -and $abi.flagsOffset -eq 44 -and
        $abi.loggerOffset -eq 116 -and $abi.flags -eq 0x00020000) `
        'ETW P/Invoke ABI or required WNODE flag changed'

    $self = Get-Process -Id $PID
    $selfOwner = @{
        capture_pid = $PID
        capture_created_at = ([datetimeoffset]$self.StartTime).ToUniversalTime().ToString('o')
        capture_path = (Get-Command pwsh).Source
        capture_sha256 = (Get-FileHash -LiteralPath (Get-Command pwsh).Source -Algorithm SHA256).Hash
    }
    $selfState = & $module {
        param($journal) Test-FieldCaptureOwner $journal
    } $selfOwner
    Assert-Field ($selfState -eq 'live') 'exact current-process owner was not live'
    $selfOwner.capture_created_at = '2000-01-01T00:00:00.0000000+00:00'
    $reused = & $module {
        param($journal) Test-FieldCaptureOwner $journal
    } $selfOwner
    Assert-Field ($reused -eq 'absent')  'reused PID generation remained a live prior owner'
    $selfOwner.capture_created_at = ([datetimeoffset]$self.StartTime).ToUniversalTime().ToString('o')
    $serializedSelf = $owner.Clone()
    foreach ($key in $selfOwner.Keys) {
        $serializedSelf[$key] = $selfOwner[$key]
    }
    $null = & $module {
        param($path,$journal) Write-FieldProtectedJournal $path $journal
    } $journalPath $serializedSelf
    $decodedSelf = & $module {
        param($path) Read-FieldOwnerJournal $path
    } $journalPath
    $selfRoundtrip = & $module {
        param($journal) Test-FieldCaptureOwner $journal
    } $decodedSelf
    Assert-Field ($selfRoundtrip -eq 'live') 'journal date roundtrip lost live owner identity'

    $allowed = & $module {
        param($journal,$trace,$enabled)
        Test-FieldRecoveryCandidate $journal $trace $enabled 'absent'
    } $owner $session $providers
    Assert-Field ($allowed -eq 'recoverable') 'exact proven orphan was refused'
    foreach ($case in @(
        @{reason='owner_live'; trace=$session; enabled=$providers; owner='live'},
        @{reason='owner_uncertain'; trace=$session; enabled=$providers; owner='uncertain'},
        @{reason='session_guid_mismatch'; trace=([pscustomobject]@{
            name='fragcap-cli';guid='e7e75bcd-2cf7-4cc0-8950-a9097c24b6f5';handle='31415'
            mode=[uint32]0x02000100;clock=2});enabled=$providers;owner='absent'},
        @{reason='session_mode_mismatch'; trace=([pscustomobject]@{
            name='fragcap-cli';guid=$sessionGuid;handle='31415';mode=[uint32]0x100;clock=2
        });enabled=$providers;owner='absent'},
        @{reason='provider_identity_mismatch'; trace=$session;
            enabled=@([pscustomobject]@{guid='aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa';
                keyword=[ulong]1;level=4});owner='absent'},
        @{reason='provider_count_mismatch'; trace=$session;
            enabled=@($providers[0],$providers[0]);owner='absent'}
    )) {
        $reason = & $module {
            param($journal,$trace,$enabled,$status)
            Test-FieldRecoveryCandidate $journal $trace $enabled $status
        } $owner $case.trace $case.enabled $case.owner
        Assert-Field ($reason -eq $case.reason)  "countercase was misclassified: $($case.reason) -> $reason"
    }

    $foreignState = [pscustomobject]@{stops=0}
    $foreignRead = { return $session }.GetNewClosure()
    $foreignStop = { $foreignState.stops++ }.GetNewClosure()
    $foreign = Invoke-FieldOrphanRecovery `
        -JournalPath (Join-Path $root 'missing.journal') `
        -ReadSession $foreignRead `
        -ReadProviders { return $providers }.GetNewClosure() `
        -ReadOwner { return 'absent' }.GetNewClosure() `
        -StopSession $foreignStop
    Assert-Field ($foreign.status -eq 'refused' -and
        $foreignState.stops -eq 0) 'unrecorded same-name session was stopped'

    $null = & $module {
        param($path,$journal)
        Write-FieldProtectedJournal $path $journal
    } $journalPath $owner
    $decoded = & $module {
        param($path) Read-FieldOwnerJournal $path
    } $journalPath
    Assert-Field ($decoded.session_guid -eq $sessionGuid)  'owner journal DPAPI roundtrip lost session identity'
    Assert-Field ($decoded.state -eq 'active')  'owner journal DPAPI roundtrip lost ownership state'

    $state = [pscustomobject]@{session=$session;stops=0;reads=0}
    $readSession = { $state.reads++; return $state.session }.GetNewClosure()
    $readProviders = { return $providers }.GetNewClosure()
    $readOwner = { param($journal) if ($null -eq $journal) { throw 'fixture has no journal' }; return 'absent' }.GetNewClosure()
    $stop = { $state.stops++; $state.session=$null }.GetNewClosure()
    $absentTraceLiveOwner = Invoke-FieldOrphanRecovery `
        -JournalPath $journalPath `
        -ReadSession { return $null } `
        -ReadProviders $readProviders `
        -ReadOwner { return 'live' } `
        -StopSession $stop
    Assert-Field ($absentTraceLiveOwner.status -eq 'owner_live' -and
        $state.stops -eq 0) 'live prior Capture was ignored when its trace was absent'
    $result = Invoke-FieldOrphanRecovery -JournalPath $journalPath  -ReadSession $readSession -ReadProviders $readProviders  -ReadOwner $readOwner -StopSession $stop
    Assert-Field ($result.status -eq 'recovered' -and $state.stops -eq 1)  "proven orphan did not stop exactly once: $($result.status)"
    $decoded = & $module {
        param($path) Read-FieldOwnerJournal $path
    } $journalPath
    Assert-Field ($decoded.state -eq 'recovered')  'recovery journal did not record its terminal state'
    $again = Invoke-FieldOrphanRecovery -JournalPath $journalPath  -ReadSession $readSession -ReadProviders $readProviders  -ReadOwner $readOwner -StopSession $stop
    Assert-Field ($again.status -eq 'not_found' -and $state.stops -eq 1)  'repeated preflight stopped a session twice'

    $state.session = $session
    $unrelated = Invoke-FieldOrphanRecovery -JournalPath $journalPath  -ReadSession $readSession -ReadProviders $readProviders  -ReadOwner $readOwner -StopSession $stop
    Assert-Field ($unrelated.status -eq 'refused' -and $state.stops -eq 1)  'a session without an active matching journal was stopped'

    $owner.state = 'active'
    $null = & $module {
        param($path,$journal) Write-FieldProtectedJournal $path $journal
    } $journalPath $owner
    $state.session = $session
    $state.reads = 0
    $raceRead = {
        $state.reads++
        if ($state.reads -eq 2) {
            return [pscustomobject]@{
                name='fragcap-cli';guid='e7e75bcd-2cf7-4cc0-8950-a9097c24b6f5';handle='31415'
                mode=[uint32]0x02000100;clock=2
            }
        }
        return $state.session
    }.GetNewClosure()
    $race = Invoke-FieldOrphanRecovery -JournalPath $journalPath  -ReadSession $raceRead -ReadProviders $readProviders  -ReadOwner $readOwner -StopSession $stop
    Assert-Field ($race.status -eq 'refused' -and $state.stops -eq 1)  'a replaced same-name session was stopped'

    [IO.File]::WriteAllText($journalPath, 'not a valid owner journal',
        [Text.UTF8Encoding]::new($false))
    $corrupt = Invoke-FieldOrphanRecovery -JournalPath $journalPath `
        -ReadSession $readSession -ReadProviders $readProviders `
        -ReadOwner $readOwner -StopSession $stop
    Assert-Field ($corrupt.status -eq 'error' -and $state.stops -eq 1) `
        'corrupt journal permitted a session stop'
    Write-Output 'Installed field orphan recovery: 21 controlled cases passed; zero real ETW stops'
    if ($NativeOrphan) { Invoke-NativeFieldOrphanFixture }
} finally {
    if (-not $nativeOwnedResidual -and
        [IO.Directory]::Exists($root) -and
        $root.StartsWith(($repo + [IO.Path]::DirectorySeparatorChar),
            [StringComparison]::OrdinalIgnoreCase) -and
        ([IO.File]::GetAttributes($root) -band
            [IO.FileAttributes]::ReparsePoint) -eq 0) {
        [IO.Directory]::Delete($root, $true)
    }
}
