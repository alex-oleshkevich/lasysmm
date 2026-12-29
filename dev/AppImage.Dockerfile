# docker build -f dev/AppImage.Dockerfile -t lasysmm-appimage . && docker run --rm lasysmm-appimage > lasysmm-x86_64.AppImage
# Debian 12: приложение запустится и на системах со старой glibc.
FROM rust:1.100-bookworm AS tools
RUN apt-get update && apt-get install -y --no-install-recommends clang cmake pkg-config file \
    libasound2-dev libdbus-1-dev libfontconfig1-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
    && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL -o /usr/local/bin/appimagetool \
    https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage \
    && chmod +x /usr/local/bin/appimagetool
RUN mkdir /ffmpeg && curl -fsSL \
    https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linux64-gpl.tar.xz \
    | tar -xJ -C /ffmpeg --strip-components=1

FROM tools
WORKDIR /src
COPY . .
ARG JOBS=4
RUN cargo build --release --locked -j "$JOBS" -p lasysmm \
    && sh dev/appimage.sh target/release/lasysmm /out/lasysmm-x86_64.AppImage
CMD ["cat", "/out/lasysmm-x86_64.AppImage"]
