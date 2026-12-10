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
    $armedHandle = $null
    $armedGuid = $null
    $primaryFailure = $null
    $cleanupFailure = $null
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
        if ($line -notmatch '^ARMED:([1-9][0-9]*):([0-9a-fA-F-]{36})$' -or
            $child.HasExited) {
            if (-not $child.HasExited) {
                [void]$child.WaitForExit(3000)
            }
            $helperError = if ($child.HasExited) {
                $child.StandardError.ReadToEnd()
            } else { 'helper still running after invalid arm line' }
            if ($helperError.Length -gt 800) {
                $helperError = $helperError.Substring($helperError.Length - 800)
            }
            throw "native orphan helper failed before journal: line=$line; stderr=$helperError"
        }
        $armedHandle = $Matches[1]
        $armedGuid = $Matches[2]
        $parsedGuid = [guid]::Empty
        $parsedHandle = [ulong]0
        if (-not [guid]::TryParse($armedGuid, [ref]$parsedGuid) -or
            $parsedGuid -eq [guid]::Empty -or
            -not [ulong]::TryParse($armedHandle, [ref]$parsedHandle)) {
            throw 'native orphan helper emitted an invalid trace identity'
        }
        $owned = & $module { Get-FieldTraceIdentity }
        $providers = @(& $module { Get-FieldTraceProviderSet })
        $shape = & $module {
            param($trace,$set,$handle,$guid)
            Test-FieldFixtureArmedTrace $trace $set $handle $guid
        } $owned $providers $armedHandle $armedGuid
        if ($shape -ne 'verified') {
            throw "native orphan helper trace identity is $shape"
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
    } catch {
        $primaryFailure = $_
    } finally {
        try {
            if ($startedChild -and -not $child.HasExited) {
                $child.Kill()
                if (-not $child.WaitForExit(10000)) {
                    $cleanupFailure = 'exact helper did not exit during cleanup'
                }
            }
        } catch {
            $cleanupFailure = "exact helper cleanup failed: $($_.Exception.Message)"
        }
        $childExited = -not $startedChild -or $child.HasExited
        $child.Dispose()
        if (-not $fixtureCompleted) {
            $current = Test-FieldFixedTraceAbsent
            $latest = $null
            $enabled = @()
            $shape = 'not_checked'
            if ($current.status -eq 'present' -and $childExited -and
                $null -ne $armedHandle -and $null -ne $armedGuid) {
                try {
                    $latest = & $module { Get-FieldTraceIdentity }
                    $enabled = @(& $module { Get-FieldTraceProviderSet })
                    $shape = & $module {
                        param($trace,$set,$handle,$guid)
                        Test-FieldFixtureArmedTrace $trace $set $handle $guid
                    } $latest $enabled $armedHandle $armedGuid
                    if ($shape -eq 'verified') {
                        & $module {
                            param($handle)
                            Initialize-FieldEtwQuery
                            [FieldEtwQuery]::Stop([ulong]$handle)
                        } $armedHandle
                    }
                } catch {
                    $shape = "query_or_stop_error:$($_.Exception.GetType().Name)"
                }
            } elseif (-not $childExited) {
                $shape = 'helper_still_live'
            } elseif ($null -eq $armedHandle -or $null -eq $armedGuid) {
                $shape = 'helper_identity_unavailable'
            }
            $terminal = Test-FieldFixedTraceAbsent
            if ($terminal.status -ne 'absent') {
                $script:nativeOwnedResidual = $true
                $observed = if ($null -eq $latest) { 'none' } else {
                    'guid={0},handle={1},mode={2},clock={3}' -f
                        $latest.guid,$latest.handle,$latest.mode,$latest.clock
                }
                $providerSummary = @($enabled | Select-Object -First 4 |
                    ForEach-Object {
                        '{0}/{1}/{2}' -f $_.guid,$_.keyword,$_.level
                    }) -join ','
                $residue = 'trace={0}; armed={1}/{2}; observed={3}; ' +
                    'providers={4} [{5}]; proof={6}; helper_exited={7}'
                $residue = $residue -f $terminal.status,$armedGuid,
                    $armedHandle,$observed,$enabled.Count,$providerSummary,
                    $shape,$childExited
                $cleanupFailure = if ($cleanupFailure) {
                    "$cleanupFailure; $residue"
                } else { $residue }
            }
        }
    }
    if ($null -ne $primaryFailure -or $null -ne $cleanupFailure) {
        $primary = if ($null -eq $primaryFailure) { 'none' } else {
            $primaryFailure.Exception.Message
        }
        $cleanup = if ($null -eq $cleanupFailure) { 'trace_absent' } else {
            $cleanupFailure
        }
        throw "native orphan fixture failed: primary=$primary; cleanup=$cleanup"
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
$networkProviderGuid = '7dd42a49-5329-4832-8dfd-43d979153a88'
$networkProvider = [pscustomobject]@{
    guid = $networkProviderGuid
    keyword = [ulong]0x30
    level = 5
}
$processAndNetwork = @($providers[0], $networkProvider)
$defaultLevelProvider = @([pscustomobject]@{
    guid = $providerGuid
    keyword = [ulong]1
    level = 0
})
$defaultLevelProof = & $module {
    param($trace,$set,$handle,$guid)
    Test-FieldFixtureArmedTrace $trace $set $handle $guid
} $session $defaultLevelProvider '31415' $sessionGuid
Assert-Field ($defaultLevelProof -eq 'verified') `
    'exact system provider level-zero readback was refused'
foreach ($invalidLevel in @(3, 5)) {
    $differentLevel = @([pscustomobject]@{
        guid = $providerGuid
        keyword = [ulong]1
        level = $invalidLevel
    })
    $differentLevelProof = & $module {
        param($trace,$set,$handle,$guid)
        Test-FieldFixtureArmedTrace $trace $set $handle $guid
    } $session $differentLevel '31415' $sessionGuid
    Assert-Field ($differentLevelProof -eq 'provider_identity_mismatch') `
        "unexpected system provider level $invalidLevel was accepted"
}
$armedProof = & $module {
    param($trace,$set,$handle,$guid)
    Test-FieldFixtureArmedTrace $trace $set $handle $guid
} $session $providers '31415' $sessionGuid
Assert-Field ($armedProof -eq 'verified') `
    'exact helper-emitted trace identity was not admitted'
foreach ($enabled in @($processAndNetwork,
        @($networkProvider, $providers[0]),
        @($providers[0], [pscustomobject]@{
            guid=$networkProviderGuid;keyword=[ulong]0x30;level=0
        }))) {
    $networkProof = & $module {
        param($trace,$set,$handle,$guid)
        Test-FieldFixtureArmedTrace $trace $set $handle $guid
    } $session $enabled '31415' $sessionGuid
    Assert-Field ($networkProof -eq 'verified') `
        'exact process plus network provider trace was refused'
}
foreach ($case in @(
    @{enabled=@($providers[0], [pscustomobject]@{
        guid=$networkProviderGuid;keyword=[ulong]1;level=5
    });expected='provider_identity_mismatch'},
    @{enabled=@($providers[0], [pscustomobject]@{
        guid=$networkProviderGuid;keyword=[ulong]0x30;level=3
    });expected='provider_identity_mismatch'},
    @{enabled=@($providers[0], [pscustomobject]@{
        guid='3d5c43e3-0f1c-4202-b817-174c0070dc79';
        keyword=[ulong]0x200;level=4
    });expected='provider_identity_mismatch'},
    @{enabled=@($providers[0], $providers[0]);expected='provider_count_mismatch'},
    @{enabled=@($networkProvider);expected='provider_identity_mismatch'},
    @{enabled=@($providers[0], $networkProvider, $networkProvider);
        expected='provider_count_mismatch'}
)) {
    $networkCountercase = & $module {
        param($trace,$set,$handle,$guid)
        Test-FieldFixtureArmedTrace $trace $set $handle $guid
    } $session $case.enabled '31415' $sessionGuid
    Assert-Field ($networkCountercase -eq $case.expected) `
        "network provider countercase was $networkCountercase, expected $($case.expected)"
}
$missingFirstQuery = & $module {
    param($trace,$set,$handle,$guid)
    Test-FieldFixtureArmedTrace $trace $set $handle $guid
} $null $providers '31415' $sessionGuid
Assert-Field ($missingFirstQuery -eq 'absent') `
    'missing initial trace query was treated as verified'
foreach ($case in @(
    @{handle='31416';guid=$sessionGuid;providers=$providers;expected='session_handle_mismatch'},
    @{handle='31415';guid='e7e75bcd-2cf7-4cc0-8950-a9097c24b6f5';providers=$providers;expected='session_guid_mismatch'},
    @{handle='31415';guid=$sessionGuid;providers=@();expected='provider_count_mismatch'}
)) {
    $proof = & $module {
        param($trace,$set,$handle,$guid)
        Test-FieldFixtureArmedTrace $trace $set $handle $guid
    } $session $case.providers $case.handle $case.guid
    Assert-Field ($proof -eq $case.expected) `
        "helper-emitted identity countercase was $proof, expected $($case.expected)"
}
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
    $noProviderMessage = "No MSFT_EtwTraceProvider objects found with property 'SessionName' equal to 'fragcap-cli'.  Verify the value of the property and retry."
    $emptyProviderQuery = { throw $noProviderMessage }.GetNewClosure()
    $normalizedEmpty = & $module {
        param($probe) Get-FieldTraceProviderSet -QueryProviders $probe
    } $emptyProviderQuery
    Assert-Field (@($normalizedEmpty).Count -eq 0) `
        'an interrupted stop with no enabled provider was not normalized'
    $otherProviderError = { throw 'provider query access denied' }
    try {
        $null = & $module {
            param($probe) Get-FieldTraceProviderSet -QueryProviders $probe
        } $otherProviderError
        throw 'unrelated provider query error was accepted'
    } catch {
        Assert-Field ($_.Exception.Message -eq 'provider query access denied') `
            'unrelated provider query failure was hidden as an empty set'
    }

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
    $networkAllowed = & $module {
        param($journal,$trace,$enabled)
        Test-FieldRecoveryCandidate $journal $trace $enabled 'absent'
    } $owner $session $processAndNetwork
    Assert-Field ($networkAllowed -eq 'recoverable') `
        'exact orphan with process and network providers was refused'
    $networkForeign = & $module {
        param($journal,$trace,$enabled)
        Test-FieldRecoveryCandidate $journal $trace $enabled 'absent'
    } $owner ([pscustomobject]@{
        name='fragcap-cli';guid='e7e75bcd-2cf7-4cc0-8950-a9097c24b6f5'
        handle='31415';mode=[uint32]0x02000100;clock=2
    }) $processAndNetwork
    Assert-Field ($networkForeign -eq 'session_guid_mismatch') `
        'network-provider trace allowed a changed session identity'
    $networkOnlyAllowed = & $module {
        param($journal,$trace,$enabled)
        Test-FieldRecoveryCandidate $journal $trace $enabled 'absent'
    } $owner $session @($networkProvider)
    Assert-Field ($networkOnlyAllowed -eq 'recoverable') `
        'exact network-only interrupted stop was refused'
    $networkOnlyForeign = & $module {
        param($journal,$trace,$enabled)
        Test-FieldRecoveryCandidate $journal $trace $enabled 'absent'
    } $owner ([pscustomobject]@{
        name='fragcap-cli';guid='e7e75bcd-2cf7-4cc0-8950-a9097c24b6f5'
        handle='31415';mode=[uint32]0x02000100;clock=2
    }) @($networkProvider)
    Assert-Field ($networkOnlyForeign -eq 'session_guid_mismatch') `
        'network-only recovery allowed a changed session identity'
    $disabledAllowed = & $module {
        param($journal,$trace)
        Test-FieldRecoveryCandidate $journal $trace @() 'absent'
    } $owner $session
    Assert-Field ($disabledAllowed -eq 'recoverable') `
        'exact orphan with a provider disabled before STOP was refused'
    $disabledForeign = & $module {
        param($journal,$trace)
        Test-FieldRecoveryCandidate $journal $trace @() 'absent'
    } $owner ([pscustomobject]@{
        name='fragcap-cli';guid='e7e75bcd-2cf7-4cc0-8950-a9097c24b6f5'
        handle='31415';mode=[uint32]0x02000100;clock=2
    })
    Assert-Field ($disabledForeign -eq 'session_guid_mismatch') `
        'zero providers allowed a changed session identity'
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

    # A product trace armed with both providers must preserve the same exact
    # owner, handle, and generation gate through the full recovery operation.
    $owner.state = 'active'
    $null = & $module {
        param($path,$journal) Write-FieldProtectedJournal $path $journal
    } $journalPath $owner
    $networkState = [pscustomobject]@{session=$session;stops=0}
    $networkRead = { return $networkState.session }.GetNewClosure()
    $networkStop = {
        $networkState.stops++
        $networkState.session = $null
    }.GetNewClosure()
    $networkRecovery = Invoke-FieldOrphanRecovery -JournalPath $journalPath `
        -ReadSession $networkRead `
        -ReadProviders { return $processAndNetwork }.GetNewClosure() `
        -ReadOwner $readOwner -StopSession $networkStop
    Assert-Field ($networkRecovery.status -eq 'recovered' -and
        $networkState.stops -eq 1) `
        'exact two-provider orphan was not stopped once'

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

    $disabledState = [pscustomobject]@{session=$session;stops=0;reads=0}
    $disabledRead = {
        $disabledState.reads++
        return $disabledState.session
    }.GetNewClosure()
    $disabledStop = {
        $disabledState.stops++
        $disabledState.session = $null
    }.GetNewClosure()
    $disabledRaceRead = {
        $disabledState.reads++
        if ($disabledState.reads -eq 2) {
            return [pscustomobject]@{
                name='fragcap-cli';guid='e7e75bcd-2cf7-4cc0-8950-a9097c24b6f5'
                handle='31415';mode=[uint32]0x02000100;clock=2
            }
        }
        return $disabledState.session
    }.GetNewClosure()
    $disabledRace = Invoke-FieldOrphanRecovery -JournalPath $journalPath `
        -ReadSession $disabledRaceRead -ReadProviders { return @() } `
        -ReadOwner $readOwner -StopSession $disabledStop
    Assert-Field ($disabledRace.status -eq 'refused' -and
        $disabledState.stops -eq 0) `
        'disabled-provider trace with changed identity was stopped'
    $disabledState.reads = 0
    $disabledRecovered = Invoke-FieldOrphanRecovery -JournalPath $journalPath `
        -ReadSession $disabledRead -ReadProviders { return @() } `
        -ReadOwner $readOwner -StopSession $disabledStop
    Assert-Field ($disabledRecovered.status -eq 'recovered' -and
        $disabledState.stops -eq 1) `
        'exact disabled-provider orphan was not stopped once'

    [IO.File]::WriteAllText($journalPath, 'not a valid owner journal',
        [Text.UTF8Encoding]::new($false))
    $corrupt = Invoke-FieldOrphanRecovery -JournalPath $journalPath `
        -ReadSession $readSession -ReadProviders $readProviders `
        -ReadOwner $readOwner -StopSession $stop
    Assert-Field ($corrupt.status -eq 'error' -and $state.stops -eq 1) `
        'corrupt journal permitted a session stop'
    Write-Output 'Installed field orphan recovery: controlled cases passed; zero real ETW stops'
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
