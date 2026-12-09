# SPDX-License-Identifier: Apache-2.0

# The installed field runner may recover its own previous fixed-name process
# trace. Fragcap itself deliberately never adopts another controller's trace.
# This module is Windows-only and is called only by the hidden elevated worker.
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'InstalledFieldProcess.psm1') `
    -ErrorAction Stop

$script:FieldTraceName = 'fragcap-cli'
$script:FieldProcessProvider = '151f55dc-467d-471f-83b5-5f889d46ff66'
$script:FieldNetworkProvider = '7dd42a49-5329-4832-8dfd-43d979153a88'
$script:FieldJournalEntropy = [Text.Encoding]::UTF8.GetBytes('fragcap-installed-field-orphan-v1')

function Initialize-FieldEtwQuery {
    if (([System.Management.Automation.PSTypeName]'FieldEtwQuery').Type) { return }
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public sealed class FieldTraceIdentity {
    public string name { get; set; }
    public string guid { get; set; }
    public string handle { get; set; }
    public uint mode { get; set; }
    public uint clock { get; set; }
}

public static class FieldEtwQuery {
    [StructLayout(LayoutKind.Sequential)]
    private struct WnodeHeader {
        public uint BufferSize;
        public uint ProviderId;
        public ulong HistoricalContext;
        public ulong TimeStamp;
        public Guid Guid;
        public uint ClientContext;
        public uint Flags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct TraceProperties {
        public WnodeHeader Wnode;
        public uint BufferSize;
        public uint MinimumBuffers;
        public uint MaximumBuffers;
        public uint MaximumFileSize;
        public uint LogFileMode;
        public uint FlushTimer;
        public uint EnableFlags;
        public int AgeLimit;
        public uint NumberOfBuffers;
        public uint FreeBuffers;
        public uint EventsLost;
        public uint BuffersWritten;
        public uint LogBuffersLost;
        public uint RealTimeBuffersLost;
        public IntPtr LoggerThreadId;
        public uint LogFileNameOffset;
        public uint LoggerNameOffset;
    }

    [DllImport("advapi32.dll", EntryPoint = "ControlTraceW", CharSet = CharSet.Unicode,
        ExactSpelling = true)]
    private static extern uint ControlTrace(ulong traceId, string name,
        IntPtr properties, uint controlCode);

    [DllImport("advapi32.dll", EntryPoint = "StartTraceW", CharSet = CharSet.Unicode,
        ExactSpelling = true)]
    private static extern uint StartTrace(out ulong traceId, string name,
        IntPtr properties);

    [DllImport("advapi32.dll", EntryPoint = "EnableTraceEx2", ExactSpelling = true)]
    private static extern uint EnableTrace(ulong traceId, ref Guid provider,
        uint controlCode, byte level, ulong matchAnyKeyword,
        ulong matchAllKeyword, uint timeout, IntPtr parameters);

    private static TraceProperties NewProperties(int totalSize, int fixedSize,
        int logFileNameOffset) {
        TraceProperties properties = new TraceProperties();
        properties.Wnode.BufferSize = (uint)totalSize;
        properties.Wnode.Flags = 0x00020000; // WNODE_FLAG_TRACED_GUID
        properties.LoggerNameOffset = (uint)fixedSize;
        properties.LogFileNameOffset = (uint)logFileNameOffset;
        return properties;
    }

    public static object AbiContract() {
        int fixedSize = Marshal.SizeOf<TraceProperties>();
        TraceProperties properties = NewProperties(fixedSize + 4096,
            fixedSize, fixedSize + 2048);
        return new {
            size = fixedSize,
            guidOffset = Marshal.OffsetOf<WnodeHeader>("Guid").ToInt32(),
            flagsOffset = Marshal.OffsetOf<WnodeHeader>("Flags").ToInt32(),
            loggerOffset = Marshal.OffsetOf<TraceProperties>(
                "LoggerNameOffset").ToInt32(),
            flags = properties.Wnode.Flags,
        };
    }

    public static FieldTraceIdentity Query(string name) {
        int fixedSize = Marshal.SizeOf<TraceProperties>();
        int totalSize = checked(fixedSize + 4096);
        IntPtr buffer = Marshal.AllocHGlobal(totalSize);
        try {
            Marshal.Copy(new byte[totalSize], 0, buffer, totalSize);
            TraceProperties properties = NewProperties(totalSize, fixedSize,
                fixedSize + 2048);
            Marshal.StructureToPtr(properties, buffer, false);
            uint status = ControlTrace(0, name, buffer, 0); // QUERY only
            if (status == 4201) return null; // ERROR_WMI_INSTANCE_NOT_FOUND
            if (status != 0) throw new InvalidOperationException(
                "ETW trace query failed with Windows code " + status);
            properties = Marshal.PtrToStructure<TraceProperties>(buffer);
            return new FieldTraceIdentity {
                name = name,
                guid = properties.Wnode.Guid.ToString("D"),
                handle = properties.Wnode.HistoricalContext.ToString(
                    System.Globalization.CultureInfo.InvariantCulture),
                mode = properties.LogFileMode,
                clock = properties.Wnode.ClientContext,
            };
        } finally {
            Marshal.FreeHGlobal(buffer);
        }
    }

    public static void Stop(ulong traceHandle) {
        if (traceHandle == 0) throw new ArgumentException("ETW handle is zero");
        int fixedSize = Marshal.SizeOf<TraceProperties>();
        IntPtr buffer = Marshal.AllocHGlobal(fixedSize + 4096);
        try {
            Marshal.Copy(new byte[fixedSize + 4096], 0,
                buffer, fixedSize + 4096);
            TraceProperties properties = NewProperties(fixedSize + 4096,
                fixedSize, 0);
            Marshal.StructureToPtr(properties, buffer, false);
            uint status = ControlTrace(traceHandle, null, buffer, 1); // STOP exact handle
            if (status != 0) throw new InvalidOperationException(
                "ETW exact-handle stop failed with Windows code " + status);
        } finally {
            Marshal.FreeHGlobal(buffer);
        }
    }

    // CI fixture only. The caller first proves the fixed name is absent, then
    // launches this in a disposable child and kills only that exact child to
    // model an interrupted controller. The production runner never calls it.
    public static ulong StartFixture() {
        const string name = "fragcap-cli";
        int fixedSize = Marshal.SizeOf<TraceProperties>();
        IntPtr buffer = Marshal.AllocHGlobal(fixedSize + 4096);
        try {
            Marshal.Copy(new byte[fixedSize + 4096], 0,
                buffer, fixedSize + 4096);
            TraceProperties properties = NewProperties(fixedSize + 4096,
                fixedSize, 0);
            properties.Wnode.ClientContext = 2;
            properties.LogFileMode = 0x02000100;
            Marshal.StructureToPtr(properties, buffer, false);
            ulong handle;
            uint status = StartTrace(out handle, name, buffer);
            if (status != 0) throw new InvalidOperationException(
                "fixture StartTrace failed with Windows code " + status);
            FieldTraceIdentity receipt;
            try {
                receipt = Query(name);
            } catch (Exception ex) {
                throw new InvalidOperationException(
                    "fixture StartTrace identity query failed; trace left intact: " +
                    ex.Message);
            }
            string exactHandle = handle.ToString(
                System.Globalization.CultureInfo.InvariantCulture);
            if (receipt == null || receipt.handle != exactHandle ||
                receipt.guid == Guid.Empty.ToString("D")) {
                throw new InvalidOperationException(
                    "fixture StartTrace identity could not be verified; trace left intact");
            }
            Guid provider = new Guid("151f55dc-467d-471f-83b5-5f889d46ff66");
            status = EnableTrace(handle, ref provider, 1, 4, 1, 0, 0,
                IntPtr.Zero);
            if (status != 0) {
                string cleanup;
                try {
                    FieldTraceIdentity current = Query(name);
                    if (current == null || current.handle != receipt.handle ||
                        !String.Equals(current.guid, receipt.guid,
                            StringComparison.OrdinalIgnoreCase)) {
                        cleanup = "cleanup refused after trace identity changed";
                    } else {
                        Stop(handle);
                        cleanup = "exact trace stopped";
                    }
                } catch (Exception ex) {
                    cleanup = "cleanup query or stop failed: " + ex.Message;
                }
                throw new InvalidOperationException(
                    "fixture EnableTrace failed with Windows code " + status +
                    "; " + cleanup);
            }
            return handle;
        } finally {
            Marshal.FreeHGlobal(buffer);
        }
    }
}
'@
}

function Get-FieldTraceIdentity {
    Initialize-FieldEtwQuery
    return [FieldEtwQuery]::Query($script:FieldTraceName)
}

function Get-FieldTraceProviderSet {
    [CmdletBinding()]
    Param([Parameter(DontShow=$true)][scriptblock]$QueryProviders)
    # Get-EtwTraceProvider returns the providers actually enabled on this
    # session, not the system-wide registration list. During Fragcap shutdown,
    # the provider is disabled before ControlTraceW(STOP). An interrupted STOP
    # can therefore leave this exact session running with no enabled provider.
    if (-not $QueryProviders) {
        $QueryProviders = {
            Get-EtwTraceProvider -SessionName $script:FieldTraceName `
                -ErrorAction Stop
        }
    }
    try {
        $rows = @(& $QueryProviders)
    } catch {
        $emptyMessage = "No MSFT_EtwTraceProvider objects found with property 'SessionName' equal to '$script:FieldTraceName'."
        if (-not $_.Exception.Message.StartsWith(
                $emptyMessage, [StringComparison]::Ordinal)) { throw }
        return @()
    }
    return @($rows | ForEach-Object {
            [pscustomobject]@{
                guid = ([guid]$_.Guid).ToString('D')
                keyword = [ulong]$_.MatchAnyKeyword
                level = [int]$_.Level
            }
        })
}

function Test-FieldTraceShape {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)]$Session,
        [Parameter(Mandatory=$true)][AllowEmptyCollection()][object[]]$Providers,
        [switch]$AllowDisabledProviderForRecovery
    )
    if ($Session.name -cne $script:FieldTraceName) {
        return 'session_name_mismatch'
    }
    $guid = [guid]::Empty
    if (-not [guid]::TryParse([string]$Session.guid, [ref]$guid) -or
        $guid -eq [guid]::Empty) {
        return 'session_guid_unavailable'
    }
    $handle = [ulong]0
    if (-not [ulong]::TryParse([string]$Session.handle, [ref]$handle) -or
        $handle -eq 0) {
        return 'session_handle_unavailable'
    }
    # Fragcap's Rust controller requests real-time system-logger mode and
    # system-time event stamps. Process watching requires KW_GENERAL; ordinary
    # target Capture may additionally enable the System IO network keyword.
    if (([uint32]$Session.mode -band 0x02000100) -ne 0x02000100 -or
        [int]$Session.clock -ne 2) {
        return 'session_mode_mismatch'
    }
    if ($Providers.Count -eq 0 -and $AllowDisabledProviderForRecovery) {
        return 'verified'
    }
    if ($Providers.Count -notin @(1, 2)) { return 'provider_count_mismatch' }
    $processCount = 0
    $networkCount = 0
    foreach ($provider in $Providers) {
        # System providers can report level 0 on Windows even when the Rust
        # controller requested informational level 4. Admit only those two
        # observed values and the exact provider-specific keyword.
        if ([string]$provider.guid -ieq $script:FieldProcessProvider -and
            [ulong]$provider.keyword -eq 1 -and
            [int]$provider.level -in @(0, 4)) {
            $processCount++
        } elseif ([string]$provider.guid -ieq $script:FieldNetworkProvider -and
            [ulong]$provider.keyword -eq 0x30 -and
            [int]$provider.level -in @(0, 5)) {
            $networkCount++
        } else {
            return 'provider_identity_mismatch'
        }
    }
    if ($processCount -gt 1 -or $networkCount -gt 1) {
        return 'provider_count_mismatch'
    }
    # An interrupted shutdown can leave only the exact network provider if
    # process disable succeeded but network disable or STOP did not. This is
    # recovery-only: an armed journal still requires the process provider.
    if ($AllowDisabledProviderForRecovery -and $processCount -eq 0 -and
        $networkCount -eq 1) {
        return 'verified'
    }
    if ($processCount -ne 1 -or $networkCount -ne ($Providers.Count - 1)) {
        return 'provider_identity_mismatch'
    }
    return 'verified'
}

function Test-FieldFixtureArmedTrace {
    [CmdletBinding()]
    Param(
        $Session,
        [Parameter(Mandatory=$true)][AllowEmptyCollection()][object[]]$Providers,
        [Parameter(Mandatory=$true)][string]$ArmedHandle,
        [Parameter(Mandatory=$true)][string]$ArmedGuid
    )
    if ($null -eq $Session) { return 'absent' }
    $shape = Test-FieldTraceShape $Session $Providers
    if ($shape -ne 'verified') { return $shape }
    if ([string]$Session.handle -cne $ArmedHandle) {
        return 'session_handle_mismatch'
    }
    if ([string]$Session.guid -ine $ArmedGuid) {
        return 'session_guid_mismatch'
    }
    return 'verified'
}

function Test-FieldJournalPath {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][string]$Path)
    if (-not [IO.Path]::IsPathFullyQualified($Path)) {
        throw 'recovery journal path must be exact and absolute'
    }
    $full = [IO.Path]::GetFullPath($Path)
    $parent = [IO.Path]::GetDirectoryName($full)
    if (-not [IO.Directory]::Exists($parent)) {
        throw 'recovery journal parent directory does not exist'
    }
    $directory = [IO.DirectoryInfo]::new($parent)
    while ($null -ne $directory) {
        if (($directory.Attributes -band
             [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw 'recovery journal parent chain contains a reparse point'
        }
        $directory = $directory.Parent
    }
    if ([IO.File]::Exists($full) -and
        (([IO.File]::GetAttributes($full) -band
          [IO.FileAttributes]::ReparsePoint) -ne 0)) {
        throw 'recovery journal is a reparse point'
    }
    return $full
}

function Read-FieldOwnerJournal {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][string]$JournalPath)
    $path = Test-FieldJournalPath $JournalPath
    if (-not [IO.File]::Exists($path)) { return $null }
    $info = [IO.FileInfo]::new($path)
    if ($info.Length -lt 20 -or $info.Length -gt 16384) {
        throw 'recovery journal length is outside the finite contract'
    }
    $protected = [Convert]::FromBase64String([IO.File]::ReadAllText($path))
    $plain = [Security.Cryptography.ProtectedData]::Unprotect(
        $protected, $script:FieldJournalEntropy,
        [Security.Cryptography.DataProtectionScope]::CurrentUser)
    try {
        $journal = ConvertFrom-Json -InputObject `
            ([Text.Encoding]::UTF8.GetString($plain)) -AsHashtable
    } finally { [Array]::Clear($plain, 0, $plain.Length) }
    $invalid = [System.Collections.Generic.List[string]]::new()
    if ($journal.schema -ne 1) { $invalid.Add('schema') }
    if ($journal.session_name -cne $script:FieldTraceName) {
        $invalid.Add('session_name')
    }
    if ($journal.provider_guid -ine $script:FieldProcessProvider) {
        $invalid.Add('provider_guid')
    }
    if ($journal.state -notin @('active','closed','recovered')) {
        $invalid.Add('state')
    }
    if ($journal.capture_pid -isnot [ValueType]) {
        $invalid.Add('capture_pid')
    }
    if ($journal.capture_created_at -isnot [string] -and
        $journal.capture_created_at -isnot [datetime]) {
        $invalid.Add('capture_created_at')
    }
    if ($journal.capture_path -isnot [string]) {
        $invalid.Add('capture_path')
    }
    if ($journal.capture_sha256 -notmatch '^[0-9a-fA-F]{64}$') {
        $invalid.Add('capture_sha256')
    }
    if ($journal.session_guid -isnot [string]) {
        $invalid.Add('session_guid')
    }
    if ($journal.session_handle -isnot [string]) {
        $invalid.Add('session_handle')
    }
    if ($invalid.Count -ne 0) {
        throw "recovery journal invalid fields: $($invalid -join ', ')"
    }
    return $journal
}

function Write-FieldProtectedJournal {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][string]$JournalPath,
        [Parameter(Mandatory=$true)][hashtable]$Journal)
    $path = Test-FieldJournalPath $JournalPath
    $plain = [Text.Encoding]::UTF8.GetBytes(
        ($Journal | ConvertTo-Json -Compress -Depth 5))
    try {
        $protected = [Security.Cryptography.ProtectedData]::Protect(
            $plain, $script:FieldJournalEntropy,
            [Security.Cryptography.DataProtectionScope]::CurrentUser)
    } finally { [Array]::Clear($plain, 0, $plain.Length) }
    # Only the exact operator-approved path is written. An interrupted write
    # leaves a corrupt journal, which is refused on the next invocation.
    [IO.File]::WriteAllText($path, [Convert]::ToBase64String($protected),
        [Text.UTF8Encoding]::new($false))
}

function Test-FieldCaptureOwner {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][hashtable]$Journal)
    try {
        $process = Get-Process -Id ([int]$Journal.capture_pid) `
            -ErrorAction Stop
    } catch [Microsoft.PowerShell.Commands.ProcessCommandException] {
        return 'absent'
    }
    try {
        $created = if ($Journal.capture_created_at -is [datetime]) {
            [datetimeoffset]$Journal.capture_created_at
        } else {
            [datetimeoffset]::Parse(
                $Journal.capture_created_at,
                [Globalization.CultureInfo]::InvariantCulture)
        }
        $currentStart = [datetimeoffset]$process.StartTime
        if ($currentStart.ToUniversalTime().Ticks -ne
            $created.ToUniversalTime().Ticks) {
            return 'absent' # PID was reused by a different generation.
        }
        $imagePath = Get-FieldProcessImagePath ([int]$Journal.capture_pid)
        if (-not [string]::Equals($imagePath, $Journal.capture_path,
                [StringComparison]::OrdinalIgnoreCase)) { return 'uncertain' }
        $currentHash = (Get-FileHash -LiteralPath $imagePath `
            -Algorithm SHA256 -ErrorAction Stop).Hash
        if ($currentHash -ine $Journal.capture_sha256) { return 'uncertain' }
        return 'live'
    } catch { return 'uncertain' }
}

function Test-FieldRecoveryCandidate {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][hashtable]$Journal,
        [Parameter(Mandatory=$true)]$Session,
        [Parameter(Mandatory=$true)][AllowEmptyCollection()][object[]]$Providers,
        [Parameter(Mandatory=$true)][ValidateSet('absent','live','uncertain')]
        [string]$OwnerStatus
    )
    if ($Journal.state -ne 'active') { return 'journal_not_active' }
    $shape = Test-FieldTraceShape $Session $Providers `
        -AllowDisabledProviderForRecovery
    if ($shape -ne 'verified') { return $shape }
    if ($Session.guid -ine $Journal.session_guid) {
        return 'session_guid_mismatch'
    }
    if ([string]$Session.handle -cne $Journal.session_handle) {
        return 'session_handle_mismatch'
    }
    if ($OwnerStatus -eq 'live') { return 'owner_live' }
    if ($OwnerStatus -eq 'uncertain') { return 'owner_uncertain' }
    return 'recoverable'
}

function Write-FieldOwnerJournal {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$true)][string]$JournalPath,
        [Parameter(Mandatory=$true)][int]$CapturePid,
        [Parameter(Mandatory=$true)][string]$CaptureCreatedAt,
        [Parameter(Mandatory=$true)][string]$CapturePath,
        [Parameter(Mandatory=$true)][string]$CaptureSha256
    )
    $path = Test-FieldJournalPath $JournalPath
    $prior = Read-FieldOwnerJournal $path
    if ($null -ne $prior -and $prior.state -eq 'active') {
        throw 'active prior owner journal has not been recovered'
    }
    $session = Get-FieldTraceIdentity
    if ($null -eq $session) { throw 'owned process trace is absent after arm' }
    $providers = @(Get-FieldTraceProviderSet)
    $shape = Test-FieldTraceShape $session $providers
    if ($shape -ne 'verified') {
        throw "owned process trace has $shape"
    }
    $created = [datetimeoffset]::Parse(
        $CaptureCreatedAt, [Globalization.CultureInfo]::InvariantCulture)
    $owner = @{
        capture_pid = $CapturePid
        capture_created_at = $created.ToUniversalTime().ToString('o')
        capture_path = [IO.Path]::GetFullPath($CapturePath)
        capture_sha256 = $CaptureSha256
    }
    if ((Test-FieldCaptureOwner $owner) -ne 'live') {
        throw 'Capture child ownership changed before journal write'
    }
    $journal = @{
        schema = 1
        state = 'active'
        run_nonce = [Convert]::ToHexString(
            [Security.Cryptography.RandomNumberGenerator]::GetBytes(16))
        recorded_at = [datetimeoffset]::UtcNow.ToString('o')
        session_name = $script:FieldTraceName
        session_guid = $session.guid
        session_handle = [string]$session.handle
        provider_guid = $script:FieldProcessProvider
        capture_pid = $owner.capture_pid
        capture_created_at = $owner.capture_created_at
        capture_path = $owner.capture_path
        capture_sha256 = $owner.capture_sha256
    }
    Write-FieldProtectedJournal $path $journal
    return [pscustomobject]@{
        status = 'recorded'
        reason = 'exact_child_and_trace_verified'
        journal_path = $path
        session_name = $script:FieldTraceName
        session_guid = $session.guid
        provider_guid = $script:FieldProcessProvider
    }
}

function Invoke-FieldOrphanRecovery {
    [CmdletBinding()]
    Param(
        [Parameter(Mandatory=$false)][string]$JournalPath,
        [Parameter(DontShow=$true)][scriptblock]$ReadSession,
        [Parameter(DontShow=$true)][scriptblock]$ReadProviders,
        [Parameter(DontShow=$true)][scriptblock]$ReadOwner,
        [Parameter(DontShow=$true)][scriptblock]$StopSession
    )
    if (-not $ReadSession) { $ReadSession = { Get-FieldTraceIdentity } }
    if (-not $ReadProviders) { $ReadProviders = { Get-FieldTraceProviderSet } }
    if (-not $ReadOwner) {
        $ReadOwner = { param($owner) Test-FieldCaptureOwner $owner }
    }
    if (-not $StopSession) {
        $StopSession = {
            param($identity)
            Initialize-FieldEtwQuery
            [FieldEtwQuery]::Stop([ulong]$identity.handle)
        }
    }
    $path = $null
    try {
        if ($JournalPath) { $path = Test-FieldJournalPath $JournalPath }
        $session = & $ReadSession
        if (-not $path) {
            if ($null -ne $session) {
                return [pscustomobject]@{ status='refused'; reason='session_without_approved_journal' }
            }
            return [pscustomobject]@{ status='not_requested'; reason='no_approved_journal_path' }
        }
        $journal = Read-FieldOwnerJournal $path
        if ($null -eq $journal) {
            if ($null -ne $session) {
                return [pscustomobject]@{ status='refused'; reason='session_without_prior_journal' }
            }
            return [pscustomobject]@{ status='not_found'; reason='no_prior_journal_or_session' }
        }
        if ($null -eq $session) {
            if ($journal.state -eq 'active') {
                $ownerStatus = & $ReadOwner $journal
                if ($ownerStatus -eq 'live') {
                    return [pscustomobject]@{
                        status='owner_live'; reason='prior_capture_live_without_trace'
                    }
                }
                if ($ownerStatus -ne 'absent') {
                    return [pscustomobject]@{
                        status='refused'; reason='prior_owner_uncertain_without_trace'
                    }
                }
                $journal.state = 'closed'
                Write-FieldProtectedJournal $path $journal
            }
            return [pscustomobject]@{ status='not_found'; reason='prior_session_absent' }
        }
        $providers = @(& $ReadProviders)
        $ownerStatus = & $ReadOwner $journal
        $reason = Test-FieldRecoveryCandidate $journal $session `
            $providers $ownerStatus
        if ($reason -ne 'recoverable') {
            $status = if ($reason -eq 'owner_live') { 'owner_live' } else { 'refused' }
            return [pscustomobject]@{ status=$status; reason=$reason }
        }
        # Query identity again immediately before the name-bound stop. A
        # changed session cannot inherit the previous owner's authority.
        $second = & $ReadSession
        if ($null -eq $second) {
            $journal.state = 'closed'
            Write-FieldProtectedJournal $path $journal
            return [pscustomobject]@{ status='not_found'; reason='prior_session_ended' }
        }
        $secondProviders = @(& $ReadProviders)
        if ((Test-FieldRecoveryCandidate $journal $second `
                $secondProviders (& $ReadOwner $journal)) -ne 'recoverable') {
            return [pscustomobject]@{ status='refused'; reason='ownership_changed_before_stop' }
        }
        & $StopSession $second
        $after = & $ReadSession
        if ($null -ne $after) {
            return [pscustomobject]@{ status='error'; reason='session_remains_after_stop' }
        }
        $journal.state = 'recovered'
        $journal.recovered_at = [datetimeoffset]::UtcNow.ToString('o')
        Write-FieldProtectedJournal $path $journal
        return [pscustomobject]@{
            status = 'recovered'
            reason = 'prior_owner_absent_and_exact_trace_stopped'
            journal_path = $path
            session_name = $script:FieldTraceName
            session_guid = $session.guid
            provider_guid = $script:FieldProcessProvider
        }
    } catch {
        return [pscustomobject]@{
            status = 'error'
            reason = $_.Exception.Message
            journal_path = $path
        }
    }
}

function Test-FieldFixedTraceAbsent {
    [CmdletBinding()]
    Param([Parameter(DontShow=$true)][scriptblock]$ReadSession)
    if (-not $ReadSession) { $ReadSession = { Get-FieldTraceIdentity } }
    try {
        $session = & $ReadSession
        if ($null -eq $session) {
            return [pscustomobject]@{
                status='absent'; reason='fixed_name_session_not_found'
            }
        }
        return [pscustomobject]@{
            status='present'; reason='fixed_name_session_still_active'
            session_guid=$session.guid
        }
    } catch {
        return [pscustomobject]@{
            status='error'; reason=$_.Exception.Message
        }
    }
}

Export-ModuleMember -Function Invoke-FieldOrphanRecovery,Write-FieldOwnerJournal,Test-FieldFixedTraceAbsent
