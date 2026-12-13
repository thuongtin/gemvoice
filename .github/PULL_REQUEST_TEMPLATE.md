<!-- Read CONTRIBUTING.md first. Pull requests that skip it are closed. -->

## Linked issue

Closes #

<!-- Required for features, behaviour changes, new dependencies and refactors. -->

## What and why

## How it was tested

<!-- Automated tests added or changed. Manual steps on a real Mac or Windows
PC, for each platform touched, for hotkey, paste, audio or permission
changes. -->

## Screenshots

<!-- Before and after, for any UI change. -->

## Checklist

- [ ] `scripts/verify.sh` passes locally with zero warnings (on Windows, the same `nsh` and `cargo` checks)
- [ ] Tests cover the change (a bug fix has a test that fails without it)
- [ ] No lint suppressions, no dead code, files under 1,000 lines
- [ ] No secrets, and nothing new logs keys, transcripts, vocabulary or clipboard contents
- [ ] README.md and AGENTS.md are updated if behaviour changed (README.vi.md too, or noted above)
- [ ] Commits follow Conventional Commits and are signed off (`git commit -s`)
