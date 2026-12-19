# Signing model packages with a hardware token

ADR 0155 pins a Zorp root key in the app. The root certifies a release key, and the release key
signs manifests and revocation lists. The production root key is generated on a YubiKey 5 and
never exists anywhere else. The release key may live on a token too.

`zorp-pkg` never touches the token. It prints the exact bytes to sign, a PKCS#11 tool signs them
on the token, and `zorp-pkg` attaches the raw 64-byte signature only after checking it against
the public key you name. Signatures are pure Ed25519 over the whole message (domain prefix plus
RFC 8785 canonical JSON), so the token needs mechanism `CKM_EDDSA` and nothing else.

## Requirements

- YubiKey 5 with firmware 5.7 or later (`ykman info`). Older firmware has no Ed25519 in PIV.
  If the key reports an older version, stop and decide (a newer YubiKey, or an ADR change to
  another algorithm). Do not fall back to a seed file for the production root.
- `brew install ykman yubico-piv-tool opensc` (ykman, `libykcs11`, `pkcs11-tool`).

## Root key ceremony (once, offline machine preferred)

```sh
ykman info                                    # firmware must be >= 5.7
ykman piv access change-pin                   # replace the default 123456
ykman piv access change-puk                   # replace the default 12345678
ykman piv access change-management-key --generate --protect

# Generate the root key ON the key, in slot 9c (signature). PIN and touch for every signature.
ykman piv keys generate --algorithm ED25519 --pin-policy ALWAYS --touch-policy ALWAYS \
    9c zorp-root.pub.pem
# A certificate in the slot is what makes libykcs11 expose the key.
ykman piv certificates generate --subject "CN=zorp root" --valid-days 3650 9c zorp-root.pub.pem

# The public key in the base64url form the app pins. Both lines must print the same value.
openssl pkey -pubin -in zorp-root.pub.pem -outform DER | tail -c 32 \
    | base64 | tr '+/' '-_' | tr -d '=\n'; echo
PKCS11_MODULE=/opt/homebrew/lib/libykcs11.dylib scripts/sign-with-token.sh pubkey 02
```

libykcs11 numbers PIV slots as key ids: 9a is 01, 9c is 02, 9d is 03, 9e is 04. A key generated
on the YubiKey cannot be exported or backed up, so run this ceremony on two YubiKeys, each
generating its own root, and pin both public keys in the app. Either root can certify a release
key (`zorp-pkg verify` and `install` take `--root-pub` once per root). Keep the second YubiKey
somewhere safe; losing one root then strands no installed app.

## Certifying a release key

```sh
export PKCS11_MODULE=/opt/homebrew/lib/libykcs11.dylib
zorp-pkg tbs cert --key-id rel-2027-01 --release-pub "$REL_PUB" --not-after "$NOT_AFTER" > cert.tbs
scripts/sign-with-token.sh sign 02 cert.tbs cert.sig        # PIN, then touch
zorp-pkg cert --root-pub "$ROOT_PUB" --sig-file cert.sig \
    --key-id rel-2027-01 --release-pub "$REL_PUB" --not-after "$NOT_AFTER" > release-cert.json
```

## Signing a manifest or revocation list with a token-held release key

```sh
zorp-pkg tbs manifest manifest.json > m.tbs                 # or: tbs revocations revocations.json
scripts/sign-with-token.sh sign <release-key-id> m.tbs m.sig
zorp-pkg sign --pub "$REL_PUB" --sig-file m.sig --key-id rel-2027-01 manifest.json   # add --revocations
zorp-pkg verify --root-pub "$ROOT_PUB" --cert release-cert.json <package-dir>
```

A release key kept as a seed file still signs with `zorp-pkg sign --key <seed>`.

## Testing without a YubiKey

SoftHSM2 stands in for the token (`brew install softhsm opensc`):

```sh
export SOFTHSM2_CONF=$PWD/softhsm2.conf PKCS11_MODULE=/opt/homebrew/lib/softhsm/libsofthsm2.so
printf 'directories.tokendir = %s/tokens\n' "$PWD" > softhsm2.conf && mkdir tokens
softhsm2-util --init-token --free --label zorp-test --pin 123456 --so-pin 12345678
pkcs11-tool --module "$PKCS11_MODULE" --login --pin 123456 \
    --keypairgen --key-type EC:edwards25519 --id 02 --label zorp-root
TOKEN_PIN=123456 scripts/sign-with-token.sh pubkey 02
```

Then follow the steps above with `TOKEN_PIN=123456` set.
