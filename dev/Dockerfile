FROM archlinux:latest
RUN pacman -Syu --noconfirm --needed base-devel clang mold ffmpeg alsa-lib libxkbcommon-x11 wayland \
    vulkan-swrast vulkan-intel niri sway grim wtype xorg-xwayland dbus gnome-keyring python \
    pipewire xdg-desktop-portal at-spi2-core ttf-dejavu inter-font noto-fonts-emoji nodejs npm
# У sway файловое право cap_sys_nice, с ним контейнер его не запустит.
RUN setcap -r /usr/bin/sway
RUN useradd -m -u 1000 alex
USER alex
