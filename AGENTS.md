# lasysmm

A desktop app for a social media manager who runs several Instagram clients: a chat with an agent on the left, the post as
Instagram shows it on the right. Rust on GPUI, for Linux and Mac.

`crates/core` has no window: the agent, storage, search, rendering, releases. `apps/desktop` is the window. `apps/server` is the
optional publishing server that the user hosts, `apps/cloud` the one we host for everybody (TypeScript on Cloudflare Workers).

| Before you touch | Read |
|---|---|
| any feature | `docs/product.md`: what the app promises, and what was cut on purpose |
| a screen or words a person reads | the `interface` skill, `docs/mockups` |
| releases, the schedule, `apps/server`, `apps/cloud` | the `publishing` skill |
| an issue, an epic, a feature page or a version | Tracking below |
| GPUI code | the `gpui-kit` skill; this app imports `gpui` and `gpui_component` directly |

## Skills

Load `karpathy-guidelines` before any change to the code, `testing` to choose a check, and `live-testing` before you call something
done. With several workers or sessions, `work-in-team`. `adversarial-review` and `dogfood` are for reviews; for `dogfood`, drive the
window with `live-testing` in place of `agent-browser`.

Install them once in each checkout, and again when `apm.yml` or `.apm/` changed:

```sh
uvx --from apm-cli==0.40.2 apm install
```

Edit own skills in `.apm/skills/`. `.claude/skills` and `.agents/skills` are generated.

`epic-orchestrator` ends with an approval gate, a local merge and no push. Here that ending does not apply: finish through a pull
request, reviewed and merged as `~/.claude/AGENTS.md` says.

## Builds

`cargo` on this computer is a queue for all projects: three builds at once, a wait can last over an hour. Each command takes its own
place and frees it when it ends. Run them in the background with a long timeout and go on editing: a build takes the files as they are
when it starts.

```sh
sh dev/box.sh cargo clippy --workspace --all-targets --locked
sh dev/box.sh cargo test --workspace --locked
sh dev/box.sh cargo build --workspace --locked
```

- `dev/box.sh` runs a command in the `lasysmm-dev` container, which has the libraries this computer lacks. Build its image first with
  `docker build -t lasysmm-dev dev`. When docker sees the home folder under another path, give that path in `HOST_HOME`.
- The container mounts only the main checkout, `~/.t3/projects/lasysmm`: from a worktree outside it `dev/box.sh` builds the main
  checkout, not your branch. There, rely on the CI of the pull request, or build a train in the main checkout when no session works in it.
- CI checks a pull request on Linux. A Mac runs only for the merge train, when the branch `t3/train` is pushed, and for a release.
- The queue is the only way to a compiler: no `rustc` beside it and no `XPS_CARGO_SLOT` by hand. Never hold a place between commands
  or queue for one with nothing to build.
- `cargo fmt --all` does not wait in the queue.
- `docker build -f dev/AppImage.Dockerfile` runs cargo past the queue. Here build `--target tools`, run `cargo build --release` in that image
  with `~/.cargo` and `~/.rustup` mounted, then `sh dev/appimage.sh target/release/lasysmm target/dist/lasysmm-x86_64.AppImage`.

`apps/cloud` needs only node: `npm ci`, `npm run check`, `npm test` (a real workerd with `dev/fake.py`, three files side by side).

## Tracking

All work is in Denrei, project `SMM`, through the `mcp__denrei__*` tools. Beads is retired: never run `bd`; each old bead names its new key in
`external_ref`. If the tools are missing, say so and do not track work in a file.

- **Issue first.** Whatever the user asks for gets an issue in Russian before the code, with its epic, `apps` (`Приложение`, `Сервер`) and
  `release`. Acceptance criteria are GIVEN/WHEN/THEN, one result each, and cover the failure too.
- **Mark a criterion `passed` only after you saw it in the window.** CI and reading the code do not count. What nobody saw stays open on the same issue.
- **Feature pages** are under `Specs` and are attached to their epic. When behavior changes, edit `docs/product.md` first, then the page, and
  replace its screenshots: `reference_upload` and `reference_add` on the issue, then `![name.png](file:FILE_ID)` in the page.
- **Releases are planned in Denrei, the tag ships them.** Both apps share the version in `Cargo.toml`. Before the tag, the release holds its
  issues and Russian release notes. The tag `vX.Y.Z` builds the files, publishes the GitHub release and marks the Denrei release `X.Y.Z`
  shipped; when the workflow warns that it skipped Denrei, call `release_ship`.

## What the user decided

- **Keep it simple.** The smallest thing that does the job. Three entities only: client, chat, version.
- **Everything goes through the chat.** The user marks a place on the post and writes what to change there.
- **Publishing is optional** and off by default. The schedule works the same without it.
- **Search needs no key of its own** by default. Brave and Exa are a choice.
- **Models are the user's choice**: OpenRouter or any compatible service.
- **Draw interface ideas on screenshots of the app.** Take them with `live-testing` (`docs/mockups` if the screen cannot be reached), draw the
  change on top and show the PNG. This covers every proposal about a screen, motion too: its frames or a clip on the same screenshot.
- **Few tests**: only for logic that can lose data, money or a post. The rest is checked on the screen, after every epic.
- **The user writes Russian and gets Russian answers**, short and plain. The interface, `docs/`, the README and code comments are in
  Russian; this file and the skills are in English.

## Hard rules

- **Commit when the user asks.** Branch `t3/`, `fix/` or `check/`; `master` changes only through a pull request titled `SMM-N …`, the
  version bump of a release too. To deploy, push the tag of the merged commit without asking again, and see that CI is green.
  The repository is public: no secrets, no real client data.
- **Live runs happen in the sandbox**, with its own data folder, key file and scripted services. The user's screen, keyring, keys and
  accounts stay out of it.
- **Keys** live in the system keyring only: never in a file, a log, an error text or a `Debug` output.
- **Paid requests** (models, pictures, music) are never repeated without the person asking. A finished result is kept across a restart.
- **What comes from the model, web pages and the server is hostile**: check file names, addresses and sizes before use.
- **A comment** is one line in Russian for a fact the code cannot show. No module headers, no comments that restate a name.
- **Say what was not checked.** Mac, real OpenRouter search and real Instagram have not been tried yet.
