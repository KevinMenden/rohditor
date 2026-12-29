#!/bin/bash
# Signs an unsigned archive and uploads it to TestFlight. Usage: upload-testflight.sh <archive>
# For the Swift app and the Flutter app, which are the same app to Apple.
#
# Apple holds the certificate and makes the provisioning profile ("cloud signing"), so all this needs
# is an App Store Connect API key, in APPLE_TEAM_ID, ASC_KEY_ID, ASC_ISSUER_ID and ASC_API_KEY_P8 (the
# text of the .p8 file).
set -euo pipefail

archive=$1
for name in APPLE_TEAM_ID ASC_KEY_ID ASC_ISSUER_ID ASC_API_KEY_P8; do
    if [[ -z "${!name:-}" ]]; then
        echo "error: $name is not set (apps/ios/README.md says where it comes from)" >&2
        exit 1
    fi
done

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# altool looks for the key under this name in API_PRIVATE_KEYS_DIR.
key="$work/AuthKey_$ASC_KEY_ID.p8"
(umask 077 && printf '%s\n' "$ASC_API_KEY_P8" > "$key")

cat > "$work/ExportOptions.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>method</key>
	<string>app-store-connect</string>
	<key>signingStyle</key>
	<string>automatic</string>
	<key>teamID</key>
	<string>$APPLE_TEAM_ID</string>
	<key>manageAppVersionAndBuildNumber</key>
	<false/>
</dict>
</plist>
PLIST

xcodebuild -exportArchive -archivePath "$archive" -exportPath "$work/export" \
    -exportOptionsPlist "$work/ExportOptions.plist" -allowProvisioningUpdates \
    -authenticationKeyPath "$key" -authenticationKeyID "$ASC_KEY_ID" \
    -authenticationKeyIssuerID "$ASC_ISSUER_ID"

# An archive without a signature can lose entitlements here. The app needs its identifier to store the
# OneDrive sign-in in the Keychain.
ipa=("$work"/export/*.ipa)
unzip -q "${ipa[0]}" -d "$work/ipa"
codesign --display --entitlements - --xml "$work"/ipa/Payload/*.app > "$work/entitlements.plist"
plutil -p "$work/entitlements.plist"
grep -q '<key>application-identifier</key>' "$work/entitlements.plist"

API_PRIVATE_KEYS_DIR="$work" xcrun altool --upload-app --type ios --file "${ipa[0]}" \
    --apiKey "$ASC_KEY_ID" --apiIssuer "$ASC_ISSUER_ID"
