#!/bin/sh
# Лицензии и источники скиллов, встроенных в приложение: их обязаны раздавать вместе с ним.
set -eu
for skill in crates/core/skills/*/; do
    mkdir -p "$1/$(basename "$skill")"
    cp "$skill/LICENSE" "$skill/SOURCE" "$1/$(basename "$skill")/"
done
