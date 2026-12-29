#!/bin/sh
# Mac: собирает dist/lasysmm.dmg. Нужны Xcode, ffmpeg и ffprobe без внешних библиотек в FFMPEG_DIR,
# сертификат в SIGN_AS («Developer ID Application: …») и профиль notarytool в NOTARY_PROFILE.
set -eu
cd "$(dirname "$0")/.."
app=dist/lasysmm.app
cargo build --release --locked -p lasysmm
rm -rf "$app" dist/lasysmm.dmg
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist/lasysmm.iconset
cp target/release/lasysmm "$FFMPEG_DIR/ffmpeg" "$FFMPEG_DIR/ffprobe" "$app/Contents/MacOS/"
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
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
for binary in ffmpeg ffprobe lasysmm; do
    codesign --force --options runtime --timestamp --sign "$SIGN_AS" "$app/Contents/MacOS/$binary"
done
codesign --force --options runtime --timestamp --sign "$SIGN_AS" "$app"
hdiutil create -volname lasysmm -srcfolder "$app" -format UDZO dist/lasysmm.dmg
codesign --sign "$SIGN_AS" dist/lasysmm.dmg
xcrun notarytool submit dist/lasysmm.dmg --keychain-profile "$NOTARY_PROFILE" --wait
xcrun stapler staple dist/lasysmm.dmg
rm -rf dist/lasysmm.iconset dist/lasysmm.svg.png
