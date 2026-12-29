# Phone app for Android

A Flutter app whose image work happens in Rust (`rohditor-mobile` in `rust/`). It shows the photos
of a folder and its subfolders with their edits, except rejected ones, and one of them at a time to zoom into, edit lightly
and share to other apps, with a swipe or the filmstrip to the next. Several can be selected and shared
together. It syncs them with a folder in OneDrive and its subfolders, also while it is not open.

It is only for Android, and gets no new features. Those go into the Swift app for the iPhone in
[`apps/ios`](../ios/README.md).

The app and the crates it uses are licensed under the [MPL 2.0](../../LICENSE-MPL-2.0), unlike the
rest of Rohditor.

## Set up

Flutter 3.50.4 (`.github/workflows/mobile.yml` pins the version CI uses), and:

- A JDK 17 or 21.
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

Until you choose a OneDrive folder in the app, it reads smart previews (`.rohsmart`), sidecars (`.rohdit`)
and LUTs (`.rohlut`) from its own `photos` folder, which it creates on the first start. Copy them there, then pull the library down:

```sh
adb push my-photos/. /sdcard/Android/data/io.github.kevinmenden.rohditor_mobile/files/photos/
```

Edits made on the phone are written to the sidecars there. Copy that folder back
to get them with `adb pull`.

The viewer logs how long each render took (`viewer: ...` in the output of `flutter run`).

## The look

Colors, buttons and text styles that all pages share are in `lib/look/`. Around photos everything is
neutral, and violet is only for the main action and the changed part of a value.

## Sign in to OneDrive

The cloud button above the photos leads to the sign-in and the folder that holds the photos. The app
syncs that folder. The client ID and the other settings of the app registration are in
`lib/cloud/onedrive_config.dart`; the redirect URI's scheme is also in
`android/app/build.gradle.kts`. The registration has the redirect URI also with a slash at the end, for
the iPhone app.

WorkManager also syncs after the app was left, as soon as there is a connection, and
every few hours on Wi-Fi (`lib/cloud/background_sync.dart`). To run that work at once, look up the
job's number with `adb shell dumpsys jobscheduler | grep rohditor_mobile`, then:

```sh
# Before Android 14 without `-n ...`.
adb shell cmd jobscheduler run -f -n androidx.work.systemjobscheduler \
    io.github.kevinmenden.rohditor_mobile <number>
```

## Change the Rust API

What the app does with photos is in the crate `crates/phone`, which knows nothing of Dart. Dart sees the
functions in `rust/src/api.rs`, which only pass on to it. After changing them, regenerate the bridge (it is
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
cargo test -p rohditor-phone -p rohditor-mobile
```
