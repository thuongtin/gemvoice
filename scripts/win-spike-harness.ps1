# Windows spike: builds and runs the 10-cycle dictation harness in one go.
# Offline only: injected WAV, simulated keys through the hook thread, a mock
# Gemini on 127.0.0.1 with a dummy key. Nothing is installed; the data
# folder is a fresh %TEMP% folder that is removed afterwards unless -Keep.
#   powershell -ExecutionPolicy Bypass -File scripts\win-spike-harness.ps1 [-Cycles 10] [-Wav <file>] [-Out <dir>] [-Hotkey default|f18] [-Keep]
# -Hotkey default (a clean profile, the Windows default Ctrl+Win) or f18
# (F18 written into the fresh profile before the engine starts).
param(
  [int]$Cycles = 10,
  [string]$Wav = "",
  [string]$Out = "",
  [ValidateSet("default", "f18")][string]$Hotkey = "default",
  [switch]$Keep
)
$ErrorActionPreference = "Stop"
$core = Join-Path $PSScriptRoot "..\ext\gemvoice-core"
$work = Join-Path $env:TEMP ("gemvoice-win-spike-run-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force (Join-Path $work "data") | Out-Null
if (-not $Out) { $Out = Join-Path $work "out" }
New-Item -ItemType Directory -Force $Out | Out-Null
if (-not $Wav) {
  # A synthetic clip from the built-in TTS voice (no microphone).
  Add-Type -AssemblyName System.Speech
  $Wav = Join-Path $work "speech-tts.wav"
  $tts = New-Object System.Speech.Synthesis.SpeechSynthesizer
  $format = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono)
  $tts.SetOutputToWaveFile($Wav, $format)
  $tts.Speak("Hello, this is a GemVoice test on Windows. Xin chao, day la bai kiem tra.")
  $tts.SetOutputToNull()
  $tts.Dispose()
}
Push-Location $core
try {
  cargo build --release --features test-hooks --bin gemvoice-win-harness
  if ($LASTEXITCODE -ne 0) { throw "build failed" }
  $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
  $env:GEMVOICE_DATA_DIR = Join-Path $work "data"
  & (Join-Path $target "release\gemvoice-win-harness.exe") --wav $Wav --out $Out --cycles $Cycles --hotkey $Hotkey
  $code = $LASTEXITCODE
} finally {
  Pop-Location
  Remove-Item Env:GEMVOICE_DATA_DIR -ErrorAction SilentlyContinue
}
if ($Keep) {
  Write-Host "kept $work"
} else {
  Remove-Item -Recurse -Force (Join-Path $work "data")
  if ($Out.StartsWith($work)) { Write-Host "results in $Out" } else { Remove-Item -Recurse -Force $work }
}
exit $code
