#!/bin/sh
# Mac: собирает ffmpeg и ffprobe без внешних библиотек в папку $1. Готовые сборки с --enable-nonfree раздавать нельзя.
set -eu
version=9.1
sha256=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
x264=b35605ace3ddf7c1a5d67a2eb553f034aef41d55
export MACOSX_DEPLOYMENT_TARGET=13.0
mkdir -p "$1"
out=$(cd "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
curl -fsSL --retry 3 -o ffmpeg.tar.xz "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz"
echo "$sha256  ffmpeg.tar.xz" | shasum -a 256 -c -
tar -xf ffmpeg.tar.xz
git init -q x264
git -C x264 fetch -q --depth 1 https://code.videolan.org/videolan/x264.git "$x264"
git -C x264 checkout -q FETCH_HEAD
jobs=$(sysctl -n hw.ncpu)
(cd x264 && ./configure --prefix="$work/lib" --enable-static --enable-pic --disable-cli && make -j"$jobs" install)
cd "ffmpeg-$version"
# Без --disable-autodetect подцепятся библиотеки Homebrew, которых у других нет.
./configure --disable-autodetect --enable-zlib --enable-gpl --enable-libx264 \
    --disable-doc --disable-ffplay --disable-network \
    --extra-cflags="-I$work/lib/include" --extra-ldflags="-L$work/lib/lib"
make -j"$jobs" ffmpeg ffprobe
cp ffmpeg ffprobe "$out/"
cp COPYING.GPLv2 "$out/LICENSE.txt"
