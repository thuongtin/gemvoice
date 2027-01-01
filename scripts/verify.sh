#!/bin/sh
# Full local verification: type check, lint, tests, release build and package.
# Live API and UI smoke tests are separate (see AGENTS.md).
set -eu
cd "$(dirname "$0")/.."

echo "== nsh check"
nsh check

for crate in ext/gemvoice-core ext/gemvoice-native; do
  echo "== cargo fmt + clippy ($crate)"
  (cd "$crate" && cargo fmt --check && cargo clippy --all-targets -- -D warnings)
done

echo "== nsh test"
nsh test

echo "== cargo test (ext/gemvoice-core)"
(cd ext/gemvoice-core && cargo test && cargo test -p tinyasr --lib context)

echo "== nsh build --release"
nsh build --release

echo "== nsh package --target macos"
nsh package --target macos

echo "== android (assembleDebug, unit tests, lint)"
ANDROID_JDK=${ANDROID_JDK:-/Library/Java/JavaVirtualMachines/temurin-17.jdk/Contents/Home}
if [ -d "$ANDROID_JDK" ]; then
  (cd android && JAVA_HOME="$ANDROID_JDK" ./gradlew --console=plain -q assembleDebug testDebugUnitTest lintDebug)
else
  echo "skipped: no JDK 17 at $ANDROID_JDK (set ANDROID_JDK)"
fi

echo "== em dash scan"
if git ls-files -z | xargs -0 grep -l "$(printf '\342\200\224')" 2>/dev/null; then
  echo "found U+2014 in the files above" >&2
  exit 1
fi
echo "verify: ok"
