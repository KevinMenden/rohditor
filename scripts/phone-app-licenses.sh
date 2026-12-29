#!/usr/bin/env bash
# Write the license texts that the phone apps show for their Rust code: apps/mobile/assets/licenses/
# (Flutter, which collects those of its Dart packages itself) and apps/ios/App/Resources/Licenses/
# (Swift).
#
# Usage: scripts/phone-app-licenses.sh [--check]
#
# With `--check`, only look whether the texts cover the crates the apps use now, which needs no
# cargo-about. Versions don't count, since the license of a crate rarely changes with them.
# Writing needs jq and cargo-about (see scripts/third-party-licenses.sh).
#
# protobuf.txt is not written here: it is the LICENSE of Protocol Buffers, which Tink contains.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
project_root=$(cd -- "$script_dir/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Makes `app` the app that the functions below are about.
select_app() {
    app=$1
    case "$app" in
        flutter)
            manifest="$project_root/apps/mobile/rust/Cargo.toml" features=()
            out_dir="$project_root/apps/mobile/assets/licenses"
            targets=(aarch64-linux-android x86_64-linux-android aarch64-apple-ios)
            ;;
        swift)
            manifest="$project_root/crates/phone/Cargo.toml" features=(--features uniffi)
            out_dir="$project_root/apps/ios/App/Resources/Licenses"
            targets=(aarch64-apple-ios)
            ;;
    esac
}

# The third-party crates that end up in the app.
used_crates() {
    local target
    for target in "${targets[@]}"; do
        cargo tree --locked --manifest-path "$manifest" ${features[@]+"${features[@]}"} \
            --target "$target" --edges normal,no-proc-macro --prefix none --format '{p}'
    done | grep -v "^rohditor-" | cut -d ' ' -f 1 | sort -u
}

check() {
    if ! diff <(used_crates) <(jq -r '.[].packages[]' "$out_dir/rust_crates.json" | sort -u) \
        || ! cmp "$project_root/LICENSE-MPL-2.0" "$out_dir/mpl-2.0.txt"; then
        printf 'Run scripts/phone-app-licenses.sh to update %s\n' "$out_dir" >&2
        exit 1
    fi
}

write() {
    mkdir -p "$out_dir"
    # An app can only bundle files from inside its own folder.
    cp "$project_root/LICENSE-MPL-2.0" "$out_dir/mpl-2.0.txt"
    cp "$(rustc --print sysroot)/share/doc/rust/licenses/Apache-2.0.txt" "$out_dir/apache-2.0.txt"
    # C code that the zstd-sys crate compiles, with a license of its own.
    local zstd_sys
    zstd_sys=$(cargo metadata --locked --format-version 1 --manifest-path "$manifest" \
        | jq -r '.packages[] | select(.name == "zstd-sys") | .manifest_path')
    cp "$(dirname "$zstd_sys")/zstd/LICENSE" "$out_dir/zstandard.txt"
    {
        printf 'targets = ['
        printf '"%s", ' "${targets[@]}"
        printf ']\n'
        cat "$script_dir/third-party-licenses/about.toml"
    } >"$work/$app.toml"
    # cargo-about also lists procedural macros, which run at build time only.
    "$script_dir/third-party-licenses/crates.sh" --config "$work/$app.toml" \
        --manifest-path "$manifest" ${features[@]+"${features[@]}"} \
        | jq --argjson used "$(used_crates | jq -R . | jq -s .)" '
            [.[]
                | { packages: ([.crates[].name] | unique | map(select(IN($used[])))), text }
                | select(.packages != [])]
            | sort_by(.packages)' >"$out_dir/rust_crates.json"
}

for name in flutter swift; do
    select_app "$name"
    if [[ "${1:-}" == --check ]]; then check; else write; fi
done
