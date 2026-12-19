# Registry v1

The registry is static files. There is no server logic to trust, so hosting is a bucket behind a
CDN (Cloudflare R2 with a Worker or custom domain that only sets cache headers).

```
<base>/v1/release-cert.json   release key certificate, issued by any pinned root (required)
<base>/v1/revocations.json    signed revocation list (optional; 404 means none)
<base>/v1/index.json          {"models": [{"id", "version", "manifest_url"}]}   (required)
<manifest_url>                the signed manifest (spec/manifest/v1)
<artifact urls>               model.onnx and tokenizer.json, as the manifest lists them
```

The index is deliberately unsigned. Nothing in it is trusted: a manifest is verified by its own
signature, an artifact by the manifest's SHA-256 and size, and an older version is refused by the
store. A hostile index can waste a download or withhold an update, which the host could do anyway.

A client (`zorp-core`'s `check_for_updates`) applies revocations first, then installs any index
entry newer than what is active. An entry the held revocation list names is skipped before any
download. The client pins one or more roots and accepts a certificate signed by any of them.
On a metered network the app passes `allow_downloads = false`: the certificate, revocations and
index are still fetched and revocations applied, but a newer version is only reported, not
downloaded. Every file it fetches is size limited: 1 MiB for JSON, and the
manifest's `size_bytes` for artifacts. It tries a manifest's urls in order, so list the mirror first.

Publishing is offline and local: build with `zorp_arch.package`, sign with `zorp-pkg sign` using
the release key, upload, then replace `index.json` last so a client never sees an index that points
at files that are not there yet. `registry/` holds the Worker that serves the bucket (the request
path is the object key, so a new model needs no Worker change) and `registry/publish.sh`, which
uploads in that order and stores `Cache-Control` on each object: `no-cache` for the index,
certificate and revocations, a year and `immutable` for versioned manifests and artifacts.

The root key, and optionally the release key, sign on a YubiKey: see
`docs/hardware-token-signing.md`.
