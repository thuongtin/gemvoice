# GemVoice

Native macOS voice dictation and audio transcription app built with
[Native Shell (nsh)](https://github.com/longbridge/nsh) and Google
`gemini-transcribe-1`, inspired by [Hex](https://github.com/anomalyco/hex).

Hold (or toggle) a global shortcut, speak, and the transcript is pasted into
the focused app. Audio and video files can be transcribed too, either with your
custom vocabulary or with timestamps and speaker labels.

![Home](docs/screenshots/home.png)

The UI uses a quiet dark graphite theme: theme tokens in `nsh.json`, the system
font, hairline borders and a single teal accent shared with the recording pill
and the app icon.

## Features

- **Dictation**: global shortcut (any key combo, Option by default; F18 works well for a Stream Deck button) in Hold or
  Toggle mode, Esc cancels. A modifier-only shortcut in Toggle mode fires
  on a clean tap, so Cmd+Tab, Cmd+Shift+Tab and other chords leave it
  alone; adding an extra modifier while it is held cancels instead. A floating pill HUD (Top, Bottom, Pointer or
  Off, as in Hex; Pointer keeps it just below the mouse pointer and follows
  it) opens on the display under the pointer. The hollow ring acknowledges
  the press while the mic starts. Speak when it turns red. The waveform
  and timer track recording; releasing before startup completes cancels
  without sending audio. The mic stays closed while idle unless you
  explicitly turn on the level meter.
- **Smart paste**: pastes with Cmd+V into the focused field (checked through
  Accessibility), restores the previous clipboard afterwards only when a text
  field had focus (otherwise the transcript stays on the clipboard), falls
  back to copy only, and offers "Paste last" from the app, menu bar and history.
- **Audio**: downmix that never cancels speech on multi-channel arrays
  (reSpeaker XVF3800) or opposite-polarity stereo mics (Yeti X), dBFS level
  meter, 16 kHz mono WAV, a silence gate so empty recordings are never sent,
  optional output ducking while recording, a 7 minute recording cap.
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
- **Menu bar item** with start/stop, cancel, paste last, quick navigation, launch at login
  and Quit GemVoice.
- **Stays in the menu bar:** Cmd+Q and closing the window hide it along with the Dock icon,
  and the hotkey keeps working; reopening the app brings the window back. Quit for real from
  the menu bar item.
- **Launch at login** (Settings > General or the menu bar item) starts GemVoice in the menu
  bar without opening the window.

## Requirements

- macOS 14 or later (the bundle's `LSMinimumSystemVersion`).
- `nsh` 0.9.0 and a Rust toolchain (edition 2024).
- A Gemini API key with access to `gemini-transcribe-1`.
- Permissions: Microphone, Accessibility (paste), Input Monitoring (shortcut).

## Layout

```
App.tsx, src/*.tsx      TSX UI: sidebar screens, menu bar, HUD
src/format.ts, state.ts Pure helpers and shared signals
ext/gemvoice-core       Rust library + `gemvoice` CLI (no UI dependency)
  gemini/               request, response, client (inline + Files API), cost, errors
  platform/             mic capture, key tap, paste, permissions, ducking, login item
  engine/               dictation engine (state machine runner, file jobs)
  wav, vocab, sounds_like, hotkey, state_machine, storage, settings, history, keychain, hex_import
ext/gemvoice-native     nshm module exposing the engine to TSX as `GemVoice`
```

## Build and run

```sh
nsh run                         # development run
nsh build --release             # .nsh/out
nsh package --target macos      # .nsh/out/GemVoice.app (ad hoc signed)
scripts/verify.sh               # check, clippy, tests, build, package
scripts/release-macos.sh --install  # Developer ID sign, notarize, staple, install
scripts/release-macos.sh --publish  # ... and publish a signed update on GitHub
```

Data lives in `~/Library/Application Support/com.thuongtin.gemvoice`
(`settings.json`, `history.json`, `vocabulary.json`). Set `GEMVOICE_DATA_DIR`
to use another directory, for example in smoke tests.

Diagnostics go to `logs/gemvoice-YYYY-MM-DD.jsonl` in the same directory
(Settings > Diagnostics shows the folder and turns them off). They hold
timings, audio levels, error codes, token counts and paste results; never the
API key, transcript text, vocabulary or clipboard. Files rotate at 5 MB and
are deleted after 7 days.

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

The key is read from the Keychain first, then from `GEMINI_API_KEY`. It is
never printed or logged.

## Pricing

`gemini-transcribe-1` costs $1.25 per 1M audio input tokens (about 25 tokens
per second of audio) and $7.50 per 1M output tokens. A 5 second dictation
costs roughly $0.0003. Every history entry records its tokens and cost.

## Known limitations

See [AGENTS.md](AGENTS.md#nsh-limitations-and-workarounds) for the nsh
specific limitations and the workarounds used.
