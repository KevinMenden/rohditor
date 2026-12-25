#!/usr/bin/env bash
# Install a release build of the desktop app (GPUI, Wayland and X11) and its
# Freedesktop metadata below a user-controlled prefix. The default is ~/.local,
# so no root access is required.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
project_root=$(cd -- "$script_dir/.." && pwd)
install_prefix=${1:-"${HOME}/.local"}
desktop_id=io.github.kevin.rohditor
binary_path=${ROHDITOR_BINARY:-"$project_root/target/release/rohditor-desktop"}

if [[ ! -x "$binary_path" ]]; then
    printf 'Expected an executable release binary at %s\n' "$binary_path" >&2
    printf 'Build one first: cargo build --release --locked -p rohditor-desktop\n' >&2
    exit 1
fi

# The binary links ONNX Runtime's WebGPU provider (Dawn) at load time and finds
# it through its rpath (.cargo/config.toml); without it, the app does not start.
dawn_library="$(dirname -- "$binary_path")/libwebgpu_dawn.so"
if [[ ! -e "$dawn_library" ]]; then
    printf 'Expected %s next to the binary (copied there by the build)\n' "$dawn_library" >&2
    exit 1
fi

install -Dm755 "$binary_path" "$install_prefix/bin/rohditor-desktop"
install -Dm755 "$dawn_library" "$install_prefix/lib/rohditor/libwebgpu_dawn.so"
install -Dm644 "$project_root/assets/$desktop_id.desktop" \
    "$install_prefix/share/applications/$desktop_id.desktop"
# The Violet icon; the other color themes only show theirs inside the app.
install -Dm644 "$project_root/assets/app-icons/violet.svg" \
    "$install_prefix/share/icons/hicolor/scalable/apps/$desktop_id.svg"

install -Dm644 -t "$install_prefix/share/doc/rohditor" "$project_root/LICENSE" \
    "$project_root/LICENSE-MPL-2.0" "$project_root/THIRD_PARTY_NOTICES.md"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$install_prefix/share/applications"
fi

printf 'Installed Rohditor below %s\n' "$install_prefix"
printf 'Ensure %s/bin is on PATH before launching from the desktop menu.\n' "$install_prefix"
