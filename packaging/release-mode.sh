#!/usr/bin/env bash
set -euo pipefail

version=$1
ref=$2
unsigned_tag=${3:-}

case "$ref" in
    refs/tags/v*) ;;
    *) printf 'development\n'; exit 0 ;;
esac

tag=${ref#refs/tags/}
if [[ $tag != "v$version" ]]; then
    printf 'Tag %s does not match Cargo version %s.\n' "$tag" "$version" >&2
    exit 1
fi

if [[ $tag == "$unsigned_tag" ]]; then
    if [[ ${version%%+*} != *-* ]]; then
        printf 'An unsigned release requires a prerelease version.\n' >&2
        exit 1
    fi
    printf 'preview\n'
else
    printf 'signed\n'
fi
