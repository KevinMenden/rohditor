#!/usr/bin/env bash
# Build Rohditor.app for Apple Silicon and pack it into a disk image:
# target/package/Rohditor-<version>-macos-arm64.dmg.
#
# The app is ad-hoc signed only, not notarized (#279): Apple Silicon refuses to run unsigned code,
# and an ad-hoc signature needs no developer account. macOS still blocks the downloaded app on
# first launch until the user allows it (see the README).
#
# Needs the tools of scripts/third-party-licenses.sh (jq and cargo-about).
#
# assets/app-icons/violet.icns is assets/app-icons/violet.svg drawn at 824 px on a transparent
# 1024 px canvas (Apple's icon grid), at the sizes Pillow writes into an .icns.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
project_root=$(cd -- "$script_dir/.." && pwd)
build_dir="$project_root/target/release"
package_dir="$project_root/target/package"
app="$package_dir/Rohditor.app"
executable=rohditor-desktop

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

# The workspace version, shared by every crate.
workspace_version() {
    sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$project_root/Cargo.toml"
}

# The `@rpath/` libraries that the Mach-O file `$1` links, by file name. A dylib's first
# `otool -L` line is its own install name, which `otool -D` prints; leave it out.
rpath_dependencies() {
    local own_id
    own_id=$(otool -D "$1" | sed -n '2p')
    otool -L "$1" | awk 'NR > 1 { print $1 }' | grep '^@rpath/' | grep -vxF "$own_id" \
        | sed 's|^@rpath/||' || true
}

# Copy every library the binary needs through its rpath (ONNX Runtime's Dawn, and whatever those
# libraries need in turn) from the build directory into Contents/Frameworks. The binary's rpath
# (.cargo/config.toml) includes @executable_path/../Frameworks.
copy_frameworks() {
    local frameworks="$app/Contents/Frameworks"
    # A worklist that only grows; indexing it also works in macOS's bash 3.2.
    local pending=("$app/Contents/MacOS/$executable")
    local next=0
    while ((next < ${#pending[@]})); do
        local file=${pending[next]}
        next=$((next + 1))
        local library
        while read -r library; do
            [[ -n "$library" && ! -e "$frameworks/$library" ]] || continue
            [[ -e "$build_dir/$library" ]] || fail "Expected $library in $build_dir (copied there by the build)"
            cp "$build_dir/$library" "$frameworks/"
            pending+=("$frameworks/$library")
        done < <(rpath_dependencies "$file")
    done
}

write_info_plist() {
    local version=$1
    cat >"$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>Rohditor</string>
    <key>CFBundleDisplayName</key>
    <string>Rohditor</string>
    <key>CFBundleIdentifier</key>
    <string>io.github.kevin.rohditor</string>
    <key>CFBundleExecutable</key>
    <string>$executable</string>
    <key>CFBundleIconFile</key>
    <string>Rohditor</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleShortVersionString</key>
    <string>$version</string>
    <key>CFBundleVersion</key>
    <string>$version</string>
    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.photography</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF
    plutil -lint "$app/Contents/Info.plist"
}

# Ad-hoc sign from the inside out: the libraries first, then the bundle, which seals them.
sign_app() {
    local library
    for library in "$app/Contents/Frameworks"/*; do
        codesign --force --sign - "$library"
    done
    codesign --force --sign - "$app"
    codesign --verify --strict --verbose=2 "$app"
}

# A disk image with the app and a link to /Applications to drag it onto.
create_dmg() {
    local version=$1 dmg=$2
    local staging="$package_dir/dmg"
    rm -rf "$staging"
    mkdir -p "$staging"
    cp -R "$app" "$staging/"
    ln -s /Applications "$staging/Applications"
    hdiutil create -volname "Rohditor $version" -srcfolder "$staging" -ov -format UDZO "$dmg"
    rm -rf "$staging"
}

[[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] \
    || fail 'Rohditor.app is built on Apple Silicon macOS only (#279)'

version=$(workspace_version)
[[ -n "$version" ]] || fail "No [workspace.package] version in $project_root/Cargo.toml"

cargo build --release --locked -p rohditor-desktop --manifest-path "$project_root/Cargo.toml"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Frameworks"
cp "$build_dir/$executable" "$app/Contents/MacOS/"
cp "$project_root/assets/app-icons/violet.icns" "$app/Contents/Resources/Rohditor.icns"
cp "$project_root/LICENSE" "$project_root/LICENSE-MPL-2.0" "$project_root/THIRD_PARTY_NOTICES.md" \
    "$app/Contents/Resources/"
"$script_dir/third-party-licenses.sh" aarch64-apple-darwin \
    "$app/Contents/Resources/THIRD_PARTY_LICENSES.txt"
copy_frameworks
write_info_plist "$version"
sign_app

# dyld stops before main if a library is not found inside the bundle.
"$app/Contents/MacOS/$executable" --version

dmg="$package_dir/Rohditor-$version-macos-arm64.dmg"
create_dmg "$version" "$dmg"
printf 'Packaged %s\n' "$dmg"
