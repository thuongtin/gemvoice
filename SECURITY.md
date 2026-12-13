# Security Policy

## Supported versions

Only the [latest release](https://github.com/thuongtin/gemvoice/releases/latest)
receives security fixes. Update through "Check for Updates..." before you
report a problem.

## Reporting a vulnerability

Do not open a public issue, pull request or discussion for a vulnerability.

Report it privately through GitHub:
[Report a vulnerability](https://github.com/thuongtin/gemvoice/security/advisories/new).

Include:

- the GemVoice version and your macOS or Windows version;
- what an attacker can do, and what they need first (local access, a
  malicious file, a network position);
- steps or a proof of concept that reproduces it.

Never include a working API key, real transcripts or personal recordings in
a report. Use synthetic data.

The maintainer will acknowledge the report, agree a fix and disclosure date
with you, and credit you in the release notes unless you prefer otherwise.

## In scope

- leaking the Gemini API key, transcripts, vocabulary or clipboard contents
  (to logs, files, other processes or the network);
- bypassing the signature check of self updates;
- pasting into or reading from an app the user did not target;
- anything that lets another process abuse GemVoice's Microphone,
  Accessibility or Input Monitoring permissions on macOS, or its keyboard
  hooks and microphone access on Windows.

## Out of scope

- vulnerabilities in the Gemini API, macOS, Windows or nsh themselves (report
  them to Google, Apple, Microsoft or the nsh project);
- attacks that already require full control of the user's account;
- builds you signed or modified yourself.
