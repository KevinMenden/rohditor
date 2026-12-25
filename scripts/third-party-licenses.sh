#!/usr/bin/env bash
# Write the license texts of the third-party code in the desktop app's package to <out-file>.
#
# Usage: scripts/third-party-licenses.sh <rust-target> <out-file>
#   e.g. scripts/third-party-licenses.sh x86_64-unknown-linux-gnu THIRD_PARTY_LICENSES.txt
#
# Needs jq and cargo-about (`cargo install --locked --features cli cargo-about@0.9.3`), which
# collects the texts of the Rust crates. It does not see code in other languages, so those texts
# are added here: from inside the crates that compile the code, and for the prebuilt ONNX Runtime
# from scripts/third-party-licenses/.
set -euo pipefail

if [[ $# -ne 2 ]]; then
    printf 'Usage: %s <rust-target> <out-file>\n' "$0" >&2
    exit 1
fi
target="$1"
out_file="$2"

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
project_root=$(cd -- "$script_dir/.." && pwd)
texts="$script_dir/third-party-licenses"

metadata=$(cargo metadata --locked --format-version 1 --filter-platform "$target" \
    --manifest-path "$project_root/Cargo.toml")

# The source directory of a crate. On Windows, cargo reports `C:\...` and jq may end its line in
# CRLF; Git Bash's tools want `C:/...`.
crate_dir() {
    dirname "$(jq -r --arg name "$1" \
        'first(.packages[] | select(.name == $name) | .manifest_path)' <<<"$metadata" \
        | tr -d '\r' | tr '\\' '/')"
}

# Append the license text file `$2` under the title `$1`.
add() {
    printf '%s\n%s\n\n' "$(printf '=%.0s' {1..80})" "$1" >>"$out_file"
    cat "$2" >>"$out_file"
    printf '\n\n' >>"$out_file"
}

"$texts/crates.sh" --target "$target" --config "$texts/about.toml" \
    --manifest-path "$project_root/apps/desktop/Cargo.toml" \
    | jq -r '.[] | "=" * 80, .name, "", "Used by:",
        (.crates[] | "  \(.name) \(.version)" + (if .repository then " (\(.repository))" else "" end)),
        "", .text, ""' >"$out_file"

# cargo-about skips the vendored renderer, as an unpublished crate, and never sees `std`.
add 'gpui_renderer_wgpu (from GPUI, modified)' \
    "$project_root/apps/desktop/vendor/gpui_renderer_wgpu/LICENSE-APACHE"
add 'Rust standard library' \
    "$(rustc --print sysroot | tr -d '\r' | tr '\\' '/')/share/doc/rust/licenses/Apache-2.0.txt"
libjxl="$(crate_dir jpegxl-src)/libjxl"
add 'libjxl' "$libjxl/LICENSE"
add 'Highway (part of libjxl)' "$libjxl/third_party/highway/LICENSE-BSD3"
add 'Brotli (part of libjxl)' "$libjxl/third_party/brotli/LICENSE"
add 'skcms (part of libjxl)' "$libjxl/third_party/skcms/LICENSE"
add 'Zstandard' "$(crate_dir zstd-sys)/zstd/LICENSE"
add 'Lensfun and its lens database' "$(crate_dir lensfun)/NOTICE"
if [[ "$target" == *-linux-* ]]; then
    add 'FreeType' "$(crate_dir freetype-sys)/freetype2/docs/FTL.TXT"
    add 'Wayland protocols' "$(crate_dir wayland-protocols)/protocols/COPYING"
    add 'Plasma Wayland protocols' \
        "$(crate_dir wayland-protocols-plasma)/plasma-wayland-protocols/COPYING.LIB"
fi

# The text must be the one of the ONNX Runtime version that ort-sys downloads
# (.../ms@<version>/<archive>). For a new version, take LICENSE and ThirdPartyNotices.txt from the
# `onnxruntime` wheel of that version on PyPI.
ort_version=$(sed -n 's#.*/ms@\([^/]*\)/.*#\1#p' "$(crate_dir ort-sys)/build/download/dist.tsv" \
    | sort -u)
if [[ ! -e "$texts/onnxruntime-$ort_version.txt" ]]; then
    printf 'No license texts for ONNX Runtime %s in %s\n' "$ort_version" "$texts" >&2
    exit 1
fi
add 'ONNX Runtime and Dawn' "$texts/onnxruntime-$ort_version.txt"
if [[ "$target" == *-windows-* ]]; then
    add 'DirectX Shader Compiler' "$texts/directx-shader-compiler.txt"
fi
