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
    $result.buttons = @($buttonNames)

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

    if ($ok) {
      $pattern = $null
      if ($ok.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
        $pattern.Invoke()
        $result.clicked = $true
      } else {
        $ok.SetFocus()
        [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
        $result.clicked = $true
      }
    }
  } elseif (-not $result.error) {
    $result.error = 'dialog not found within timeout'
  }
} catch {
  $result.error = $_.Exception.Message
}

$result | ConvertTo-Json -Compress -Depth 6
