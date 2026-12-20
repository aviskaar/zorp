#!/bin/sh
# Sign zorp-pkg's to-be-signed bytes with an Ed25519 key that lives on a PKCS#11 token.
# The private key never leaves the token; this only moves the message and the signature.
#
#   sign-with-token.sh pubkey <key-id-hex>                 prints the key as zorp pins it
#   sign-with-token.sh sign   <key-id-hex> <tbs> <sig-out> writes a raw 64-byte signature
#
# PKCS11_MODULE picks the token driver:
#   YubiKey (PIV): /opt/homebrew/lib/libykcs11.dylib, slot 9c is key id 02
#   SoftHSM2 (tests only): /opt/homebrew/lib/softhsm/libsofthsm2.so
# The PIN is prompted for, unless TOKEN_PIN is set (test tokens only: it shows in `ps`).
#
# Mechanism EDDSA is pure Ed25519 over the whole message, which is what zorp-pkg verifies.
# Feed the signature back with `zorp-pkg cert|sign --sig-file`, which refuses it unless it
# verifies under the public key you pass. See docs/hardware-token-signing.md.
set -eu

: "${PKCS11_MODULE:?set PKCS11_MODULE to the PKCS#11 library of the token}"
p11() { pkcs11-tool --module "$PKCS11_MODULE" "$@"; }

case "${1:-}" in
pubkey)
    [ $# -eq 2 ] || { echo "usage: $0 pubkey <key-id-hex>" >&2; exit 2; }
    # pkcs11-tool cannot export an Ed25519 key as DER, so read CKA_EC_POINT from the listing:
    # 32 raw bytes, or the same wrapped in a DER OCTET STRING (04 20 ...).
    out=$(p11 --list-objects --type pubkey --id "$2")
    printf '%s\n' "$out" | grep -q 'edwards25519' || {
        echo "key $2 is not an Ed25519 public key" >&2
        exit 1
    }
    pt=$(printf '%s\n' "$out" | awk '/EC Point:/{f=1; print $3; next} f&&/EC Params/{exit} f{print $1}' | tr -d '\n')
    case "${#pt}" in
    68) pt=${pt#0420} ;;
    64) ;;
    *) echo "unexpected EC point for key $2" >&2; exit 1 ;;
    esac
    printf '%s' "$pt" | xxd -r -p | base64 | tr '+/' '-_' | tr -d '=\n'
    echo
    ;;
sign)
    [ $# -eq 4 ] || { echo "usage: $0 sign <key-id-hex> <tbs> <sig-out>" >&2; exit 2; }
    p11 --login ${TOKEN_PIN:+--pin "$TOKEN_PIN"} --sign --mechanism EDDSA \
        --id "$2" --input-file "$3" --output-file "$4" >&2
    [ "$(wc -c <"$4" | tr -d ' ')" -eq 64 ] || { echo "token did not return a 64-byte signature" >&2; exit 1; }
    ;;
*)
    sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
    ;;
esac
