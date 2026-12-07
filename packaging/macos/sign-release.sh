#!/usr/bin/env bash
set -euo pipefail

: "${SIGNING_P12:?Configure MACOS_SIGNING_P12}"
: "${SIGNING_PASSWORD:?Configure MACOS_SIGNING_PASSWORD}"
: "${ALUMNUS_MACOS_SIGNING_IDENTITY:?Configure MACOS_SIGNING_IDENTITY}"
: "${NOTARY_KEY:?Configure MACOS_NOTARY_KEY}"
: "${NOTARY_KEY_ID:?Configure MACOS_NOTARY_KEY_ID}"
: "${NOTARY_ISSUER:?Configure MACOS_NOTARY_ISSUER}"

work_dir=$(mktemp -d "${RUNNER_TEMP:-/tmp}/alumnus-signing.XXXXXXXX")
keychain="$work_dir/alumnus.keychain-db"
original_keychains=()
while IFS= read -r original; do
    original_keychains+=("$original")
done < <(security list-keychains -d user | sed -E 's/^[[:space:]]*"(.+)"$/\1/')

cleanup() {
    security list-keychains -d user -s ${original_keychains[@]+"${original_keychains[@]}"} || true
    security delete-keychain "$keychain" || true
    python3 -c 'import shutil, sys; shutil.rmtree(sys.argv[1])' "$work_dir"
}
trap cleanup EXIT

password=$(openssl rand -hex 32)
printf '%s' "$SIGNING_P12" | base64 -D > "$work_dir/certificate.p12"
printf '%s' "$NOTARY_KEY" | base64 -D > "$work_dir/notary.p8"
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$work_dir/certificate.p12" -k "$keychain" -P "$SIGNING_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain"
security list-keychains -d user -s "$keychain" ${original_keychains[@]+"${original_keychains[@]}"}

export ALUMNUS_MACOS_NOTARY_PROFILE=Alumnus
xcrun notarytool store-credentials "$ALUMNUS_MACOS_NOTARY_PROFILE" --keychain "$keychain" \
    --key "$work_dir/notary.p8" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER"
export ALUMNUS_MACOS_NOTARY_KEYCHAIN="$keychain"
bash "$(dirname -- "${BASH_SOURCE[0]}")/bundle.sh" "$@"
