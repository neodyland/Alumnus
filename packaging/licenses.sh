#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 3 ]]; then
    printf 'Usage: %s PACKAGE TARGET OUTPUT_FILE\n' "$0" >&2
    exit 2
fi

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
cargo about generate --locked \
    --manifest-path "$script_dir/../crates/$1/Cargo.toml" \
    --config "$script_dir/about.toml" \
    --target "$2" \
    --output-file "$3" \
    "$script_dir/third-party-licenses.hbs"

if [[ $1 == alumnus-desktop ]]; then
    # The asset crate's SPDX field describes its code and omits the bundled icons.
    printf '\nBUNDLED ICONS\n\n' >> "$3"
    cat "$script_dir/LICENSE-LUCIDE" >> "$3"
    printf '\nOS icons from Simple Icons (CC0 1.0)\n%s\n' \
        'https://github.com/simple-icons/simple-icons/tree/680495cdc898850080601b3d2231e9b08cf2ccd9' >> "$3"
fi
