# GemVoice

English | [Tiếng Việt](README.vi.md)

[![Latest release](https://img.shields.io/github/v/release/thuongtin/gemvoice)](https://github.com/thuongtin/gemvoice/releases/latest)
![Platform](https://img.shields.io/badge/platform-macOS%20%C2%B7%20Windows-lightgrey)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

Voice-to-text and audio transcription app for macOS and Windows, built with
[Native Shell (nsh)](https://github.com/longbridge/nsh) and Google
`gemini-transcribe-1`, inspired by [Hex](https://github.com/anomalyco/hex).

Hold a global shortcut, speak, let go, and the transcript lands in the app
you were typing in. Audio and video files can be transcribed too, either
with your custom vocabulary or with timestamps and speaker labels.

![Home](docs/screenshots/home.png)

- **Offline dictation**: choose Settings > Dictation engine > TinyASR and
  download a language pack. No key is required. See [notices](THIRD-PARTY-NOTICES.md).
- **Light on memory by default**: Gemini recognition runs on Google's side, so no local
  model is downloaded or loaded. With the window closed, the app idles at
  about 41 to 45 MB on a Mac (Activity Monitor, Apple silicon) and 6 to 10 MB
  on Windows (Task Manager).
- **Fast enough to replace typing**: the text lands about 1 second after you
  let go of the key (median 1.0 s, 90% of recordings under 1.3 s in our runs
  on macOS).
- **Pay per use**: you bring your own Gemini API key. A sentence costs about
  $0.000245 on average (see [Pricing](#pricing)), so 1 USD covers roughly
  4,000 sentences.

## Contents

- [Features](#features)
- [Install](#install)
  - [macOS](#macos)
  - [Windows](#windows)
- [Gemini API key](#gemini-api-key)
- [Privacy](#privacy)
- [Build from source](#build-from-source)
- [CLI](#cli)
- [Pricing](#pricing)
- [Known limitations](#known-limitations)
- [Contributing](#contributing)
- [Security](#security)
- [License](#license)
- [Acknowledgements](#acknowledgements)

## Features

- **Voice to text**: global shortcut (any key combo; Option by default on
  macOS, Ctrl+Win on Windows; F18 works well for a Stream Deck button) in
  Hold or Toggle mode, Esc cancels.
  A modifier-only shortcut in Toggle mode fires on a clean tap, so Cmd+Tab,
  Cmd+Shift+Tab and other chords leave it alone; adding an extra modifier
  while it is held cancels instead. A floating pill HUD (Top, Bottom,
  Pointer or Off, as in Hex; Pointer keeps it just below the mouse pointer
  and follows it) opens on the display under the pointer. In Batch mode
  (the default, Settings > Recording > Dictation mode) the waveform and
  timer track recording and the whole recording goes to
  `gemini-transcribe-1` on release. In Live mode a teal arc spins around the
  GemVoice mark on a dark circle until the first words arrive, then the circle grows into a
  pill and the words glide in from its lit right end at 60 fps while you
  speak, newest in white, through `gemini-transcribe-live-1`; if the
  stream fails, the recording goes to `gemini-transcribe-1`. After a
  paste the pill folds into a circle with a teal check and fades out. A saved Live
  choice stays as it was. Releasing before startup completes
  cancels without sending audio. The mic stays closed while idle unless you
  explicitly turn on the level meter.
- **Smart paste (macOS)**: pastes with Cmd+V into the focused field (checked
  through Accessibility), restores the previous clipboard afterwards only when
  a text field had focus (otherwise the transcript stays on the clipboard),
  falls back to copy only, and offers "Paste last" from the app, menu bar and
  history.
- **Insertion (Windows)**: the text goes into the field that had the focus
  when you started, at most once, and nowhere if you moved on (the transcript
  stays in History). Classic edit fields such as Notepad get the text
  directly, without the clipboard. For unsupported fields (such as browsers,
  Electron apps, WinUI apps and terminals), use Copy in History. Automatic
  insertion never uses the clipboard or sends paste keys. Windows of elevated
  (administrator) apps are never typed into.
- **Audio**: downmix that never cancels speech on multi-channel arrays
  (reSpeaker XVF3800) or opposite-polarity stereo mics (Yeti X), dBFS level
  meter, 16 kHz mono WAV, a silence gate so empty recordings are never sent,
  optional output ducking while recording (75%, 50%, 25% or mute), a 7 minute
  recording cap.
- **Vocabulary**: up to 1000 terms sent as `customVocabulary`, with enable,
  rename, search, and on macOS a read-only import from Hex
  (`~/Library/Application Support/hex/settings.json`). Each term can list
  "sounds like" spellings (`ốc cà, o ca` for Orca) that are replaced by the
  term in every transcript, on word boundaries and case-insensitively. Hex's
  `sounds_like` lists are imported too; re-importing merges new spellings
  into existing terms. Corrections reach the timed words as well, so SRT and
  timed TXT exports match the text.
- **Transcribe File**: wav, m4a, mp3, flac, ogg, mp4, mov. Two modes,
  because the model ignores vocabulary when diarization is requested:
  *Vocabulary* and *Timestamps & Diarization*. Large files go through the
  Files API; video files have their audio track extracted first. Export to
  TXT, timed TXT, SRT or JSON.
- **History** with search, copy, delete, per-entry latency and cost; a
  transcript cut short by the model's output limit keeps its Truncated badge.
- **Self update**: checks the latest signed GitHub release at launch and from
  "Check for Updates..." (menu bar or tray, and the About card at the bottom
  of Settings), verifies the signed manifest, replaces the app and restarts.
- **Settings**: API key in the macOS Keychain or Windows Credential Manager
  (falls back to `GEMINI_API_KEY`), Test Connection, microphone picker and
  test, ducking, silence threshold, paste behaviour, launch at login,
  language hints, history size.
- **Menu bar item (macOS) and tray icon (Windows)** with start/stop, cancel,
  paste last (macOS only), quick navigation, launch at login and Quit
  GemVoice.
- **Keeps running in the background**: on macOS, Cmd+Q and closing the
  window hide it along with the Dock icon; on Windows, closing the window
  leaves GemVoice in the tray. The hotkey keeps working, and opening the app
  again brings the window back. Quit for real from the menu bar or tray.
- **Launch at login** (Settings > General or the menu bar/tray menu) starts
  GemVoice in the background without opening the window. It is off until you
  turn it on.

The UI uses a quiet dark graphite theme: theme tokens in `nsh.json`, the
system font, hairline borders and a single teal accent shared with the
recording pill and the app icon.

## Install

Download the file for your system from the
[latest release](https://github.com/thuongtin/gemvoice/releases/latest).

### macOS

Requirements: a Mac with Apple silicon and macOS 14 or later.

1. Download `GemVoice-<version>-macos-aarch64.tar.gz` from the
   [latest release](https://github.com/thuongtin/gemvoice/releases/latest).
   Releases are signed with a Developer ID and notarized by Apple.
2. Unpack it and move `GemVoice.app` to `/Applications`.
3. Open GemVoice and grant the permissions it asks for:
   - **Microphone**, to record;
   - **Accessibility**, to paste into the focused app;
   - **Input Monitoring**, to see the global shortcut.
4. Choose TinyASR and download a pack, or add a Gemini API key in Settings and press **Test Connection**.

Later versions install themselves through "Check for Updates...". If you also
run Hex with the same shortcut, quit Hex or change one of the two shortcuts.

### Windows

Requirements: Windows on x64. Releases are built and tested on Windows 11.

1. Download one of:
   - `GemVoice-<version>-windows-x86_64-setup.exe`: a per-user setup that
     installs to `%LOCALAPPDATA%\Programs\GemVoice` without administrator
     rights;
   - `GemVoice-<version>-windows-x86_64-portable.zip`: the same app folder;
     unzip it and run `GemVoice.exe`.

   (`GemVoice-<version>-windows-x86_64.zip` is the archive the app downloads
   when it updates itself; you do not need it.) `SHA256SUMS-windows.txt` lists
   the checksum of every Windows file.
2. The Windows builds are not code-signed yet, so SmartScreen warns on first
   run. Choose **More info**, then **Run anyway**.
3. If the microphone is blocked, turn on **Microphone access** and **Let
   desktop apps access your microphone** in Settings > Privacy & security >
   Microphone. Windows needs no other permission for the shortcut or typing.
4. Choose TinyASR and download a pack, or add a Gemini API key in Settings and press **Test Connection**.

Later versions install themselves through "Check for Updates..." in the tray
menu. To uninstall the setup version, use Settings > Apps > Installed apps;
for the portable build, quit it from the tray and delete its folder. Your
settings, history and API key are kept unless you choose to remove them
during uninstall.

## Gemini API key

GemVoice calls the Gemini Developer API with your own key; there is no
GemVoice server in between.

1. Create a key in [Google AI Studio](https://aistudio.google.com/apikey).
2. The key needs access to `gemini-transcribe-1`. For regular use, put the
   key's project on a billing account (the paid tier).
3. Google AI Pro and Ultra subscribers get monthly Google Cloud credits
   through the [Google Developer Program](https://developers.google.com/profile/help/benefits)
   that can pay for Gemini API usage. Link the billing account that receives
   the credits to the key's project and track the balance at
   [aistudio.google.com/billing](https://aistudio.google.com/billing).
   Google's terms decide what the credits cover; check them before you rely
   on them.

The key is stored in the macOS Keychain or in Windows Credential Manager
(`com.thuongtin.gemvoice/GEMINI_API_KEY`). The CLI also reads
`GEMINI_API_KEY` from the environment. The key is never printed or logged.

## Offline dictation

Gemini remains the default. In Settings, choose TinyASR, then download Vietnamese,
English (shared with Russian and Ukrainian), or search the catalog. The first
pack also installs Silero VAD, TinyPar and TinyLID. The pack browser shows the
compressed size on disk. Delete the last pack to remove shared files too.

Live starts immediately with a selected language or a single installed language.
With multiple languages (even in one pack), Auto-detect previews the first
speech, checks again with more audio and can revise its guess. A short clip
may finish before words appear. After release Auto-detect runs independently
of the preview. In either mode a full-context pass over
the entire recording produces the final text. TinyASR favors every enabled,
distinct vocabulary term (up to 1000, in saved order), then applies the complete
local sounds-like list. A term the model writes as a single token is not
favored. A loaded pack is evicted after five idle minutes.

## Privacy

- TinyASR dictation runs locally, even if recognition fails. GemVoice keeps
  only the last failed TinyASR recording at `tinyasr/last-failed.wav` in its
  data folder (Settings > TinyASR > Show saved recording). Remove that WAV
  to discard it. Escape does not save audio. There is no Gemini fallback.
- Gemini dictations and files you explicitly transcribe are sent to the Gemini API
  and nowhere else. The terms of your Gemini API tier apply to that data.
- Silent recordings are refused locally and never sent.
- Settings, history and vocabulary stay on your computer
  (`settings.json`, `history.json`, `vocabulary.json`) in:
  - macOS: `~/Library/Application Support/com.thuongtin.gemvoice`
  - Windows: `%APPDATA%\com.thuongtin.gemvoice`

  Set `GEMVOICE_DATA_DIR` to use another directory, for example in smoke
  tests.
- On Windows, the keyboard listener keeps only Escape, modifier keys and
  your shortcut key; every other key stays anonymous and is never recorded.
- Diagnostics go to `logs/gemvoice-YYYY-MM-DD.jsonl` in the same directory
  (Settings > Diagnostics shows the folder and turns them off). They hold
  timings, audio levels, error codes, token counts and paste results; never
  the API key, transcript text, vocabulary or clipboard. Files rotate at 5 MB
  and are deleted after 7 days.
- Pack downloads contact Hugging Face on request. The app also checks GitHub releases for updates.

## Build from source

Requirements:

- macOS 14 or later on Apple silicon, or Windows on x64 with the MSVC Rust
  toolchain.
- [`nsh`](https://github.com/longbridge/nsh) 0.12.0 and a Rust toolchain
  (edition 2024).
- A Gemini API key with access to `gemini-transcribe-1` for live checks.

On macOS:

```sh
nsh run                         # development run
GEMVOICE_DATA_DIR=$(mktemp -d) nsh run  # run with a throwaway profile
nsh build --release             # .nsh/out
nsh package --target macos --sign -  # .nsh/out/GemVoice.app (ad hoc signed)
scripts/verify.sh               # check, clippy, tests, build, package
```

An ad hoc signed build may need Microphone, Accessibility and Input
Monitoring granted again after each rebuild, because macOS ties those grants
to the signature.

Maintainers sign and publish releases with:

```sh
scripts/release-macos.sh --install  # Developer ID sign, notarize, staple, install
scripts/release-macos.sh --publish  # ... and publish a signed update on GitHub
```

On Windows, `nsh run` and `nsh build --release` work the same way. The
release build (app folder, portable ZIP, per-user setup and SHA-256 sums)
needs [NSIS 3](https://nsis.sourceforge.io/) on `PATH`:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\windows\build-installer.ps1
```

### Layout

```
App.tsx, src/*.tsx      TSX UI: sidebar screens, menu bar, HUD
src/format.ts, state.ts Pure helpers and shared signals
ext/gemvoice-core       Rust library + `gemvoice` CLI (no UI dependency)
  gemini/               request, response, client (inline + Files API), cost, errors
  platform/             mic capture, key tap, paste, permissions, ducking, login item
    windows/            Windows adapters: keyboard hooks, insertion, clipboard, volume,
                        Credential Manager, single instance, uninstall
  engine/               dictation engine (state machine runner, file jobs)
  wav, vocab, sounds_like, hotkey, state_machine, storage, settings, history, keychain, hex_import
ext/gemvoice-native     nshm module exposing the engine to TSX as `GemVoice`
scripts/                verify.sh, release-macos.sh
scripts/windows/        build-installer.ps1, gemvoice.nsi (NSIS setup)
```

[AGENTS.md](AGENTS.md) documents the architecture, the engineering rules and
the nsh specific workarounds in detail.

## CLI

```sh
cd ext/gemvoice-core
cargo run --release --bin gemvoice -- transcribe talk.m4a --vocab --json
cargo run --release --bin gemvoice -- transcribe meeting.mp4 --diarize
cargo run --release --bin gemvoice -- transcribe note.wav --vocab --hex-vocab
cargo run --release --bin gemvoice -- test-connection
cargo run --release --bin gemvoice -- import-hex
cargo run --release --bin gemvoice -- --env-key live note.wav --json
```

`live` streams a WAV to `gemini-transcribe-live-1` in real time, as a Live
dictation does, and reports the interim updates, the time to the first words
and the latency of the final. `--env-key` reads only `GEMINI_API_KEY` (no
Keychain prompt).

`--hex-vocab` adds Hex's terms to an in-memory copy of the vocabulary and
switches them on even if the saved copy has them disabled. `--term` values
are sent as vocabulary and are never rewritten by another term's "sounds
like" spelling.

## Pricing

`gemini-transcribe-1` costs $1.25 per 1M audio input tokens (about 25 tokens
per second of audio) and $7.50 per 1M output tokens. A 5 second recording
costs roughly $0.0003. Across 128 real recordings (about 12 words spoken in
4 seconds each) the average was $0.000245 per sentence. Google sets these
prices and may change them; every history entry records its own tokens and
cost.

Live dictation (`gemini-transcribe-live-1`) costs twice as much: $2.50 per
1M audio input tokens and $15.00 per 1M output tokens. The Live API reports
no usage, so GemVoice estimates it (25 tokens per second of audio, one output
token per 4 characters). History marks each dictation Live or Batch.

## Known limitations

- Releases cover macOS on Apple silicon and Windows on x64 only; there is no
  Intel Mac, Windows on Arm or Linux build.
- The Windows builds are not code-signed yet, so SmartScreen warns on first
  run.
- On Windows, "Paste last" is not offered (it would type into GemVoice
  itself), and the Hex import is macOS only.
- Needs a network connection and a Gemini API key; there is no offline mode.
- Vocabulary is ignored when timestamps or diarization are requested, which
  is why Transcribe File has two modes.
- See [AGENTS.md](AGENTS.md#nsh-limitations-and-workarounds) for the nsh
  specific limitations and the workarounds used.

## Contributing

Contributions are welcome within the rules in
[CONTRIBUTING.md](CONTRIBUTING.md). The short version:

- Open an issue and get agreement before starting a feature or a change in
  behaviour. Small bug fixes and docs fixes can go straight to a pull request.
- One concern per pull request, branched from `main`.
- `scripts/verify.sh` must pass with zero warnings and no lint suppressions.
- Never commit secrets and never log keys, transcripts, vocabulary or
  clipboard contents.
- Commits follow Conventional Commits and carry a DCO `Signed-off-by` line.

Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## Security

Please do not report vulnerabilities in public issues. See
[SECURITY.md](SECURITY.md) for how to report them privately.

## License

GemVoice is released under the [MIT License](LICENSE).

## Acknowledgements

- [Hex](https://github.com/anomalyco/hex), whose voice-to-text UX GemVoice
  follows, whose settings it can import, and whose clipboard save-and-restore
  design the Windows insertion follows.
- [Native Shell (nsh)](https://github.com/longbridge/nsh), the app framework.
- Google's `gemini-transcribe-1` model on the Gemini Developer API.
