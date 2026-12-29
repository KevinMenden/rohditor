#!/usr/bin/env bash
set -euo pipefail

assert_no_dependencies() {
    local package="$1"
    local forbidden="$2"
    # `--target all` also finds dependencies of other platforms, such as iOS-only ones.
    if cargo tree --locked --target all --edges normal --prefix none --package "$package" \
        | grep -Eq "^(${forbidden}) "; then
        echo "$package has an upward dependency on one of: $forbidden" >&2
        return 1
    fi
}

assert_no_dependencies rohditor-image 'rohditor-(core|demosaic|edit|gpu|raw|engine|cli|desktop)'
assert_no_dependencies rohditor-edit 'rohditor-(core|demosaic|gpu|raw|engine|cli|desktop)'
assert_no_dependencies rohditor-demosaic 'rohditor-(core|edit|gpu|raw|engine|cli|desktop)'
assert_no_dependencies rohditor-neural 'rohditor-(core|edit|gpu|raw|demosaic|engine|cli|desktop)'
assert_no_dependencies rohditor-neural-gpu 'rohditor-(core|edit|gpu|raw|demosaic|engine|cli|desktop)'
assert_no_dependencies rohditor-highlight 'rohditor-(core|demosaic|edit|gpu|raw|engine|cli|desktop)'
assert_no_dependencies rohditor-detail 'rohditor-(core|demosaic|edit|gpu|raw|engine|cli|desktop|highlight|optics|color)'
assert_no_dependencies rohditor-mask 'rohditor-(core|gpu|engine|cli|desktop|raw|demosaic|highlight|optics|detail)'
assert_no_dependencies rohditor-retouch 'rohditor-(core|gpu|engine|cli|desktop|raw|demosaic|highlight|optics|detail)'
assert_no_dependencies rohditor-merge 'rohditor-(core|gpu|engine|app-dirs|cli|desktop|demosaic|edit|highlight|optics|color|look|detail)'
assert_no_dependencies rohditor-gainmap 'rohditor-(core|image|demosaic|edit|gpu|raw|engine|cli|desktop|highlight|optics|color|look|mask|detail|catalog|camera-profile|reference)'
# The phone app edits smart previews, so the format stays free of the RAW side and the pipeline:
# `rohditor-image` is its only workspace dependency.
if cargo tree --locked --target all --edges normal --prefix none --package rohditor-smartpreview \
    | tail -n +2 | grep -E '^rohditor-' | grep -Evq '^rohditor-image '; then
    echo "rohditor-smartpreview depends on a workspace crate other than rohditor-image" >&2
    exit 1
fi
assert_no_dependencies rohditor-lut 'rohditor-(core|image|demosaic|edit|gpu|raw|engine|app-dirs|cli|desktop|mobile|phone|highlight|optics|color|look|mask|detail|catalog)'
# Converts files to recipe values; how presets are stored is the engine's.
assert_no_dependencies rohditor-lightroom-preset 'rohditor-(core|demosaic|gpu|raw|engine|app-dirs|cli|desktop|mobile|phone|highlight|optics|look|detail|catalog)'
assert_no_dependencies rohditor-look 'rohditor-(core|demosaic|gpu|raw|engine|cli|desktop)'
assert_no_dependencies rohditor-optics 'rohditor-(core|gpu|engine|cli|desktop)'
assert_no_dependencies rohditor-raw 'rohditor-(core|demosaic|edit|gpu|engine|cli|desktop)'
assert_no_dependencies rohditor-color 'rohditor-(core|gpu|engine|cli|desktop)'
# The plugin host is a building block: apps pass its directories in (no app-dirs).
assert_no_dependencies rohditor-plugin 'rohditor-(core|gpu|engine|app-dirs|cli|desktop)'
# The phone app reads and writes sidecars, so their format knows only the recipe types.
assert_no_dependencies rohditor-sidecar \
    'rohditor-(core|gpu|engine|app-dirs|cli|desktop|mobile|phone|raw|demosaic|highlight|optics|catalog|detail)'
# Sync knows sidecars as files, and the phone app uses it.
assert_no_dependencies rohditor-cloud \
    'rohditor-(core|gpu|engine|app-dirs|cli|desktop|mobile|phone|raw|demosaic|highlight|optics|catalog|detail)'
assert_no_dependencies rohditor-catalog 'rohditor-(core|gpu|engine|app-dirs|cli|desktop)'
assert_no_dependencies rohditor-core 'rohditor-(gpu|engine|cli|desktop)'
assert_no_dependencies rohditor-gpu 'rohditor-(engine|cli|desktop)'
# Headless GPU export is an application-level dependency; core stays GPU-free.
# The app runtime sits above the processing crates and below the apps.
assert_no_dependencies rohditor-engine 'rohditor-(cli|desktop)'
# The MCP server is app runtime too: it serves the apps and depends on none of them.
assert_no_dependencies rohditor-mcp 'rohditor-(cli|desktop)'
if grep -rl 'rohditor-mcp' --include=Cargo.toml crates | grep -v '^crates/mcp/'; then
    echo "a crate below the apps depends on rohditor-mcp" >&2
    exit 1
fi
# The ACP client stays apart from the rest: frontends connect it to the MCP server.
if cargo tree --locked --target all --edges normal --prefix none --package rohditor-agent \
    | tail -n +2 | grep -Eq '^rohditor-'; then
    echo "rohditor-agent depends on another workspace crate" >&2
    exit 1
fi
assert_no_dependencies rohditor-cli 'rohditor-desktop'
# What the phone app does with photos knows no app, and no bridge to one but UniFFI, which is optional.
assert_no_dependencies rohditor-phone 'rohditor-mobile|flutter_rust_bridge'
# The phone app ships no code derived from RawTherapee or darktable (THIRD_PARTY_NOTICES.md), which
# an app store may not accept, and no desktop runtime.
for package in rohditor-phone rohditor-mobile; do
    assert_no_dependencies "$package" \
        'rohditor-(raw|demosaic|highlight|optics|gpu|engine|app-dirs|cli|desktop)'
done
# The phone app and every workspace crate it uses are MPL-2.0, and so can go into an app store.
phone_tree=$(cargo tree --locked --target all --edges normal,build --prefix none --format '{p}|{l}' \
    --package rohditor-mobile --package rohditor-phone --features rohditor-phone/uniffi)
if grep '^rohditor-' <<<"$phone_tree" | grep -Ev '\|MPL-2\.0( \(\*\))?$'; then
    echo "the phone app uses a workspace crate that is not MPL-2.0 (see AGENTS.md)" >&2
    exit 1
fi
# Nor does it use a library that is only available under the GPL, LGPL or AGPL.
# A GNU license that is one side of an "OR" is taken out first, because the other side can be chosen.
if sed -E 's/ OR [AL]?GPL-[A-Za-z0-9.+-]+//g; s/[AL]?GPL-[A-Za-z0-9.+-]+ OR //g' <<<"$phone_tree" \
    | grep 'GPL'; then
    echo "the phone app uses a library under a GNU license" >&2
    exit 1
fi
# A library that names no license has to be looked at by hand. allo-isolate ships the Apache 2.0 text.
if grep -E '\|( \(\*\))?$' <<<"$phone_tree" | grep -v '^allo-isolate '; then
    echo "the phone app uses a library that names no license" >&2
    exit 1
fi
# It only reads smart previews: writing them needs libjxl, which is C++.
assert_no_dependencies rohditor-mobile 'jpegxl-(rs|sys|src)'
# It renders with core without the `raw` feature, which must leave those crates out as well.
if cargo tree --locked --target all --edges normal --prefix none --package rohditor-core --no-default-features \
    | grep -Eq '^rohditor-(raw|demosaic|highlight|optics) '; then
    echo "rohditor-core without its raw feature depends on a RAW-side crate" >&2
    exit 1
fi
# The shared app directories stay a leaf.
# (`tail` skips the package itself, which `cargo tree` lists first.)
if cargo tree --locked --target all --edges normal --prefix none --package rohditor-app-dirs \
    | tail -n +2 | grep -Eq '^rohditor-'; then
    echo "rohditor-app-dirs depends on another workspace crate" >&2
    exit 1
fi

# Processing crates must stay replaceable-UI friendly: no windowing/toolkit deps.
if grep -rEn '^(eframe|egui|winit|rfd|gpui)[ .=]' --include=Cargo.toml crates; then
    echo "a crate under crates/ depends on a UI toolkit" >&2
    exit 1
fi

# The reference harness is dev-only: only the CLI's developer commands
# (e.g. detail-compare) may depend on it.
if grep -rl 'rohditor-reference' --include=Cargo.toml apps crates \
    | grep -Evq '^(crates/reference|apps/cli)/'; then
    echo "a crate depends on the dev-only rohditor-reference harness" >&2
    exit 1
fi

if grep -Eq 'pub use rohditor_(demosaic|edit|image)' \
    crates/core/src/lib.rs crates/raw/src/lib.rs; then
    echo "found a legacy facade re-export for an extracted crate" >&2
    exit 1
fi

# The engine builds on the lower crates but must not wrap or re-export them.
if grep -rEn 'pub use rohditor_' crates/engine/src; then
    echo "rohditor-engine re-exports a lower crate" >&2
    exit 1
fi

# The project writes "color", not "colour" (see GLOSSARY.md), in identifiers, strings and comments.
if grep -rIin 'colour' crates apps --include='*.rs' --include='*.wgsl' \
    --exclude-dir=vendor --exclude-dir=target; then
    echo 'found "colour": write "color"' >&2
    exit 1
fi

cargo fmt --all --check
# The vendored GPUI renderer (apps/desktop/vendor/gpui_renderer_wgpu) is a workspace member, as every
# path dependency below the root is, but keeps its upstream lints. Its tests are off.
cargo clippy --workspace --exclude gpui_renderer_wgpu --no-deps --all-targets --locked -- -D warnings
# What the phone app builds.
cargo clippy -p rohditor-core --no-default-features --no-deps --locked -- -D warnings
# What the Swift app builds.
cargo clippy -p rohditor-phone --features uniffi-bindgen --all-targets --no-deps --locked -- -D warnings
# --no-fail-fast reports failures from every test binary, not only the first one that fails.
cargo test --workspace --locked --no-fail-fast

# The guest side of plugins (sdk/: the plugin SDK, the template and the reference plugins) is
# its own workspace that builds for wasm32-wasip2. With that target installed (rustup target add
# wasm32-wasip2), lint and test it, then build it and run its plugins in the plugin host.
if rustup target list --installed 2>/dev/null | grep -q '^wasm32-wasip2'; then
    cargo fmt --manifest-path sdk/Cargo.toml --all --check
    cargo clippy --manifest-path sdk/Cargo.toml --target wasm32-wasip2 --all-targets --locked \
        -- -D warnings
    cargo test --manifest-path sdk/Cargo.toml --locked --lib
    cargo test --locked -p rohditor-plugin --test sdk -- --ignored
    # The reference mixer through the default pipeline: preview and export match.
    cargo test --locked -p rohditor-core --test plugins -- --ignored
    # The same through the command line, against an export of the desktop app.
    cargo test --locked -p rohditor-cli --test plugin_cli -- --ignored
else
    echo "skipping sdk/ (the wasm32-wasip2 target is not installed)"
fi

# GPU shaders on a software Vulkan adapter (lavapipe, e.g. Debian/Ubuntu `mesa-vulkan-drivers`):
# the ignored rohditor-gpu tests, except `private_` (RAW corpus), `hardware_` (timings, memory,
# or beyond lavapipe's precision) and `slow_` (large CPU references). A software adapter shows
# that shaders are correct, not how they perform; other machines skip this step.
software_adapter=$(cargo run --quiet --locked -p rohditor-gpu --example software_adapter)
if [ "$software_adapter" = yes ]; then
    cargo test --locked -p rohditor-gpu -p rohditor-neural-gpu --lib -- --ignored \
        --skip ::private_ --skip ::hardware_ --skip ::slow_
    cargo test --locked -p rohditor-engine --lib mask_inference::models::tests -- --ignored
else
    echo "skipping the software-adapter GPU tests (see the reason above)"
fi
