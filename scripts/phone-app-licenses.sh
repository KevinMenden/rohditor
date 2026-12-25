#!/usr/bin/env bash
# Write the license texts that the phone app shows for its Rust code, besides those Flutter
# collects from the Dart packages: apps/mobile/assets/licenses/.
#
# Usage: scripts/phone-app-licenses.sh [--check]
#
# With `--check`, only look whether the texts cover the crates the app uses now, which needs no
# cargo-about. Versions don't count, since the license of a crate rarely changes with them.
# Writing needs jq and cargo-about (see scripts/third-party-licenses.sh).
#
# protobuf.txt is not written here: it is the LICENSE of Protocol Buffers, which Tink contains.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
project_root=$(cd -- "$script_dir/.." && pwd)
manifest="$project_root/apps/mobile/rust/Cargo.toml"
out_dir="$project_root/apps/mobile/assets/licenses"
targets=(aarch64-linux-android x86_64-linux-android aarch64-apple-ios)

# The third-party crates that end up in the app.
used_crates() {
    local target
    for target in "${targets[@]}"; do
        cargo tree --locked --manifest-path "$manifest" --package rohditor-mobile \
            --target "$target" --edges normal,no-proc-macro --prefix none --format '{p}'
    done | grep -v "^rohditor-" | cut -d ' ' -f 1 | sort -u
}

if [[ "${1:-}" == --check ]]; then
    if ! diff <(used_crates) <(jq -r '.[].packages[]' "$out_dir/rust_crates.json" | sort -u) \
        || ! cmp "$project_root/LICENSE-MPL-2.0" "$out_dir/mpl-2.0.txt"; then
        printf 'Run scripts/phone-app-licenses.sh to update %s\n' "$out_dir" >&2
        exit 1
    fi
    exit
fi

mkdir -p "$out_dir"
# Flutter only bundles files from inside the app's folder.
cp "$project_root/LICENSE-MPL-2.0" "$out_dir/mpl-2.0.txt"
cp "$(rustc --print sysroot)/share/doc/rust/licenses/Apache-2.0.txt" "$out_dir/apache-2.0.txt"
# C code that the zstd-sys crate compiles, with a license of its own.
zstd_sys=$(cargo metadata --locked --format-version 1 --manifest-path "$manifest" \
    | jq -r '.packages[] | select(.name == "zstd-sys") | .manifest_path')
cp "$(dirname "$zstd_sys")/zstd/LICENSE" "$out_dir/zstandard.txt"
config=$(mktemp)
trap 'rm -f "$config"' EXIT
{
    printf 'targets = ['
    printf '"%s", ' "${targets[@]}"
    printf ']\n'
    cat "$script_dir/third-party-licenses/about.toml"
} >"$config"
# cargo-about also lists procedural macros, which run at build time only.
"$script_dir/third-party-licenses/crates.sh" --config "$config" --manifest-path "$manifest" \
    | jq --argjson used "$(used_crates | jq -R . | jq -s .)" '
        [.[]
            | { packages: ([.crates[].name] | unique | map(select(IN($used[])))), text }
            | select(.packages != [])]
        | sort_by(.packages)' >"$out_dir/rust_crates.json"
