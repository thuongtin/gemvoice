#!/bin/sh
# Builds GemVoice.app signed with Developer ID (hardened runtime), notarizes
# and staples it, then optionally installs it into /Applications.
#
#   scripts/release-macos.sh            # sign + notarize + staple
#   scripts/release-macos.sh --install  # ... and copy to /Applications
#
# GEMVOICE_SIGN_IDENTITY overrides the signing identity and
# GEMVOICE_NOTARY_PROFILE the `notarytool` keychain profile. Credentials stay
# in the keychain; nothing secret is passed on the command line.
set -eu

cd "$(dirname "$0")/.."

IDENTITY="${GEMVOICE_SIGN_IDENTITY:-Developer ID Application: Thuong Tin Ho (R2SL983X2A)}"
PROFILE="${GEMVOICE_NOTARY_PROFILE:-crossdesk-notary}"
APP=".nsh/out/GemVoice.app"
INSTALL=0
[ "${1:-}" = "--install" ] && INSTALL=1

echo "== package and sign"
nsh package --target macos --sign "$IDENTITY"
codesign --verify --deep --strict "$APP"
codesign -dvv "$APP" 2>&1 | grep -q "flags=.*runtime" || {
  echo "release: hardened runtime missing" >&2
  exit 1
}

echo "== notarize"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
ditto -c -k --keepParent "$APP" "$WORK/GemVoice.zip"
xcrun notarytool submit "$WORK/GemVoice.zip" --keychain-profile "$PROFILE" --wait | tee "$WORK/notary.txt"
grep -q "status: Accepted" "$WORK/notary.txt" || {
  echo "release: notarization was not accepted (see: xcrun notarytool log <id> --keychain-profile $PROFILE)" >&2
  exit 1
}
xcrun stapler staple "$APP"
spctl --assess --type execute --verbose=2 "$APP"

if [ "$INSTALL" = 1 ]; then
  echo "== install"
  osascript -e 'if application id "com.thuongtin.gemvoice" is running then tell application id "com.thuongtin.gemvoice" to quit' >/dev/null 2>&1 || true
  rm -rf /Applications/GemVoice.app
  ditto "$APP" /Applications/GemVoice.app
  echo "installed /Applications/GemVoice.app"
fi
echo "release: ok"
