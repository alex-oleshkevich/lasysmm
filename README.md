# lasysmm

Приложение для СММщика: чат с агентом слева, пост как в Инстаграме справа. Mac и Linux.
Что умеет и как выглядит — [docs/product.md](docs/product.md).

## Запуск из исходников

Нужны Rust 1.100, ffmpeg и ffprobe. На Linux ещё clang, cmake, pkg-config и заголовки
alsa, dbus, fontconfig, wayland, xkbcommon.

```sh
cargo run --release -p lasysmm
```

При первом запуске приложение попросит ключ сервиса моделей (OpenRouter или совместимый), модели и
поиск. Поиск с OpenRouter работает без отдельного ключа, Brave Search и Exa — по желанию. Ключи лежат в системном хранилище паролей.

Данные: `~/.local/share/lasysmm` на Linux, `~/Library/Application Support/lasysmm` на Mac.

## Готовый файл

- Linux: `docker build -f dev/AppImage.Dockerfile -t lasysmm-appimage . && docker run --rm lasysmm-appimage > lasysmm-x86_64.AppImage`, потом `chmod +x lasysmm-x86_64.AppImage`. ffmpeg уже внутри, от системы нужны `libxcb`, `libxkbcommon`, `libxkbcommon-x11` и `libasound2`. Нет FUSE — запускайте с `--appimage-extract-and-run`.
- Mac: `dev/dmg.sh` на самом Mac, нужен сертификат Apple. Что задать, написано в начале файла.

## Сервер публикации

Не обязателен. Без него приложение в назначенное время напомнит о посте, а выложите его вы. Не будет
только данных чужих аккаунтов. Нужен
сервер с постоянным адресом https: Инстаграм сам забирает с него файлы.

1. На [developers.facebook.com](https://developers.facebook.com) создайте приложение типа Business
   с Facebook Login. Адрес возврата: `https://ваш-адрес/callback`.
2. Аккаунт в Инстаграме должен быть профессиональным и привязанным к странице Facebook. Пока
   приложение в режиме разработки, добавьте владельца аккаунта в его тестировщики.
3. Запустите сервер:

```sh
docker build -f apps/server/Dockerfile -t lasysmm-server .
docker run -d --restart unless-stopped -p 8080:8080 -v lasysmm:/data \
  -e PUBLIC_URL=https://ваш-адрес \
  -e LASYSMM_SERVER_KEY=длинный-случайный-ключ \
  -e META_APP_ID=… -e META_APP_SECRET=… \
  lasysmm-server
```

4. В приложении: Настройки → Публикация → «Через свой сервер», впишите адрес и ключ.

Порт 8080 отдаёт обычный http, https ставит ваш прокси, например Caddy.

## Проверки

Как собирать, запускать окно в песочнице с поддельными сервисами и что важно не сломать — в [AGENTS.md](AGENTS.md)
и навыках `.apm/skills`. Навыки для агента ставит `uvx --from apm-cli==0.40.2 apm install`.
