import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import { Stand, jpg } from "./stand.mjs";

const soon = (seconds) => Math.floor(Date.now() / 1000) + seconds;

let stand;
let anna;

const came = async (caption) => (await stand.seen()).posts.filter((post) => post.caption === caption);
const comments = async (text) => (await stand.seen()).comments.filter((comment) => comment.text === text);

/** Любой один ответ Инстаграма пропал, до работы или после неё. */
describe("потерянные ответы", () => {
  before(async () => {
    stand = await Stand.start();
    anna = await stand.user();
    await anna.login();
  });
  after(() => stand?.stop());

  for (const isAfter of [false, true]) {
    test(`один пост и один комментарий, ответ пропал ${isAfter ? "после" : "до"} работы`, async () => {
      for (let cut = 1; cut <= 6; cut++) {
        const id = `cut-${cut}-${isAfter}`;
        await stand.break({ cut, after: isAfter });
        await anna.put(id, { files: [await anna.upload("jpg", jpg())], comment: `К ${id}` });
        const post = await anna.settle(id);
        assert.deepEqual([post.status, post.comment_status], ["published", "done"], `${id} ${JSON.stringify(post)}`);
        assert.equal((await came(`Подпись ${id}`)).length, 1, id);
        assert.equal((await comments(`К ${id}`)).length, 1, id);
      }
      await stand.break();
    });
  }

  test("если Инстаграм забыл контейнер, второго поста нет: решает человек", async () => {
    const publish = 3;
    for (const [id, act, status, count] of [["seen", "out", "published", 1], ["unseen", "retry", "published", 2]]) {
      await stand.break({ cut: publish, after: true, forget: true });
      await anna.put(id, { files: [await anna.upload("jpg", jpg())] });
      assert.equal((await anna.settle(id)).status, "unknown");
      assert.equal((await came(`Подпись ${id}`)).length, 1);
      // Замена, снятие и перенос второго поста тоже не дают.
      assert.equal((await anna.put(id, { files: [await anna.upload("jpg", jpg())], rev: "new" })).status, 409);
      assert.equal((await anna.ask("DELETE", `posts/${id}`)).status, 409);
      assert.equal((await anna.ask("PATCH", `posts/${id}`, { due_at: soon(0) })).status, 409);
      assert.equal((await anna.ask("DELETE", "users/me")).status, 409);
      await anna.ask("POST", `posts/${id}/retry`, {});
      assert.equal((await anna.settle(id)).status, "unknown", "вопрос заново ничего не выкладывает");
      await stand.break();
      await anna.ask("POST", `posts/${id}/${act}`, { again: true });
      assert.equal((await anna.settle(id)).status, status);
      assert.equal((await came(`Подпись ${id}`)).length, count);
    }
  });

  test("«Отключить» стирает всё", async () => {
    const file = await anna.upload("jpg", jpg());
    await anna.put("waits", { files: [file], due_at: soon(3600) });
    assert.equal((await anna.ask("DELETE", "users/me")).status, 409);
    await anna.ask("DELETE", "posts/waits");
    assert.equal((await anna.ask("DELETE", "users/me")).status, 200);
    assert.equal((await anna.ask("GET", "accounts")).status, 401);
  });
});
