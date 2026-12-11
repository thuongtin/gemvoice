#!/bin/sh
# Builds GemVoice.app signed with Developer ID (hardened runtime), notarizes
# and staples it, then optionally installs it into /Applications.
#
#   scripts/release-macos.sh            # sign + notarize + staple
#   scripts/release-macos.sh --install  # ... and copy to /Applications
#   scripts/release-macos.sh --publish  # ... and publish the update on GitHub
#
# GEMVOICE_SIGN_IDENTITY overrides the signing identity and
# GEMVOICE_NOTARY_PROFILE the `notarytool` keychain profile. Credentials stay
# in the keychain; nothing secret is passed on the command line.
#
# --publish archives the stapled app as GemVoice-<version>-macos-<arch>.tar.gz
# (the layout `nsh package` uses for its own, unstapled, update archive),
# signs a `latest.json` for it with the update key (GEMVOICE_UPDATE_KEY,
# default ~/.config/gemvoice-release/update.secret, never committed) and
# uploads all three to the GitHub release v<version>, whose notes come from
# docs/releases/v<version>.md. Bump `version` and `build` in nsh.json first.
set -eu

cd "$(dirname "$0")/.."

IDENTITY="${GEMVOICE_SIGN_IDENTITY:-Developer ID Application: Thuong Tin Ho (R2SL983X2A)}"
PROFILE="${GEMVOICE_NOTARY_PROFILE:-crossdesk-notary}"
APP=".nsh/out/GemVoice.app"
REPO="thuongtin/gemvoice"
INSTALL=0
PUBLISH=0
for arg in "$@"; do
  case "$arg" in
    --install) INSTALL=1 ;;
    --publish) PUBLISH=1 ;;
    *)
      echo "usage: scripts/release-macos.sh [--install] [--publish]" >&2
      exit 2
      ;;
  esac
done

VERSION="$(plutil -extract version raw -o - nsh.json)"
TAG="v$VERSION"
NOTES="docs/releases/$TAG.md"
KEY="${GEMVOICE_UPDATE_KEY:-$HOME/.config/gemvoice-release/update.secret}"
if [ "$PUBLISH" = 1 ]; then
  # Check everything a publish needs before spending a notarization on it.
  [ -f "$NOTES" ] || { echo "release: write $NOTES first" >&2; exit 1; }
  [ -f "$KEY" ] || { echo "release: update key $KEY is missing" >&2; exit 1; }
  [ -z "$(git status --porcelain)" ] || { echo "release: commit your changes first" >&2; exit 1; }
  # A branch of $REPO itself must contain HEAD: the commit API also resolves
  # commits that only exist in a fork, so fetch the branches and ask git.
  CHECK=refs/release-check
  git fetch --quiet --no-tags "https://github.com/$REPO.git" "+refs/heads/*:$CHECK/*"
  ON_BRANCH="$(git for-each-ref --contains HEAD --format='%(refname)' "$CHECK/")"
  git for-each-ref --format='delete %(refname)' "$CHECK/" | git update-ref --stdin
  [ -n "$ON_BRANCH" ] || {
    echo "release: push HEAD to a branch of $REPO first" >&2
    exit 1
  }
  if gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
    echo "release: $TAG already exists, bump the version in nsh.json" >&2
    exit 1
  fi
fi

# Keep the build machine's home folder out of the panic paths in the binary.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build"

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
if [ "$PUBLISH" = 1 ]; then
  echo "== publish $TAG"
  DIST="$WORK/dist"
  mkdir -p "$DIST"
  # Name the archive after the slices the executable really has, not the
  # shell's architecture (a Rosetta shell reports x86_64 for an arm64 build).
  EXE="$APP/Contents/MacOS/$(plutil -extract CFBundleExecutable raw -o - "$APP/Contents/Info.plist")"
  TARBALL="$WORK/app.tar.gz"
  COPYFILE_DISABLE=1 tar -czf "$TARBALL" --uid 0 --gid 0 --uname root --gname wheel \
    -C "$(dirname "$APP")" "$(basename "$APP")"
  set --
  for SLICE in $(lipo -archs "$EXE"); do
    case "$SLICE" in
      arm64) ARCH=aarch64 ;;
      x86_64) ARCH=x86_64 ;;
      *) continue ;;
    esac
    cp "$TARBALL" "$DIST/GemVoice-$VERSION-macos-$ARCH.tar.gz"
    set -- "$@" "$DIST/GemVoice-$VERSION-macos-$ARCH.tar.gz"
  done
  [ "$#" -gt 0 ] || { echo "release: no arm64 or x86_64 slice in $EXE" >&2; exit 1; }
  nsh update-manifest "$@" --key "$KEY" --notes "$NOTES" \
    --base-url "https://github.com/$REPO/releases/download/$TAG" -o "$DIST"
  echo "platforms: $(plutil -extract platforms json -o - "$DIST/latest.json")"
  gh release create "$TAG" --repo "$REPO" --target "$(git rev-parse HEAD)" \
    --title "GemVoice $VERSION" --notes-file "$NOTES" \
    "$@" "$DIST/latest.json" "$DIST/latest.json.sig"
fi
echo "release: ok"
