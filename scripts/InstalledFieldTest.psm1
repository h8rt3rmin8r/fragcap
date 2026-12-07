# SPDX-License-Identifier: Apache-2.0

Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'InstalledFieldProcess.psm1') `
    -ErrorAction Stop

function New-FieldPipe {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][string]$Name)
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $acl = [System.IO.Pipes.PipeSecurity]::new()
    $rule = [System.IO.Pipes.PipeAccessRule]::new(
        $sid, [System.IO.Pipes.PipeAccessRights]::FullControl,
        [System.Security.AccessControl.AccessControlType]::Allow)
    $acl.SetAccessRule($rule)
    $acl.SetAccessRuleProtection($true, $false)
    return [System.IO.Pipes.NamedPipeServerStreamAcl]::Create(
        $Name, [System.IO.Pipes.PipeDirection]::InOut, 1,
        [System.IO.Pipes.PipeTransmissionMode]::Byte,
        [System.IO.Pipes.PipeOptions]::Asynchronous, 0, 0, $acl,
        [System.IO.HandleInheritability]::None,
        [System.IO.Pipes.PipeAccessRights]0)
}

function Get-FieldMsiProvenance {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][string]$Executable)
    if (-not ([System.Management.Automation.PSTypeName]'FieldMsiProbe').Type) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class FieldMsiProbe {
    [DllImport("msi.dll", EntryPoint="MsiGetProductCodeW",
        CharSet=CharSet.Unicode, ExactSpelling=true)]
    private static extern uint ProductCode(string component,
        StringBuilder product);
    [DllImport("msi.dll", EntryPoint="MsiGetComponentPathW",
        CharSet=CharSet.Unicode, ExactSpelling=true)]
    private static extern int ComponentPath(string product,
        string component, StringBuilder path, ref uint chars);
    public static object Query() {
        const string component = "{4C1E9A72-6B33-4D8A-BE21-9F5C0A3D7E64}";
        var product = new StringBuilder(39);
        uint result = ProductCode(component, product);
        if (result != 0) return new { state="unverified",
            reason="msi_product_unavailable", product="", path="" };
        var path = new StringBuilder(32768);
        uint length = (uint)path.Capacity;
        int state = ComponentPath(product.ToString(), component,
            path, ref length);
        if (state != 3) return new { state="unverified",
            reason="msi_component_not_local", product=product.ToString(),
            path="" };
        return new { state="msi_installed", reason="component_key_path",
            product=product.ToString(), path=path.ToString() };
    }
}
'@
    }
    $proof = [FieldMsiProbe]::Query()
    if ($proof.state -ne 'msi_installed' -or
        -not [System.IO.Path]::GetFullPath($Executable).Equals(
            [System.IO.Path]::GetFullPath($proof.path),
            [System.StringComparison]::OrdinalIgnoreCase)) {
        return [pscustomobject]@{
            state = 'unverified'
            reason = $proof.reason
            product_code = $proof.product
            component_path = $proof.path
        }
    }
    return [pscustomobject]@{
        state = 'msi_registered_path'
        reason = 'exact_component_key_path_only'
        product_code = $proof.product
        component_path = $proof.path
    }
}

function ConvertFrom-FieldEvent {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][string]$Line,
        [Parameter(Mandatory=$false)]
        [datetimeoffset]$ReceivedAt = [datetimeoffset]::UtcNow
    )
    try { $data = ConvertFrom-Json -InputObject $Line -AsHashtable }
    catch { return $null }
    if ($null -eq $data -or $data.event -isnot [string]) { return $null }
    $source = $null
    if ($data.ContainsKey('ts') -and $data.ts -is [datetime]) {
        $source = ([datetimeoffset]$data.ts).ToUniversalTime()
    } elseif ($data.ContainsKey('ts') -and $data.ts -is [string]) {
        $parsed = [datetimeoffset]::MinValue
        if ([datetimeoffset]::TryParse($data.ts, [ref]$parsed)) {
            $source = $parsed.ToUniversalTime()
        }
    }
    $delay = $null
    if ($null -ne $source) {
        $delay = [math]::Round(
            ($ReceivedAt.ToUniversalTime() - $source).TotalMilliseconds, 3)
    }
    return [pscustomobject]@{
        event = $data.event
        source_at = $(if ($null -ne $source) {
            $source.ToString('o')
        } else { $null })
        received_at = $ReceivedAt.ToUniversalTime().ToString('o')
        delivery_delay_ms = $delay
        data = $data
    }
}

function New-FieldResult {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][string]$Executable,
        [Parameter(Mandatory=$true)][string]$TargetId,
        [Parameter(Mandatory=$true)][int]$WaitSeconds,
        [Parameter(Mandatory=$true)][int]$DurationSeconds,
        [Parameter(Mandatory=$false)][string]$Out
    )
    return [ordered]@{
        schema = 1
        executable = $Executable
        target_id = $TargetId
        wait_seconds = $WaitSeconds
        duration_seconds = $DurationSeconds
        output = $(if ($Out) { $Out } else { $null })
        zero_sink = (-not $Out)
        fixture = 'not_run'
        startup = 'not_run'
        armed = $false
        acquired = $false
        packets = $null
        attributed = $null
        artifact_packets = $null
        complete_event = $false
        stop_reason = $null
        loss = $null
        discards = [ordered]@{
            watching_discarded = $null
            discarded_out_of_window = $null
            scope_discarded = $null
            scope_unresolved_discarded = $null
            direction_discarded = $null
            direction_unknown_discarded = $null
        }
        artifact = 'unavailable'
        installed_lifecycle = 'not_run'
        packet_readback = 'unavailable'
        cleanup = 'not_run'
        runner_error = $false
        exit_code = $null
        capture_attempts = 0
        trace_requested = $false
        trace_status = 'not_run'
        application_log_requested = $false
        application_log_omitted = 0
        timing_delay_ms = 0
        timing_uncertain = $false
        event_overflow = $false
        phases = [System.Collections.Generic.List[object]]::new()
        limitations = [System.Collections.Generic.List[string]]::new()
    }
}

function Add-FieldEvent {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)]$Result,
        [Parameter(Mandatory=$true)]$Event
    )
    if ($Result.phases.Count -lt 4096) {
        $Result.phases.Add([pscustomobject]@{
            event = $Event.event
            source_at = $Event.source_at
            received_at = $Event.received_at
            delivery_delay_ms = $Event.delivery_delay_ms
        })
    } else {
        $Result.event_overflow = $true
    }
    if ($null -ne $Event.delivery_delay_ms -and
        $Event.delivery_delay_ms -gt $Result.timing_delay_ms) {
        $Result.timing_delay_ms = $Event.delivery_delay_ms
    }
    switch ($Event.event) {
        'session.armed' { $Result.armed = $true }
        'stage.matched' {
            # Stored-target Capture uses target for a direct client and client
            # for a declared launcher chain. A launcher match is not acquisition.
            if ($Event.data.role -in @('target', 'client')) {
                $Result.acquired = $true
            }
        }
        'capture.progress' {
            if ($Event.data.ContainsKey('packets') -and
                $Event.data.packets -is [ValueType]) {
                $Result.packets = [long]$Event.data.packets
            }
        }
        'session.complete' {
            $Result.complete_event = $true
            if ($Event.data.ContainsKey('stop_reason') -and
                $Event.data.stop_reason -is [string]) {
                $Result.stop_reason = $Event.data.stop_reason
            }
            if ($Event.data.ContainsKey('packets') -and
                $Event.data.packets -is [ValueType]) {
                $Result.packets = [long]$Event.data.packets
            }
            if ($Event.data.ContainsKey('attributed') -and
                $Event.data.attributed -is [ValueType]) {
                $Result.attributed = [long]$Event.data.attributed
            }
            if ($Event.data.ContainsKey('dropped') -and
                $Event.data.dropped -is [ValueType]) {
                $Result.loss = [long]$Event.data.dropped
            }
            foreach ($key in @($Result.discards.Keys)) {
                if ($Event.data.ContainsKey($key) -and
                    $Event.data[$key] -is [ValueType]) {
                    $Result.discards[$key] = [long]$Event.data[$key]
                }
            }
        }
    }
}

function Test-FieldReady {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)]$Result,
        [Parameter(Mandatory=$true)][bool]$ChildAlive
    )
    return ($Result.fixture -eq 'passed' -and $Result.armed -and $ChildAlive)
}

function Test-FieldLiveCapture {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][int]$ProcessId,
        [Parameter(Mandatory=$true)][string]$CreatedAt,
        [Parameter(Mandatory=$true)][string]$Path
    )
    try {
        $process = [System.Diagnostics.Process]::GetProcessById($ProcessId)
        try {
            return (-not $process.HasExited -and
                $process.StartTime.ToUniversalTime().ToString('o') -eq
                    $CreatedAt -and
                [System.IO.Path]::GetFullPath(
                    (Get-FieldProcessImagePath $ProcessId)).Equals(
                    [System.IO.Path]::GetFullPath($Path),
                    [System.StringComparison]::OrdinalIgnoreCase))
        } finally { $process.Dispose() }
    } catch { return $false }
}

function Reset-FieldAttempt {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)]$Result)
    $Result.armed = $false
    $Result.acquired = $false
    $Result.packets = $null
    $Result.attributed = $null
    $Result.complete_event = $false
    $Result.stop_reason = $null
    $Result.loss = $null
    $Result.artifact = 'unavailable'
    $Result.artifact_packets = $null
    $Result.exit_code = $null
    $Result.timing_delay_ms = 0
    $Result.timing_uncertain = $false
    foreach ($key in @($Result.discards.Keys)) {
        $Result.discards[$key] = $null
    }
    $Result.phases.Clear()
}

function Start-FieldExitWatch {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][int]$ProcessId,
        [Parameter(Mandatory=$true)][string]$ExpectedImage
    )
    $process = [System.Diagnostics.Process]::GetProcessById($ProcessId)
    try {
        $path = Get-FieldProcessImagePath $ProcessId
        if (-not [System.IO.Path]::GetFileName($path).Equals(
            $ExpectedImage,
            [System.StringComparison]::OrdinalIgnoreCase)) {
            throw 'matched process image differs from OS process'
        }
        return [pscustomobject]@{
            pid = $ProcessId
            created_at = $process.StartTime.ToUniversalTime().ToString('o')
            path = $path
            process = $process
            observed_exit_at = $null
        }
    } catch {
        $process.Dispose()
        throw
    }
}

function Read-FieldExitWatch {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)]$Watch)
    if ($null -ne $Watch.observed_exit_at) {
        return $Watch.observed_exit_at
    }
    if ($Watch.process.HasExited) {
        $Watch.observed_exit_at = [datetimeoffset]::UtcNow.ToString('o')
    }
    return $Watch.observed_exit_at
}

function ConvertFrom-FieldEtwPort {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][byte[]]$NetworkBytes)
    if ($NetworkBytes.Length -ne 2) {
        throw 'ETW network port needs exactly two network-order bytes'
    }
    return (([int]$NetworkBytes[0] -shl 8) -bor [int]$NetworkBytes[1])
}

function ConvertFrom-FieldEtwObservedPort {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)]$Raw)
    if ($Raw -is [byte[]]) {
        if ($Raw.Length -ne 2) { throw 'ETW port byte count is not two' }
        $value = [BitConverter]::ToUInt16($Raw, 0)
    } elseif ($Raw -is [ValueType]) {
        $value = [int]$Raw
    } else {
        throw 'ETW port value is not numeric or two bytes'
    }
    if ($value -lt 0 -or $value -gt 65535) {
        throw 'ETW port value is out of range'
    }
    return [pscustomobject]@{
        raw = $value
        network_order = ((($value -band 255) -shl 8) -bor
            ($value -shr 8))
    }
}

function Test-FieldEtwObservedEvents {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][AllowEmptyCollection()][object[]]$Events,
        [Parameter(Mandatory=$true)][int]$ExpectedPid,
        [Parameter(Mandatory=$true)][int]$TcpSource,
        [Parameter(Mandatory=$true)][int]$TcpDestination,
        [Parameter(Mandatory=$true)][int]$UdpSource,
        [Parameter(Mandatory=$true)][int]$UdpDestination
    )
    $seen = @{}
    $parseFailures = 0
    foreach ($event in $Events) {
        if ($event.pid -ne $ExpectedPid) { continue }
        if ($event.protocol -notin @('tcp', 'udp')) { continue }
        try {
            $source = ConvertFrom-FieldEtwObservedPort $event.sport
            $dest = ConvertFrom-FieldEtwObservedPort $event.dport
            if ($event.protocol -eq 'tcp') {
                $expectedSource = $TcpSource
                $expectedDest = $TcpDestination
            } else {
                $expectedSource = $UdpSource
                $expectedDest = $UdpDestination
            }
            if ($source.raw -eq $expectedSource -and
                $dest.raw -eq $expectedDest) {
                $seen[$event.protocol] = 'host_order'
            } elseif ($source.network_order -eq $expectedSource -and
                $dest.network_order -eq $expectedDest) {
                $seen[$event.protocol] = 'network_order'
            }
        } catch { $parseFailures++ }
    }
    $missing = @(@('tcp', 'udp') |
        Where-Object { -not $seen.ContainsKey($_) })
    return [pscustomobject]@{
        passed = ($parseFailures -eq 0 -and $missing.Count -eq 0)
        missing = $missing
        parse_failures = $parseFailures
        tcp_port_form = $seen['tcp']
        udp_port_form = $seen['udp']
    }
}

function ConvertFrom-FieldEtwObservedRecord {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)]$Record,
        [Parameter(Mandatory=$true)][string]$ProviderName
    )
    if ($Record.ProviderName -ne $ProviderName -or
        $Record.Properties.Count -lt 6) { return $null }
    # Numeric provider event IDs remain available when Windows cannot resolve
    # localized task/opcode display names. For these send/receive IDs, the six
    # leading fields are PID, size, destination/source address, and
    # destination/source port. Do not apply this layout to other event IDs.
    # https://learn.microsoft.com/windows/win32/etw/tcpip-typegroup1
    # https://learn.microsoft.com/windows/win32/etw/tcpip-sendipv6
    # https://learn.microsoft.com/windows/uwp/debug-test-perf/device-portal-api-core
    # Historical extracted provider manifest (IDs and field order):
    # https://github.com/repnz/etw-providers-docs/blob/master/Manifests-Win7-7600/Microsoft-Windows-Kernel-Network.xml
    $protocol = switch ([int]$Record.Id) {
        { $_ -in @(10, 11, 26, 27) } { 'tcp'; break }
        { $_ -in @(42, 43, 58, 59) } { 'udp'; break }
        default { $null }
    }
    if ($null -eq $protocol) { return $null }
    return @{
        protocol = $protocol
        pid = $Record.Properties[0].Value
        dport = $Record.Properties[4].Value
        sport = $Record.Properties[5].Value
    }
}

function ConvertFrom-FieldEtwNetworkEvent {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][hashtable]$Record,
        [Parameter(Mandatory=$true)][int]$ExpectedPid
    )
    if ($Record.protocol -notin @('tcp', 'udp')) {
        throw 'ETW fixture protocol must be tcp or udp'
    }
    if ($Record.pid -isnot [ValueType]) {
        throw 'ETW fixture has no numeric process ID'
    }
    $pid = [int]$Record.pid
    if ($pid -ne $ExpectedPid) { return $null }
    return [pscustomobject]@{
        protocol = $Record.protocol
        pid = $pid
        local_port = ConvertFrom-FieldEtwPort $Record.local_port_bytes
        remote_port = ConvertFrom-FieldEtwPort $Record.remote_port_bytes
    }
}

function Test-FieldEtwFixture {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][AllowEmptyCollection()][object[]]$Records,
        [Parameter(Mandatory=$true)][int]$ExpectedPid
    )
    $seen = @{}
    $parseFailures = 0
    foreach ($record in $Records) {
        try {
            $event = ConvertFrom-FieldEtwNetworkEvent `
                -Record $record -ExpectedPid $ExpectedPid
            if ($null -ne $event) { $seen[$event.protocol] = $event }
        } catch { $parseFailures++ }
    }
    $missing = @(@('tcp', 'udp') |
        Where-Object { -not $seen.ContainsKey($_) })
    return [pscustomobject]@{
        passed = ($parseFailures -eq 0 -and $missing.Count -eq 0)
        parse_failures = $parseFailures
        missing = @($missing)
        tcp = $seen['tcp']
        udp = $seen['udp']
    }
}

function Test-FieldTraceOwner {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][hashtable]$Expected,
        [Parameter(Mandatory=$true)][hashtable]$Observed,
        [Parameter(Mandatory=$true)][bool]$OwnerAlive
    )
    foreach ($key in @('name', 'nonce', 'pid', 'created_at', 'path')) {
        if (-not $Expected.ContainsKey($key) -or
            -not $Observed.ContainsKey($key)) { return 'uncertain' }
        if ($Expected[$key] -ne $Observed[$key]) { return 'unrelated' }
    }
    if ($OwnerAlive) { return 'owned_active' }
    return 'owned_orphan'
}

function Start-FieldNetworkTrace {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][string]$Name,
        [Parameter(Mandatory=$true)][string]$LiteralPath,
        [Parameter(Mandatory=$true)][int]$MaxMiB
    )
    if ($Name -notmatch '^fragcap-field-[a-f0-9]{32}-net$' -or
        -not [System.IO.Path]::IsPathFullyQualified($LiteralPath) -or
        [System.IO.File]::Exists($LiteralPath) -or
        $MaxMiB -lt 16 -or $MaxMiB -gt 4096) {
        throw 'network trace identity, path, or size bound is invalid'
    }
    if (Get-NetEventSession -Name $Name -ErrorAction SilentlyContinue) {
        throw 'network trace name already belongs to a session'
    }
    $provider = 'Microsoft-Windows-Kernel-Network'
    $created = $false
    try {
        $null = New-NetEventSession -Name $Name -CaptureMode SaveToFile `
            -LocalFilePath $LiteralPath -MaxFileSize $MaxMiB `
            -ErrorAction Stop
        $created = $true
        $null = Add-NetEventProvider -Name $provider `
            -SessionName $Name -Level 5 -MatchAnyKeyword 0x30 `
            -ErrorAction Stop
        $null = Start-NetEventSession -Name $Name -ErrorAction Stop
        $session = Get-NetEventSession -Name $Name -ErrorAction Stop
        if ($null -eq $session -or $session.Name -ne $Name -or
            [System.IO.Path]::GetFullPath($session.LocalFilePath) -ne
            [System.IO.Path]::GetFullPath($LiteralPath)) {
            throw 'network trace session identity cannot be verified'
        }
        $providers = @(Get-NetEventProvider `
            -AssociatedEventSession $session -ErrorAction Stop)
        if ($providers.Count -ne 1 -or
            $providers[0].Name -ne $provider) {
            throw 'network trace provider identity cannot be verified'
        }
        return [pscustomobject]@{
            name = $Name
            path = $LiteralPath
            max_mib = $MaxMiB
            provider = $provider
            started_at = [datetimeoffset]::UtcNow.ToString('o')
            active = $true
        }
    } catch {
        if ($created) {
            try {
                $null = Stop-NetEventSession -Name $Name -ErrorAction Stop
            } catch { }
            try {
                $null = Remove-NetEventSession -Name $Name `
                    -ErrorAction Stop
            } catch { }
        }
        throw
    }
}

function Stop-FieldNetworkTrace {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)]$Owner)
    if (-not $Owner.active) { return 'already_stopped' }
    $session = Get-NetEventSession -Name $Owner.name -ErrorAction Stop
    if ($null -eq $session -or $session.Name -ne $Owner.name -or
        [System.IO.Path]::GetFullPath($session.LocalFilePath) -ne
        [System.IO.Path]::GetFullPath($Owner.path)) {
        throw 'network trace owner differs; refusal to stop'
    }
    $providers = @(Get-NetEventProvider `
        -AssociatedEventSession $session -ErrorAction Stop)
    if ($providers.Count -ne 1 -or
        $providers[0].Name -ne $Owner.provider) {
        throw 'network trace provider differs; refusal to stop'
    }
    $null = Stop-NetEventSession -Name $Owner.name -ErrorAction Stop
    $null = Remove-NetEventSession -Name $Owner.name -ErrorAction Stop
    $Owner.active = $false
    return 'passed'
}

function Read-FieldNetworkTrace {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)]$Owner,
        [Parameter(Mandatory=$true)]$Fixture,
        [Parameter(Mandatory=$false)]$EndFixture
    )
    if ($Owner.active) { throw 'network trace is still active' }
    if (-not [System.IO.File]::Exists($Owner.path)) {
        return [pscustomobject]@{ status='missing'; events=0; bytes=0 }
    }
    $size = [System.IO.FileInfo]::new($Owner.path).Length
    $limit = [long]$Owner.max_mib * 1048576
    $windows = [System.Collections.Generic.List[object]]::new()
    $windows.Add(@(Get-WinEvent -Path $Owner.path -Oldest `
        -MaxEvents 10000 -ErrorAction Stop))
    if ($null -ne $EndFixture) {
        $started = [datetimeoffset]::Parse($EndFixture.started_at,
            [Globalization.CultureInfo]::InvariantCulture)
        $filter = @{
            Path = $Owner.path
            ProviderName = $Owner.provider
            StartTime = $started.UtcDateTime.AddSeconds(-2)
        }
        try {
            $windows.Add(@(Get-WinEvent -FilterHashtable $filter `
                -Oldest -MaxEvents 10000 -ErrorAction Stop))
        } catch {
            if ($_.FullyQualifiedErrorId -notlike 'NoMatchingEventsFound*') {
                throw
            }
            $windows.Add(@())
        }
    }
    $decoded = [System.Collections.Generic.List[object]]::new()
    $providerEvents = 0
    $shapeEvents = 0
    $protocolEvents = 0
    $schemaShapes = [ordered]@{}
    $schemaOmitted = 0
    foreach ($record in $windows[0]) {
        if ($record.ProviderName -ne $Owner.provider) { continue }
        $providerEvents++
        $shapeKey = '{0}/{1}/{2}/{3}/{4}' -f $record.Id,
            $record.Version, $record.Task, $record.Opcode,
            $record.Properties.Count
        if ($schemaShapes.Contains($shapeKey)) {
            $schemaShapes[$shapeKey].count++
        } elseif ($schemaShapes.Count -lt 12) {
            $schemaShapes[$shapeKey] = [pscustomobject]@{
                event_id = $record.Id
                version = $record.Version
                task = $record.Task
                opcode = $record.Opcode
                properties = $record.Properties.Count
                count = 1
            }
        } else { $schemaOmitted++ }
        if ($record.Properties.Count -lt 6) { continue }
        $shapeEvents++
        $event = ConvertFrom-FieldEtwObservedRecord $record $Owner.provider
        if ($null -eq $event) { continue }
        $protocolEvents++
        $decoded.Add($event)
    }
    $check = Test-FieldEtwObservedEvents -Events $decoded.ToArray() `
        -ExpectedPid $Fixture.pid `
        -TcpSource $Fixture.tcp_source_port `
        -TcpDestination $Fixture.tcp_destination_port `
        -UdpSource $Fixture.udp_source_port `
        -UdpDestination $Fixture.udp_destination_port
    $endCheck = $null
    if ($null -ne $EndFixture) {
        $decoded.Clear()
        foreach ($record in $windows[1]) {
            $event = ConvertFrom-FieldEtwObservedRecord $record $Owner.provider
            if ($null -ne $event) { $decoded.Add($event) }
        }
        $endCheck = Test-FieldEtwObservedEvents `
            -Events $decoded.ToArray() `
            -ExpectedPid $EndFixture.pid `
            -TcpSource $EndFixture.tcp_source_port `
            -TcpDestination $EndFixture.tcp_destination_port `
            -UdpSource $EndFixture.udp_source_port `
            -UdpDestination $EndFixture.udp_destination_port
    }
    $windowSaturated = ($windows[0].Count -ge 10000 -or
        ($null -ne $EndFixture -and $windows[1].Count -ge 10000))
    $status = if ($size -ge ($limit * 0.95)) {
        'capacity_uncertain'
    } elseif ($windowSaturated) {
        'readback_uncertain'
    } elseif ($check.passed -and
        ($null -eq $endCheck -or $endCheck.passed)) {
        'fixture_proven'
    }
        else { 'fixture_unproven' }
    return [pscustomobject]@{
        status = $status
        first_window_events = $windows[0].Count
        last_window_events = $(if ($null -ne $EndFixture) {
            $windows[1].Count
        } else { $null })
        bytes = $size
        provider_events = $providerEvents
        shape_events = $shapeEvents
        protocol_events = $protocolEvents
        event_schemas = @($schemaShapes.Values)
        omitted_schema_events = $schemaOmitted
        fixture = $check
        end_fixture = $endCheck
        bounded_windows = $true
        window_saturated = $windowSaturated
    }
}

function ConvertFrom-FieldApplicationLogLine {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][string]$Line,
        [Parameter(Mandatory=$true)][datetimeoffset]$ReceivedAt
    )
    $stamp = $null
    if ($Line -match '^\[?(?<stamp>\d{4}-\d\d-\d\d[T ]\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d))\]?') {
        $stamp = $Matches.stamp
    } elseif ($Line.StartsWith('{')) {
        try {
            $document = [System.Text.Json.JsonDocument]::Parse($Line)
            try {
                $property = [System.Text.Json.JsonElement]::new()
                if ($document.RootElement.ValueKind -eq
                    [System.Text.Json.JsonValueKind]::Object -and
                    $document.RootElement.TryGetProperty(
                        'ts', [ref]$property) -and
                    $property.ValueKind -eq
                    [System.Text.Json.JsonValueKind]::String) {
                    $value = $property.GetString()
                    if ($value -match
                        '^\d{4}-\d\d-\d\d[T ]\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)$') {
                        $stamp = $value
                    }
                }
            } finally { $document.Dispose() }
        } catch { }
    }
    $source = [datetimeoffset]::MinValue
    $known = $null -ne $stamp -and
        [datetimeoffset]::TryParse($stamp, [ref]$source)
    return [pscustomobject]@{
        source_at = $(if ($known) {
            $source.ToUniversalTime().ToString('o')
        } else { $null })
        received_at = $ReceivedAt.ToUniversalTime().ToString('o')
        delivery_delay_ms = $(if ($known) {
            [math]::Round(($ReceivedAt - $source).TotalMilliseconds, 3)
        } else { $null })
        timestamp_status = $(if ($known) { 'parsed' } else { 'unknown' })
        length = [System.Text.Encoding]::UTF8.GetByteCount($Line)
    }
}

function New-FieldApplicationTail {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][string]$LiteralPath)
    return [pscustomobject]@{
        path = $LiteralPath
        stream = $null
        path_created_ticks = $null
        pending = [System.Collections.Generic.List[byte]]::new()
        last = [System.Collections.Generic.List[object]]::new()
        skip_line = $false
        seen_lines = 0
        omitted_lines = 0
        bytes = 0
        initial_open = [System.IO.File]::Exists($LiteralPath)
    }
}

function Read-FieldApplicationTail {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)]$Tail)
    if ($null -ne $Tail.stream) {
        $pathFile = if ([System.IO.File]::Exists($Tail.path)) {
            [System.IO.FileInfo]::new($Tail.path)
        } else { $null }
        if (-not [System.IO.File]::Exists($Tail.path) -or
            $pathFile.CreationTimeUtc.Ticks -ne
                $Tail.path_created_ticks -or
            $pathFile.Length -ne $Tail.stream.Length) {
            $Tail.stream.Dispose()
            $Tail.stream = $null
            $Tail.path_created_ticks = $null
            $Tail.pending.Clear()
            $Tail.initial_open = $false
            $Tail.omitted_lines++
        }
    }
    if ($null -eq $Tail.stream) {
        if (-not [System.IO.File]::Exists($Tail.path)) { return @() }
        $Tail.stream = [System.IO.FileStream]::new(
            $Tail.path, [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read,
            ([System.IO.FileShare]::ReadWrite -bor
                [System.IO.FileShare]::Delete))
        $Tail.path_created_ticks =
            [System.IO.FileInfo]::new($Tail.path).CreationTimeUtc.Ticks
        if ($Tail.initial_open) {
            $Tail.stream.Position = $Tail.stream.Length
            $Tail.initial_open = $false
        }
    }
    if ($Tail.stream.Length -lt $Tail.stream.Position) {
        $Tail.stream.Position = 0
        $Tail.pending.Clear()
        $Tail.omitted_lines++
    }
    $buffer = [byte[]]::new(4096)
    $count = $Tail.stream.Read($buffer, 0, $buffer.Length)
    if ($count -eq 0) { return @() }
    $Tail.bytes += $count
    $rows = [System.Collections.Generic.List[object]]::new()
    for ($i = 0; $i -lt $count; $i++) {
        if ($buffer[$i] -eq 10) {
            $Tail.seen_lines++
            if (-not $Tail.skip_line) {
                try {
                    $line = [System.Text.UTF8Encoding]::new(
                        $false,$true).GetString($Tail.pending.ToArray())
                    $event = ConvertFrom-FieldApplicationLogLine `
                        $line ([datetimeoffset]::UtcNow)
                    if ($Tail.seen_lines -le 256) {
                        $rows.Add($event)
                    } else {
                        $Tail.last.Add($event)
                        if ($Tail.last.Count -gt 256) {
                            $Tail.last.RemoveAt(0)
                            $Tail.omitted_lines++
                        }
                    }
                } catch { $Tail.omitted_lines++ }
            } else { $Tail.omitted_lines++ }
            $Tail.pending.Clear()
            $Tail.skip_line = $false
        } elseif (-not $Tail.skip_line) {
            if ($Tail.pending.Count -ge 8192) {
                $Tail.pending.Clear()
                $Tail.skip_line = $true
            } else { $Tail.pending.Add($buffer[$i]) }
        }
    }
    return $rows.ToArray()
}

function Test-FieldPcapngBytes {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][byte[]]$Bytes)
    if ($Bytes.Length -lt 28) {
        return [pscustomobject]@{ status = 'malformed'; packets = 0 }
    }
    $offset = 0
    $blocks = 0
    $interfaces = 0
    $packets = 0
    while ($offset -lt $Bytes.Length) {
        if ($Bytes.Length - $offset -lt 12) {
            return [pscustomobject]@{ status = 'malformed'; packets = $packets }
        }
        $type = [BitConverter]::ToUInt32($Bytes, $offset)
        $length = [BitConverter]::ToUInt32($Bytes, $offset + 4)
        if ($length -lt 12 -or ($length % 4) -ne 0 -or
            $length -gt ($Bytes.Length - $offset)) {
            return [pscustomobject]@{ status = 'malformed'; packets = $packets }
        }
        $tail = [BitConverter]::ToUInt32($Bytes, $offset + $length - 4)
        if ($tail -ne $length) {
            return [pscustomobject]@{ status = 'malformed'; packets = $packets }
        }
        if ($blocks -eq 0 -and $type -ne 0x0A0D0D0A) {
            return [pscustomobject]@{ status = 'malformed'; packets = $packets }
        }
        if ($blocks -eq 0 -and ($length -lt 28 -or
            [BitConverter]::ToUInt32($Bytes, $offset + 8) -ne
            0x1A2B3C4D)) {
            return [pscustomobject]@{ status = 'malformed'; packets = $packets }
        }
        if ($type -eq 1) {
            if ($length -lt 20) {
                return [pscustomobject]@{
                    status = 'malformed'; packets = $packets
                }
            }
            $interfaces++
        }
        if ($type -eq 6) {
            if ($length -lt 32 -or $interfaces -eq 0 -or
                [BitConverter]::ToUInt32($Bytes, $offset + 8) -ge
                $interfaces -or
                [BitConverter]::ToUInt32($Bytes, $offset + 20) -gt
                ($length - 32)) {
                return [pscustomobject]@{
                    status = 'malformed'; packets = $packets
                }
            }
            $packets++
        }
        $blocks++
        $offset += $length
    }
    if ($packets -eq 0) {
        return [pscustomobject]@{ status = 'header_only'; packets = 0 }
    }
    return [pscustomobject]@{ status = 'packets'; packets = $packets }
}

function Test-FieldPcapngFile {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][string]$LiteralPath)
    if (-not [System.IO.File]::Exists($LiteralPath)) {
        return [pscustomobject]@{ status = 'missing'; packets = 0 }
    }
    $file = [System.IO.File]::OpenRead($LiteralPath)
    try {
        if ($file.Length -lt 28) {
            return [pscustomobject]@{ status = 'malformed'; packets = 0 }
        }
        $buffer = [byte[]]::new(8)
        $packets = 0
        $blocks = 0
        $interfaces = 0
        while ($file.Position -lt $file.Length) {
            $start = $file.Position
            if ($file.Read($buffer, 0, 8) -ne 8) {
                return [pscustomobject]@{
                    status = 'malformed'; packets = $packets
                }
            }
            $kind = [BitConverter]::ToUInt32($buffer, 0)
            $length = [BitConverter]::ToUInt32($buffer, 4)
            if ($length -lt 12 -or ($length % 4) -ne 0 -or
                $length -gt ($file.Length - $file.Position + 8)) {
                return [pscustomobject]@{
                    status = 'malformed'; packets = $packets
                }
            }
            if ($blocks -eq 0 -and $kind -ne 0x0A0D0D0A) {
                return [pscustomobject]@{
                    status = 'malformed'; packets = $packets
                }
            }
            if ($blocks -eq 0) {
                if ($length -lt 28 -or
                    $file.Read($buffer, 0, 4) -ne 4 -or
                    [BitConverter]::ToUInt32($buffer, 0) -ne
                    0x1A2B3C4D) {
                    return [pscustomobject]@{
                        status = 'malformed'; packets = $packets
                    }
                }
            }
            if ($kind -eq 1) {
                if ($length -lt 20) {
                    return [pscustomobject]@{
                        status = 'malformed'; packets = $packets
                    }
                }
                $interfaces++
            }
            if ($kind -eq 6) {
                if ($length -lt 32 -or $interfaces -eq 0) {
                    return [pscustomobject]@{
                        status = 'malformed'; packets = $packets
                    }
                }
                if ($file.Read($buffer, 0, 4) -ne 4 -or
                    [BitConverter]::ToUInt32($buffer, 0) -ge
                    $interfaces) {
                    return [pscustomobject]@{
                        status = 'malformed'; packets = $packets
                    }
                }
                $file.Position = $start + 20
                if ($file.Read($buffer, 0, 4) -ne 4 -or
                    [BitConverter]::ToUInt32($buffer, 0) -gt
                    ($length - 32)) {
                    return [pscustomobject]@{
                        status = 'malformed'; packets = $packets
                    }
                }
                $packets++
            }
            $file.Position = $start + $length - 4
            if ($file.Read($buffer, 0, 4) -ne 4 -or
                [BitConverter]::ToUInt32($buffer, 0) -ne $length) {
                return [pscustomobject]@{
                    status = 'malformed'; packets = $packets
                }
            }
            $blocks++
        }
        if ($packets -eq 0) {
            return [pscustomobject]@{ status = 'header_only'; packets = 0 }
        }
        return [pscustomobject]@{ status = 'packets'; packets = $packets }
    } finally { $file.Dispose() }
}

function Invoke-FieldSocketFixture {
    [CmdletBinding()]
    Param()
    $started = [datetimeoffset]::UtcNow
    $tcp = [System.Net.Sockets.TcpListener]::new(
        [System.Net.IPAddress]::Loopback, 0)
    $udp = $null
    $client = $null
    $accepted = $null
    try {
        $tcp.Start()
        $tcpPort = ([System.Net.IPEndPoint]$tcp.LocalEndpoint).Port
        $client = [System.Net.Sockets.TcpClient]::new()
        $client.Connect([System.Net.IPAddress]::Loopback, $tcpPort)
        $accepted = $tcp.AcceptTcpClient()
        $tcpSourcePort =
            ([System.Net.IPEndPoint]$client.Client.LocalEndPoint).Port
        $client.GetStream().WriteByte(0x5A)
        if ($accepted.GetStream().ReadByte() -ne 0x5A) {
            throw 'TCP loopback fixture byte was not received'
        }
        $udp = [System.Net.Sockets.UdpClient]::new(
            [System.Net.IPEndPoint]::new(
                [System.Net.IPAddress]::Loopback, 0))
        $udp.Client.ReceiveTimeout = 2000
        $udpPort = ([System.Net.IPEndPoint]$udp.Client.LocalEndPoint).Port
        $sent = [System.Net.Sockets.UdpClient]::new()
        try {
            [void]$sent.Send([byte[]]@(0xA5), 1,
                [System.Net.IPEndPoint]::new(
                    [System.Net.IPAddress]::Loopback, $udpPort))
            $udpSourcePort =
                ([System.Net.IPEndPoint]$sent.Client.LocalEndPoint).Port
        } finally { $sent.Dispose() }
        $peer = [System.Net.IPEndPoint]::new(
            [System.Net.IPAddress]::Any, 0)
        $packet = $udp.Receive([ref]$peer)
        if ($packet.Length -ne 1 -or $packet[0] -ne 0xA5) {
            throw 'UDP loopback fixture byte was not received'
        }
        $pid = $PID
        $records = @(
            @{
                protocol = 'tcp'; pid = $pid
                local_port_bytes = [byte[]]@(
                    ($tcpSourcePort -shr 8),
                    ($tcpSourcePort -band 255))
                remote_port_bytes = [byte[]]@(
                    ($tcpPort -shr 8), ($tcpPort -band 255))
            },
            @{
                protocol = 'udp'; pid = $pid
                local_port_bytes = [byte[]]@(
                    ($udpSourcePort -shr 8),
                    ($udpSourcePort -band 255))
                remote_port_bytes = [byte[]]@(
                    ($udpPort -shr 8), ($udpPort -band 255))
            }
        )
        $check = Test-FieldEtwFixture -Records $records -ExpectedPid $pid
        if (-not $check.passed -or
            $check.tcp.local_port -ne $tcpSourcePort -or
            $check.udp.local_port -ne $udpSourcePort -or
            $check.tcp.remote_port -ne $tcpPort -or
            $check.udp.remote_port -ne $udpPort) {
            throw 'ETW network-order parser fixture failed'
        }
        return [pscustomobject]@{
            passed = $true
            started_at = $started.ToString('o')
            tcp_source_port = $tcpSourcePort
            tcp_destination_port = $tcpPort
            udp_source_port = $udpSourcePort
            udp_destination_port = $udpPort
            pid = $pid
            etw_decoder = 'synthetic_only'
        }
    } finally {
        if ($null -ne $accepted) { $accepted.Dispose() }
        if ($null -ne $client) { $client.Dispose() }
        if ($null -ne $udp) { $udp.Dispose() }
        $tcp.Stop()
    }
}

function Get-FieldLifecycleGrade {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)]$Result)
    if ($Result.runner_error -or
        $Result.fixture -ne 'passed' -or $Result.startup -ne 'passed' -or
        -not $Result.armed -or $Result.cleanup -ne 'passed' -or
        $null -eq $Result.exit_code -or $Result.exit_code -ne 0) {
        return 'incomplete'
    }
    if (-not $Result.acquired -or -not $Result.complete_event -or
        $Result.event_overflow -or
        $Result.timing_uncertain -or
        $Result.timing_delay_ms -gt 2000 -or
        ($Result.trace_requested -and
            $Result.trace_status -ne 'fixture_proven') -or
        ($Result.application_log_requested -and
            $Result.application_log_omitted -gt 0)) {
        return 'partial'
    }
    return 'complete'
}

function Get-FieldPacketGrade {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)]$Result)
    if ($Result.zero_sink) { return 'unavailable' }
    if (-not $Result.armed -or -not $Result.complete_event -or
        $Result.artifact -eq 'unavailable') { return 'incomplete' }
    if ($Result.artifact -ne 'packets') { return 'partial' }
    if ($Result.packets -le 0 -or $null -eq $Result.attributed -or
        $Result.attributed -le 0 -or
        $Result.attributed -gt $Result.packets -or
        $null -eq $Result.loss -or
        $Result.loss -gt 0) {
        return 'partial'
    }
    if ($null -eq $Result.artifact_packets -or
        $Result.artifact_packets -le 0) { return 'partial' }
    $expected = [long]$Result.packets
    foreach ($key in @($Result.discards.Keys)) {
        if ($null -eq $Result.discards[$key]) { return 'partial' }
        $expected -= [long]$Result.discards[$key]
    }
    if ($expected -lt 0 -or $Result.artifact_packets -ne $expected) {
        return 'partial'
    }
    return 'complete'
}

function Get-FieldVerdict {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)]$Result)
    $lifecycle = Get-FieldLifecycleGrade $Result
    if ($lifecycle -eq 'incomplete') { return 'incomplete' }
    if ($lifecycle -ne 'complete' -or
        (Get-FieldPacketGrade $Result) -ne 'complete') {
        return 'partial'
    }
    return 'complete'
}

function Get-FieldSummary {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)]$Result)
    $captureExited = -not $Result.Contains('capture_child') -or
        ($Result.Contains('capture_child_exited') -and
            $Result.capture_child_exited -eq $true)
    $workerExited = -not $Result.Contains('worker_exited') -or
        $Result.worker_exited -eq $true
    $residue = if ($Result.cleanup -eq 'passed' -and
        $captureExited -and $workerExited) { 'none' } else { 'uncertain' }
    return [ordered]@{
        event = 'field.summary'
        fixture = $Result.fixture
        startup = $Result.startup
        armed = [bool]$Result.armed
        acquired = [bool]$Result.acquired
        stop_reason = $Result.stop_reason
        cleanup = $Result.cleanup
        zero_sink = [bool]$Result.zero_sink
        artifact = $Result.artifact
        packet_readback = Get-FieldPacketGrade $Result
        installed_lifecycle = Get-FieldLifecycleGrade $Result
        verdict = Get-FieldVerdict $Result
        owned_residue = $residue
        capture_exit_code = $Result.exit_code
        capture_attempts = $Result.capture_attempts
    }
}

function New-FieldExecutableLease {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][string]$LiteralPath,
        [Parameter(Mandatory=$true)][string]$ExpectedSha256,
        [Parameter(Mandatory=$true)][long]$ExpectedLength)
    $path = [IO.Path]::GetFullPath($LiteralPath)
    # Deny writes and renames while the installed image is launched and armed.
    $stream = [IO.FileStream]::new($path, [IO.FileMode]::Open,
        [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        $lease = [pscustomobject]@{
            path = $path
            stream = $stream
            expected_sha256 = $ExpectedSha256
            expected_length = $ExpectedLength
        }
        Assert-FieldExecutableLease $lease
        return $lease
    } catch {
        $stream.Dispose()
        throw
    }
}

function Assert-FieldExecutableLease {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)]$Lease)
    if ($Lease.stream.Length -ne $Lease.expected_length) {
        throw 'installed executable length changed since preflight'
    }
    $Lease.stream.Position = 0
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $hash = [Convert]::ToHexString(
            $sha.ComputeHash($Lease.stream))
    } finally { $sha.Dispose() }
    if (-not [string]::Equals($hash, $Lease.expected_sha256,
            [StringComparison]::OrdinalIgnoreCase)) {
        throw 'installed executable hash changed since preflight'
    }
    $Lease.stream.Position = 0
}

Export-ModuleMember -Function New-FieldPipe, ConvertFrom-FieldEvent, New-FieldResult, `
    Get-FieldMsiProvenance, `
    Add-FieldEvent, Test-FieldReady, Test-FieldLiveCapture, `
    Reset-FieldAttempt, `
    Start-FieldExitWatch, Read-FieldExitWatch, `
    ConvertFrom-FieldEtwPort, `
    ConvertFrom-FieldEtwObservedPort, Test-FieldEtwObservedEvents, `
    ConvertFrom-FieldEtwObservedRecord, `
    ConvertFrom-FieldEtwNetworkEvent, Test-FieldEtwFixture, `
    Test-FieldTraceOwner, Test-FieldPcapngBytes, Test-FieldPcapngFile, `
    Invoke-FieldSocketFixture, Get-FieldVerdict, `
    Get-FieldLifecycleGrade, Get-FieldPacketGrade, Get-FieldSummary, `
    Start-FieldNetworkTrace, Stop-FieldNetworkTrace, `
    Read-FieldNetworkTrace, New-FieldExecutableLease, `
    Assert-FieldExecutableLease, ConvertFrom-FieldApplicationLogLine, `
    New-FieldApplicationTail, `
    Read-FieldApplicationTail
