# Capture only the dedicated GUI test window. Do not sample the desktop.
param(
    [Parameter(Mandatory)] [ValidatePattern('^fsh-host-[a-zA-Z0-9_-]+$')] [string]$Title,
    [Parameter(Mandatory)] [string]$OutputFile
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class FixtureWindow {
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr mode);
    public struct RECT { public int left, top, right, bottom; }
}
"@
$windows = @(Get-Process -Name 'WindowsTerminal','Code' -ErrorAction SilentlyContinue |
    Where-Object { $_.MainWindowTitle -like "*$Title*" -and $_.MainWindowHandle })
if ($windows.Count -ne 1) { throw 'No unique test window. No frame captured.' }
$handle = $windows[0].MainWindowHandle
$previous = [FixtureWindow]::SetThreadDpiAwarenessContext(-4)
try {
    $rect = [FixtureWindow+RECT]::new()
    if (-not [FixtureWindow]::GetWindowRect($handle, [ref]$rect)) { throw 'No test window rectangle' }
    $bitmap = [System.Drawing.Bitmap]::new($rect.right-$rect.left, $rect.bottom-$rect.top)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $dc = $graphics.GetHdc()
    try {
        if (-not [FixtureWindow]::PrintWindow($handle, $dc, 2)) { throw 'PrintWindow failed' }
    } finally {
        $graphics.ReleaseHdc($dc)
        $graphics.Dispose()
    }
    $bitmap.Save($OutputFile, [System.Drawing.Imaging.ImageFormat]::Png)
    $bitmap.Dispose()
    Set-Content -LiteralPath "$OutputFile.handle" -Value $handle
} finally {
    [void][FixtureWindow]::SetThreadDpiAwarenessContext($previous)
}
