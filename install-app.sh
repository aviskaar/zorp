#!/usr/bin/env bash
set -euo pipefail

# Installs Zorp.app, the Mac app, from the latest GitHub release.
#
# The app is ad-hoc signed, not notarized, so a copy downloaded in a browser
# is stopped by Gatekeeper on first launch. What Gatekeeper acts on is the
# quarantine mark the browser leaves on the download. This script fetches the
# same disk image with curl, checks it against the published checksum, and
# clears that mark from the installed app, so it opens without the prompt.
# Some terminals mark what their commands download, which is why the mark is
# cleared here and not assumed absent.

REPO="${ZORP_REPO:-aviskaar/zorp}"
APP_DIR="${ZORP_APP_DIR:-/Applications}"

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

[ "$(uname -s)" = "Darwin" ] || die "Zorp.app is a Mac app. For the command line tools use install.sh."
[ -d "$APP_DIR" ] && [ -w "$APP_DIR" ] || die "cannot write to $APP_DIR. Set ZORP_APP_DIR to a folder you own, such as ~/Applications."
# Replacing an app that is running leaves the old one in memory and the new
# one on disk, and the two share a data folder.
if pgrep -x Zorp >/dev/null 2>&1; then
    die "Zorp is running. Quit it and run this again."
fi

tag="${ZORP_VERSION:-}"
if [ -z "$tag" ]; then
    tag="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
        | sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' | head -1)"
fi
[ -n "$tag" ] || die "could not find the latest release of $REPO."

tmp="$(mktemp -d)"
mount="$tmp/mount"
# Staged beside the destination so the last step is a rename on one volume.
# It keeps the name Zorp.app because codesign reads a bundle by its name.
stage="$APP_DIR/.zorp-installing"
cleanup() {
    hdiutil detach -quiet "$mount" >/dev/null 2>&1 || true
    rm -rf "$tmp" "$stage"
}
trap cleanup EXIT

dmg="Zorp-$tag-universal.dmg"
base="https://github.com/$REPO/releases/download/$tag"
say "Downloading $dmg..."
curl -fsSL "$base/$dmg" -o "$tmp/$dmg" || die "could not download $base/$dmg"

# Unlike install.sh this does not go on without a checksum: the next step
# takes the safety mark off whatever was downloaded.
curl -fsSL "$base/Zorp.dmg.sha256" -o "$tmp/sha256" || die "no published checksum for $dmg."
expected="$(awk '{print $1}' "$tmp/sha256")"
actual="$(shasum -a 256 "$tmp/$dmg" | awk '{print $1}')"
[ -n "$expected" ] && [ "$expected" = "$actual" ] || die "checksum mismatch for $dmg"
say "Checksum verified."

mkdir "$mount"
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mount" "$tmp/$dmg"
[ -d "$mount/Zorp.app" ] || die "$dmg does not hold Zorp.app."

# A failed copy or check leaves the installed app as it was.
rm -rf "$stage"
mkdir "$stage"
staged="$stage/Zorp.app"
cp -R "$mount/Zorp.app" "$staged"
xattr -dr com.apple.quarantine "$staged" 2>/dev/null || true
codesign --verify --deep --strict "$staged" || die "the downloaded app failed its signature check."
rm -rf "$APP_DIR/Zorp.app"
mv "$staged" "$APP_DIR/Zorp.app"

say "Installed Zorp $tag to $APP_DIR/Zorp.app"
if [ "${ZORP_NO_OPEN:-0}" != "1" ]; then
    open "$APP_DIR/Zorp.app"
fi
