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
Файлы, чаты и версии клиента лежат в его папке, её выбирают кнопкой «Открыть папку клиента».

## Готовый файл

Лежит в [релизах](https://github.com/alex-oleshkevich/lasysmm/releases): `lasysmm-x86_64.AppImage` для Linux и
`lasysmm-arm64.dmg` для Mac на Apple Silicon. Сборка для Mac не подписана сертификатом Apple, поэтому первый запуск
разрешите в «Системных настройках» → «Конфиденциальность и безопасность» → «Всё равно открыть».

Проверить, что файл собран здесь: `gh attestation verify lasysmm-arm64.dmg --repo alex-oleshkevich/lasysmm`.

Новый релиз: поднять `version` в `Cargo.toml` и отправить тег с тем же номером, `git tag -m v0.2.0 v0.2.0 && git push origin v0.2.0`.
Тег с дефисом, например `v0.2.0-rc.1`, выйдет как предварительный.

Собрать самому:

- Linux: `docker build -f dev/AppImage.Dockerfile -t lasysmm-appimage . && docker run --rm lasysmm-appimage > lasysmm-x86_64.AppImage`, потом `chmod +x lasysmm-x86_64.AppImage`. ffmpeg уже внутри, от системы нужны `libxcb`, `libxkbcommon`, `libxkbcommon-x11` и `libasound2`. Нет FUSE — запускайте с `--appimage-extract-and-run`.
- Mac: `dev/ffmpeg-mac.sh target/ffmpeg && FFMPEG_DIR=target/ffmpeg dev/dmg.sh` на самом Mac. Как подписать своим сертификатом, написано в начале `dev/dmg.sh`.

## Публикация

В настройках публикации выберите «Через облако» и подключите Instagram из приложения.
В ручном режиме приложение напомнит о посте в назначенное время.

### Развёртывание облака

`apps/cloud` — общий сервер публикации на Worker, D1 и R2. Каждое приложение само получает у него личный ключ.

```sh
cd apps/cloud && npm ci
npx wrangler login
npx wrangler d1 create lasysmm           # id впишите в wrangler.jsonc
npx wrangler r2 bucket create lasysmm    # R2 сначала включают в кабинете Cloudflare
npx wrangler secret put META_APP_SECRET
openssl rand -base64 32 | npx wrangler secret put TOKEN_KEY
npm run deploy
```

В `wrangler.jsonc` впишите ещё `PUBLIC_URL`, `META_APP_ID` и `META_CONFIG_ID`. Выпускные сборки
используют адрес облака из `crates/core/src/settings.rs`.

## Чужие тексты

Скиллы агента в `crates/core/skills` взяты из открытых репозиториев и сокращены. `image` и `video` написал
[Serge Shima](https://github.com/smixs/visual-skills), лицензия CC BY 4.0. Источник и лицензия каждого лежат рядом с ним.

## Проверки

Как собирать, запускать окно в песочнице с поддельными сервисами и что важно не сломать — в [AGENTS.md](AGENTS.md)
и навыках `.apm/skills`. Навыки для агента ставит `uvx --from apm-cli==0.40.2 apm install`.
