#!/bin/sh
# Складывает готовый target/release/lasysmm и ffmpeg в один файл. Зовёт его dev/AppImage.Dockerfile.
set -eu
app=$(mktemp -d)
trap 'rm -rf "$app"' EXIT
mkdir -p "$app/usr/bin" "$(dirname "$2")"
cp "$1" /ffmpeg/bin/ffmpeg /ffmpeg/bin/ffprobe "$app/usr/bin/"
cp /ffmpeg/LICENSE.txt "$app/ffmpeg-LICENSE.txt"
sh dev/skill-licenses.sh "$app/skills"
cp apps/desktop/assets/app/lasysmm.desktop apps/desktop/assets/app/lasysmm.svg "$app/"
ln -s usr/bin/lasysmm "$app/AppRun"
ARCH=x86_64 appimagetool --appimage-extract-and-run --runtime-file /appimage-runtime "$app" "$2"
