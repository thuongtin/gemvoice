# GemVoice

[![Latest release](https://img.shields.io/github/v/release/thuongtin/gemvoice)](https://github.com/thuongtin/gemvoice/releases/latest)
![Platform](https://img.shields.io/badge/platform-macOS%2014%2B%20%C2%B7%20Apple%20silicon-lightgrey)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

Native macOS voice-to-text and audio transcription app built with
[Native Shell (nsh)](https://github.com/longbridge/nsh) and Google
`gemini-transcribe-1`, inspired by [Hex](https://github.com/anomalyco/hex).

Hold a global shortcut, speak, let go, and the transcript is pasted into the
focused app. Audio and video files can be transcribed too, either with your
custom vocabulary or with timestamps and speaker labels.

![Home](docs/screenshots/home.png)

- **Light on memory**: speech recognition runs on Google's side, so the app
  idles in the menu bar at about 41 to 45 MB of memory (measured on Apple
  silicon with the window closed). No local model is downloaded or loaded.
- **Fast enough to replace typing**: the text lands about 1 second after you
  let go of the key (median 1.0 s, 90% of recordings under 1.3 s in our runs).
- **Pay per use**: you bring your own Gemini API key. A sentence costs about
  $0.000245 on average (see [Pricing](#pricing)), so 1 USD covers roughly
  4,000 sentences.

## Contents

- [Features](#features)
- [Install](#install)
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

- **Voice to text**: global shortcut (any key combo, Option by default; F18
  works well for a Stream Deck button) in Hold or Toggle mode, Esc cancels.
  A modifier-only shortcut in Toggle mode fires on a clean tap, so Cmd+Tab,
  Cmd+Shift+Tab and other chords leave it alone; adding an extra modifier
  while it is held cancels instead. A floating pill HUD (Top, Bottom,
  Pointer or Off, as in Hex; Pointer keeps it just below the mouse pointer
  and follows it) opens on the display under the pointer. The hollow ring
  acknowledges the press while the mic starts. Speak when it turns red. The
  waveform and timer track recording; releasing before startup completes
  cancels without sending audio. The mic stays closed while idle unless you
  explicitly turn on the level meter.
- **Smart paste**: pastes with Cmd+V into the focused field (checked through
  Accessibility), restores the previous clipboard afterwards only when a text
  field had focus (otherwise the transcript stays on the clipboard), falls
  back to copy only, and offers "Paste last" from the app, menu bar and history.
- **Audio**: downmix that never cancels speech on multi-channel arrays
  (reSpeaker XVF3800) or opposite-polarity stereo mics (Yeti X), dBFS level
  meter, 16 kHz mono WAV, a silence gate so empty recordings are never sent,
  optional output ducking while recording (75%, 50%, 25% or mute), a 7 minute
  recording cap.
- **Vocabulary**: up to 1000 terms sent as `customVocabulary`, with enable,
  rename, search, and a read-only import from Hex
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
  "Check for Updates..." (menu bar and the About card at the bottom of Settings).
- **Settings**: API key in the Keychain (falls back to `GEMINI_API_KEY`),
  Test Connection, microphone picker and test, ducking, silence threshold,
  paste behaviour, launch at login, language hints, history size.
- **Menu bar item** with start/stop, cancel, paste last, quick navigation,
  launch at login and Quit GemVoice.
- **Stays in the menu bar**: Cmd+Q and closing the window hide it along with
  the Dock icon, and the hotkey keeps working; reopening the app brings the
  window back. Quit for real from the menu bar item.
- **Launch at login** (Settings > General or the menu bar item) starts
  GemVoice in the menu bar without opening the window.

The UI uses a quiet dark graphite theme: theme tokens in `nsh.json`, the
system font, hairline borders and a single teal accent shared with the
recording pill and the app icon.

## Install

Requirements: a Mac with Apple silicon and macOS 14 or later.

1. Download `GemVoice-<version>-macos-aarch64.tar.gz` from the
   [latest release](https://github.com/thuongtin/gemvoice/releases/latest).
   Releases are signed with a Developer ID and notarized by Apple.
2. Unpack it and move `GemVoice.app` to `/Applications`.
3. Open GemVoice and grant the permissions it asks for:
   - **Microphone**, to record;
   - **Accessibility**, to paste into the focused app;
   - **Input Monitoring**, to see the global shortcut.
4. Paste your Gemini API key in Settings and press **Test Connection**.

Later versions install themselves through "Check for Updates...". If you also
run Hex with the same shortcut, quit Hex or change one of the two shortcuts.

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

The key is stored in the macOS Keychain. The CLI also reads
`GEMINI_API_KEY` from the environment. The key is never printed or logged.

## Privacy

- Recorded audio and the files you transcribe are sent to the Gemini API
  and nowhere else. The terms of your Gemini API tier apply to that data.
- Silent recordings are refused locally and never sent.
- Settings, history and vocabulary stay on your Mac in
  `~/Library/Application Support/com.thuongtin.gemvoice`
  (`settings.json`, `history.json`, `vocabulary.json`). Set
  `GEMVOICE_DATA_DIR` to use another directory, for example in smoke tests.
- Diagnostics go to `logs/gemvoice-YYYY-MM-DD.jsonl` in the same directory
  (Settings > Diagnostics shows the folder and turns them off). They hold
  timings, audio levels, error codes, token counts and paste results; never
  the API key, transcript text, vocabulary or clipboard. Files rotate at 5 MB
  and are deleted after 7 days.
- The only other network call is the update check against this repository's
  GitHub releases.

## Build from source

Requirements:

- macOS 14 or later on Apple silicon.
- [`nsh`](https://github.com/longbridge/nsh) 0.9.0 and a Rust toolchain
  (edition 2024).
- A Gemini API key with access to `gemini-transcribe-1` for live checks.

```sh
nsh run                         # development run
GEMVOICE_DATA_DIR=$(mktemp -d) nsh run  # run with a throwaway profile
nsh build --release             # .nsh/out
nsh package --target macos      # .nsh/out/GemVoice.app (ad hoc signed)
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

### Layout

```
App.tsx, src/*.tsx      TSX UI: sidebar screens, menu bar, HUD
src/format.ts, state.ts Pure helpers and shared signals
ext/gemvoice-core       Rust library + `gemvoice` CLI (no UI dependency)
  gemini/               request, response, client (inline + Files API), cost, errors
  platform/             mic capture, key tap, paste, permissions, ducking, login item
  engine/               dictation engine (state machine runner, file jobs)
  wav, vocab, sounds_like, hotkey, state_machine, storage, settings, history, keychain, hex_import
ext/gemvoice-native     nshm module exposing the engine to TSX as `GemVoice`
scripts/                verify.sh, release-macos.sh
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
```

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

## Known limitations

- Apple silicon builds only; there is no Intel or Windows release.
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
  follows and whose settings it can import.
- [Native Shell (nsh)](https://github.com/longbridge/nsh), the app framework.
- Google's `gemini-transcribe-1` model on the Gemini Developer API.
