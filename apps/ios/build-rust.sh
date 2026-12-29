#!/bin/bash
# Builds the Rust library of the app and writes the Swift code that calls it into RohditorKit.
# Usage: build-rust.sh <device|simulator|mac|linux>
#
# Run it before Xcode or `swift test`, and again after a change to crates/phone or a crate below it.
# Always a release build for phones: image code is too slow in debug.
set -euo pipefail

cd "$(dirname "$0")"
kit=RohditorKit/Sources
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/../../target}"
# The library has to run on the same versions of iOS as the app (project.yml).
export IPHONEOS_DEPLOYMENT_TARGET=26.0

build=(cargo rustc --locked --package rohditor-phone --features uniffi --lib --crate-type staticlib)
case "${1:-}" in
    device) build+=(--release --target aarch64-apple-ios) output=aarch64-apple-ios/release ;;
    simulator) build+=(--release --target aarch64-apple-ios-sim) output=aarch64-apple-ios-sim/release ;;
    # For the tests of RohditorKit.
    mac | linux) output=debug ;;
    *)
        echo "Usage: build-rust.sh <device|simulator|mac|linux>" >&2
        exit 1
        ;;
esac
"${build[@]}"
library="$CARGO_TARGET_DIR/$output/librohditor_phone.a"

# Beside the others, so that Xcode finds the one for the platform it builds for.
mkdir -p "build/rust/$1"
cp "$library" "build/rust/$1/"

generated=$(mktemp -d)
trap 'rm -rf "$generated"' EXIT
cargo run --locked --package rohditor-phone --features uniffi-bindgen --bin uniffi-bindgen -- \
    generate "$library" --language swift --no-format --out-dir "$generated"
# Only what changed, so that Swift does not compile the rest again.
update() { cmp -s "$1" "$2" || cp "$1" "$2"; }
mkdir -p "$kit/RohditorPhone"
update "$generated/RohditorPhone.swift" "$kit/RohditorPhone/RohditorPhone.swift"
update "$generated/RohditorPhoneFFI.h" "$kit/RohditorPhoneFFI/RohditorPhoneFFI.h"
