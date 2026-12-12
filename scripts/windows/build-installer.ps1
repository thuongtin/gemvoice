# Builds the Windows x64 release of GemVoice: the packaged app folder, a portable ZIP and a per-user
# NSIS installer, with SHA-256 sums. No feature flags (the release never has `test-hooks`); nothing
# is installed. NSIS 3 (makensis) must be on PATH or in its default folder.
#   powershell -ExecutionPolicy Bypass -File scripts\windows\build-installer.ps1 [-Out <dir>] [-TestSetup]
# -TestSetup also builds GemVoice-<version>-windows-x86_64-setup-INSTALLTEST.exe (makensis /DTEST_ID=1):
# its own uninstall entry, shortcut and quit-request id, no login value or user data touched, for
# installing into a scratch folder (/D=...) next to a GemVoice in use. It is not part of the release
# and stays out of SHA256SUMS.
param([string]$Out = "", [switch]$TestSetup)
$ErrorActionPreference = "Stop"
$root = Resolve-Path (Join-Path $PSScriptRoot "..\..")
if (-not $Out) { $Out = Join-Path $root ".nsh\out\windows-release" }
$version = (Get-Content (Join-Path $root "nsh.json") -Raw | ConvertFrom-Json).version
$makensis = (Get-Command makensis -ErrorAction SilentlyContinue).Source
if (-not $makensis) { $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe" }
if (-not (Test-Path $makensis)) { throw "NSIS 3 (makensis) not found" }

New-Item -ItemType Directory -Force $Out | Out-Null
$pkg = Join-Path $Out "pkg"
if (Test-Path $pkg) { Remove-Item -Recurse -Force $pkg }
Push-Location $root
try {
  nsh build --release
  if ($LASTEXITCODE -ne 0) { throw "nsh build failed" }
  nsh package --target windows -o $pkg
  if ($LASTEXITCODE -ne 0) { throw "nsh package failed" }
} finally { Pop-Location }

$app = Join-Path $pkg "GemVoice"
$zip = Join-Path $Out "GemVoice-$version-windows-x86_64-portable.zip"
$setup = Join-Path $Out "GemVoice-$version-windows-x86_64-setup.exe"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive -Path $app -DestinationPath $zip
& $makensis /V2 "/DVERSION=$version" "/DSRC=$app" "/DOUTFILE=$setup" (Join-Path $PSScriptRoot "gemvoice.nsi")
if ($LASTEXITCODE -ne 0) { throw "makensis failed" }
if ($TestSetup) {
  $installTest = Join-Path $Out "GemVoice-$version-windows-x86_64-setup-INSTALLTEST.exe"
  & $makensis /V2 "/DVERSION=$version" "/DSRC=$app" "/DOUTFILE=$installTest" "/DTEST_ID=1" (Join-Path $PSScriptRoot "gemvoice.nsi")
  if ($LASTEXITCODE -ne 0) { throw "makensis (test setup) failed" }
}

$sums = foreach ($file in @((Join-Path $app "GemVoice.exe"), $zip, $setup)) {
  "{0}  {1}" -f (Get-FileHash -Algorithm SHA256 $file).Hash.ToLower(), (Split-Path -Leaf $file)
}
$sums | Set-Content -Encoding ascii (Join-Path $Out "SHA256SUMS.txt")
$sums
