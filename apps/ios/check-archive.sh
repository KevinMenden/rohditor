#!/bin/bash
# Checks an unsigned archive for what App Store Connect or TestFlight would only complain about after
# the upload. Usage: check-archive.sh <Rohditor.xcarchive>
set -euo pipefail

app="$1/Products/Applications/Rohditor.app"

plutil -p "$app/Info.plist" | grep -E 'CFBundle(Identifier|ShortVersionString|Version)|DTSDKName|ITSApp'
# Another id would be another app, without the photos and the sign-in of this one.
test "$(plutil -extract CFBundleIdentifier raw "$app/Info.plist")" = io.github.kevinmenden.rohditorMobile
# Without it, every build waits in TestFlight until somebody answers a question in the browser.
test "$(plutil -extract ITSAppUsesNonExemptEncryption raw "$app/Info.plist")" = false
# iOS stops the app without it when "Save Image" is chosen in the share sheet.
plutil -extract NSPhotoLibraryAddUsageDescription raw "$app/Info.plist"
# iOS stops an app that asks for a background task without this.
test "$(plutil -extract BGTaskSchedulerPermittedIdentifiers.0 raw "$app/Info.plist")" \
    = io.github.kevinmenden.rohditor.regular-sync
test -f "$app/Licenses/rust_crates.json"

# Apple wants a reason for each use of these functions, which PrivacyInfo.xcprivacy gives. A new kind
# needs an entry there.
manifest="$app/PrivacyInfo.xcprivacy"
plutil -lint "$manifest"
symbols=$(nm -u "$app/Rohditor")
declared() {
    if grep -E "^ *_($2)\$" <<<"$symbols" && ! grep -q "$1" "$manifest"; then
        echo "error: the app uses the functions above, but $manifest lacks $1" >&2
        exit 1
    fi
}
declared NSPrivacyAccessedAPICategoryFileTimestamp \
    'l?stat|fstat|fstatat|getattrlist(at|bulk)?|fgetattrlist'
declared NSPrivacyAccessedAPICategorySystemBootTime 'mach_absolute_time'
declared NSPrivacyAccessedAPICategoryDiskSpace 'f?statv?fs|getattrlist(at|bulk)?|fgetattrlist'
