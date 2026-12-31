#!/bin/sh
# Builds GemVoice.app signed with Developer ID (hardened runtime), notarizes
# and staples it, then optionally installs it into /Applications.
#
#   scripts/release-macos.sh            # sign + notarize + staple
#   scripts/release-macos.sh --install  # ... and copy to /Applications
#   scripts/release-macos.sh --publish  # ... and publish the update on GitHub
#
# GEMVOICE_SIGN_IDENTITY overrides the signing identity. Notarization uses an
# App Store Connect API key when GEMVOICE_NOTARY_KEY (path to the .p8) and
# GEMVOICE_NOTARY_ISSUER are set, in the environment or in
# ~/.config/gemvoice-release/notary.env (never committed); the key id comes
# from GEMVOICE_NOTARY_KEY_ID or the AuthKey_<id>.p8 file name. Otherwise it
# uses the `notarytool` keychain profile GEMVOICE_NOTARY_PROFILE (default
# crossdesk-notary). The key is passed by path only; nothing secret is printed.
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
NOTARY_ENV="$HOME/.config/gemvoice-release/notary.env"
# NAME=value lines of notary.env, read as data (the file is never run).
notary_conf() {
  [ -f "$NOTARY_ENV" ] || return 0
  sed -n "s/^$1=//p" "$NOTARY_ENV" | tail -n 1
}
# The key path and its id come from the same place: an id from notary.env
# never pairs with a key path from the environment.
if [ -n "${GEMVOICE_NOTARY_KEY:-}" ]; then
  NOTARY_KEY="$GEMVOICE_NOTARY_KEY"
  NOTARY_KEY_ID="${GEMVOICE_NOTARY_KEY_ID:-}"
else
  NOTARY_KEY="$(notary_conf GEMVOICE_NOTARY_KEY)"
  NOTARY_KEY_ID="$(notary_conf GEMVOICE_NOTARY_KEY_ID)"
fi
NOTARY_ISSUER="${GEMVOICE_NOTARY_ISSUER:-$(notary_conf GEMVOICE_NOTARY_ISSUER)}"
if [ -n "$NOTARY_KEY" ] && [ -z "$NOTARY_KEY_ID" ]; then
  NOTARY_KEY_ID="$(basename "$NOTARY_KEY" .p8 | sed -n 's/^AuthKey_//p')"
fi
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

# Runs notarytool with the API key when one is configured, else the profile.
notary() {
  if [ -n "$NOTARY_KEY" ]; then
    xcrun notarytool "$@" --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER"
  else
    xcrun notarytool "$@" --keychain-profile "$PROFILE"
  fi
}
if [ -n "$NOTARY_KEY" ]; then
  [ -r "$NOTARY_KEY" ] || { echo "release: notary key $NOTARY_KEY is not readable" >&2; exit 1; }
  [ -n "$NOTARY_KEY_ID" ] && [ -n "$NOTARY_ISSUER" ] || {
    echo "release: GEMVOICE_NOTARY_KEY needs GEMVOICE_NOTARY_ISSUER, and GEMVOICE_NOTARY_KEY_ID unless the file is AuthKey_<id>.p8" >&2
    exit 1
  }
  echo "release: notarizing with API key $NOTARY_KEY_ID"
else
  echo "release: notarizing with keychain profile $PROFILE"
fi
# A keychain profile can vanish between sessions (notarytool then reports
# "No Keychain password item found"); find out before a 2-minute build.
notary history >/dev/null || { echo "release: notary credentials do not work" >&2; exit 1; }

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

# Release builds must use the toolchain's own Cargo even if `cargo` on PATH was
# replaced. Its folder goes first on PATH because nsh runs `cargo` from there;
# CARGO is unset because nsh would prefer it over PATH.
if command -v rustup >/dev/null 2>&1; then
  REAL_CARGO="$(rustup which cargo)" || {
    echo "release: \`rustup which cargo\` failed" >&2
    exit 1
  }
  PATH="$(dirname "$REAL_CARGO"):$PATH"
  export PATH
fi
unset CARGO
CARGO_VERSION="$(cargo -V)" || {
  echo "release: cargo is missing or does not run" >&2
  exit 1
}
case "$CARGO_VERSION" in
  *huacnlee/cargo*)
    echo "release: refusing to build with a replaced Cargo: $CARGO_VERSION" >&2
    exit 1
    ;;
esac

echo "== package and sign"
nsh package --target macos --sign "$IDENTITY"
codesign --verify --deep --strict "$APP"
codesign -dvv "$APP" 2>&1 | grep -q "flags=.*runtime" || {
  echo "release: hardened runtime missing" >&2
  exit 1
}
scripts/check-macos-bundle.sh "$APP"

echo "== notarize"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
ditto -c -k --keepParent "$APP" "$WORK/GemVoice.zip"
notary submit "$WORK/GemVoice.zip" --wait | tee "$WORK/notary.txt"
grep -q "status: Accepted" "$WORK/notary.txt" || {
  echo "release: notarization was not accepted (see: xcrun notarytool log <id> with the same credentials)" >&2
  exit 1
}
xcrun stapler staple "$APP"
spctl --assess --type execute --verbose=2 "$APP"

if [ "$INSTALL" = 1 ]; then
  echo "== install"
  # GemVoice answers a quit request by hiding in the menu bar (AppleScript
  # gets "User canceled"), so end the installed copy with SIGTERM instead;
  # the app stops its engine on SIGTERM, so ducked volume comes back. Only
  # the copy in /Applications: a dev build or a VM's copy keeps running. A
  # process counts when it has the installed executable file mapped (lsof
  # matches the file itself, however the process was started) and is named
  # GemVoice.
  INSTALLED_BIN=/Applications/GemVoice.app/Contents/MacOS/GemVoice
  installed_pids() {
    [ -e "$INSTALLED_BIN" ] || return 0
    for pid in $(lsof -t "$INSTALLED_BIN" 2>/dev/null || true); do
      pgrep -x GemVoice | grep -qx "$pid" && echo "$pid"
    done
    return 0
  }
  WAS_RUNNING=0
  PIDS="$(installed_pids)"
  if [ -n "$PIDS" ]; then
    WAS_RUNNING=1
    # Word splitting is wanted: one pid per word.
    for pid in $PIDS; do kill "$pid" 2>/dev/null || true; done
    for _ in 1 2 3 4 5 6 7 8 9 10; do
      [ -n "$(installed_pids)" ] || break
      sleep 1
    done
    if [ -n "$(installed_pids)" ]; then
      echo "release: GemVoice is still running, quit it from the menu bar item" >&2
      exit 1
    fi
  fi
  rm -rf /Applications/GemVoice.app
  ditto "$APP" /Applications/GemVoice.app
  echo "installed /Applications/GemVoice.app"
  # Start it again in the background, where it was: the menu bar.
  if [ "$WAS_RUNNING" = 1 ]; then
    open -g /Applications/GemVoice.app
  fi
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
