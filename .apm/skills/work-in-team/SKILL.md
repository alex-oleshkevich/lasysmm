---
name: work-in-team
description: Running several workers or sessions on lasysmm at once - what each brief must carry and what they share. Use when dispatching workers, working an epic with agents, or when another session works in this repository.
---

# Work in team

The session that dispatches plans, writes the briefs, reads every diff and accepts the live test. Workers write the code.

## What is shared

- **The build queue** serves all projects. Workers edit; builds go through the `build-train` skill, one for all branches that wait.
- **The `lasysmm-dev` container mounts only the main checkout.** `dev/box.sh` from a worktree outside it builds and tests the main
  checkout, not your branch: a green result there says nothing about your change.
- **One live stand at a time.** It has fixed ports, one app process and one `/tmp` socket: `live up` and `live down` kill the stand of
  another session. Ask the peer before you take it.

## A brief

A worker has none of your context. Write the brief with `spec-precision`, and add:

- the issue `SMM-N` with its criteria pasted as they are;
- the worktree and the branch;
- the skills to load: `ponytail`, `karpathy-guidelines`, and the row of the table in `AGENTS.md` for the files it touches;
- live runs only in the sandbox: no real keys, keyring, accounts or client data;
- report back: files changed, each criterion with its evidence, what was not checked.

A worker does not mark criteria `passed`: you do, after you saw it in the window.
