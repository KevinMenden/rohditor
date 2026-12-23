# Phone app

A Flutter app whose image work happens in Rust (`rohditor-mobile` in `rust/`). It shows the photos
of a folder with their edits, and one of them to zoom into, rate, label and edit lightly.

## Set up

- Flutter 3.50.4 (`.github/workflows/mobile.yml` pins the version CI uses) and a JDK 17 or 21.
- The Android SDK with the platform, build tools and NDK that Flutter asks for (`flutter doctor`),
  and an emulator image or a phone. Set `ANDROID_HOME` to the SDK.
- `rustup target add aarch64-linux-android x86_64-linux-android`
- `cargo install --locked cargo-ndk@4.1.2 flutter_rust_bridge_codegen@2.13.0`

## Build and run

Run these in `apps/mobile`. Gradle builds the Rust library with `cargo-ndk` on every build.

```sh
flutter run                # debug, on the running emulator or connected phone
flutter run --profile      # for timings
flutter build apk --debug --target-platform android-arm64,android-x64
```

Always pass `--target-platform` to `flutter build apk`: without it the APK also claims to support
32-bit phones, for which there is no Rust library.

## Photos to look at

Until the app can sync, it reads smart previews (`.rohsmart`) and sidecars (`.rohdit`) from its own
`photos` folder, which it creates on the first start. Copy them there, then pull the grid down:

```sh
adb push my-photos/. /sdcard/Android/data/io.github.kevinmenden.rohditor_mobile/files/photos/
```

Edits, ratings and labels made on the phone are written to the sidecars there. `adb pull` that folder
to get them back.

The viewer logs how long each render took (`viewer: ...` in the output of `flutter run`).

## Change the Rust API

Dart sees the functions in `rust/src/api.rs`. After changing them, regenerate the bridge (it is
checked in) and format it with the workspace's edition:

```sh
llvm=$(echo "$ANDROID_HOME"/ndk/28.2.13676358/toolchains/llvm/prebuilt/*)
flutter_rust_bridge_codegen generate --llvm-path "$llvm" \
    --llvm-compiler-opts="-I$(echo "$llvm"/lib/clang/*/include)"
cargo fmt -p rohditor-mobile
```

The generator needs libclang, here the NDK's, because of `full_dep` in `flutter_rust_bridge.yaml`.
That option hands image buffers to Dart without copying them. The default writes them byte by byte,
which is far slower.

## Test

```sh
flutter analyze && flutter test
cargo test -p rohditor-mobile
```
