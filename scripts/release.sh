#!/bin/sh
# Makes the download for the version in Cargo.toml: a signed and notarized Ribbon.app in a zip file, in a draft release on GitHub.
# It uses a "Developer ID Application" certificate in the keychain, and `asc` with an App Store Connect key.
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
zip=target/Ribbon-$version.zip

pack() {
    rm -f "$zip"
    ditto -c -k --keepParent target/Ribbon.app "$zip"
}

RIBBON_SIGN="Developer ID Application" ./scripts/macos-app.sh
pack
asc notarization submit --file "$zip" --wait
xcrun stapler staple target/Ribbon.app
spctl --assess --type execute --verbose target/Ribbon.app
pack
gh release create "v$version" "$zip" --draft --target "$(git rev-parse HEAD)" --title "Ribbon $version" --generate-notes
