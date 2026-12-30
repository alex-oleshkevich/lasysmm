#!/bin/sh
# Mac: собирает dist/lasysmm.dmg. Нужны Xcode и папка FFMPEG_DIR от dev/ffmpeg-mac.sh. С сертификатом в SIGN_AS
# («Developer ID Application: …») и профилем notarytool в NOTARY_PROFILE подписывает, без них Mac спросит при первом запуске.
set -eu
cd "$(dirname "$0")/.."
app=dist/lasysmm.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
# Второй довод: права, они нужны только тому, кто слушает микрофон.
sign() {
    if [ -n "${SIGN_AS:-}" ]; then
        codesign --force --options runtime --timestamp ${2:+--entitlements "$2"} --sign "$SIGN_AS" "$1"
    else
        codesign --force --sign - "$1"
    fi
}
cargo build --release --locked -p lasysmm
rm -rf "$app" dist/lasysmm.dmg
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist/lasysmm.iconset
cp target/release/lasysmm "$FFMPEG_DIR/ffmpeg" "$FFMPEG_DIR/ffprobe" "$app/Contents/MacOS/"
cp "$FFMPEG_DIR/LICENSE.txt" "$app/Contents/Resources/ffmpeg-LICENSE.txt"
sh dev/skill-licenses.sh "$app/Contents/Resources/skills"
qlmanage -t -s 1024 -o dist apps/desktop/assets/app/lasysmm.svg >/dev/null
for size in 16 32 128 256 512; do
    sips -z $size $size dist/lasysmm.svg.png --out "dist/lasysmm.iconset/icon_${size}x$size.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) dist/lasysmm.svg.png --out "dist/lasysmm.iconset/icon_${size}x$size@2x.png" >/dev/null
done
iconutil -c icns -o "$app/Contents/Resources/lasysmm.icns" dist/lasysmm.iconset
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>lasysmm</string>
<key>CFBundleExecutable</key><string>lasysmm</string>
<key>CFBundleIdentifier</key><string>app.lasysmm</string>
<key>CFBundleIconFile</key><string>lasysmm</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSMicrophoneUsageDescription</key><string>Чтобы надиктовать сообщение.</string>
</dict></plist>
PLIST
for binary in ffmpeg ffprobe; do
    sign "$app/Contents/MacOS/$binary"
done
sign "$app/Contents/MacOS/lasysmm" dev/entitlements.plist
sign "$app" dev/entitlements.plist
codesign --verify --deep --strict "$app"
hdiutil create -volname lasysmm -srcfolder "$app" -format UDZO dist/lasysmm.dmg
if [ -n "${SIGN_AS:-}" ]; then
    codesign --sign "$SIGN_AS" dist/lasysmm.dmg
    xcrun notarytool submit dist/lasysmm.dmg --keychain-profile "$NOTARY_PROFILE" --wait
    xcrun stapler staple dist/lasysmm.dmg
fi
rm -rf dist/lasysmm.iconset dist/lasysmm.svg.png
