param(
  [int]$ProcessId,
  [string]$ScreenshotPath,
  [int]$TimeoutSeconds = 30
)

$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class StartupWin32 {
  public delegate bool EnumProc(IntPtr hWnd, IntPtr lParam);
  [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr parent, EnumProc cb, IntPtr lParam);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, StringBuilder sb, int max);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr hWnd, StringBuilder sb, int max);
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

  public static List<string> Buttons(IntPtr parent) {
    var result = new List<string>();
    EnumChildWindows(parent, delegate(IntPtr hWnd, IntPtr lParam) {
      var cls = new StringBuilder(128);
      GetClassName(hWnd, cls, 128);
      if (cls.ToString() == "Button") {
        var text = new StringBuilder(256);
        GetWindowText(hWnd, text, 256);
        var value = text.ToString().Trim();
        if (value.Length > 0) result.Add(value);
      }
      return true;
    }, IntPtr.Zero);
    return result;
  }

  public static IntPtr FindButton(IntPtr parent, string name) {
    IntPtr found = IntPtr.Zero;
    EnumChildWindows(parent, delegate(IntPtr hWnd, IntPtr lParam) {
      var cls = new StringBuilder(128);
      GetClassName(hWnd, cls, 128);
      if (cls.ToString() == "Button") {
        var text = new StringBuilder(256);
        GetWindowText(hWnd, text, 256);
        if (text.ToString().Trim() == name) {
          found = hWnd;
          return false;
        }
      }
      return true;
    }, IntPtr.Zero);
    return found;
  }

  public static void ClickButton(IntPtr button) {
    SendMessage(button, 0x00F5, IntPtr.Zero, IntPtr.Zero);
  }

  public static void TaskDialogOk(IntPtr dialog) {
    SendMessage(dialog, 0x0466, (IntPtr)1, IntPtr.Zero);
  }
}
'@

$result = [ordered]@{
  found = $false
  title = $null
  texts = @()
  buttons = @()
  screenshot = $null
  clicked = $false
  error = $null
}

try {
  $root = [System.Windows.Automation.AutomationElement]::RootElement
  $pidCond = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::ProcessIdProperty,
    $ProcessId
  )
  $windowCond = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
    [System.Windows.Automation.ControlType]::Window
  )
  $cond = [System.Windows.Automation.AndCondition]::new($pidCond, $windowCond)
  $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
  $dialog = $null

  while ((Get-Date) -lt $deadline) {
    if (-not (Get-Process -Id $ProcessId -ErrorAction SilentlyContinue)) {
      $result.error = 'process exited before the dialog appeared'
      break
    }
    $windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $cond)
    foreach ($w in $windows) {
      try {
        if ($w.Current.Name -eq 'Melomae') {
          $dialog = $w
          break
        }
      } catch {}
    }
    if ($dialog) { break }
    Start-Sleep -Milliseconds 200
  }

  if ($dialog) {
    $result.found = $true
    $result.title = $dialog.Current.Name

    $textCond = New-Object System.Windows.Automation.PropertyCondition(
      [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
      [System.Windows.Automation.ControlType]::Text
    )
    $texts = @()
    foreach ($t in $dialog.FindAll([System.Windows.Automation.TreeScope]::Descendants, $textCond)) {
      try {
        if ($t.Current.Name) { $texts += $t.Current.Name }
      } catch {}
    }
    $result.texts = @($texts)

    $buttonCond = New-Object System.Windows.Automation.PropertyCondition(
      [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
      [System.Windows.Automation.ControlType]::Button
    )
    $buttonEls = @($dialog.FindAll([System.Windows.Automation.TreeScope]::Descendants, $buttonCond))
    $buttonNames = @()
    foreach ($b in $buttonEls) {
      try {
        if ($b.Current.Name) { $buttonNames += $b.Current.Name }
      } catch {}
    }
    $dialogHandle = [IntPtr]$dialog.Current.NativeWindowHandle
    $win32Buttons = @([StartupWin32]::Buttons($dialogHandle))
    if ($buttonNames.Count -eq 0) {
      $buttonNames = $win32Buttons
    }
    $result.buttons = @($buttonNames)
    $result.children = @($win32Buttons)

    Start-Sleep -Milliseconds 300
    $r = $dialog.Current.BoundingRectangle
    if ($r.Width -gt 0 -and $r.Height -gt 0) {
      $x = [int][Math]::Floor($r.X)
      $y = [int][Math]::Floor($r.Y)
      $w = [int][Math]::Ceiling($r.Width)
      $h = [int][Math]::Ceiling($r.Height)
      $bmp = New-Object System.Drawing.Bitmap($w, $h)
      $g = [System.Drawing.Graphics]::FromImage($bmp)
      $g.CopyFromScreen($x, $y, 0, 0, (New-Object System.Drawing.Size($w, $h)))
      $bmp.Save($ScreenshotPath, [System.Drawing.Imaging.ImageFormat]::Png)
      $g.Dispose()
      $bmp.Dispose()
      $result.screenshot = $ScreenshotPath
    }

    $ok = $null
    foreach ($b in $buttonEls) {
      try {
        if ($b.Current.Name -eq 'OK') {
          $ok = $b
          break
        }
      } catch {}
    }
    if (-not $ok -and $buttonEls.Count -gt 0) { $ok = $buttonEls[0] }

    $buttonHandle = [StartupWin32]::FindButton($dialogHandle, 'OK')
    if ($buttonHandle -ne [IntPtr]::Zero) {
      [StartupWin32]::ClickButton($buttonHandle)
      $result.clicked = $true
    } elseif ($ok) {
      $pattern = $null
      if ($ok.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
        $pattern.Invoke()
        $result.clicked = $true
      } else {
        $ok.SetFocus()
        [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
        $result.clicked = $true
      }
    } else {
      [StartupWin32]::TaskDialogOk($dialogHandle)
      $result.clicked = $true
    }
  } elseif (-not $result.error) {
    $result.error = 'dialog not found within timeout'
  }
} catch {
  $result.error = $_.Exception.Message
}

$result | ConvertTo-Json -Compress -Depth 6
