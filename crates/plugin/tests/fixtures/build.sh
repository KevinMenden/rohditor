#!/usr/bin/env bash
# Rebuild the test components: test-plugin/plugin.wasm, which the plugin host's tests load,
# saturation-plugin/plugin.wasm, which rohditor-core compares with its built-in Saturation,
# export-plugin/plugin.wasm, whose export formats the tests of every export path use, and
# command-plugin/plugin.wasm, whose commands the tests of the host, the engine and the apps run.
set -euo pipefail
cd "$(dirname "$0")"
rustup target add wasm32-wasip2 >/dev/null

# build <guest folder> <built file> <plugin folder>
build() {
    cargo build --manifest-path "$1/Cargo.toml" --release --target wasm32-wasip2 --locked
    cp "$1/target/wasm32-wasip2/release/$2" "$3/plugin.wasm"
}

build guest rohditor_plugin_test_guest.wasm test-plugin
build saturation-guest rohditor_plugin_saturation_guest.wasm saturation-plugin
build export-guest rohditor_plugin_export_guest.wasm export-plugin
build command-guest rohditor_plugin_command_guest.wasm command-plugin
