#!/usr/bin/env bash
# Build a release of the desktop app and pack it as a Windows (x86_64) zip:
# target/package/Rohditor-<version>-windows-x86_64.zip.
#
# The zip holds one folder, Rohditor-<version>-windows-x86_64/, with rohditor-desktop.exe (icon and
# version info embedded by apps/desktop/build.rs) and the DLLs it loads from its own folder:
# ONNX Runtime's Dawn (`webgpu_dawn.dll`) and its shader compiler. Extract it anywhere and run the
# .exe. There is no installer. The .exe is not code-signed (#279), so SmartScreen warns on first
# launch (see the README).
#
# Runs in Git Bash (the shell of GitHub's Windows runners), which provides the `sed` and `cp`
# used here. It needs 7-Zip (`7z`, installed on those runners) to write the zip,
# and the tools of scripts/third-party-licenses.sh (jq and cargo-about).
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
project_root=$(cd -- "$script_dir/.." && pwd)
build_dir="$project_root/target/release"
package_dir="$project_root/target/package"

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

# All crates share the workspace version (Cargo.toml, [workspace.package]).
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$project_root/Cargo.toml" | tr -d '\r')
[[ -n "$version" ]] || fail 'Could not read the workspace version from Cargo.toml'

case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*) ;;
    *) fail 'The Windows package is built on Windows (the build embeds Windows resources)' ;;
esac
command -v 7z >/dev/null || fail '7z (7-Zip) is needed to write the zip'

cd "$project_root"
cargo build --release --locked -p rohditor-desktop

name="Rohditor-$version-windows-x86_64"
stage="$package_dir/$name"
rm -rf "$stage" "$package_dir/$name.zip"
mkdir -p "$stage"

cp "$build_dir/rohditor-desktop.exe" "$stage/"
# The ort build copies ONNX Runtime's DLLs next to the .exe in target/release. Windows loads them
# from the .exe's folder, so they must sit beside it in the package.
shopt -s nullglob
dlls=("$build_dir"/*.dll)
((${#dlls[@]} > 0)) || fail "Expected ONNX Runtime's DLLs in $build_dir (copied there by the build)"
[[ -e "$build_dir/webgpu_dawn.dll" ]] || fail "Expected webgpu_dawn.dll in $build_dir"
cp "${dlls[@]}" "$stage/"
cp LICENSE LICENSE-MPL-2.0 THIRD_PARTY_NOTICES.md README.md "$stage/"
"$script_dir/third-party-licenses.sh" x86_64-pc-windows-msvc "$stage/THIRD_PARTY_LICENSES.txt"

# Run from the package directory so the archive holds `<name>/...` and no absolute path.
(cd "$package_dir" && 7z a -tzip -bso0 -bsp0 "$name.zip" "$name")
printf '%s\n' "$package_dir/$name.zip"
