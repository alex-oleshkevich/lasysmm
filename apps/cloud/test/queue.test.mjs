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
    const files = await Promise.all(Array.from({ length: 10 }, () => anna.upload("jpg", jpg())));
    const other = await boris.upload("jpg", jpg());
    const due_at = Math.floor(Date.now() / 1000) + 25;
    await Promise.all(files.map((file, i) => anna.put(`a${i}`, { files: [file], due_at })));
    await boris.put("b", { files: [other], due_at: due_at + 1 });
    assert.ok(Date.now() / 1000 < due_at, "посты поставлены до срока");
    while (Date.now() / 1000 < due_at + 1) await new Promise((done) => setTimeout(done, 200));
    await stand.tick();
    const order = (await stand.seen()).posts.map((post) => post.caption);
    const place = order.indexOf("Подпись b");
    assert.ok(place >= 0 && place <= 3, order.join(", "));
  });
});
