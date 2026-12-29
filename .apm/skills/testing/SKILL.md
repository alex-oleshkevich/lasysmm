---
name: testing
description: Where a lasysmm check belongs - a unit test, the live stand, or a step for the user. Use when writing or judging a test, when a change has no obvious way to be checked, and before claiming it is verified.
---

# Testing

Few tests, only for logic that can lose data, money or a post. Everything a person sees is checked in the window.

| The change | Check |
|---|---|
| can lose data, money or a post | one test in `#[cfg(test)] mod tests` at the bottom of the same file; its name is a sentence that says what must hold |
| a screen, a flow, an answer of the agent | the `live-testing` skill |
| publishing, the server | the list in the `publishing` skill, with `dev/lossy.py` for a lost answer |
| the system file dialog, notifications, the keyring, a Mac, real services | the stand cannot: hand the user numbered steps, each with what to expect |

```sh
sh dev/box.sh cargo test -p lasysmm-core --locked   # or lasysmm, lasysmm-server
```

For a test that guards money or a post, break the code it covers and watch it fail. A test that still passes asserts nothing.

Keep logic worth a test in `crates/core`: it has no window.
