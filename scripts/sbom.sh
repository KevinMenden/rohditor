#!/usr/bin/env bash
# Write CycloneDX SBOMs for the shipped binaries of one target platform:
#   <out-dir>/rohditor-<version>-<platform>-desktop.cdx.json
#   <out-dir>/rohditor-<version>-<platform>-cli.cdx.json
#
# Usage: scripts/sbom.sh <rust-target> <platform> <out-dir>
#   e.g. scripts/sbom.sh x86_64-unknown-linux-gnu linux-x86_64 target/package
#
# Needs cargo-cyclonedx and jq. cargo-cyclonedx lists the crates from Cargo.lock. ONNX
# Runtime (with Dawn, its WebGPU library) is downloaded by ort-sys at build time and is not
# in Cargo.lock, so it is added by hand from the archive table that ort-sys pins.
set -euo pipefail

if [[ $# -ne 3 ]]; then
    printf 'Usage: %s <rust-target> <platform> <out-dir>\n' "$0" >&2
    exit 1
fi
target="$1"
platform="$2"
out_dir="$3"

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
project_root=$(cd -- "$script_dir/.." && pwd)
cd "$project_root"
mkdir -p "$out_dir"

# On Windows, cargo reports paths as `D:\a\...` and jq may end its lines in CRLF; Git Bash's
# tools want `D:/a/...` and plain LF. A no-op elsewhere.
to_posix_path() {
    tr -d '\r' | tr '\\' '/'
}

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
metadata=$(cargo metadata --locked --format-version 1 --filter-platform "$target")

# ort-sys picks the first archive for the target that has the `webgpu` feature the
# workspace enables (on macOS that is the CoreML + WebGPU build). Read the same row.
ort_sys_dir=$(dirname "$(jq -r '.packages[] | select(.name == "ort-sys") | .manifest_path' \
    <<<"$metadata" | to_posix_path)")
ort_row=$(awk -F'\t' -v target="$target" \
    '$1 == target && $2 ~ /(^|,)webgpu(,|$)/ { print; exit }' \
    "$ort_sys_dir/build/download/dist.tsv")
if [[ -z "$ort_row" ]]; then
    printf 'No ONNX Runtime archive for %s in %s\n' "$target" "$ort_sys_dir" >&2
    exit 1
fi
ort_url=$(cut -f3 <<<"$ort_row")
ort_sha256=$(cut -f4 <<<"$ort_row")
# The URL names the runtime version: .../ms@<version>/<archive>.
ort_version=$(sed -n 's#.*/ms@\([^/]*\)/.*#\1#p' <<<"$ort_url")

# cargo-cyclonedx writes <package>_<target>.cdx.json next to every workspace member's
# Cargo.toml; keep the two apps' files and remove the rest.
cargo cyclonedx --quiet --format json --spec-version 1.5 --target "$target" --target-in-filename
member_dirs=$(jq -r '.workspace_members as $m | .packages[] | select(.id as $id | $m | index($id))
    | .manifest_path' <<<"$metadata" | to_posix_path | xargs -n1 dirname)

for app in desktop cli; do
    jq --arg version "$ort_version" --arg url "$ort_url" --arg sha256 "$ort_sha256" '
        .components += [{
            type: "library",
            "bom-ref": "onnxruntime@\($version)",
            name: "onnxruntime",
            version: $version,
            description: "Prebuilt ONNX Runtime, with Dawn (libwebgpu_dawn) for its WebGPU execution provider, downloaded by ort-sys at build time",
            licenses: [{ expression: "MIT AND BSD-3-Clause" }],
            hashes: [{ alg: "SHA-256", content: $sha256 }],
            externalReferences: [
                { type: "distribution", url: $url },
                { type: "website", url: "https://onnxruntime.ai" }
            ]
        }]
        # ort-sys is the crate that downloads and links it.
        | (.dependencies[] | select(.ref | test("#ort-sys@")) | .dependsOn)
            += ["onnxruntime@\($version)"]' "apps/$app/rohditor-${app}_${target}.cdx.json" \
        >"$out_dir/rohditor-$version-$platform-$app.cdx.json"
    printf '%s\n' "$out_dir/rohditor-$version-$platform-$app.cdx.json"
done

for dir in $member_dirs; do
    rm -f "$dir"/*_"$target".cdx.json
done
