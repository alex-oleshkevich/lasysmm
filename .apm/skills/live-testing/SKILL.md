---
name: live-testing
description: Running the real lasysmm window in a sandbox with scripted models, search and Instagram, driving it with clicks and keys, and taking screenshots. Use to see a change work, to reproduce a bug, for a visual check after an epic, for a dogfood pass, and before calling anything done.
---

# Live testing

Everything runs in the `lasysmm-dev` container: a hidden desktop, the app, the publishing server and `dev/fake.py`, which plays the
models, the search, a client's site and Instagram. Build first (see `AGENTS.md`): the stand starts `target/debug`.

```sh
live() { sh dev/box.sh python3 dev/live.py "$@"; }
live up fresh                  # everything from zero; "fresh" is a data folder in target/live
live do 'click 254 415' 'wait 7000' 'shot key'   # signs in to the fake OpenRouter
live restart fresh             # the same data again
live size 1040 640             # the smallest window; back with 1376 840
live log                       # what the app printed
live down
```

- Coordinates are those of the screenshot. Screenshots are in `target/live/shots`: open every one. A step that missed looks like a bug.
- After `up` and `restart` wait 3 seconds. A black picture means the first frame is still coming: take another.
- The layout moves when content changes, so take a new screenshot before clicking somewhere new.
- Settings open as a second window beside the first. Close them with `key ctrl+w`.

## The scripted world

- **Models**: OpenRouter is replaced, the key is `test-key`. The words of the message choose the answer; read `answer()` in `dev/fake.py`.
  «карусель», «сторис», «ролик», «опубликуй сейчас», «поставь», «запомни», «нет денег» and «упади» are the useful ones. Strange texts
  and colours come from the script, not from the app.
- **OpenRouter sign-in** passes by itself. `curl -d '{"way": "refuse"}' http://127.0.0.1:9100/auth/break` in the container: the person
  refused; `code`: the code did not fit; an empty `way`: works again.
- **Publishing**: turn it on in Settings with the server `http://127.0.0.1:8090` and the key `server-key-1234567890`. The login passes
  by itself.
- **The shared server** («Через lasysmm»): `live up` starts `apps/cloud` on port 8092 when `apps/cloud/node_modules` is there (`npm ci`) and
  the container has node. Its cron ticks every 3 seconds. `live cloud_down` and `live cloud_up` stop it and bring it back with its data.
- **Instagram breaks** on request: `curl -d '{"code": 190}' http://127.0.0.1:9100/insta/break` in the container. The other cases are in
  the docstring of `Insta`. `GET /insta` shows what really came out.
- **The answer gets lost**: start `dev/lossy.py` in the container, give the app the server `http://127.0.0.1:8091`, and
  `touch target/live/lose` before sending.
- **Files of a client**: put them into `target/live/DATA/clients/ID/files`. The system file dialog does not open here.

## What to look at

1. The way it is meant, from the first message to the end.
2. Then broken: stopped in the middle, sent twice, no connection, the app restarted during work, another chat or client opened meanwhile.
3. Every changed screen beside its mockup in `docs/mockups`: light and dark, 1376×840 and 1040×640, a long name, a long caption, empty.

Report what worked with screenshots, and separately what was not tried. The stand cannot show the system file dialog, notifications,
the keyring or a Mac.
