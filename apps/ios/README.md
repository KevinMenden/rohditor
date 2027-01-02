# Rohditor for iPhone

The phone app in Swift and SwiftUI, for iOS 26 or newer. Its image work, the reading of folders and the
sync happen in Rust, in `crates/phone`. It has replaced the Flutter app in `apps/mobile`, which is only for
Android now, and uses its bundle ID, Keychain items and folders, so that an update keeps the sign-in,
photos and edits.

It signs in to OneDrive, syncs while it is open and now and then in the background, shows the folders
and their photos, edits them, copies an edit to others, and shares them with other apps.

The app and the crates it uses are licensed under the [MPL 2.0](../../LICENSE-MPL-2.0), unlike the rest
of Rohditor.

## Where things are

| Folder | What is in it |
| --- | --- |
| `App/` | The app: a folder for each feature with its views. `Look/` has the colors and controls they share, `System/` what only iOS can do (Keychain, network, sign-in page). |
| `RohditorKit/` | A Swift package with everything but the screens. It compiles on Linux too, so its tests need no Mac. |
| `RohditorKit/Sources/RohditorPhone/` | The Swift side of `crates/phone`, written by [UniFFI](https://mozilla.github.io/uniffi-rs/) in the build and not checked in. |
| `AppTests/` | Tests of what is in `App/` but is no screen. |
| `UITests/` | Goes through the screens in the simulator, and takes screenshots. |
| `photos/` | Sample photos for the tests. |
| `project.yml` | What [XcodeGen](https://github.com/yonaskolb/XcodeGen) writes the Xcode project from, which is not checked in either. |

Views only show state and pass on what the user does. The state is in `@Observable` classes of
`RohditorKit`, which get the network and the Keychain passed in, so that tests can put something else in
their place. Calls into Rust that may take long go through `RustQueue`: they would block the threads that
Swift's `async` functions share.

An adjustment is made in Rust, with its range and order. Swift only adds its name, section and number format,
in `RohditorKit/Sources/RohditorKit/Edit/AdjustmentStyle.swift`, and does not compile without them.
Black and white mode is changed in Rust too. Its state is in `EditState`, which also leaves out adjustments
whose recipe section has no effect, such as Saturation, Vibrance and the color mixer in black and white mode.

The Auto button sets the light with `rohditor_core::auto_tone`, from a small render of the photo
(`set_auto_tone` in `crates/phone/src/open_photo.rs`).

A tool is a folder in `App/Edit/` with controls of its own, such as `Adjust/` and `Crop/`, and a case of
`EditTool`, which the bar at the bottom of `EditPage` chooses from. All tools change the same `ViewedPhoto`,
which has the undo steps and saves.

The tool `Adjust/` has a place in that bar for each `AdjustmentSection`. The color mixer (`ColorMixer.swift`)
takes the place of the other color sliders while it is open, so that the photo keeps its size. An `AdjustmentSlider` looks like one of
the desktop app. `App/Edit/Dial.swift` is for a value that needs a finer hand, such as the angle that
straightens the photo. Both move with a `DialDrag`, which catches at the value that a reset gives.

The crop frame is moved in Swift (`RohditorKit/Sources/RohditorKit/Edit/Crop/`): what the finger holds, the
aspect and the smallest size. Rust keeps the frame inside the photo, and turns the frame with the photo. It also has the
math to straighten, turn and mirror.
While the crop tool is open, `PhotoRenderer` renders all of the photo, without the vignette.

A copied edit is in `EditClipboard`, for as long as the app runs. Which settings it has is decided in Rust,
in `crates/phone/src/copied_edit.rs`. The viewer pastes it to its `ViewedPhoto` as an undo step, and the library
to the files of the selected photos with a `PasteJob`, which it keeps for all pages. A LUT is left out where the folder of a photo does not
have it, because the sync does not upload LUTs.

## How fast the sliders are

Hold the text at the top of the license page to show a switch. With it on, the edit page shows how long the
last render took, how long it took from the last move of the finger until it was on the screen, and how many
frames came late since the slider was touched.

## Build and run

On a Mac with Apple Silicon and Xcode 26:

```sh
brew install xcodegen
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
cd apps/ios
./build-rust.sh simulator    # and `device` for an iPhone; again after a change to the Rust code
xcodegen                     # again after adding or removing a file
open Rohditor.xcodeproj
```

### On your own iPhone

A free Apple account is enough. The app then stops opening after 7 days, until you run it again, and
a free account can use up to 3 devices.

1. In Xcode, add your Apple account under Settings > Accounts.
2. Create `Local.xcconfig` here (git ignores it) with your team and a bundle id of your own.
   Apple lets only one team use a bundle id at a time, so leave the app's real one free:

   ```
   DEVELOPMENT_TEAM = <team id>
   PRODUCT_BUNDLE_IDENTIFIER = <something of yours>.rohditorMobile
   ```

   The team id is the "Organizational Unit" of your "Apple Development" certificate in Keychain
   Access. Xcode creates the certificate under Settings > Accounts > Manage Certificates.
3. Connect the iPhone, trust the Mac, and turn on Settings > Privacy & Security > Developer Mode.
4. Choose the iPhone in Xcode and run the app.
5. The first time, trust the developer on the iPhone under Settings > General > VPN & Device
   Management.

### The background sync

The app gets a few seconds to sync when it is left. After that iOS decides when it may sync, for less than
30 seconds each time, and learns from how often you open the app. It never does so after the app was swiped
away in the app switcher, until you open it again, nor in Low Power Mode or with Settings > General >
Background App Refresh off. The simulator doesn't do it either. The OneDrive page says how often it happened
in the last 24 hours. To run it at once on an iPhone that is connected to Xcode, open the app, leave it, pause
it in the debugger, enter this, and continue:

```
e -l objc -- (void)[[BGTaskScheduler sharedScheduler] _simulateLaunchForTaskWithIdentifier:@"io.github.kevinmenden.rohditor.regular-sync"]
```

## Photos to look at

Until you choose a OneDrive folder in the app, it shows the smart previews (`.rohsmart`), sidecars
(`.rohdit`) and LUTs (`.rohlut`) in its own `photos` folder. Copy some there, then pull the library down:

```sh
data=$(xcrun simctl get_app_container booted io.github.kevinmenden.rohditorMobile data)
cp photos/*.rohsmart "$data/Documents/photos/"
```

For an iPhone, select it in Finder, open Files, and drag a folder named `photos` onto Rohditor.

## Test

`RohditorKit`, on a Mac or on Linux with Swift 6.4, for example in the Docker image `swift:6.4.4-noble`:

```sh
./build-rust.sh linux        # `mac` on a Mac
cd RohditorKit && swift test -Xlinker -L"$PWD/../build/rust/linux"    # `rust/mac` on a Mac
```

The app, in the simulator:

```sh
xcodebuild test -project Rohditor.xcodeproj -scheme Rohditor \
    -destination "platform=iOS Simulator,name=iPhone 17"
```

`.github/workflows/ios.yml` runs both for a pull request, and keeps the screenshots of the UI test in the
artifact `iphone-app-screenshots`. It also checks the format:

```sh
git ls-files -z '*.swift' | xargs -0 swift format --in-place
```

After a change to the Rust crates in the app, `scripts/phone-app-licenses.sh` updates the license page.

## TestFlight, without a Mac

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
