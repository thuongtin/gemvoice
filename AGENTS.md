# AGENTS.md - GemVoice

## Project Overview
- Native macOS voice dictation and file transcription app built with `longbridge/nsh` 0.9.0 (TSX UI at the root, Rust `nshm` extension in `ext/`).
- Speech-to-text backend: Google `gemini-transcribe-1` on the Gemini Developer API (`customVocabulary` for dictation, timestamps and diarization for files).
- UX follows `anomalyco/hex`: global shortcut including F18, Hold/Toggle, floating HUD, menu bar item, history, vocabulary, Hex import, smart paste.

## Architecture
- `ext/gemvoice-core` (library + `gemvoice` CLI, no UI dependency):
  - `gemini/`: request builder, response and error parsing, client (inline below 14 MB, resumable Files API above (a failed upload retries in a new session with the whole file), 3 attempts with backoff, 60 s / 30 min timeouts, cancellation), pricing.
  - `platform/`: cpal (CoreAudio) mic capture on a dedicated thread with a non-blocking callback, listen-only `CGEventTap`, AX check + `NSPasteboard` + Cmd+V paste with clipboard restore only when `platform/focus.rs` sees an editable focused element, permission probes, AppleScript output ducking, `SMAppService` login item.
  - `engine/`: the dictation engine. `runner.rs` drives `state_machine.rs` (fail-closed: events that do not apply are refused, faults land in `error` and never back in recording, stale session results are dropped), `files.rs` runs file jobs on a worker thread.
  - Pure modules with property tests: `wav` (downmix, resample, dBFS, silence gate, WAV codec), `vocab` (sanitize, 1000 cap, merge, `sounds_like` spellings per entry, at most 16), `sounds_like` (post-transcription replacement of misheard spellings: longest match, word boundaries, case-insensitive, every term protects itself, capitalized at a sentence start; applied to dictation and file transcripts in both modes), `state_machine`, `gemini/response`, `gemini/error`, `hotkey` (a modifier-only shortcut fires only on exactly its modifiers; any extra modifier or key spoils it until all are released, and cancels a held one). `Corrections::apply_tokens` maps corrections onto timed words, merging the words a correction spans. `Vocabulary::corrections_with` protects explicit CLI `--term`s and `enable_terms` switches on Hex terms named by `--hex-vocab`. History entries carry `truncated`.
  - `debug_log` writes diagnostics as JSONL to `<data dir>/logs/gemvoice-YYYY-MM-DD.jsonl` (UTC), rolls a day over to `.old.jsonl` past 5 MB, deletes files older than 7 days, records where panics happen (location and thread, not the payload), runs every line through `redact_secrets` and writes the home folder as `~`. `engine/diag.rs` logs startup facts. Events: `app.start`, `hotkey.*`, `dictation.*` (start, stop with levels and gate verdict, request, result, `sounds_like` replacement count, fault, cancel, stale results), `audio.*`, `keytap.*`, `paste.deliver` (outcome, Accessibility, focus kind, frontmost bundle id, clipboard restore), `gemini.http`/`gemini.retry`/`gemini.parsed`, `file.*`, `settings.changed`. Logged: sizes, word and character counts, timings, dBFS, tokens, error codes. Never logged: keys, error text from Gemini responses, panic payloads, transcript text, vocabulary terms, clipboard contents, keys other than the hotkey. Settings switch: `debug_logging` (default on).
  - `storage` writes JSON atomically under `~/Library/Application Support/com.thuongtin.gemvoice` or `GEMVOICE_DATA_DIR`; vocabulary edits from the app and the CLI are transactions (`update_vocabulary`: lock `vocabulary.lock`, reload, apply, save), so neither overwrites the other. `keychain` reads the key from the Keychain, then `GEMINI_API_KEY`. `hex_import` only reads `~/Library/Application Support/hex/settings.json`.
- `ext/gemvoice-native`: the `GemVoice` nshm module (`lib.rs`) and its boundary types (`types.rs`). It owns one engine per process and pumps a status signal to TSX every 50 ms.
- TSX: `App.tsx` (main window, tray menu, sidebar), `src/state.ts` (signals over the native status), `src/format.ts` (pure helpers), one file per screen (`Home`, `History`, `Vocabulary`, `TranscribeFile`, `Settings`), `src/widgets.tsx`, `src/ui.tsx` (styled primitives), `src/icons.ts` (SVG icon table). HUD: `src/Hud.tsx` (overlay window, visibility, placement, rolling level history), `src/HudPill.tsx` (props-only pill: recording dot, waveform, timer, processing spinner and shimmer, error), `src/hudLayout.ts` (pure, tested: pointer flip, display pick, origin, bar heights).

## Engineering Rules
1. **Codebase shape:** files under 1,000 lines, explicit boundary types, no dead code, no `U+2014` em dash anywhere.
2. **Static analysis:** `nsh check` and `cargo clippy --all-targets -- -D warnings` for both crates, zero warnings, no suppression (`@ts-ignore`, `eslint-disable`, `#[allow(...)]`, `#[ignore]`). Rust is formatted with `ext/rustfmt.toml`.
3. **Testing:** `nsh test` (TSX headless tests plus the native crate) and `cargo test` in `ext/gemvoice-core` (unit + `proptest`). TSX tests stub `gemvoice-native` through `open(..., { modules })`.
4. **Security:** never hardcode `GEMINI_API_KEY`, never log or print keys, transcripts in logs, or other PII. New diagnostics go through `debug_log::event` with counts and codes only. The key travels only in the `x-goog-api-key` header.
5. **Verification:** `scripts/verify.sh` runs check, clippy, tests, release build and package. Live API checks use the env key through the CLI. Headed UI smoke tests run only inside the `agent-desktop` sandbox VM `work` (`agent-desktop sandbox exec work -- ...`), never on the host desktop.
6. **Git:** work only inside the assigned Orca worktree branch; small commits; never commit `.env` files or secrets.

## gemini-transcribe-1 facts (verified live)
- About 25 audio tokens per second. $1.25 / 1M audio input tokens, $7.50 / 1M output tokens.
- Vocabulary is silently ignored when diarization or timestamps are requested, so the app exposes two modes: *Vocabulary* and *Timestamps & Diarization*.
- `video/*` input returns an empty transcript: the audio track is extracted with `/usr/bin/afconvert` (mono AAC) first.
- Silent WAV input is refused locally (`no_speech`) so it is never billed.
- Mixed Vietnamese-English TTS samples with the 114-term Hex vocabulary: about 6% WER, about 1 s latency for 5 s clips.

## nsh limitations and workarounds
- `GlobalShortcut` reports only the press, not the release, so Hold mode and F18 use a listen-only `CGEventTap` in `platform/key_tap.rs` (needs Input Monitoring). The paste's own Cmd+V carries `SYNTHETIC_EVENT_MARK` in `EVENT_SOURCE_USER_DATA` and the tap skips it, so an automatic paste never spoils a modifier-only shortcut.
- Dropping a `Spawned` handle cancels its task. The status pump is kept alive in a `thread_local` in `gemvoice-native/src/lib.rs`.
- Native calls run on the UI thread. Recording, uploads and file jobs live on engine threads; TSX only sees a status signal and `version` counter that triggers list and prefs reloads.
- The overlay window kind is click-through and never takes focus, so the HUD is display only. Cancel with Esc, the menu bar item or the main window.
- nsh has no pointer API, so `GemVoice.pointerLocation()` reads `NSEvent.mouseLocation` (Cocoa coordinates, y up from the primary display's bottom) and `hudLayout.flipPointer` converts it to top-left coordinates. The HUD opens centered on the display under the pointer, 24 pt below the menu bar or above the Dock (`hud_position`: `top`, `bottom`, `pointer`, `hidden`, like Hex's `indicator_position`; older `show_hud: false` files load as `hidden`). `defaultPosition` is applied each time the window opens. `pointer` is Hex's Labs `indicator_follows_mouse`: `hudLayout.pointerOrigin` centers the window 12 pt under the pointer's tip (above it when there is no room below, clamped to the visible area), and while the pill shows a 33 ms timer moves it with `WindowRef.setBounds`. Hex's macOS notch island is not reproduced: `top` sits under the menu bar.
- `HudPill` has no native calls, so a throwaway nsh app can render it with synthetic levels for screenshots in the `work` VM. The pill is kept compact: 36 pt tall, 20 two-point bars up to 18 pt, 12 pt text, about 165 pt wide while recording; the 320x56 window leaves room for its shadow and the widest error notice. Home's microphone panel draws the same `wave` signal as 64 three-point bars spread across its width (`PANEL_BARS`, `panelBarHeight`, same noise floor as the pill); the pill takes the newest 20, and the strip goes flat when nothing is listening.
- `nsh/base` components are unstyled; all styling lives in `src/ui.tsx`. `Scroll` takes `contentClass`; `Text` has no `selectable` prop (use the `select-text` class).
- Look ("Quiet Graphite", dark only, mockup `docs/design/concepts/7-quiet-graphite.png`): neutral graphite surfaces, hairline borders, 8 to 12 pt corners, no gradients or glow, and one teal accent (`gem`, #3CC8B4) kept to the primary button, the selected nav item, the waveform and status dots. Color tokens live in `nsh.json` under `theme.cssVars.theme` (`ground`, `rail`, `panel`, `ink`, `ink-2`, `gem`, `rec`, `hud`, ...) and become classes like `bg-panel` or `text-ink-2`; `"appearance": "dark"` pins the window chrome. All text uses the system font (SF Pro). Icons are SVGs with baked-in colors in `src/icons/`, listed in `src/icons.ts` and drawn with `Icon`. Reuse the `ui.tsx` primitives (`Card`, `Btn`, `Badge`, `Keycap`, `Segmented`, `Field`, `Meter`, `Stat`) instead of new one-off styles.
- Component bodies run once (Solid-style). A value derived from props or signals must be a function (`const tone = () => ...`), and a conditional must sit inside JSX children (`<>{cond ? A : B}</>`), never as a bare `return cond ? A : B` or a plain `const`: those freeze at the first render (seen as a stale amber status dot).
- The main window hides the system title bar (`titleBar={{ style: "hidden", height: 44 }}`), so the sidebar and a 40 pt strip above the content carry `desktop={{ windowDrag: true }}`; the sidebar's `pt-14` keeps the traffic lights clear.
- `Field` grows with `flex-1`; inside a column it stretches vertically, so always wrap it in a `flex-row`. `style.transitionProperty: "height"` is not supported (warning only).
- Launch at login uses `SMAppService.mainAppService`, which only works from the packaged `.app`; under `nsh run` the toggle reports the error.
- `nsh package` here signs ad hoc. macOS ties TCC permissions to the signature, so a re-signed or rebuilt bundle may need Microphone, Accessibility and Input Monitoring granted again. Distribution needs a Developer ID signature and notarization.
- The capability manifest allows two windows (`normal` main window, `overlay` HUD).
- Accessibility automation: nsh `Input` ignores an AX `setValue` (the field shows the text but `onChange` never fires, so dependent buttons stay disabled), and the `Scroll` container exposes no AX scroll action, so headless agents can only reach controls that are on screen. Buttons, segmented controls and nav items work through AX press. Both were seen in the `work` VM smoke test.
- Recording is capped at 7 minutes (`MAX_RECORDING_SECS`) to stay well within the inline request limit.

## UI smoke test (VM `work`)
- Stage the packaged app in the VM share folder, install it to `~/Applications` in the guest with a `.command` script opened by Terminal, register it with `lsregister`, and start it with `open --env GEMVOICE_DATA_DIR=/tmp/gemvoice-smoke`. The guest cannot write to the share folder, so read results from the Terminal window. Remove the app, data and share folder afterwards.
- `nsh build --release` only rebuilds the JS bundle; run `nsh package --target macos` (or `scripts/verify.sh`) before copying `.nsh/out/GemVoice.app`, or the VM runs the previous bundle. `agent-desktop launch Terminal --arg <file>` reaches a running Terminal only for files the guest already sees; a script just written to the share folder can be refused ("arguments can only reach a new process"), so stage scripts before Terminal starts, or close the app with `close-app GemVoice`.
- Screenshots from the last run: `docs/screenshots/home.png`, `docs/screenshots/settings.png`.

## Release (host)
- `scripts/release-macos.sh [--install]` packages with `nsh package --sign "Developer ID Application: Thuong Tin Ho (R2SL983X2A)"` (hardened runtime, timestamp, `audio-input` entitlement), notarizes with the `crossdesk-notary` keychain profile, staples, checks `spctl`, and with `--install` replaces `/Applications/GemVoice.app`. Override with `GEMVOICE_SIGN_IDENTITY` / `GEMVOICE_NOTARY_PROFILE`.
- Self update: `nsh.json` `updater` points at GitHub releases of `thuongtin/gemvoice` with the public key; `src/updates.ts` checks quietly at launch and on "Check for Updates...". `--publish` builds the update archive, writes `latest.json` + `latest.json.sig` with `nsh update-manifest --key ~/.config/gemvoice-release/update.secret` (never commit `*.secret`), and uploads them to the `v<version>` release. Bump `version` and `build` in `nsh.json` before every release.
- Brand mark: a cut-gem outline holding a sound wave, teal on graphite. `assets/brand/icon.svg` is the source of `assets/AppIcon.png` (1024, Big Sur grid: 824 px body, transparent margin; regenerate with `rsvg-convert -w 1024 -h 1024 assets/brand/icon.svg -o assets/AppIcon.png`). The sidebar logo (`src/icons/logo.svg`) and the menu bar template icon (`src/tray.svg`, black only) draw the same mark.
- A Developer ID signature keeps the TCC grants (Microphone, Accessibility, Input Monitoring) across updates, unlike ad hoc builds.
- Hex also defaults to F18: quit Hex (or change one hotkey) before dictating with GemVoice.

## Pull request review
- Two bots review PRs here. The Codex connector (`chatgpt-codex-connector[bot]`) reviews every push by itself within about 5 to 10 minutes and opens P1/P2 inline threads. Devin (`devin-ai-integration[bot]`) reviews only after a top-level `/devin review` comment and signals clean with a thumbs-up on that comment.
- A PR is clean only when both bots have answered the current head and no review thread is unresolved. A Devin thumbs-up on an older trigger says nothing about Codex threads opened by a later push.

## Commands
```sh
scripts/verify.sh                                   # full local verification
nsh run                                             # development run
GEMVOICE_DATA_DIR=$(mktemp -d) nsh run              # run with a throwaway profile
cd ext/gemvoice-core && cargo run --release --bin gemvoice -- transcribe <file> [--vocab | --diarize] [--json] [--hex-vocab]
```
