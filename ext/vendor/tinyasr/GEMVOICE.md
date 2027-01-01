# Vendored TinyASR

- Source: https://github.com/dkaraush/tinyasr, commit `c2e03f26442ab2e4b9e14c3919a85eede2f86d84`.
- License: Apache-2.0, see `LICENSE`. Copyright stays with the upstream authors.
- Copied: `src/`, `include/`, `Cargo.toml`, `LICENSE`. The upstream README and model
  weights are not copied.

## Changes made by GemVoice

1. `src/context.rs`, `src/lib.rs`: `ContextGraph::from_phrases` takes up to 1000
   phrases (`MAX_CONTEXT_PHRASES`) instead of 64. Automatic extraction from raw
   text (`from_sources`) keeps its limit of 32. Tests for the new limit.
2. Punctuation only, no behavior change: the U+2014 character, which the GemVoice
   repository does not allow, is written as `-` in comments and `Cargo.toml` and as
   `\u{2014}` in character literals (`context.rs`, `model.rs`, `text.rs`, `tinypar.rs`).
3. `Cargo.toml`: the `readme` key is dropped and an empty `[workspace]` is added,
   because the manifest at the repository root is not a workspace.

4. `src/model.rs`: `LangInfo::code0`, read only by the C API, is compiled with the
   `c-api` feature only. Cargo shows warnings for a path dependency, and this one
   would otherwise appear in every build.

## Updating

Copy the new upstream files over these, apply the changes above again, and run
`cargo test -p tinyasr --lib context` in `ext/gemvoice-core`.
