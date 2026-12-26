#!/bin/sh
# Makes target/Ribbon.app from a release build, with the icon and the types of the books that Ribbon opens.
set -eu
cd "$(dirname "$0")/.."

app=target/Ribbon.app
icons=target/Ribbon.iconset
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)

cargo build --release --locked

rm -rf "$app" "$icons"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$icons"
cp target/release/Ribbon "$app/Contents/MacOS/Ribbon"
cp assets/fonts/OFL-*.txt "$app/Contents/Resources/"

for size in 16 32 128 256 512; do
    sips -z $size $size assets/logo/icon.png --out "$icons/icon_${size}x$size.png" > /dev/null
    sips -z $((size * 2)) $((size * 2)) assets/logo/icon.png --out "$icons/icon_${size}x$size@2x.png" > /dev/null
done
iconutil --convert icns "$icons" --output "$app/Contents/Resources/Ribbon.icns"
rm -rf "$icons"

cat > "$app/Contents/Info.plist" << PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Ribbon</string>
    <key>CFBundleDisplayName</key><string>Ribbon</string>
    <key>CFBundleIdentifier</key><string>com.ephraimduncan.ribbon</string>
    <key>CFBundleExecutable</key><string>Ribbon</string>
    <key>CFBundleIconFile</key><string>Ribbon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$(git rev-list --count HEAD)</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.books</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSAppleEventsUsageDescription</key><string>Ribbon uses Finder to move the books that you remove to the Trash.</string>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key><string>Ebook</string>
            <key>CFBundleTypeRole</key><string>Viewer</string>
            <key>LSHandlerRank</key><string>Alternate</string>
            <key>CFBundleTypeExtensions</key>
            <array><string>epub</string><string>mobi</string><string>azw3</string><string>fb2</string></array>
        </dict>
    </array>
</dict>
</plist>
PLIST

# The hardened runtime is necessary for a notarization. It stops a request to Finder if the app does not have the entitlement.
if [ -n "${RIBBON_SIGN:-}" ]; then
    codesign --force --options runtime --timestamp --entitlements scripts/ribbon.entitlements --sign "$RIBBON_SIGN" "$app"
else
    codesign --force --sign - "$app"
fi
echo "$app $version"
