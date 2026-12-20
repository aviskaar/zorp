#!/usr/bin/env bash
# Interim production keys as passphrase-encrypted seed files (ADR 0155, interim exception).
# Run it yourself in a terminal: the passphrases and the plain seeds never leave this machine,
# and plain seeds exist only in a private temp dir that is deleted on exit.
#
#   software-keys.sh ceremony                        root A, root B, release key; root A certifies it
#   software-keys.sh sign <file.json> [--revocations] sign with the release key, in place
#   software-keys.sh roots                           the two root public keys, as zorp.rootKeys wants
#
# Keys live in $ZORP_KEYS_DIR (default ~/.zorp-release/roots). Back up the *.enc files to two
# separate offline places.
# Replace these roots with hardware-token roots (docs/hardware-token-signing.md) in app 0.2.
set -euo pipefail
PKG=${ZORP_PKG:-zorp-pkg}
cmd=${1:-}; shift || true
DIR=${ZORP_KEYS_DIR:-$HOME/.zorp-release/roots}
umask 077
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
die() { echo "error: $*" >&2; exit 1; }
# AES-256-CBC, PBKDF2 with 600k iterations; openssl prompts for the passphrase.
# ZORP_KEYS_TEST_PASS is for the self-test only; real runs always prompt.
pass=(); [[ -n ${ZORP_KEYS_TEST_PASS:-} ]] && pass=(-pass env:ZORP_KEYS_TEST_PASS)
enc() { openssl enc -aes-256-cbc -pbkdf2 -iter 600000 -salt ${pass[@]+"${pass[@]}"} -in "$1" -out "$2"; }
dec() { openssl enc -d -aes-256-cbc -pbkdf2 -iter 600000 ${pass[@]+"${pass[@]}"} -in "$1" -out "$2"; }

case $cmd in
ceremony)
  [[ -e $DIR/root-a.key.enc ]] && die "$DIR already has keys; refusing to overwrite"
  mkdir -p "$DIR"; chmod 700 "$DIR"
  for r in a b; do
    "$PKG" keygen "$T/root-$r.key" >"$DIR/root-$r.pub"
    echo; echo "== Root $(tr a-z A-Z <<<"$r"): choose its passphrase (a long one; store it apart from the file)"
    enc "$T/root-$r.key" "$DIR/root-$r.key.enc"
  done
  "$PKG" keygen "$T/rel.key" >"$DIR/rel.pub"
  kid=rel-$(date -u +%Y-%m)
  "$PKG" cert --root "$T/root-a.key" --key-id "$kid" --release-pub "$(cat "$DIR/rel.pub")" \
    --not-after "$(date -u -v+1y +%s 2>/dev/null || date -u -d '+1 year' +%s)" >"$DIR/release-cert.json"
  echo; echo "== Release key ($kid): choose its passphrase (you type this one for each model release)"
  enc "$T/rel.key" "$DIR/rel.key.enc"
  echo; echo "Done. In $DIR:"
  echo "  root-a.pub root-b.pub rel.pub release-cert.json   public, safe to share"
  echo "  root-a.key.enc root-b.key.enc rel.key.enc          secret: back up offline, never commit"
  echo; echo "zorp.rootKeys=$(cat "$DIR/root-a.pub"),$(cat "$DIR/root-b.pub")"
  ;;
sign)
  f=${1:?missing file.json}; shift
  kid=$(jq -er .key_id "$DIR/release-cert.json")
  echo "Release key passphrase:"
  dec "$DIR/rel.key.enc" "$T/rel.key"
  "$PKG" sign --key "$T/rel.key" --key-id "$kid" "$@" "$f"
  echo "signed $f with $kid"
  ;;
roots) echo "$(cat "$DIR/root-a.pub"),$(cat "$DIR/root-b.pub")" ;;
*) sed -n 2,12p "$0" >&2; exit 2 ;;
esac
