param(
  [string]$Exe,
  [int]$Seconds = 20
)

$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class WinEnum
{
    public delegate bool EnumProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumProc callback, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetClassName(IntPtr hWnd, StringBuilder className, int maxCount);

    public static List<string> ClassesForPid(uint target)
    {
        var result = new List<string>();
        EnumWindows(delegate (IntPtr hWnd, IntPtr lParam)
        {
            uint pid;
            GetWindowThreadProcessId(hWnd, out pid);
            if (pid == target)
            {
                var sb = new StringBuilder(256);
                GetClassName(hWnd, sb, 256);
                result.Add(sb.ToString());
            }
            return true;
        }, IntPtr.Zero);
        return result;
    }
}
'@

$p = Start-Process -FilePath $Exe -PassThru
$deadline = (Get-Date).AddSeconds($Seconds)
while ((Get-Date) -lt $deadline) {
  $p.Refresh()
  if ($p.HasExited) { break }
  Start-Sleep -Milliseconds 500
}
$p.Refresh()
$alive = -not $p.HasExited
$classes = @()
if ($alive) {
  $classes = [WinEnum]::ClassesForPid([uint32]$p.Id)
}
$result = [ordered]@{
  pid = $p.Id
  alive = $alive
  mainWindowHandle = [int64]$p.MainWindowHandle
  windowClasses = $classes
  hasDialog32770 = ($classes -contains '#32770')
}
if ($alive) {
  & taskkill.exe /PID $p.Id /T /F | Out-Null
}
$result | ConvertTo-Json -Compress
