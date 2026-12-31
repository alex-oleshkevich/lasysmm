import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { after, before, describe, test } from "node:test";
import { Stand, jpg, mp4, wait } from "./stand.mjs";

const sha = (data) => createHash("sha256").update(data).digest("hex");
const soon = (seconds) => Math.floor(Date.now() / 1000) + seconds;

/** @type {Stand} */
let stand;
let anna;
let boris;

const came = async (caption) => (await stand.seen()).posts.filter((post) => post.caption === caption);
const comments = async (text) => (await stand.seen()).comments.filter((comment) => comment.text === text);

describe("сервер публикации", () => {
  before(async () => {
    stand = await Stand.start();
    [anna, boris] = [await stand.user(), await stand.user()];
    assert.deepEqual((await anna.login()).body, [{ id: "777", username: "petlya.wool", can_publish: true }]);
  });
  after(() => stand?.stop());

  test("чужой ничего не видит и не меняет, а без ключа не войти", async () => {
    const file = await anna.upload("jpg", jpg());
    assert.equal((await anna.put("own", { files: [file], due_at: soon(3600) })).status, 200);
    assert.deepEqual((await boris.ask("GET", "posts")).body, []);
    assert.deepEqual((await boris.ask("GET", "accounts")).body, []);
    assert.equal((await boris.ask("PATCH", "posts/own", { due_at: soon(0) })).status, 404);
    assert.equal((await boris.ask("POST", "posts/own/retry", {})).status, 409);
    await boris.ask("DELETE", "posts/own");
    const spare = await anna.upload("jpg", jpg());
    assert.equal((await boris.put("theirs", { files: [spare] })).status, 400);
    assert.equal((await boris.ask("PUT", `uploads/${spare}/1`, jpg())).status, 404);
    assert.equal((await boris.put("theirs", { files: [await boris.upload("jpg", jpg())] })).body.error, "Аккаунт не подключён для публикации");
    assert.equal((await boris.ask("GET", "insta/petlya.wool")).status, 409);
    assert.equal((await anna.post("own")).status, "scheduled");
    for (const path of ["posts", "accounts", "uploads"]) assert.equal((await fetch(`${stand.url}/${path}`)).status, 401);
    // До срока файл закрыт, после снятия его нет совсем.
    assert.equal((await fetch(`${stand.url}/media/${file}.jpg`)).status, 404);
    assert.equal((await anna.ask("DELETE", "posts/own")).status, 200);
  });

  test("вход по чужой ссылке не даёт доступа тому, кто её прислал", async () => {
    // Борис прислал свою ссылку, вошла по ней другая: код ушёл на её компьютер.
    const { back, verifier, state, callback } = await boris.startLogin();
    assert.equal(back.hostname, "127.0.0.1");
    assert.equal(back.searchParams.get("state"), state);
    assert.deepEqual((await boris.ask("GET", "accounts")).body, []);
    assert.equal((await fetch(callback, { redirect: "manual" })).status, 403, "ссылка одноразовая");
    const code = back.searchParams.get("code");
    assert.equal((await anna.ask("POST", "login/finish", { code, verifier })).status, 403, "чужим ключом");
    const other = await boris.startLogin();
    assert.equal((await boris.ask("POST", "login/finish", { code: other.back.searchParams.get("code"), verifier })).status, 403, "чужим словом");
    assert.deepEqual((await boris.ask("GET", "accounts")).body, []);

    await stand.break({ refuse: true });
    assert.equal((await boris.startLogin()).back.searchParams.get("error"), "cancelled");
    await stand.break();
  });

  test("пост, карусель, сторис и Reels выходят по одному, со всеми файлами", async () => {
    const [one, ...many] = Array.from({ length: 11 }, () => jpg());
    const film = mp4(20 << 20);
    const kits = [
      { id: "photo", kind: "post", data: [one], comment: "Первый" },
      { id: "many", kind: "carousel", data: many, comment: "Под каруселью" },
      { id: "story", kind: "story", data: [jpg()], caption: "" },
      { id: "film", kind: "reel", data: [film] },
    ];
    await stand.break({ slow: 1 });
    for (const { id, data, ...kit } of kits) {
      const files = [];
      for (const part of data) files.push(await anna.upload(kit.kind === "reel" ? "mp4" : "jpg", part));
      assert.equal((await anna.put(id, { ...kit, files })).status, 200);
      const post = await anna.settle(id);
      assert.deepEqual([post.status, post.comment_status], ["published", kit.comment ? "done" : "none"], JSON.stringify(post));
      assert.match(post.link, /^https:\/\/www\.instagram\.com\/p\//);
      assert.equal((await fetch(`${stand.url}/media/${files[0]}.${kit.kind === "reel" ? "mp4" : "jpg"}`)).status, 404);
    }
    await stand.break();
    const { posts, containers } = await stand.seen();
    assert.deepEqual(posts.map((post) => post.media_type), [undefined, "CAROUSEL", "STORIES", "REELS"]);
    assert.equal(posts[0].sha, sha(one));
    assert.deepEqual(posts[1].children.split(",").map((id) => containers[id].sha), many.map(sha));
    assert.equal(posts[3].sha, sha(film));
    assert.equal((await comments("Первый")).length, 1);
    assert.equal((await comments("Под каруселью")).length, 1);
  });

  test("выходит только последнее решение: перенос, замена, снятие", async () => {
    const put = async (id, kit) => anna.put(id, { files: [await anna.upload("jpg", jpg())], ...kit });
    await put("moved", { due_at: soon(3600) });
    assert.equal((await anna.ask("PATCH", "posts/moved", { due_at: soon(0) })).status, 200);
    await anna.settle("moved");
    assert.equal((await anna.ask("PATCH", "posts/moved", { due_at: soon(60) })).body.error, "Пост уже вышел");
    assert.equal((await put("moved", { rev: "new" })).status, 409);

    await put("replaced", { due_at: soon(3600), caption: "Старая" });
    await put("replaced", { due_at: soon(0), caption: "Новая", rev: "new" });
    await anna.settle("replaced");
    assert.deepEqual([(await came("Старая")).length, (await came("Новая")).length], [0, 1]);

    await put("gone", { due_at: soon(2) });
    await anna.ask("DELETE", "posts/gone");
    await wait(2500);
    await stand.tick();
    assert.equal((await came("Подпись gone")).length, 0);

    // Ответ на отправку потерялся, приложение прислало то же самое ещё раз.
    await put("twice", {});
    assert.equal((await put("twice", {})).status, 200);
    await anna.settle("twice");
    assert.equal((await came("Подпись twice")).length, 1);
  });

  test("сервер не принимает чужих типов, лишнего размера и неполного файла", async () => {
    assert.equal((await anna.upload("jpg", Buffer.from("<html>это не картинка</html>"))).status, 400);
    assert.equal((await anna.ask("POST", "uploads", { kind: "html", size: 100 })).status, 400);
    assert.equal((await anna.ask("POST", "uploads", { kind: "jpg", size: 9 << 20 })).status, 413);
    const { id } = (await anna.ask("POST", "uploads", { kind: "mp4", size: 20 << 20 })).body;
    assert.equal((await anna.ask("PUT", `uploads/${id}/1`, mp4(100))).status, 400);
    assert.equal((await anna.ask("POST", `uploads/${id}`)).status, 400);
    const crowd = await Promise.all(Array.from({ length: 6 }, () => anna.ask("POST", "uploads", { kind: "mp4", size: 15e6 })));
    assert.ok(crowd.filter((one) => one.status === 200).length <= 2 && crowd.some((one) => one.status === 507));
  });

  test("вход для разведки не отбирает доступ для публикации", async () => {
    await anna.login(false);
    assert.equal((await anna.ask("GET", "accounts")).body[0].can_publish, true);
  });

  test("отказ Инстаграма виден, а повтор выпускает один пост", async () => {
    for (const [code, reason] of [[190, "login"], [100, "other"]]) {
      await stand.break({ code });
      await anna.put(`no-${code}`, { files: [await anna.upload("jpg", jpg())] });
      assert.deepEqual(await anna.settle(`no-${code}`).then((post) => [post.status, post.reason]), ["failed", reason]);
      await stand.break();
      await anna.ask("POST", `posts/no-${code}/retry`, {});
      assert.equal((await anna.settle(`no-${code}`)).status, "published");
      assert.equal((await came(`Подпись no-${code}`)).length, 1);
    }
  });
});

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
