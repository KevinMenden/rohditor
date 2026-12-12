#!/usr/bin/env bash
# #366 spike: build the guest components, then print the benchmark tables.
set -euo pipefail
cd "$(dirname "$0")"
rustup target add wasm32-wasip2 >/dev/null
build_guest() { # <output> <features> <rustflags>
    (cd guest && RUSTFLAGS="$3" cargo build --release --target wasm32-wasip2 --features "$2" -q)
    cp guest/target/wasm32-wasip2/release/spike_guest.wasm "$1"
}
build_guest point.wasm "" ""
build_guest spatial.wasm spatial ""
build_guest identity.wasm identity ""
build_guest point-simd.wasm "" "-C target-feature=+simd128"
build_guest spatial-simd.wasm spatial "-C target-feature=+simd128"
cargo build --release -q -p spike-host -p bindgen-check
./target/release/spike-host .
./target/release/overhead .
