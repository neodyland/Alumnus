#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 3 ]]; then
    printf 'Usage: %s VERSION ARM64_BINARY OUTPUT_DIR\n' "$0" >&2
    exit 2
fi

version=$1
binary=$2
output=$3
identity=${ALUMNUS_MACOS_SIGNING_IDENTITY:-}
notary_profile=${ALUMNUS_MACOS_NOTARY_PROFILE:-}

if [[ ! $version =~ ^([0-9]+\.[0-9]+\.[0-9]+)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$ ]]; then
    printf 'Use a Cargo semantic version.\n' >&2
    exit 2
fi
bundle_version=${BASH_REMATCH[1]}
if [[ -n $identity && -z $notary_profile || -z $identity && -n $notary_profile ]]; then
    printf 'Set both ALUMNUS_MACOS_SIGNING_IDENTITY and ALUMNUS_MACOS_NOTARY_PROFILE for distribution.\n' >&2
    exit 2
fi

if [[ " $(lipo -archs "$binary") " != *" arm64 "* ]]; then
    printf 'The binary must contain an arm64 slice.\n' >&2
    exit 1
fi
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
work_dir=$(mktemp -d "${TMPDIR:-/tmp}/alumnus-macos.XXXXXXXX")
trap 'python3 -c "import shutil, sys; shutil.rmtree(sys.argv[1])" "$work_dir"' EXIT
app="$work_dir/Alumnus.app"
archive="Alumnus-$version-macos-arm64"
if [[ -z $identity ]]; then
    archive+=-development
fi

mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$binary" "$app/Contents/MacOS/alumnus"
install -m 644 "$script_dir/../icons/Alumnus.icns" "$app/Contents/Resources/Alumnus.icns"
install -m 644 "$script_dir/../../LICENSE-MIT" "$script_dir/../../LICENSE-APACHE" "$app/Contents/Resources/"
bash "$script_dir/../licenses.sh" alumnus-desktop aarch64-apple-darwin \
    "$app/Contents/Resources/THIRD-PARTY-LICENSES.txt"
cp "$script_dir/Info.plist" "$app/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$bundle_version" "$app/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$bundle_version" "$app/Contents/Info.plist"
plutil -replace CFBundleGetInfoString -string "Alumnus $version" "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

if [[ -n $identity ]]; then
    codesign --force --options runtime --timestamp --sign "$identity" "$app"
    codesign --verify --strict "$app"
    ditto -c -k --keepParent "$app" "$work_dir/notarization.zip"
    status="$work_dir/notarization.json"
    notary_args=(--keychain-profile "$notary_profile")
    if [[ -n ${ALUMNUS_MACOS_NOTARY_KEYCHAIN:-} ]]; then
        notary_args+=(--keychain "$ALUMNUS_MACOS_NOTARY_KEYCHAIN")
    fi
    if ! xcrun notarytool submit "$work_dir/notarization.zip" \
        "${notary_args[@]}" --wait --output-format json > "$status"; then
        cat "$status" >&2
        exit 1
    fi
    if [[ $(plutil -extract status raw -o - "$status") != Accepted ]]; then
        cat "$status" >&2
        exit 1
    fi
    xcrun stapler staple "$app"
    xcrun stapler validate "$app"
    syspolicy_check distribution "$app"
else
    codesign --force --sign - "$app"
fi

codesign --verify --strict "$app"
ditto -c -k --keepParent "$app" "$work_dir/$archive.zip"
mkdir -p "$output"
mv "$work_dir/$archive.zip" "$output/$archive.zip"
printf '%s\n' "$output/$archive.zip"
