#!/usr/bin/env bash
# Rebuild the test component the plugin host's tests load (test-plugin/plugin.wasm).
set -euo pipefail
cd "$(dirname "$0")"
rustup target add wasm32-wasip2 >/dev/null
cargo build --manifest-path guest/Cargo.toml --release --target wasm32-wasip2 --locked
cp guest/target/wasm32-wasip2/release/rohditor_plugin_test_guest.wasm test-plugin/plugin.wasm
