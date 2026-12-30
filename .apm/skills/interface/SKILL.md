---
name: interface
description: What may stand on a lasysmm screen, how it looks and how it is worded in Russian. Use for any change a person sees - a screen, a button, a setting, an error text, an agent message - and for a design or wording review.
---

# Interface

The user asked for screens that are simple, clear, clean and professional, as an experienced designer makes them, without noise and
extra words. `docs/mockups` is approved: a screen matches its mockup, and a new screen looks like it belongs there.

## What stands on a screen

- An element is there because a person acts on it now. Explanations, statuses that never change and decoration go away.
- One filled button per view, `ui::primary`. The rest is `ui::outlined` or `ui::quiet`.
- Take parts from `apps/desktop/src/ui.rs` and colours from `theme::colors`. A new part goes there when a second screen needs it.
- Every text goes through `ui::text`: a string put straight into `child` cannot be selected with the mouse. Two equal texts from one line of
  code need parents with different ids. Centre it with flex, not `text_center`, or the highlight misses the letters.
  Columns side by side each end with `contain_text_selection`, or a selection in one takes lines of the other.
- The post looks exactly as in Instagram: header, buttons, caption, «ещё». Our own marks lie over it and are not part of it.
- While the agent works, the chat says what it has done and what it is doing now, in short lines about the matter.
- Trouble says what happened and has one button that repairs it.

## How it behaves

- Text the person typed survives everything: another chat, another client, a restart, a new version of the agent's text.
- Nothing jumps. Switching an option leaves the header and the switch where they were; hover does not take up space.
- An action shows its result at once, a copied text too.
- Deleting asks once, in place. Moving and removing in the schedule happen at once and offer «Вернуть».
- The schedule is as the user wants it: change its grid and behaviour only when asked.

## Words

- Plain Russian, short, to «вы», one word for one thing. The words in use: клиент, чат, версия, метка, заход, расписание, подпись.
- No gender of the reader: «Вручную», «Пост вышел», not «Выложил сам».
- Say what happens, not how: «Нет связи с сервером публикации», never an error code, a crate or a model term.
- Captions for clients follow «Живые тексты» in `docs/product.md`.

## Before you show it

Light and dark, 1376×840 and 1040×640, a long name, a long caption, empty, loading, error. Show the user the change as a PNG.
