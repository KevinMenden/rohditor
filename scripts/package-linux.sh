#!/usr/bin/env bash
# Build a release of the desktop app and pack it as a Linux (x86_64) tarball:
# target/package/rohditor-<version>-linux-x86_64.tar.gz.
#
# The tarball holds a prefix tree (bin/, lib/rohditor/, share/) laid out by
# scripts/install-desktop.sh, so it can be extracted into ~/.local or /usr/local:
#   tar -xzf rohditor-<version>-linux-x86_64.tar.gz -C ~/.local --strip-components=1
#
# Needs the tools of scripts/third-party-licenses.sh (jq and cargo-about).
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
project_root=$(cd -- "$script_dir/.." && pwd)
cd "$project_root"

# All crates share the workspace version (Cargo.toml, [workspace.package]).
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
if [[ -z "$version" ]]; then
    printf 'Could not read the workspace version from Cargo.toml\n' >&2
    exit 1
fi

cargo build --release --locked -p rohditor-desktop

name="rohditor-$version-linux-x86_64"
package_dir="$project_root/target/package"
stage="$package_dir/$name"
rm -rf "$stage"
mkdir -p "$package_dir"

ROHDITOR_BINARY="$project_root/target/release/rohditor-desktop" \
    "$script_dir/install-desktop.sh" "$stage" >/dev/null
# install-desktop.sh refreshes the desktop database of its prefix; that cache
# belongs to the system the tarball is extracted on, not in the tarball.
rm -f "$stage/share/applications/mimeinfo.cache"

"$script_dir/third-party-licenses.sh" x86_64-unknown-linux-gnu \
    "$stage/share/doc/rohditor/THIRD_PARTY_LICENSES.txt"

tar -czf "$package_dir/$name.tar.gz" -C "$package_dir" "$name"
printf '%s\n' "$package_dir/$name.tar.gz"
