# AGENTS.md - GemVoice

## Project Overview
- Native macOS voice dictation & transcription app built with `longbridge/nsh` (TSX UI + Rust `nshm` extension crates).
- Speech-to-text backend: Google `gemini-transcribe-1` (Gemini Developer API with `customVocabulary`, plus batch file transcription).
- Inspired by `anomalyco/hex` UX and workflows (global hotkey including F18, floating recording HUD, menu bar, history, vocabulary management, Hex vocabulary import, smart paste).

## Engineering Rules (Codebase-First / 7 Layers)
1. **Codebase Shape:** Keep files modular and under 1,000 lines; explicit boundary types; zero dead code; no `U+2014` em dashes anywhere.
2. **Static Analysis:** Must pass `nsh check` and `cargo clippy -- -D warnings` with zero warnings; no lint suppression (`@ts-ignore`, `eslint-disable`, `#[allow(warnings)]`).
3. **Testing:** Must pass `nsh test` (`cargo test` + TSX headless tests) plus `proptest` property-based tests for audio WAV encoding, vocabulary sanitization, API response parsing, and dictation state machine.
4. **Security:** Never hardcode `GEMINI_API_KEY` or log secrets/PII. Store API key in macOS Keychain with `GEMINI_API_KEY` env fallback.
5. **Verification:** Build macOS app via `nsh build` / `nsh package`, verify live `gemini-transcribe-1` integration using env key, and run any headed UI smoke tests inside `agent-desktop` sandbox VM `work` (`agent-desktop sandbox exec work -- ...`), never on host desktop.
6. **Git Hygiene:** Work strictly inside the assigned Orca worktree branch; never commit directly to the main checkout.
