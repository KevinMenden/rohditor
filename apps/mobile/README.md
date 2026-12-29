# Phone app

A Flutter app whose image work happens in Rust (`rohditor-mobile` in `rust/`). It shows the photos
of a folder and its subfolders with their edits, except rejected ones, and one of them at a time to zoom into, edit lightly
and share to other apps, with a swipe or the filmstrip to the next. Several can be selected and shared
together. It syncs them with a folder in OneDrive and its subfolders, also while it is not open.

The app and the crates it uses are licensed under the [MPL 2.0](../../LICENSE-MPL-2.0), unlike the
rest of Rohditor.

## Set up

Flutter 3.50.4 (`.github/workflows/mobile.yml` pins the version CI uses), and for Android:

- A JDK 17 or 21.
- The Android SDK with the platform, build tools and NDK that Flutter asks for (`flutter doctor`),
  and an emulator image or a phone. Set `ANDROID_HOME` to the SDK.
- `rustup target add aarch64-linux-android x86_64-linux-android`
- `cargo install --locked cargo-ndk@4.1.2 flutter_rust_bridge_codegen@2.13.0`

For iOS, on a Mac with Apple Silicon:

- Xcode with an iOS simulator (`flutter doctor`).
- `sudo xcode-select -s /Applications/Xcode.app/Contents/Developer`. With only the Command Line Tools
  selected, the build cannot find the iOS SDK and fails with misleading errors ("No element", or a
  missing Development Team).
- `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`

## Build and run on Android

Run these in `apps/mobile`. Gradle builds the Rust library with `cargo-ndk` on every build.

```sh
flutter run                # debug, on the running emulator or connected phone
flutter run --profile      # for timings
flutter build apk --debug --target-platform android-arm64,android-x64
```

Always pass `--target-platform` to `flutter build apk`: without it the APK also claims to support
32-bit phones, for which there is no Rust library.

## Build and run on iOS

Run these in `apps/mobile`. Xcode builds the Rust library with `ios/build-rust.sh` on every build
and puts it into the app as a framework.

```sh
open -a Simulator && flutter run          # debug, in the simulator
flutter build ipa --no-codesign           # what CI builds
```

### On your own iPhone

A free Apple account is enough. The app then stops opening after 7 days, until you run it again, and
a free account can use up to 3 devices.

1. In Xcode, add your Apple account under Settings > Accounts.
2. Create `ios/Flutter/Local.xcconfig` (git ignores it) with your team and a bundle id of your own.
   Apple lets only one team use a bundle id at a time, so leave the app's real one free:

   ```
   DEVELOPMENT_TEAM = <team id>
   PRODUCT_BUNDLE_IDENTIFIER = <something of yours>.rohditorMobile
   ```

   The team id is the "Organizational Unit" of your "Apple Development" certificate in Keychain
   Access. Xcode creates the certificate under Settings > Accounts > Manage Certificates.
3. Connect the iPhone, trust the Mac, and turn on Settings > Privacy & Security > Developer Mode.
4. `flutter run --profile` (or `--release`). A debug build only opens while the Mac is attached.
5. The first time, trust the developer on the iPhone under Settings > General > VPN & Device
   Management.

### TestFlight, without a Mac

`.github/workflows/testflight.yml` builds the app on GitHub's Macs and uploads it to TestFlight, which
installs it on your iPhone. Start it under
[Actions > TestFlight > Run workflow](https://github.com/KevinMenden/rohditor/actions/workflows/testflight.yml),
from `main`. A build stops opening after 90 days, so upload a new one before that.

Set up once, all in the browser:

1. Join the [Apple Developer Program](https://developer.apple.com/programs/enroll/) (99 € a year). Your
   team id is at developer.apple.com under Membership details.
2. Register the app's bundle id, `io.github.kevinmenden.rohditorMobile`, under Certificates, Identifiers &
   Profiles > Identifiers (App IDs, type App, explicit, no capabilities).
3. In [App Store Connect](https://appstoreconnect.apple.com/apps), add a new iOS app with that bundle id.
4. In the app's TestFlight tab, create a group under Internal Testing with automatic distribution, and
   add yourself. Install the TestFlight app on the iPhone.
5. Under Users and Access > Integrations > App Store Connect API, create a team key with the Admin role.
   Apple's signing service [reportedly refuses](https://developer.apple.com/forums/thread/698117) other
   roles. Download the `.p8` file, which works only once. The key can do nearly everything in your account:
   keep it nowhere but in the next step, and revoke it on the same page if it leaks.
6. On GitHub, under Settings > Environments, create `testflight`. Under Deployment branches and tags,
   allow only `main`. Then add these environment secrets (not repository secrets, which every workflow
   can read):

   | Secret | Value |
   | --- | --- |
   | `APPLE_TEAM_ID` | the team id of step 1 |
   | `ASC_KEY_ID` | the key's id |
   | `ASC_ISSUER_ID` | the issuer id above the list of keys |
   | `ASC_API_KEY_P8` | the whole text of the `.p8` file |

## Photos to look at

Until you choose a OneDrive folder in the app, it reads smart previews (`.rohsmart`), sidecars (`.rohdit`)
and LUTs (`.rohlut`) from its own `photos` folder, which it creates on the first start. Copy them there, then pull the library down:

```sh
# Android
adb push my-photos/. /sdcard/Android/data/io.github.kevinmenden.rohditor_mobile/files/photos/
# iOS simulator
data=$(xcrun simctl get_app_container booted io.github.kevinmenden.rohditorMobile data)
cp my-photos/* "$data/Documents/photos/"
```

For an iPhone, select it in Finder, open Files, and drag a folder named `photos` onto Rohditor.

Edits made on the phone are written to the sidecars there. Copy that folder back
to get them, on Android with `adb pull`.

The viewer logs how long each render took (`viewer: ...` in the output of `flutter run`).

## The look

Colors, buttons and text styles that all pages share are in `lib/look/`. Around photos everything is
neutral, and violet is only for the main action and the changed part of a value.

## Sign in to OneDrive

The cloud button above the photos leads to the sign-in and the folder that holds the photos. The app
syncs that folder. The client ID and the other settings of the app registration are in
`lib/cloud/onedrive_config.dart`; the redirect URI's scheme is also in
`android/app/build.gradle.kts`. The registration needs the redirect URI twice: with a slash at the end
for iOS, and without for Android.

On Android, WorkManager also syncs after the app was left, as soon as there is a connection, and
every few hours on Wi-Fi (`lib/cloud/background_sync.dart`). To run that work at once, look up the
job's number with `adb shell dumpsys jobscheduler | grep rohditor_mobile`, then:

```sh
# Before Android 14 without `-n ...`.
adb shell cmd jobscheduler run -f -n androidx.work.systemjobscheduler \
    io.github.kevinmenden.rohditor_mobile <number>
```

On iOS, the app gets a few seconds to sync when it is left. After that iOS decides when it may sync,
for less than 30 seconds each time, and learns from how often you open the app. It never does so after
the app was swiped away in the app switcher, until you open it again, nor in Low Power Mode or with
Settings > General > Background App Refresh off. The simulator doesn't do it either. The cloud page
says how often it happened in the last 24 hours. To run it at once on an iPhone that is connected to
Xcode, open the app, leave it, pause it in the debugger, enter this, and continue:

```
e -l objc -- (void)[[BGTaskScheduler sharedScheduler] _simulateLaunchForTaskWithIdentifier:@"io.github.kevinmenden.rohditor.regular-sync"]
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

On a Mac, this starts the app in a running simulator with the photos of `integration_test/photos`, and
writes screenshots. Without a Mac, run the workflow
[iOS simulator](https://github.com/KevinMenden/rohditor/actions/workflows/ios-simulator.yml) and
download them from its run.

```sh
mkdir -p /tmp/screenshots
flutter test integration_test/screenshots_test.dart -d <simulator> \
    --dart-define=SAMPLES="$PWD/integration_test/photos" --dart-define=SCREENSHOTS=/tmp/screenshots
```
