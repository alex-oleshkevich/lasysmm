#!/bin/sh
# Контейнер для сборки и живых проверок. HOST_HOME — домашняя папка, как её видит docker.
set -eu
host="${HOST_HOME:-$HOME}"
name=lasysmm-dev
if ! docker container inspect "$name" >/dev/null 2>&1; then
    docker run -d --name "$name" --init --device /dev/dri --shm-size 1g \
        -v "$host/.t3/projects/lasysmm:$HOME/.t3/projects/lasysmm" \
        -v "$host/.cargo:$HOME/.cargo" -v "$host/.rustup:$HOME/.rustup:ro" \
        -e PATH="$HOME/.cargo/bin:/usr/local/bin:/usr/bin" -e LANG=C.UTF-8 \
        -w "$HOME/.t3/projects/lasysmm" "${IMAGE:-lasysmm-dev}" sleep infinity >/dev/null
fi
exec docker exec "$name" "$@"
