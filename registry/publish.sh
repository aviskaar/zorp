#!/usr/bin/env bash
# Upload to the registry bucket (layout: spec/registry/v1). Sign first, offline, with zorp-pkg.
#   publish.sh cert <release-cert.json>
#   publish.sh pkg <package-dir>          artifacts, then manifest, then index.json last
#   publish.sh revocations <signed-revocations.json>
# A package's manifest says where its artifacts live: each artifact is uploaded to the path of its
# first url under $REGISTRY_BASE, and skipped if that path is already served (same version reused).
set -euo pipefail
BUCKET=${REGISTRY_BUCKET:-zorp-registry-test}
BASE=${REGISTRY_BASE:-https://zorp-registry-test.akarnam37.workers.dev}
LONG="public, max-age=31536000, immutable"   # versioned paths never change
SHORT="no-cache"                             # index, certificate, revocations
export WRANGLER_HIDE_BANNER=true

put() { # key file content-type cache-control
  npx -y wrangler@latest r2 object put "$BUCKET/$1" --file "$2" --ct "$3" --cc "$4" --remote >/dev/null
  echo "put $1"
}

case "${1:-}" in
cert) put v1/release-cert.json "$2" application/json "$SHORT" ;;
revocations) put v1/revocations.json "$2" application/json "$SHORT" ;;
pkg)
  dir=$2 m=$2/manifest.json
  id=$(jq -er .id "$m") ver=$(jq -er .version "$m")
  for part in model:model.onnx:application/octet-stream tokenizer:tokenizer.json:application/json; do
    IFS=: read -r field file ct <<<"$part"
    url=$(jq -er ".$field.artifact.urls[0]" "$m")
    [[ $url == "$BASE/"* ]] || { echo "$field url is not under $BASE: $url" >&2; exit 1; }
    if curl -sfI "$url" >/dev/null; then echo "have ${url#"$BASE/"}"; else put "${url#"$BASE/"}" "$dir/$file" "$ct" "$LONG"; fi
  done
  key=v1/models/$id/$ver/manifest.json
  put "$key" "$m" application/json "$LONG"
  idx=$(mktemp)
  code=$(curl -s -o "$idx" -w '%{http_code}' "$BASE/v1/index.json") || code=000
  case $code in
  200) ;;
  404) echo '{"models":[]}' >"$idx" ;;   # first publish only; any other failure must not drop models
  *) echo "cannot read index.json (HTTP $code); nothing replaced" >&2; exit 1 ;;
  esac
  jq --arg id "$id" --arg v "$ver" --arg u "$BASE/$key" \
    '.models = ([.models[] | select(.id != $id)] + [{id: $id, version: $v, manifest_url: $u}])' "$idx" >"$idx.new"
  mv "$idx.new" "$idx"
  put v1/index.json "$idx" application/json "$SHORT"
  rm -f "$idx"
  ;;
*) sed -n 2,7p "$0" >&2; exit 2 ;;
esac
