#!/bin/sh
# Fails unless a signed GemVoice.app carries what macOS needs for the
# microphone, plus every `macos.infoPlist` key and `macos.entitlements` entry
# that nsh.json declares. Signing and notarization succeed without them.
#
#   scripts/check-macos-bundle.sh <GemVoice.app>
set -eu

[ "$#" = 1 ] || { echo "usage: scripts/check-macos-bundle.sh <app>" >&2; exit 2; }
APP="$1"
CONFIG="$(dirname "$0")/../nsh.json"
PLIST="$APP/Contents/Info.plist"
[ -f "$PLIST" ] || { echo "check-bundle: no $PLIST" >&2; exit 1; }

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
SIGNED="$WORK/entitlements.plist"
codesign -d --entitlements - --xml "$APP" >"$SIGNED" 2>/dev/null || : >"$SIGNED"

FAILED=0
fail() {
  echo "check-bundle: $1" >&2
  FAILED=1
}
# plutil reads dots in a key path as separators.
escape() {
  printf '%s' "$1" | sed 's/\./\\./g'
}
value() {
  plutil -extract "$2" raw -o - "$1" 2>/dev/null
}

[ -n "$(value "$PLIST" NSMicrophoneUsageDescription || :)" ] ||
  fail "Info.plist has no NSMicrophoneUsageDescription"
[ "$(value "$SIGNED" "$(escape com.apple.security.device.audio-input)" || :)" = true ] ||
  fail "the signature has no com.apple.security.device.audio-input entitlement"

# compare <nsh.json table> <file of the app> <what it is called>
compare() {
  keys="$(value "$CONFIG" "$1")" || { fail "nsh.json has no $1"; return 0; }
  for key in $keys; do
    want="$(plutil -extract "$1.$(escape "$key")" xml1 -o - "$CONFIG")"
    got="$(plutil -extract "$(escape "$key")" xml1 -o - "$2" 2>/dev/null)" || got=
    [ "$want" = "$got" ] || fail "$3 $key is missing or differs from nsh.json $1"
  done
}
compare macos.infoPlist "$PLIST" "Info.plist key"
compare macos.entitlements "$SIGNED" "entitlement"

[ "$FAILED" = 0 ] || exit 1
echo "check-bundle: microphone declaration and nsh.json entries present"
