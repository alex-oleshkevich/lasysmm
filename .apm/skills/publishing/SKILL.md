---
name: publishing
description: How a lasysmm post gets out and what must never happen on the way - a post twice, a wrong account, a comment under another post, a post silently lost. Use for any change to crates/core/src/release.rs, planner.rs, apps/server, apps/cloud, the release card or the schedule, and when a post is late, doubled or missing.
---

# Publishing

Three ways out, and a post remembers its own:

- **By hand** (the default): `Kit.is_manual`. No server, no account. When the time comes the app shows «Пора выложить» with the file and
  the caption, and the person says when it is out.
- **Through the user's server**: the app sends the approved kit, `apps/server` publishes it even when the computer is off.
- **Through lasysmm** (`Server.is_cloud`): the same from the app's side, but `apps/cloud` serves many people. The app gets its own key with
  `POST /users`; every query there is bound to that user.

The switch in the settings decides for new posts. A post already on the server stays there after the switch is off, so the app keeps
asking the server about it.

## The kit

Pressing the button in the card is the approval, and nothing goes out without it. It fixes the version, caption, comment, account and
time as one `Kit`. Later edits change the draft only, until «Заменить в расписании».

## What must hold

- **A post comes out once.** An answer can be lost after the other side did the work. So:
  - the app writes `Chat.sent` before the `PUT`, and the next sync finds the post by its `rev`; a repeat goes to the same post id;
  - the server writes the container id before publishing, and asks Instagram about that container before a new attempt;
  - `apps/cloud` also holds a claim on the post (`claim`, `claim_until`) and writes `sent_at` before publishing. An unclear answer is only
    asked about; if the truth cannot be learned the post is `unknown` and the person decides.
- **A comment goes under its own post.** With several possible posts there is no comment: it says so and leaves it to the person. Before a
  repeat the server looks whether the comment is already there.
- **The account in the card is the account that publishes.** It belongs to the client; reading Instagram gives no right to publish.
- **The card tells the truth.** A post the server does not know is `Trouble.is_lost`, a silent server is `is_silent`; neither is shown as
  planned.
- **Everything or nothing**: a carousel with a missing frame is refused, by the app and by the server.
- **Files are public only while they wait.** After the post is out its folder on the server is deleted.
- **The planner touches only the chosen client**, and every change it makes can be undone.

Instagram tokens stay on the server, keys of models stay on the computer.

## The shared server

- A login ends on the computer that started it: the code goes to its loopback address and works only with its verifier.
- Tokens are sealed for one user and one account. The server keeps a hash of a person's key, never the key.
- The free plan bounds one run: 50 outside calls, 10 ms of work. A post moves in small steps, each written down before the next.

## Checking a change

`npm test` in `apps/cloud` loses answers, kills the server at every step and counts what came out. Run it after any change there.

Run the case with `live-testing`, with publishing by hand and through the server: planned, moved, removed and returned, replaced, out,
refused by Instagram, answer lost (`dev/lossy.py`), account gone, the switch turned while posts wait. Then count the posts at
`http://127.0.0.1:9100/insta`: that is the only proof that there is one.
