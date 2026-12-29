//! Writes the Swift code that calls this crate (`apps/ios/build-rust.sh` runs it).

fn main() {
    uniffi::uniffi_bindgen_main();
}
