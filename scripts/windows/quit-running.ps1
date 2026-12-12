# Asks a running GemVoice started from -InstallDir to quit, the way its tray's Quit does, and waits
# for it to end. Used by the installer and uninstaller before they replace or remove files. It never
# kills: a copy that does not end in time is reported (exit 3) and left running.
#
# The request is the app's own: a message (WM_APP + 0x51) to the message-only window of its
# single-instance listener, whose class is "<Prefix>.instance.<user SID>". The window must belong to
# a process started from -InstallDir, so a GemVoice installed elsewhere (or a test copy) is never
# asked.
#   quit-running.ps1 -InstallDir <dir> [-Prefix com.thuongtin.gemvoice] [-WaitSeconds 10]
# Exit codes: 0 nothing runs from -InstallDir (any more); 3 a copy still runs.
param(
  [Parameter(Mandatory = $true)][string]$InstallDir,
  [string]$Prefix = "com.thuongtin.gemvoice",
  [int]$WaitSeconds = 10,
  [string]$Log = (Join-Path $env:TEMP "GemVoice-setup.log")
)
$ErrorActionPreference = "Stop"

# The log names folders under the user's profile as ~, like the app's own log.
function Write-Note([string]$line) {
  if ($env:USERPROFILE) { $line = $line -ireplace [regex]::Escape($env:USERPROFILE), "~" }
  $stamped = "{0:u} quit-running: {1}" -f (Get-Date).ToUniversalTime(), $line
  Write-Output $stamped
  try { Add-Content -Path $Log -Value $stamped -Encoding UTF8 } catch { }
}

# 32-bit PowerShell (the installer's) cannot read a 64-bit process's Path; ExecutablePath works.
$exe = Join-Path $InstallDir "GemVoice.exe"
function Get-Running {
  @(Get-CimInstance Win32_Process -Filter "Name = 'GemVoice.exe'" |
    Where-Object { $_.ExecutablePath -and ($_.ExecutablePath -ieq $exe) } |
    ForEach-Object { [int]$_.ProcessId })
}

$running = Get-Running
if ($running.Count -eq 0) {
  Write-Note "no GemVoice runs from $InstallDir"
  exit 0
}

Add-Type -Namespace GemVoiceSetup -Name Win32 -MemberDefinition @"
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string cls, string title);
[DllImport("user32.dll")]
public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
[DllImport("user32.dll")]
public static extern IntPtr SendMessageTimeoutW(IntPtr hwnd, uint msg, IntPtr w, IntPtr l, uint flags, uint timeout, out IntPtr result);
"@

$sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$class = "$Prefix.instance.$sid"
$HWND_MESSAGE = [IntPtr](-3)
$QUIT = 0x8000 + 0x51
$QUITTING = 0x47565154
$SMTO_ABORTIFHUNG = 0x2

$asked = $false
$window = [GemVoiceSetup.Win32]::FindWindowExW($HWND_MESSAGE, [IntPtr]::Zero, $class, $null)
if ($window -ne [IntPtr]::Zero) {
  $owner = [uint32]0
  [void][GemVoiceSetup.Win32]::GetWindowThreadProcessId($window, [ref]$owner)
  if ($running -contains [int]$owner) {
    $answer = [IntPtr]::Zero
    [void][GemVoiceSetup.Win32]::SendMessageTimeoutW($window, $QUIT, [IntPtr]::Zero, [IntPtr]::Zero, $SMTO_ABORTIFHUNG, 3000, [ref]$answer)
    $asked = ($answer.ToInt64() -eq $QUITTING)
    Write-Note "asked pid $owner to quit: answered=$asked"
  } else {
    Write-Note "the listening GemVoice (pid $owner) is not the one in $InstallDir; not asked"
  }
} else {
  Write-Note "no quit listener found (a GemVoice from before the quit request?)"
}

if ($asked) {
  $deadline = (Get-Date).AddSeconds($WaitSeconds)
  while ((Get-Date) -lt $deadline) {
    if ((Get-Running).Count -eq 0) {
      Write-Note "GemVoice quit"
      exit 0
    }
    Start-Sleep -Milliseconds 200
  }
}

$left = Get-Running
if ($left.Count -eq 0) {
  Write-Note "GemVoice quit"
  exit 0
}
Write-Note ("still running (pid {0}); not stopped" -f ($left -join ", "))
exit 3
