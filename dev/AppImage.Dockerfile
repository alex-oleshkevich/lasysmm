# docker build -f dev/AppImage.Dockerfile -t lasysmm-appimage . && docker run --rm lasysmm-appimage > lasysmm-x86_64.AppImage
# Debian 12: приложение запустится и на системах со старой glibc.
FROM rust:1.100-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS tools
RUN apt-get update && apt-get install -y --no-install-recommends clang cmake pkg-config file \
    libasound2-dev libdbus-1-dev libfontconfig1-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
    && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL -o /usr/local/bin/appimagetool \
    https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage \
    && echo "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0  /usr/local/bin/appimagetool" | sha256sum -c - \
    && chmod +x /usr/local/bin/appimagetool
RUN curl -fsSL -o /appimage-runtime \
    https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
    && echo "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d  /appimage-runtime" | sha256sum -c -
# Только сборки последнего дня месяца: BtbN хранит их два года, остальные удаляет через две недели.
RUN curl -fsSL -o /ffmpeg.tar.xz \
    https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45/ffmpeg-n9.1-7-gb19b76de55-linux64-gpl-9.1.tar.xz \
    && echo "1baa4ab43583a6c9882e7c7e61ed3bf16f8f09254c9a4265d616c30fe1fdf173  /ffmpeg.tar.xz" | sha256sum -c - \
    && mkdir /ffmpeg && tar -xJf /ffmpeg.tar.xz -C /ffmpeg --strip-components=1 && rm /ffmpeg.tar.xz

FROM tools
WORKDIR /src
COPY . .
ARG JOBS=4
# Адрес общего сервера публикации. Пусто: в настройках нет выбора «Через lasysmm».
ARG LASYSMM_CLOUD_URL
RUN cargo build --release --locked -j "$JOBS" -p lasysmm \
    && sh dev/appimage.sh target/release/lasysmm /out/lasysmm-x86_64.AppImage
CMD ["cat", "/out/lasysmm-x86_64.AppImage"]
