#!/bin/sh
# Checks an unsigned archive for what App Store Connect or TestFlight would only complain about after
# the upload. Usage: check-archive.sh <Runner.xcarchive>
set -eu

app="$1/Products/Applications/Runner.app"
rust="$app/Frameworks/rohditor_mobile.framework"

plutil -p "$app/Info.plist" | grep -E 'CFBundle(Identifier|ShortVersionString|Version)|DTSDKName|ITSApp'
# Without it, every build waits in TestFlight until somebody answers a question in the browser.
test "$(plutil -extract ITSAppUsesNonExemptEncryption raw "$app/Info.plist")" = false
test -f "$rust/rohditor_mobile"

# Apple wants a reason for each use of these functions. Those of Rust's standard library and our
# crates are in the privacy manifest that build-rust.sh writes; a new kind needs an entry there.
manifest="$rust/PrivacyInfo.xcprivacy"
plutil -lint "$manifest"
symbols=$(nm -u "$rust/rohditor_mobile")
declared() {
    if echo "$symbols" | grep -E "^ *_($2)\$" && ! grep -q "$1" "$manifest"; then
        echo "error: the Rust library uses the functions above, but $manifest lacks $1" >&2
        exit 1
    fi
}
declared NSPrivacyAccessedAPICategoryFileTimestamp \
    'l?stat|fstat|fstatat|getattrlist(at|bulk)?|fgetattrlist'
declared NSPrivacyAccessedAPICategorySystemBootTime 'mach_absolute_time'
declared NSPrivacyAccessedAPICategoryDiskSpace 'f?statv?fs|getattrlist(at|bulk)?|fgetattrlist'
