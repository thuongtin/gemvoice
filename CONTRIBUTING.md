# Contributing to GemVoice

Thanks for your interest in GemVoice. This file is the contract for every
contribution: issues, pull requests, docs and reviews. Pull requests that do
not follow it are closed, with a pointer to the rule they missed, so please
read it before you start.

Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).
Security problems go through [SECURITY.md](SECURITY.md), never a public issue.

## 1. Before you write code

| Change | What to do first |
|---|---|
| Typo, docs fix, broken link | Open a pull request directly. |
| Bug fix with a clear cause | Open a pull request directly; describe how to reproduce the bug. |
| New feature, new setting, UI change, change in behaviour | Open a feature request issue and wait until the maintainer agrees and labels it `accepted`. |
| New dependency, new permission, new network endpoint | Same as a feature, and explain why nothing existing works. |
| Large refactor | Same as a feature. Refactors without an agreed issue are not merged. |

Comment on the issue to say you are working on it, so two people do not
build the same thing.

### Out of scope unless agreed first

GemVoice stays small, private and light on memory. These changes are declined
unless an issue has agreed to them beforehand:

- telemetry, analytics or crash reporting that leaves the machine;
- network calls other than the Gemini Developer API and the GitHub release
  update check;
- bundling or downloading a local speech model;
- a second speech-to-text provider;
- logging or storing anything listed in [Privacy rules](#4-privacy-and-security-rules).

## 2. Development setup

- A Mac with Apple silicon and macOS 14 or later, or a Windows x64 PC with
  the MSVC Rust toolchain for the Windows port. `scripts/verify.sh` packages
  the macOS app, so run it on a Mac; on Windows run the same `nsh` and
  `cargo` checks and `scripts\windows\build-installer.ps1`.
- [`nsh`](https://github.com/longbridge/nsh) 0.12.0 and a Rust toolchain
  (edition 2024) with `rustfmt` and `clippy`.
- A Gemini API key with access to `gemini-transcribe-1`, only for live checks.
  Export it as `GEMINI_API_KEY` in your shell; never write it into a file in
  the repository.

```sh
nsh run                                  # development run
GEMVOICE_DATA_DIR=$(mktemp -d) nsh run   # run with a throwaway profile
scripts/verify.sh                        # the gate every pull request must pass
```

Read [AGENTS.md](AGENTS.md) before touching the engine, the platform layer or
the UI: it records the architecture, the nsh limitations and the workarounds
that exist for a reason.

## 3. Engineering rules

These rules are checked in review and most of them by `scripts/verify.sh`.

1. **Verification:** `scripts/verify.sh` passes locally: `nsh check`,
   `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` for both
   crates, `nsh test`, `cargo test`, release build, package, and the em dash
   scan. Zero warnings.
2. **No suppressions:** no `@ts-ignore`, `eslint-disable`, `#[allow(...)]` or
   `#[ignore]`. Fix the cause instead.
3. **Tests:** every bug fix comes with a test that fails without the fix.
   Every new behaviour comes with tests. Pure modules (`wav`, `vocab`,
   `sounds_like`, `hotkey`, `state_machine`, `gemini/response`,
   `gemini/error`, `src/format.ts`, `src/hudLayout.ts`) keep their unit and
   `proptest` coverage. TSX tests stub `gemvoice-native` through
   `open(..., { modules })`.
4. **Code shape:** files stay under 1,000 lines, boundary types are explicit,
   no dead code, no commented-out code.
5. **Formatting:** Rust follows `ext/rustfmt.toml`. No Unicode em dash
   (U+2014) anywhere in the repository.
6. **Language:** code, identifiers, comments, log events, commit messages and
   docs are in English. The one exception is README.vi.md, the Vietnamese
   translation of README.md.
7. **UI:** follow the Quiet Graphite look described in AGENTS.md: dark
   graphite surfaces, hairline borders, one teal accent, the system font.
   Reuse the primitives in `src/ui.tsx` instead of adding one-off styles.
8. **Docs:** if you change behaviour, update README.md and AGENTS.md in the
   same pull request. Update README.vi.md too if you can; otherwise say so in
   the pull request and a maintainer will.

## 4. Privacy and security rules

Breaking one of these rules blocks a merge, whatever else the pull request
does.

- Never commit secrets: API keys, `.env` files, `*.secret`, `*.p8`, notary
  key ids, issuer ids, certificates or signing identities that are not
  already public.
- Never hardcode `GEMINI_API_KEY`. The key is read from the Keychain, then
  from the environment, and travels only in the `x-goog-api-key` header.
- Never print or log keys, transcript text, vocabulary terms, clipboard
  contents, error text from Gemini responses, panic payloads, or keys other
  than the hotkey.
- New diagnostics go through `debug_log::event` and record counts, sizes,
  timings and error codes only.
- Do not paste real transcripts, history files or personal recordings into
  issues, pull requests or test fixtures. Use synthetic audio and text.

## 5. Commits

- Follow [Conventional Commits](https://www.conventionalcommits.org/):
  `type(scope): summary`, imperative mood, lower case, no trailing period,
  72 characters at most. Types: `feat`, `fix`, `refactor`, `perf`, `test`,
  `docs`, `build`, `chore`. Scopes in use include `app`, `platform`, `hud`,
  `home`, `gemini`, `settings`, `vocabulary`, `file`, `login`, `ui`, `release`.
- One logical change per commit. The body explains why, not what.
- Sign off every commit to certify the
  [Developer Certificate of Origin](https://developercertificate.org/):
  `git commit -s` adds the `Signed-off-by:` line. Commits without it cannot
  be merged.

## 6. Pull requests

1. Fork the repository and branch from the latest `main`. Keep your branch
   rebased on `main`; do not merge `main` into it.
2. Keep one concern per pull request. Split unrelated fixes and refactors
   into separate pull requests.
3. Fill in the pull request template: the linked issue, what changed, why,
   how you tested it, and the `scripts/verify.sh` result.
4. UI changes include before and after screenshots.
5. Changes to the hotkey, paste, audio capture or permissions describe a
   manual test on a real Mac or Windows PC, for each platform the change
   touches, because those paths cannot be fully covered by automated tests.
6. AI-assisted contributions are welcome. You are still the author: you must
   have read, run and understood every line you submit.

### Review

- Two review bots comment on pull requests: the Codex connector reviews every
  push, and Devin reviews when a maintainer asks for it. Treat their findings
  like a human review: fix them or reply with a reason.
- A pull request is ready to merge when `scripts/verify.sh` passes, every
  review thread is resolved, and a maintainer has approved it.
- Only the maintainer merges. Pull requests are squash merged or rebased; the
  final commit message must still follow section 5.
- A pull request with no response from its author for 30 days may be closed.
  You can reopen it when you pick it up again.

## 7. Reporting bugs

Use the bug report template and include:

- GemVoice version (Settings > About) and your macOS or Windows version;
- your microphone, if the bug is about audio;
- exact steps, what you expected and what happened;
- the relevant lines from `logs/gemvoice-YYYY-MM-DD.jsonl` (Settings >
  Diagnostics shows the folder). The logs never contain transcripts or keys,
  but read them before you paste them anyway.

## 8. License of contributions

GemVoice is released under the [MIT License](LICENSE). By contributing you
agree that your contribution is licensed under the same terms, as certified
by your DCO sign-off.
