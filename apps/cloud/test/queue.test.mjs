import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import { Stand, jpg } from "./stand.mjs";

let stand;

describe("очередь", () => {
  before(async () => (stand = await Stand.start()));
  after(() => stand?.stop());

  test("десять постов одного человека не задерживают пост другого", async () => {
    const [anna, boris] = [await stand.user(), await stand.user()];
    await Promise.all([anna.login(), boris.login()]);
    const due_at = Math.floor(Date.now() / 1000) + 25;
    for (let i = 0; i < 10; i++) await anna.put(`a${i}`, { files: [await anna.upload("jpg", jpg())], due_at });
    await boris.put("b", { files: [await boris.upload("jpg", jpg())], due_at: due_at + 1 });
    while (Date.now() / 1000 < due_at + 1) await new Promise((done) => setTimeout(done, 200));
    await stand.tick();
    const order = (await stand.seen()).posts.map((post) => post.caption);
    const place = order.indexOf("Подпись b");
    assert.ok(place >= 0 && place <= 3, order.join(", "));
  });
});
