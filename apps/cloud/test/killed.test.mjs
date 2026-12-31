import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import { Stand, jpg, wait } from "./stand.mjs";

let stand;
let anna;

const came = async (caption) => (await stand.seen()).posts.filter((post) => post.caption === caption);
const comments = async (text) => (await stand.seen()).comments.filter((comment) => comment.text === text);

/** Сервер убит, пока Инстаграм выполняет N-й запрос. Второй запуск идёт одновременно с первым. */
describe("сервер убит посреди работы", () => {
  before(async () => {
    stand = await Stand.start();
    anna = await stand.user();
    await anna.login();
  });
  after(() => stand?.stop());

  test("после запуска пост и комментарий выходят по одному разу", async () => {
    for (let hold = 1; hold <= 6; hold++) {
      const id = `kill-${hold}`;
      const file = await anna.upload("jpg", jpg());
      const from = (await stand.seen()).calls.length;
      await stand.break({ hold });
      await anna.put(id, { files: [file], comment: `К ${id}` });
      while ((await stand.seen()).calls.length < from + hold) await wait(50);
      await wait(150);
      await stand.kill();
      await stand.break();
      await stand.up();
      const ticks = Promise.all([stand.tick(), stand.tick(), stand.tick()]);
      const post = await anna.settle(id);
      await ticks;
      assert.deepEqual([post.status, post.comment_status], ["published", "done"], JSON.stringify(post));
      assert.equal((await came(`Подпись ${id}`)).length, 1, id);
      assert.equal((await comments(`К ${id}`)).length, 1, id);
    }
  });
});
