# SPDX-License-Identifier: Apache-2.0

Set-StrictMode -Version Latest

function Get-FieldProcessImagePath {
    [CmdletBinding()]
    Param([Parameter(Mandatory=$true)][ValidateRange(1,2147483647)]
        [int]$ProcessId)
    if (-not ([System.Management.Automation.PSTypeName]'FieldProcessImageProbe').Type) {
        Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public static class FieldProcessImageProbe {
    // PROCESS_QUERY_LIMITED_INFORMATION, without PROCESS_VM_READ.
    private const uint QueryLimitedInformation = 0x1000;

    [DllImport("kernel32.dll", EntryPoint="OpenProcess", SetLastError=true)]
    private static extern IntPtr OpenProcess(uint access, bool inherit,
        uint processId);

    [DllImport("kernel32.dll", EntryPoint="QueryFullProcessImageNameW",
        CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool QueryFullProcessImageName(IntPtr process,
        uint flags, StringBuilder path, ref uint chars);

    [DllImport("kernel32.dll", EntryPoint="CloseHandle", SetLastError=true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CloseHandle(IntPtr handle);

    public static string Query(uint processId) {
        IntPtr process = OpenProcess(QueryLimitedInformation, false, processId);
        if (process == IntPtr.Zero)
            throw new Win32Exception(Marshal.GetLastWin32Error());
        try {
            var path = new StringBuilder(32768);
            uint chars = (uint)path.Capacity;
            if (!QueryFullProcessImageName(process, 0, path, ref chars))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            if (chars == 0 || chars >= path.Capacity)
                throw new InvalidOperationException(
                    "process image path is empty or truncated");
            return path.ToString(0, (int)chars);
        } finally {
            CloseHandle(process);
        }
    }
}
'@
    }
    return [FieldProcessImageProbe]::Query([uint32]$ProcessId)
}

Export-ModuleMember -Function Get-FieldProcessImagePath
