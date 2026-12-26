#!/bin/sh
# Builds the Rust library and puts it into the app as `rohditor_mobile.framework`, which is where
# `flutter_rust_bridge` looks for it. Xcode runs this in its "Build Rust library" phase.
# Always a release build: image code is too slow in debug.
set -eu

library=rohditor_mobile
case "$PLATFORM_NAME" in
    iphoneos) target=aarch64-apple-ios platform=iPhoneOS ;;
    iphonesimulator) target=aarch64-apple-ios-sim platform=iPhoneSimulator ;;
    *)
        echo "error: no Rust target for $PLATFORM_NAME" >&2
        exit 1
        ;;
esac

# Xcode started from the Dock does not have the shell's PATH.
export PATH="$HOME/.cargo/bin:$PATH"
target_dir="$SRCROOT/../build/rust"
cd "$SRCROOT/../rust"
# Without SDKROOT, which names the iOS SDK: build scripts run on the Mac and need the macOS one.
env -u SDKROOT cargo rustc --release --locked --lib --crate-type cdylib \
    --target "$target" --target-dir "$target_dir" -- \
    -C "link-arg=-Wl,-install_name,@rpath/$library.framework/$library"

framework="$TARGET_BUILD_DIR/$FRAMEWORKS_FOLDER_PATH/$library.framework"
rm -rf "$framework"
mkdir -p "$framework"
cp "$target_dir/$target/release/lib$library.dylib" "$framework/$library"
cat > "$framework/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>$library</string>
	<key>CFBundleIdentifier</key>
	<string>io.github.kevinmenden.rohditorMobile.rust</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>$library</string>
	<key>CFBundlePackageType</key>
	<string>FMWK</string>
	<key>CFBundleShortVersionString</key>
	<string>1.0</string>
	<key>CFBundleSupportedPlatforms</key>
	<array>
		<string>$platform</string>
	</array>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>MinimumOSVersion</key>
	<string>$IPHONEOS_DEPLOYMENT_TARGET</string>
</dict>
</plist>
EOF

# What Apple wants to know about the library: it reads the times and sizes of files in the app's own
# folders (C617.1) and measures how long things take (35F9.1). check-archive.sh notices other uses.
cat > "$framework/PrivacyInfo.xcprivacy" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>NSPrivacyTracking</key>
	<false/>
	<key>NSPrivacyTrackingDomains</key>
	<array/>
	<key>NSPrivacyCollectedDataTypes</key>
	<array/>
	<key>NSPrivacyAccessedAPITypes</key>
	<array>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategoryFileTimestamp</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>C617.1</string>
			</array>
		</dict>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategorySystemBootTime</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>35F9.1</string>
			</array>
		</dict>
	</array>
</dict>
</plist>
EOF

# Xcode signs only the frameworks it embeds itself. There is no identity with `--no-codesign`.
if [ -n "${EXPANDED_CODE_SIGN_IDENTITY:-}" ]; then
    codesign --force --sign "$EXPANDED_CODE_SIGN_IDENTITY" "$framework"
fi
