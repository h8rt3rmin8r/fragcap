# SPDX-License-Identifier: Apache-2.0
<#
.SYNOPSIS
    Arm and read one bounded S217 network ETW trace.
.DESCRIPTION
    This hidden PowerShell 7 helper delegates session ownership to the
    repository's InstalledFieldTest module. Start creates only the exact named
    system-wide Kernel-Network trace at the exact scratch path. StopRead checks
    session identity, stops it, then exports socket metadata for the supplied
    fixture process IDs. Stop checks and stops the trace without readback.
    Read exports an already stopped trace without a session effect. Query
    reports whether the exact session is absent, present, or foreign.

    No Steam, game, product installation, process memory, or packet payload is
    touched. The caller must use an already elevated, noninteractive worker,
    own the exact scratch path, and bound the lifetime externally.
.PARAMETER Action
    Start, StopRead, Stop, Read, or Query. Alias: a. Read requires the exact
    trace session to be absent and writes readback without stopping anything.
    Query reports exact session status without changing any session.
.PARAMETER TraceName
    Exact run-specific name, matching the field-session pattern. Alias: n.
.PARAMETER TracePath
    Exact approved, initially absent ETL path. Alias: t.
.PARAMETER OutputPath
    Exact approved JSON readback path for StopRead. Alias: o.
.PARAMETER ExpectedPidCsv
    Comma-separated fixture process IDs whose metadata may be exported. Alias: p.
.PARAMETER Help
    Show this help. Alias: h.
.EXAMPLE
    .\Invoke-S217NativeEtw.ps1 -Help
    Review the effect contract.
.EXAMPLE
    .\Invoke-S217NativeEtw.ps1 -Action Start -TraceName fragcap-field-0123456789abcdef0123456789abcdef-net -TracePath 'C:\approved\fixture.etl'
    Arm an exact trace from a hidden elevated worker.
#>
[CmdletBinding(SupportsShouldProcess=$true,ConfirmImpact='Low',
    DefaultParameterSetName='Default')]
Param(
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('a')][ValidateSet('Start','StopRead','Stop','Read','Query')]
    [string]$Action,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('n')][string]$TraceName,
    [Parameter(Mandatory=$true,ParameterSetName='Default')]
    [Alias('t')][string]$TracePath,
    [Parameter(ParameterSetName='Default')]
    [Alias('o')][string]$OutputPath,
    [Parameter(ParameterSetName='Default')]
    [Alias('p')][string]$ExpectedPidCsv = '',
    [Parameter(Mandatory=$true,ParameterSetName='HelpText')]
    [Alias('h')][switch]$Help,
    [Parameter(Mandatory=$true,ParameterSetName='SelfTest')]
    [switch]$SelfTest
)
#_______________________________________________________________________________
## Declare Functions

    function Assert-S217Condition {
        [CmdletBinding()]
        Param([bool]$Condition,[string]$Message)
        if (-not $Condition) { throw $Message }
    }

    function Get-S217AddressCandidates {
        [CmdletBinding()]
        Param($Value)
        $values = [Collections.Generic.HashSet[string]]::new(
            [StringComparer]::OrdinalIgnoreCase)
        if ($Value -is [Net.IPAddress]) {
            [void]$values.Add($Value.ToString())
        } elseif ($Value -is [byte[]] -and $Value.Length -in @(4,16)) {
            [void]$values.Add(([Net.IPAddress]::new($Value)).ToString())
            if ($Value.Length -eq 4) {
                $other = [byte[]]$Value.Clone()
                [Array]::Reverse($other)
                [void]$values.Add(([Net.IPAddress]::new($other)).ToString())
            }
        } elseif ($Value -is [ValueType]) {
            $bytes = [BitConverter]::GetBytes(
                [uint32](([int64]$Value) -band 0xffffffff))
            [void]$values.Add(([Net.IPAddress]::new($bytes)).ToString())
            [Array]::Reverse($bytes)
            [void]$values.Add(([Net.IPAddress]::new($bytes)).ToString())
        } elseif ($Value -is [string]) {
            $address = $null
            if ([Net.IPAddress]::TryParse($Value,[ref]$address)) {
                [void]$values.Add($address.ToString())
            }
        }
        return @($values)
    }

    function Get-S217PortCandidates {
        [CmdletBinding()]
        Param($Value)
        if ($Value -is [byte[]]) {
            Assert-S217Condition ($Value.Length -eq 2) 'ETW port bytes must have length two'
            $numeric = [BitConverter]::ToUInt16($Value,0)
        } elseif ($Value -is [ValueType]) {
            $numeric = [int]$Value
        } else {
            throw 'ETW port was neither two bytes nor numeric'
        }
        Assert-S217Condition ($numeric -ge 0 -and $numeric -le 65535) 'ETW port is out of range'
        $swapped = ((($numeric -band 255) -shl 8) -bor ($numeric -shr 8))
        return @(@($numeric,$swapped) | Select-Object -Unique)
    }

    function Add-S217ParseFailure {
        [CmdletBinding()]
        Param([hashtable]$Counts,[string]$Reason)
        $Counts[$Reason] = 1 + [int]$Counts[$Reason]
    }

    function Get-S217TraceOwner {
        [CmdletBinding()]
        Param([string]$Name,[string]$Path)
        return [pscustomobject]@{
            name = $Name
            path = $Path
            max_mib = 64
            provider = 'Microsoft-Windows-Kernel-Network'
            active = $true
        }
    }

    function Get-S217TraceStatus {
        [CmdletBinding()]
        Param(
            [string]$Name,
            [string]$Path,
            [scriptblock]$SessionSource,
            [scriptblock]$ProviderSource
        )
        if (-not $SessionSource) {
            $SessionSource = { Get-NetEventSession -ErrorAction Stop }
        }
        if (-not $ProviderSource) {
            $ProviderSource = {
                param($session)
                Get-NetEventProvider -AssociatedEventSession $session -ErrorAction Stop
            }
        }
        $sessions = @(& $SessionSource)
        $sameName = @($sessions | Where-Object { $_.Name -ceq $Name })
        $wantedPath = [IO.Path]::GetFullPath($Path)
        if ($sameName.Count -eq 0) {
            $pathInUse = @($sessions | Where-Object {
                $_.LocalFilePath -and
                [IO.Path]::GetFullPath($_.LocalFilePath).Equals(
                    $wantedPath,[StringComparison]::OrdinalIgnoreCase)
            })
            if ($pathInUse.Count -ne 0) {
                return [pscustomobject]@{
                    status='foreign'; reason='path_in_use_by_other_session'
                }
            }
            return [pscustomobject]@{ status='absent' }
        }
        if ($sameName.Count -ne 1 -or -not $sameName[0].LocalFilePath -or
            -not [IO.Path]::GetFullPath($sameName[0].LocalFilePath).Equals(
                $wantedPath,[StringComparison]::OrdinalIgnoreCase)) {
            return [pscustomobject]@{
                status='foreign'; reason='name_or_path_mismatch'
            }
        }
        $providers = @(& $ProviderSource $sameName[0])
        if ($providers.Count -ne 1 -or
            $providers[0].Name -cne 'Microsoft-Windows-Kernel-Network') {
            return [pscustomobject]@{
                status='foreign'; reason='provider_mismatch'
            }
        }
        return [pscustomobject]@{ status='present' }
    }

    function Read-S217Trace {
        [CmdletBinding()]
        Param(
            [string]$LiteralPath,
            [int[]]$Pids,
            [scriptblock]$RecordSource,
            [int]$MaxMatchingEvents = 65536
        )
        Assert-S217Condition ($MaxMatchingEvents -ge 1 -and
            $MaxMatchingEvents -le 65536) 'matching ETW event bound is invalid'
        if (-not $RecordSource) {
            $RecordSource = {
                param($path)
                Get-WinEvent -Path $path -Oldest -ErrorAction Stop
            }
        }
        $wanted = [Collections.Generic.HashSet[int]]::new()
        foreach ($id in $Pids) { [void]$wanted.Add($id) }
        $events = [Collections.Generic.List[object]]::new()
        $records = 0
        $truncated = $false
        $parseFailureReasons = @{}
        # Pipeline processing avoids materializing all system-wide network
        # records and, unlike MaxEvents on the source, cannot hide a fixture
        # event that arrived after the first 20,000 unrelated records.
        & $RecordSource $LiteralPath | ForEach-Object {
            $record = $_
            $records++
            if ($record.ProviderName -cne 'Microsoft-Windows-Kernel-Network') {
                return
            }
            try {
                $eventId = [int]$record.Id
            } catch {
                Add-S217ParseFailure $parseFailureReasons 'event_id_unreadable'
                return
            }
            $eventKind = switch ($eventId) {
                { $_ -in @(10,26) } { 'tcp_send'; break }
                { $_ -in @(11,27) } { 'tcp_receive'; break }
                { $_ -in @(12,28) } { 'tcp_connect'; break }
                { $_ -in @(13,29) } { 'tcp_disconnect'; break }
                { $_ -in @(42,58) } { 'udp_send'; break }
                { $_ -in @(43,59) } { 'udp_receive'; break }
                default { $null }
            }
            if ($null -eq $eventKind) { return }
            $properties = $record.Properties
            if ($null -eq $properties -or $properties.Count -lt 1) {
                Add-S217ParseFailure $parseFailureReasons 'pid_unavailable'
                return
            }
            try {
                $eventPid = [int]$properties[0].Value
            } catch {
                Add-S217ParseFailure $parseFailureReasons 'pid_unreadable'
                return
            }
            if (-not $wanted.Contains($eventPid)) { return }
            if ($events.Count -ge $MaxMatchingEvents) {
                $truncated = $true
                return
            }
            if ($properties.Count -lt 6) {
                Add-S217ParseFailure $parseFailureReasons 'tuple_unavailable'
                return
            }
            try {
                $source = @(Get-S217AddressCandidates $properties[3].Value)
                $destination = @(Get-S217AddressCandidates $properties[2].Value)
                $sport = @(Get-S217PortCandidates $properties[5].Value)
                $dport = @(Get-S217PortCandidates $properties[4].Value)
                if ($source.Count -eq 0 -or $destination.Count -eq 0) {
                    throw 'ETW address was not decodable'
                }
                $timestamp = [datetimeoffset]$record.TimeCreated
                $utcUs = [long]$timestamp.ToUnixTimeMilliseconds() * 1000 +
                    [long][Math]::Floor(($timestamp.UtcTicks % 10000) / 10.0)
            } catch {
                Add-S217ParseFailure $parseFailureReasons 'tuple_or_time_unreadable'
                return
            }
            $protocol = if ($eventKind.StartsWith('tcp_')) { 'tcp' } else { 'udp' }
            $entry = [ordered]@{
                pid = $eventPid
                protocol = $protocol
                event_id = $eventId
                event_kind = $eventKind
                source_candidates = $source
                destination_candidates = $destination
                source_port_candidates = $sport
                destination_port_candidates = $dport
                utc_us = $utcUs
            }
            # The provider's version-0 TCP templates place connid at index 9
            # for sends, 14 for connects, and 7 for receives/disconnects.
            # Older or altered records without that optional field remain
            # useful as PID/tuple evidence, but never invent a connection ID.
            $connidIndex = switch ($eventKind) {
                'tcp_send' { 9 }
                'tcp_connect' { 14 }
                'tcp_receive' { 7 }
                'tcp_disconnect' { 7 }
                default { -1 }
            }
            if ($connidIndex -ge 0 -and $properties.Count -gt $connidIndex -and
                $null -ne $properties[$connidIndex].Value) {
                $connectionId = [uint64]0
                if ([uint64]::TryParse([string]$properties[$connidIndex].Value,
                        [ref]$connectionId)) {
                    $entry['connection_id'] = $connectionId.ToString(
                        [Globalization.CultureInfo]::InvariantCulture)
                } else {
                    Add-S217ParseFailure $parseFailureReasons 'connection_id_unreadable'
                }
            }
            $events.Add([pscustomobject]$entry)
        }
        $parseFailures = 0
        foreach ($count in $parseFailureReasons.Values) { $parseFailures += $count }
        return [pscustomobject]@{
            truncated = $truncated
            records = $records
            parse_failures = $parseFailures
            parse_failure_reasons = $parseFailureReasons
            events = @($events.ToArray())
        }
    }

#_______________________________________________________________________________
## Declare Variables and Arrays

    $ErrorActionPreference = 'Stop'
    Set-StrictMode -Version Latest
    $module = Join-Path $PSScriptRoot '..\InstalledFieldTest.psm1'

#_______________________________________________________________________________
## Execute Operations

    if ($Help) {
        Get-Help -Name $PSCommandPath -Full
        exit 0
    }
    if ($SelfTest) {
        $records = {
            param($path)
            function New-S217FixtureEvent([int]$OwnerPid) {
                $properties = @(
                    [pscustomobject]@{ Value=$OwnerPid },
                    [pscustomobject]@{ Value=0 },
                    [pscustomobject]@{ Value='127.0.0.1' },
                    [pscustomobject]@{ Value='127.0.0.1' },
                    [pscustomobject]@{ Value=7777 },
                    [pscustomobject]@{ Value=8888 }
                )
                [pscustomobject]@{
                    ProviderName='Microsoft-Windows-Kernel-Network'
                    Id=10
                    Properties=$properties
                    TimeCreated=[datetime]::UtcNow
                }
            }
            $unrelated = New-S217FixtureEvent 4102
            1..20050 | ForEach-Object { $unrelated }
            New-S217FixtureEvent 4101
        }
        $late = Read-S217Trace 'synthetic.etl' @(4101) $records
        Assert-S217Condition ($late.records -eq 20051 -and
            $late.events.Count -eq 1 -and -not $late.truncated -and
            $late.events[0].pid -eq 4101) `
            'ETW reader lost a fixture event after unrelated records'
        $matching = {
            param($path)
            1..3 | ForEach-Object {
                [pscustomobject]@{
                    ProviderName='Microsoft-Windows-Kernel-Network'
                    Id=10
                    Properties=@(
                        [pscustomobject]@{ Value=4101 },
                        [pscustomobject]@{ Value=0 },
                        [pscustomobject]@{ Value='127.0.0.1' },
                        [pscustomobject]@{ Value='127.0.0.1' },
                        [pscustomobject]@{ Value=7777 },
                        [pscustomobject]@{ Value=8888 }
                    )
                    TimeCreated=[datetime]::UtcNow
                }
            }
        }
        $bound = Read-S217Trace 'synthetic.etl' @(4101) $matching 2
        Assert-S217Condition ($bound.records -eq 3 -and
            $bound.events.Count -eq 2 -and $bound.truncated) `
            'ETW matching-event overflow was not reported'
        $lifecycle = {
            param($path)
            foreach ($pair in @(
                @(10,9), @(11,7), @(12,14), @(13,7),
                @(26,9), @(27,7), @(28,14), @(29,7))) {
                $properties = @(0..$pair[1] | ForEach-Object {
                    [pscustomobject]@{ Value=0 }
                })
                $properties[0] = [pscustomobject]@{ Value=4101 }
                $address = if ($pair[0] -ge 26) { '::1' } else { '127.0.0.1' }
                $properties[2] = [pscustomobject]@{ Value=$address }
                $properties[3] = [pscustomobject]@{ Value=$address }
                $properties[4] = [pscustomobject]@{ Value=7777 }
                $properties[5] = [pscustomobject]@{ Value=8888 }
                $properties[$pair[1]] = [pscustomobject]@{ Value=9001 }
                [pscustomobject]@{
                    ProviderName='Microsoft-Windows-Kernel-Network'
                    Id=$pair[0]
                    Properties=$properties
                    TimeCreated=[datetimeoffset]::Parse(
                        '2026-12-08T22:15:26.1234567+00:00')
                }
            }
            # Missing a required tuple field is counted, not silently lost.
            [pscustomobject]@{
                ProviderName='Microsoft-Windows-Kernel-Network'
                Id=12
                Properties=@(
                    [pscustomobject]@{ Value=4101 },
                    [pscustomobject]@{ Value=0 })
                TimeCreated=[datetimeoffset]::UtcNow
            }
            # An optional but malformed connection ID leaves the tuple event
            # visible, while making the parse limitation explicit.
            $bad = @(0..14 | ForEach-Object {
                [pscustomobject]@{ Value=0 }
            })
            $bad[0] = [pscustomobject]@{ Value=4101 }
            $bad[2] = [pscustomobject]@{ Value='127.0.0.1' }
            $bad[3] = [pscustomobject]@{ Value='127.0.0.1' }
            $bad[4] = [pscustomobject]@{ Value=7777 }
            $bad[5] = [pscustomobject]@{ Value=8888 }
            $bad[14] = [pscustomobject]@{ Value='unreadable' }
            [pscustomobject]@{
                ProviderName='Microsoft-Windows-Kernel-Network'
                Id=12
                Properties=$bad
                TimeCreated=[datetimeoffset]::UtcNow
            }
        }
        $life = Read-S217Trace 'synthetic.etl' @(4101) $lifecycle
        Assert-S217Condition ($life.events.Count -eq 9 -and
            @($life.events | Where-Object {
                $_.PSObject.Properties['connection_id'] -and
                    $_.connection_id -eq '9001'
            }).Count -eq 8 -and
            @($life.events | Where-Object { $_.event_kind -eq 'tcp_connect' }).Count -eq 3 -and
            @($life.events | Where-Object { $_.event_kind -eq 'tcp_disconnect' }).Count -eq 2 -and
            ($life.events[0].utc_us % 1000000) -eq 123456) `
            'ETW TCP lifecycle, connection ID, or timestamp precision failed'
        Assert-S217Condition ($life.parse_failures -eq 2 -and
            $life.parse_failure_reasons.tuple_unavailable -eq 1 -and
            $life.parse_failure_reasons.connection_id_unreadable -eq 1 -and
            -not $life.truncated -and
            -not $life.events[-1].PSObject.Properties['connection_id']) `
            'ETW malformed record was not reported without invented identity'
        $aboveOldBound = {
            param($path)
            $fixture = [pscustomobject]@{
                ProviderName='Microsoft-Windows-Kernel-Network'
                Id=42
                Properties=@(
                    [pscustomobject]@{ Value=4101 },
                    [pscustomobject]@{ Value=0 },
                    [pscustomobject]@{ Value='127.0.0.1' },
                    [pscustomobject]@{ Value='127.0.0.1' },
                    [pscustomobject]@{ Value=7777 },
                    [pscustomobject]@{ Value=8888 }
                )
                TimeCreated=[datetime]::UtcNow
            }
            1..8193 | ForEach-Object { $fixture }
        }
        $expanded = Read-S217Trace 'synthetic.etl' @(4101) $aboveOldBound
        Assert-S217Condition ($expanded.records -eq 8193 -and
            $expanded.events.Count -eq 8193 -and -not $expanded.truncated) `
            'ETW reader still truncates at the old matching-event bound'
        $testName = 'fragcap-field-0123456789abcdef0123456789abcdef-net'
        $testPath = 'C:\s217-selftest.etl'
        $emptySessions = { @() }
        $ownedSessions = {
            [pscustomobject]@{ Name=$testName; LocalFilePath=$testPath }
        }
        $otherSessions = {
            [pscustomobject]@{
                Name='another-session'; LocalFilePath=$testPath
            }
        }
        $wrongPathSessions = {
            [pscustomobject]@{
                Name=$testName; LocalFilePath='C:\another-s217-trace.etl'
            }
        }
        $ownedProvider = {
            param($session)
            [pscustomobject]@{ Name='Microsoft-Windows-Kernel-Network' }
        }
        $otherProvider = {
            param($session)
            [pscustomobject]@{ Name='another-provider' }
        }
        Assert-S217Condition ((Get-S217TraceStatus $testName $testPath `
            $emptySessions $ownedProvider).status -eq 'absent') `
            'ETW query did not report absent session'
        Assert-S217Condition ((Get-S217TraceStatus $testName $testPath `
            $ownedSessions $ownedProvider).status -eq 'present') `
            'ETW query did not verify exact owned session'
        Assert-S217Condition ((Get-S217TraceStatus $testName $testPath `
            $otherSessions $ownedProvider).status -eq 'foreign') `
            'ETW query adopted another session using the exact trace path'
        Assert-S217Condition ((Get-S217TraceStatus $testName $testPath `
            $wrongPathSessions $ownedProvider).status -eq 'foreign') `
            'ETW query adopted the exact name at a different path'
        Assert-S217Condition ((Get-S217TraceStatus $testName $testPath `
            $ownedSessions $otherProvider).status -eq 'foreign') `
            'ETW query adopted a different provider'
        [pscustomobject]@{
            status='streamed_reader_verified'
            unrelated_before_fixture=20050
            matching_bound_verified=$true
            tcp_lifecycle_verified=$true
            parse_failures_visible=$true
            timestamp_precision_verified=$true
            exact_session_query_verified=$true
            effects='none'
        } | ConvertTo-Json -Compress
        exit 0
    }
    try {
        Assert-S217Condition ($PSVersionTable.PSVersion -ge [version]'7.0') 'PowerShell 7 or later is required'
        Assert-S217Condition ([IO.Path]::IsPathFullyQualified($TracePath)) 'trace path must be absolute'
        Assert-S217Condition ($TraceName -match '^fragcap-field-[a-f0-9]{32}-net$') 'trace name must be exact and run-specific'
        Import-Module -Name $module -Force -ErrorAction Stop
        $owner = Get-S217TraceOwner $TraceName $TracePath
        if ($Action -eq 'Query') {
            Get-S217TraceStatus $TraceName $TracePath |
                ConvertTo-Json -Compress -Depth 4
        } elseif ($Action -eq 'Start') {
            Assert-S217Condition (-not [IO.File]::Exists($TracePath)) 'trace path already exists'
            if (-not $PSCmdlet.ShouldProcess($TraceName,'Start network ETW')) {
                throw 'start was not authorized'
            }
            $owner = Start-FieldNetworkTrace -Name $TraceName -LiteralPath $TracePath -MaxMiB 64
            [pscustomobject]@{ status='started'; name=$owner.name; path=$owner.path } |
                ConvertTo-Json -Compress -Depth 4
        } else {
            if ($Action -in @('Stop','StopRead')) {
                if (-not $PSCmdlet.ShouldProcess($TraceName,'Stop network ETW')) {
                    throw 'stop was not authorized'
                }
                [void](Stop-FieldNetworkTrace -Owner $owner)
            } elseif ($Action -eq 'Read') {
                $status = Get-S217TraceStatus $TraceName $TracePath
                Assert-S217Condition ($status.status -eq 'absent') `
                    ('exact network ETW session is not absent: ' + $status.status)
            }
            if ($Action -in @('StopRead','Read')) {
                Assert-S217Condition ([IO.Path]::IsPathFullyQualified($OutputPath)) 'readback path must be absolute'
                Assert-S217Condition (-not [IO.File]::Exists($OutputPath)) 'readback path already exists'
                Assert-S217Condition ($ExpectedPidCsv -match '^\d+(,\d+)*$') 'readback requires fixture process IDs'
                Assert-S217Condition ([IO.File]::Exists($TracePath)) 'exact ETL file is absent'
                if (-not $PSCmdlet.ShouldProcess($OutputPath,'Write ETW readback')) {
                    throw 'readback was not authorized'
                }
                $expectedPids = @($ExpectedPidCsv.Split(',') | ForEach-Object { [int]$_ })
                $result = Read-S217Trace $TracePath $expectedPids
                $traceBytes = [IO.FileInfo]::new($TracePath).Length
                $fileLimitBytes = 64L * 1048576L
                # A full file may have lost earlier ETW records. The extra
                # buffer margin makes the acceptance gate conservative rather
                # than treating a near-cap file as complete.
                $nearFileLimit = $traceBytes -ge ($fileLimitBytes - 65536L)
                if ($nearFileLimit) { $result.truncated = $true }
                $result | Add-Member -NotePropertyName trace_bytes `
                    -NotePropertyValue $traceBytes
                $result | Add-Member -NotePropertyName max_file_bytes `
                    -NotePropertyValue $fileLimitBytes
                $result | Add-Member -NotePropertyName file_capacity_uncertain `
                    -NotePropertyValue $nearFileLimit
                $json = $result | ConvertTo-Json -Compress -Depth 8
                [IO.File]::WriteAllText($OutputPath,$json,[Text.UTF8Encoding]::new($false))
                [pscustomobject]@{
                    status=if ($Action -eq 'Read') { 'read' } else { 'stopped_read' }
                    records=$result.records
                    truncated=$result.truncated
                    events=$result.events.Count
                } | ConvertTo-Json -Compress -Depth 4
            } else {
                '{"status":"stopped"}'
            }
        }
        exit 0
    } catch {
        [Console]::Error.WriteLine($_.Exception.Message)
        exit 1
    }

#_______________________________________________________________________________
## End of script
