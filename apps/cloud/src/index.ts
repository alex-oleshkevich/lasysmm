import { now, type Env } from "./env.ts";
import { Meta, MetaError, type Account } from "./meta.ts";
import { accountOf, clean, drain, sweep } from "./publish.ts";
import { random, seal, open, sha256 } from "./secrets.ts";

const PART = 8 << 20;
const MAX_VIDEO = 300 << 20;
const MAX_IMAGE = 8 << 20;
const MAX_WAITING = 300;
/** Файлы, у которых ещё нет поста: четыре карусели сразу. Лишние старые уходят. */
const MAX_LOOSE = 40;
const MAX_JSON = 64 << 10;
const LOGIN_SECONDS = 900;

class Failure extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

type Json = Record<string, unknown>;

export default {
  async fetch(request, env, context): Promise<Response> {
    try {
      return await route(request, env, context);
    } catch (error) {
      if (error instanceof Failure) return Response.json({ error: error.message }, { status: error.status });
      if (error instanceof MetaError) return Response.json({ error: error.message }, { status: 502 });
      console.error("запрос не выполнен", error instanceof Error ? error.message : "");
      return Response.json({ error: "Сервер споткнулся, попробуйте ещё раз" }, { status: 500 });
    }
  },

  async scheduled(event, env, context): Promise<void> {
    context.waitUntil(clean(env));
    if (new Date(event.scheduledTime).getUTCMinutes() === 0) context.waitUntil(sweep(env));
    await drain(env, 50);
  },
} satisfies ExportedHandler<Env>;

async function route(request: Request, env: Env, context: ExecutionContext): Promise<Response> {
  const url = new URL(request.url);
  const [, root = "", id = "", more = "", rest] = url.pathname.split("/");
  const at = `${request.method} /${root}`;
  if (rest !== undefined) throw new Failure(404, "Нет такого адреса");
  if (at === "GET /") return new Response("ok");
  if (at === "GET /callback") return callback(url, env);
  if (at === "GET /media" || at === "HEAD /media") return media(request, id, env);
  if (at === "POST /users") return signUp(request, env);

  const user = await whose(request, env);
  if (at === "GET /accounts") return accounts(env, user);
  if (at === "DELETE /users" && id === "me") return leave(env, user, context);
  if (at === "POST /login") return id === "finish" ? finishLogin(request, env, user) : login(request, env, user);
  if (at === "POST /uploads") return id ? finishUpload(env, user, id) : startUpload(request, env, user);
  if (at === "PUT /uploads") return takePart(request, env, user, id, Number(more));
  if (at === "GET /insta") return insta(env, user, id);
  if (at === "GET /posts" && !id) return posts(url, env, user);
  if (root === "posts" && !/^[\w-]{1,80}$/.test(id)) throw new Failure(400, "Плохой номер поста");
  if (at === "PUT /posts") return putPost(request, env, user, id, context);
  if (at === "PATCH /posts") return movePost(request, env, user, id, context);
  if (at === "DELETE /posts") return deletePost(env, user, id, context);
  if (at === "POST /posts" && more === "retry") return retry(request, env, user, id, context);
  if (at === "POST /posts" && more === "out") return markOut(env, user, id, context);
  throw new Failure(404, "Нет такого адреса");
}

async function whose(request: Request, env: Env): Promise<string> {
  const key = request.headers.get("Authorization")?.match(/^Bearer ([\w-]{43})$/)?.[1];
  const found = key && (await env.DB.prepare("SELECT id, seen_at FROM user WHERE key_hash = ?").bind(await sha256(key)).first<{ id: string; seen_at: number }>());
  if (!found) throw new Failure(401, "Сервер не узнал это приложение. Подключите публикацию заново в настройках");
  if (!(await env.REQUESTS.limit({ key: found.id })).success) throw new Failure(429, "Слишком много запросов, подождите минуту");
  if (found.seen_at < now() - 86_400) await env.DB.prepare("UPDATE user SET seen_at = ? WHERE id = ?").bind(now(), found.id).run();
  return found.id;
}

async function body(request: Request): Promise<Json> {
  const text = Number(request.headers.get("Content-Length") ?? 0) <= MAX_JSON ? await request.text() : "";
  try {
    const value: unknown = text.length <= MAX_JSON && JSON.parse(text);
    if (value && typeof value === "object" && !Array.isArray(value)) return value as Json;
  } catch {
    // Ответ один и тот же.
  }
  throw new Failure(400, "Запрос не разобрать");
}

/** Личный ключ: по нему сервер знает, чьи посты и файлы. Сам ключ не хранится. */
async function signUp(request: Request, env: Env): Promise<Response> {
  const address = request.headers.get("CF-Connecting-IP") ?? "";
  if (!(await env.SIGNUPS.limit({ key: address })).success) throw new Failure(429, "Слишком много попыток, подождите минуту");
  const key = random();
  await env.DB.prepare("INSERT INTO user (id, key_hash, made_at, seen_at) VALUES (?1, ?2, ?3, ?3)").bind(random(), await sha256(key), now()).run();
  return Response.json({ key });
}

/** «Отключить»: на сервере не остаётся ничего. О ждущих постах спрашивает приложение, здесь мешает только пост в работе. */
async function leave(env: Env, user: string, context: ExecutionContext): Promise<Response> {
  const isGone = "NOT EXISTS (SELECT 1 FROM user WHERE id = ?1)";
  const [gone] = await env.DB.batch([
    env.DB.prepare(
      `DELETE FROM user WHERE id = ?1 AND NOT EXISTS (
           SELECT 1 FROM post WHERE user_id = ?1 AND (claim_until > ?2 OR status = 'scheduled' AND sent_at > 0)
       )`,
    ).bind(user, now()),
    env.DB.prepare(`UPDATE upload SET is_trash = 1 WHERE user_id = ?1 AND ${isGone}`).bind(user),
    ...["post", "account", "login"].map((table) => env.DB.prepare(`DELETE FROM ${table} WHERE user_id = ?1 AND ${isGone}`).bind(user)),
  ]);
  if (!gone?.meta.changes) throw new Failure(409, "Пост как раз выходит. Отключите через пару минут");
  context.waitUntil(clean(env));
  return Response.json({ ok: true });
}

async function accounts(env: Env, user: string): Promise<Response> {
  const { results } = await env.DB.prepare("SELECT id, username, can_publish FROM account WHERE user_id = ? ORDER BY username")
    .bind(user)
    .all();
  return Response.json(results.map((one) => ({ ...one, can_publish: one["can_publish"] === 1 })));
}

async function login(request: Request, env: Env, user: string): Promise<Response> {
  const { can_publish, port, challenge, state } = await body(request);
  const isSecret = (value: unknown): value is string => typeof value === "string" && /^[\w-]{43}$/.test(value);
  if (!Number.isInteger(port) || Number(port) < 1024 || Number(port) > 65535 || !isSecret(challenge) || !isSecret(state)) {
    throw new Failure(400, "Запрос не разобрать");
  }
  const own = random();
  await env.DB.prepare(
    "INSERT INTO login (state, user_id, can_publish, port, challenge, app_state, made_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
  )
    .bind(own, user, can_publish === true ? 1 : 0, port, challenge, state, now())
    .run();
  return Response.json({ url: new Meta(env).loginUrl(own) });
}

/**
 * Код уходит только на компьютер, где открыт браузер. Кто прислал чужую ссылку для входа, его не увидит,
 * а без ключа и проверочного слова того же приложения код бесполезен.
 */
async function callback(url: URL, env: Env): Promise<Response> {
  const state = url.searchParams.get("state") ?? "";
  const found = await env.DB.prepare(
    "UPDATE login SET is_used = 1 WHERE state = ? AND is_used = 0 AND made_at > ? RETURNING port, app_state",
  )
    .bind(state, now() - LOGIN_SECONDS)
    .first<{ port: number; app_state: string }>();
  if (!found) return page("Ссылка для входа устарела. Начните вход заново в lasysmm.", 403);
  const back = (answer: Record<string, string>) => {
    const query = new URLSearchParams({ ...answer, state: found.app_state });
    return new Response(null, {
      status: 302,
      headers: { Location: `http://127.0.0.1:${found.port}/callback?${query}`, "Referrer-Policy": "no-referrer", "Cache-Control": "no-store" },
    });
  };
  const given = url.searchParams.get("code");
  if (!given) return back({ error: "cancelled" });
  let accounts: Account[];
  try {
    accounts = await new Meta(env).accounts(given);
  } catch (error) {
    if (!(error instanceof MetaError)) throw error;
    return back({ error: "refused" });
  }
  if (!accounts.length) return back({ error: "no_account" });
  const code = random();
  await env.DB.prepare("UPDATE login SET code_hash = ?, accounts = ? WHERE state = ?")
    .bind(await sha256(code), await seal(env, JSON.stringify(accounts), state), state)
    .run();
  return back({ code });
}

function page(text: string, status: number): Response {
  return new Response(
    `<!doctype html><html lang=ru><meta charset=utf-8><title>lasysmm</title>
<body style="font:18px system-ui;margin:20vh auto;max-width:28em;text-align:center">${text}`,
    { status, headers: { "Content-Type": "text/html; charset=utf-8" } },
  );
}

async function finishLogin(request: Request, env: Env, user: string): Promise<Response> {
  const { code, verifier } = await body(request);
  const old = new Failure(403, "Вход устарел. Начните ещё раз");
  if (typeof code !== "string" || typeof verifier !== "string") throw old;
  const found = await env.DB.prepare(
    "DELETE FROM login WHERE code_hash = ? AND user_id = ? AND made_at > ? RETURNING state, challenge, accounts, can_publish",
  )
    .bind(await sha256(code), user, now() - LOGIN_SECONDS)
    .first<{ state: string; challenge: string; accounts: string; can_publish: number }>();
  if (!found || (await sha256(verifier)) !== found.challenge) throw old;
  const accounts = JSON.parse(await open(env, found.accounts, found.state)) as Account[];
  await env.DB.batch(
    await Promise.all(
      accounts.map(async ({ id, username, picture, token }) =>
        // Вход для разведки не заменяет доступ, которым публикуют.
        env.DB.prepare(
          `INSERT INTO account (user_id, id, username, picture, token, can_publish) SELECT ?1, ?2, ?3, ?4, ?5, ?6
           WHERE EXISTS (SELECT 1 FROM user WHERE id = ?1)
           ON CONFLICT (user_id, id) DO UPDATE SET username = excluded.username, picture = excluded.picture,
               token = excluded.token, can_publish = excluded.can_publish
           WHERE excluded.can_publish >= account.can_publish`,
        ).bind(user, id, username, picture, await seal(env, token, `${user}:${id}`), found.can_publish),
      ),
    ),
  );
  return Response.json(accounts.map(({ id, username }) => ({ id, username, can_publish: found.can_publish === 1 })));
}

async function startUpload(request: Request, env: Env, user: string): Promise<Response> {
  const { kind, size } = await body(request);
  if ((kind !== "jpg" && kind !== "mp4") || !Number.isInteger(size) || Number(size) < 16) throw new Failure(400, "Нужен JPEG или MP4");
  if (Number(size) > (kind === "mp4" ? MAX_VIDEO : MAX_IMAGE)) {
    throw new Failure(413, kind === "mp4" ? "Видео больше 300 МБ Инстаграм не примет" : "Картинку больше 8 МБ Инстаграм не примет");
  }
  const id = [...crypto.getRandomValues(new Uint8Array(24))].map((byte) => byte.toString(16).padStart(2, "0")).join("");
  const publishes = await env.DB.prepare("SELECT 1 FROM account WHERE user_id = ? AND can_publish = 1 LIMIT 1").bind(user).first();
  if (!publishes) throw new Failure(409, "Аккаунт не подключён для публикации");
  await env.DB.prepare(
    `UPDATE upload SET is_trash = 1 WHERE id IN (
         SELECT id FROM (
             SELECT id, row_number() OVER newest AS n, sum(size) OVER newest AS bytes FROM upload
             WHERE user_id = ?1 AND post_id IS NULL AND is_trash = 0 WINDOW newest AS (ORDER BY made_at DESC, rowid DESC)
         ) WHERE n >= ?2 OR bytes > ?3
     )`,
  )
    .bind(user, MAX_LOOSE, Number(env.USER_BYTES) / 2)
    .run();
  // Место занимается одним запросом: параллельные загрузки не обойдут предел.
  const kept = await env.DB.prepare(
    `INSERT INTO upload (id, user_id, kind, size, r2_id, made_at) SELECT ?1, ?2, ?3, ?4, '', ?5
     WHERE (SELECT bytes FROM user WHERE id = ?2) + ?4 <= ?6 AND (SELECT bytes FROM space) + ?4 <= ?7
       AND (SELECT count(*) FROM upload WHERE user_id = ?2 AND post_id IS NULL) < ?8`,
  )
    .bind(id, user, kind, size, now(), Number(env.USER_BYTES), Number(env.ALL_BYTES), MAX_LOOSE * 5)
    .run();
  if (!kept.meta.changes) throw new Failure(507, "На сервере кончилось место. Попробуйте позже");
  const { uploadId } = await env.FILES.createMultipartUpload(id, {
    httpMetadata: { contentType: kind === "mp4" ? "video/mp4" : "image/jpeg" },
  });
  await env.DB.prepare("UPDATE upload SET r2_id = ? WHERE id = ?").bind(uploadId, id).run();
  return Response.json({ id, part: PART });
}

interface Upload {
  id: string;
  kind: string;
  size: number;
  r2_id: string;
  is_done: number;
}

async function uploadOf(env: Env, user: string, id: string): Promise<Upload> {
  const found = await env.DB.prepare("SELECT id, kind, size, r2_id, is_done FROM upload WHERE id = ? AND user_id = ? AND is_trash = 0")
    .bind(id, user)
    .first<Upload>();
  if (!found) throw new Failure(404, "Сервер не знает этого файла");
  return found;
}

async function takePart(request: Request, env: Env, user: string, id: string, n: number): Promise<Response> {
  const upload = await uploadOf(env, user, id);
  const count = Math.ceil(upload.size / PART);
  const wanted = n === count ? upload.size - PART * (count - 1) : PART;
  const isRight = Number.isInteger(n) && n >= 1 && n <= count && Number(request.headers.get("Content-Length")) === wanted;
  if (upload.is_done || !isRight) throw new Failure(400, "Файл не дошёл");
  const data = new Uint8Array(await request.arrayBuffer());
  if (data.length !== wanted) throw new Failure(400, "Файл не дошёл");
  if (n === 1 && !isKind(data, upload.kind)) throw new Failure(400, "Нужен JPEG или MP4");
  const { etag } = await env.FILES.resumeMultipartUpload(id, upload.r2_id).uploadPart(n, data);
  await env.DB.prepare("INSERT OR REPLACE INTO part (upload_id, n, etag) VALUES (?, ?, ?)").bind(id, n, etag).run();
  return Response.json({ ok: true });
}

function isKind(data: Uint8Array, kind: string): boolean {
  if (kind === "jpg") return data[0] === 0xff && data[1] === 0xd8 && data[2] === 0xff;
  return new TextDecoder().decode(data.subarray(4, 8)) === "ftyp";
}

async function finishUpload(env: Env, user: string, id: string): Promise<Response> {
  const upload = await uploadOf(env, user, id);
  if (!upload.is_done) {
    const { results } = await env.DB.prepare("SELECT n AS partNumber, etag FROM part WHERE upload_id = ? ORDER BY n").bind(id).all<R2UploadedPart>();
    if (results.length !== Math.ceil(upload.size / PART)) throw new Failure(400, "Файл не дошёл");
    try {
      await env.FILES.resumeMultipartUpload(id, upload.r2_id).complete(results);
    } catch (error) {
      // Прошлый ответ мог потеряться, а файл уже собран.
      if ((await env.FILES.head(id))?.size !== upload.size) throw error;
    }
    await env.DB.prepare("UPDATE upload SET is_done = 1 WHERE id = ?").bind(id).run();
  }
  return Response.json({ ok: true });
}

/** Ссылка работает, только пока Инстаграм забирает файл. */
async function media(request: Request, name: string, env: Env): Promise<Response> {
  const none = () => new Response(null, { status: 404 });
  const [, id, kind] = name.match(/^([0-9a-f]{48})\.(jpg|mp4)$/) ?? [];
  if (!id) return none();
  const found = await env.DB.prepare(
    `SELECT size FROM upload JOIN post ON post.user_id = upload.user_id AND post.id = upload.post_id
     WHERE upload.id = ? AND upload.kind = ? AND upload.is_trash = 0 AND post.status = 'scheduled' AND post.due_at <= ?`,
  )
    .bind(id, kind, now())
    .first<{ size: number }>();
  if (!found) return none();
  const headers = new Headers({
    "Content-Type": kind === "mp4" ? "video/mp4" : "image/jpeg",
    "Accept-Ranges": "bytes",
    "Cache-Control": "no-store",
    "X-Content-Type-Options": "nosniff",
    "X-Robots-Tag": "noindex",
  });
  const size = found.size;
  if (request.method === "HEAD") {
    headers.set("Content-Length", String(size));
    return new Response(null, { headers });
  }
  const [, from = "", to = ""] = request.headers.get("Range")?.match(/^bytes=(\d*)-(\d*)$/) ?? [];
  if (!from && !to) {
    const file = await env.FILES.get(id);
    if (!file) return none();
    headers.set("Content-Length", String(size));
    return new Response(file.body, { headers });
  }
  const offset = from ? Number(from) : Math.max(0, size - Number(to));
  const last = from && to ? Math.min(Number(to), size - 1) : size - 1;
  if (offset > last) return new Response(null, { status: 416, headers: { "Content-Range": `bytes */${size}` } });
  const file = await env.FILES.get(id, { range: { offset, length: last - offset + 1 } });
  if (!file) return none();
  headers.set("Content-Range", `bytes ${offset}-${last}/${size}`);
  headers.set("Content-Length", String(last - offset + 1));
  return new Response(file.body, { status: 206, headers });
}

/** Приложение называет посты, которых ждёт: читать каждый раз все вышедшие дорого. */
async function posts(url: URL, env: Env, user: string): Promise<Response> {
  const { results } = await env.DB.prepare(
    "SELECT id, rev, status, link, comment_status, error, reason, due_at FROM post WHERE user_id = ? AND id IN (SELECT value FROM json_each(?))",
  )
    .bind(user, JSON.stringify((url.searchParams.get("ids") ?? "").split(",").slice(0, 100)))
    .all();
  return Response.json(results);
}

/** Пока команда в Инстаграм не ушла и пост никто не держит, его можно менять. Проверка и запись — один запрос. */
const IS_FREE = "post.sent_at = 0 AND post.status IN ('scheduled', 'failed') AND post.claim_until <= ?1";

async function whyNot(env: Env, user: string, id: string): Promise<Failure> {
  const post = await env.DB.prepare("SELECT status FROM post WHERE user_id = ? AND id = ?").bind(user, id).first<{ status: string }>();
  if (!post) return new Failure(404, "Сервер не знает об этом посте");
  if (post.status === "published") return new Failure(409, "Пост уже вышел");
  if (post.status === "unknown") return new Failure(409, "Неизвестно, вышел ли пост. Сначала ответьте на это в его чате");
  return new Failure(409, "Пост уже выходит");
}

const isTime = (value: unknown): value is number => Number.isInteger(value) && Number(value) > 0 && Number(value) < 1e11;

async function putPost(request: Request, env: Env, user: string, id: string, context: ExecutionContext): Promise<Response> {
  const { rev, account, kind, caption = "", comment = "", due_at, files } = await body(request);
  const bad = new Failure(400, "Комплект не разобрать");
  if (typeof rev !== "string" || !rev || rev.length > 80 || typeof account !== "string" || !isTime(due_at)) throw bad;
  if (typeof caption !== "string" || typeof comment !== "string" || !Array.isArray(files) || files.length > 10) throw bad;
  if (caption.length > 5000 || comment.length > 5000 || !files.every((file) => typeof file === "string")) throw bad;

  const old = await env.DB.prepare("SELECT rev FROM post WHERE user_id = ? AND id = ?").bind(user, id).first<{ rev: string }>();
  const marks = files.map(() => "?").join(", ");
  // Ответ на прошлую такую же отправку потерялся, файлы пришли второй раз.
  const again = async () => {
    if (files.length) {
      await env.DB.prepare(`UPDATE upload SET is_trash = 1 WHERE user_id = ? AND post_id IS NULL AND id IN (${marks})`).bind(user, ...files).run();
    }
    return Response.json({ ok: true });
  };
  if (old?.rev === rev) return again();
  const found = files.length
    ? await env.DB.prepare(
        `SELECT id, kind FROM upload WHERE user_id = ? AND is_done = 1 AND is_trash = 0 AND post_id IS NULL AND id IN (${marks})`,
      )
        .bind(user, ...files)
        .all<{ id: string; kind: string }>()
    : { results: [] };
  const kinds = files.map((file) => found.results.find((one) => one.id === file)?.kind);
  const isRight =
    new Set(files).size === files.length &&
    kinds.every(Boolean) &&
    ((kind === "carousel" && files.length >= 2) ||
      (files.length === 1 && (kind === "story" || (kind === "reel" && kinds[0] === "mp4") || (kind === "post" && kinds[0] === "jpg"))));
  if (!isRight) throw new Failure(400, "Не тот набор файлов");

  const ready = await env.DB.prepare(
    `SELECT (SELECT can_publish FROM account WHERE user_id = ?1 AND id = ?2) AS can_publish,
            (SELECT count(*) FROM post WHERE user_id = ?1 AND status = 'scheduled') AS waiting`,
  )
    .bind(user, account)
    .first<{ can_publish: number | null; waiting: number }>();
  if (!ready?.can_publish) throw new Failure(409, "Аккаунт не подключён для публикации");
  if (ready.waiting >= MAX_WAITING) throw new Failure(409, `В расписании уже ${MAX_WAITING} постов, больше сервер не держит`);

  const list = JSON.stringify(files.map((file, i) => ({ id: file, kind: kinds[i] })));
  const isOurs = "EXISTS (SELECT 1 FROM post WHERE user_id = ?1 AND id = ?2 AND rev = ?3)";
  const isListed = "upload.id IN (SELECT value ->> '$.id' FROM post, json_each(post.files) WHERE post.user_id = ?1 AND post.id = ?2)";
  const [kept] = await env.DB.batch([
    env.DB.prepare(
      `INSERT INTO post (user_id, id, rev, account, kind, caption, comment, due_at, files, comment_status, wakes_at)
       SELECT ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?9 WHERE EXISTS (SELECT 1 FROM user WHERE id = ?2) AND ?12 = (
           SELECT count(*) FROM upload WHERE user_id = ?2 AND post_id IS NULL AND is_trash = 0
             AND id IN (SELECT value ->> '$.id' FROM json_each(?10))
       )
       ON CONFLICT (user_id, id) DO UPDATE SET rev = excluded.rev, account = excluded.account, kind = excluded.kind,
           caption = excluded.caption, comment = excluded.comment, due_at = excluded.due_at, files = excluded.files,
           comment_status = excluded.comment_status, wakes_at = excluded.wakes_at, status = 'scheduled', error = '',
           reason = '', children = '[]', container = '', container_at = 0, sends = 0, attempts = 0, claim = ''
       WHERE ${IS_FREE} AND post.rev <> excluded.rev`,
    ).bind(now(), user, id, rev, account, kind, caption, comment, due_at, list, comment.trim() ? "waiting" : "none", files.length),
    env.DB.prepare(`UPDATE upload SET is_trash = 1 WHERE user_id = ?1 AND post_id = ?2 AND ${isOurs} AND NOT ${isListed}`).bind(user, id, rev),
    env.DB.prepare(
      `UPDATE upload SET post_id = ?2 WHERE user_id = ?1 AND post_id IS NULL AND ${isOurs} AND ${isListed}`,
    ).bind(user, id, rev),
  ]);
  if (!kept?.meta.changes) {
    // Такая же отправка пришла одновременно и успела раньше.
    const winner = await env.DB.prepare("SELECT rev FROM post WHERE user_id = ? AND id = ?").bind(user, id).first<{ rev: string }>();
    if (winner?.rev === rev) return again();
    if (!winner) throw new Failure(409, "Файлы на сервере устарели. Отправьте пост ещё раз");
    throw await whyNot(env, user, id);
  }
  hurry(env, user, id, due_at, context);
  return Response.json({ ok: true });
}

/** Время уже пришло: пост выходит сразу, не дожидаясь минуты. */
function hurry(env: Env, user: string, post: string, due: number, context: ExecutionContext): void {
  const run = async () => {
    // Часы на компьютере могут немного спешить.
    if (due <= now() + 15) await drain(env, 20, { user, post });
    await clean(env);
  };
  context.waitUntil(run().catch((error: unknown) => console.error("пост не вышел сразу", error instanceof Error ? error.message : "")));
}

async function movePost(request: Request, env: Env, user: string, id: string, context: ExecutionContext): Promise<Response> {
  const { due_at } = await body(request);
  if (!isTime(due_at)) throw new Failure(400, "Запрос не разобрать");
  const moved = await env.DB.prepare(
    `UPDATE post SET due_at = ?4, wakes_at = ?4, status = 'scheduled', error = '', reason = '', children = '[]', container = '',
         container_at = 0, attempts = 0, claim = '' WHERE user_id = ?2 AND id = ?3 AND ${IS_FREE}`,
  )
    .bind(now(), user, id, due_at)
    .run();
  if (!moved.meta.changes) throw await whyNot(env, user, id);
  hurry(env, user, id, due_at, context);
  return Response.json({ ok: true });
}

async function deletePost(env: Env, user: string, id: string, context: ExecutionContext): Promise<Response> {
  const [gone] = await env.DB.batch([
    env.DB.prepare(`DELETE FROM post WHERE user_id = ?2 AND id = ?3 AND ${IS_FREE}`).bind(now(), user, id),
    env.DB.prepare(
      `UPDATE upload SET is_trash = 1 WHERE user_id = ?1 AND post_id = ?2
         AND NOT EXISTS (SELECT 1 FROM post WHERE user_id = ?1 AND id = ?2)`,
    ).bind(user, id),
  ]);
  if (!gone?.meta.changes) {
    const why = await whyNot(env, user, id);
    if (why.status !== 404) throw why;
  }
  context.waitUntil(clean(env));
  return Response.json({ ok: true });
}

/**
 * «Повторить»: невышедший пост выходит сейчас, у вышедшего повторяется только комментарий.
 * Про неизвестный снова спрашиваем Инстаграм, а выкладываем второй раз, только если человек так решил (`again`).
 */
async function retry(request: Request, env: Env, user: string, id: string, context: ExecutionContext): Promise<Response> {
  const { again } = await body(request);
  const at = now();
  const fresh = "children = '[]', container = '', container_at = 0, sent_at = 0, sends = 0,";
  const where = "WHERE user_id = ?2 AND id = ?3";
  const done = await env.DB.batch([
    env.DB.prepare(
      `UPDATE post SET ${fresh} status = 'scheduled', due_at = ?1, wakes_at = ?1, attempts = 0, error = '', reason = ''
       ${where} AND (status = 'failed' OR status = 'unknown' AND ?4)`,
    ).bind(at, user, id, again === true ? 1 : 0),
    env.DB.prepare(`UPDATE post SET status = 'scheduled', due_at = ?1, wakes_at = ?1, error = '', reason = '' ${where} AND status = 'unknown'`).bind(at, user, id),
    env.DB.prepare(
      `UPDATE post SET comment_status = 'waiting', wakes_at = ?1, attempts = 0, error = '', reason = ''
       ${where} AND status = 'published' AND comment_status = 'failed'`,
    ).bind(at, user, id),
  ]);
  if (!done.some((one) => one.meta.changes)) throw new Failure(409, "Повторять нечего");
  hurry(env, user, id, at, context);
  return Response.json({ ok: true });
}

/** Человек сам увидел пост в Инстаграме. */
async function markOut(env: Env, user: string, id: string, context: ExecutionContext): Promise<Response> {
  const at = now();
  const [out] = await env.DB.batch([
    env.DB.prepare(
      `UPDATE post SET status = 'published', error = '', reason = '', attempts = 0,
           wakes_at = CASE comment_status WHEN 'waiting' THEN ?1 END WHERE user_id = ?2 AND id = ?3 AND status = 'unknown'`,
    ).bind(at, user, id),
    env.DB.prepare(
      `UPDATE upload SET is_trash = 1 WHERE user_id = ?1 AND post_id = ?2
         AND EXISTS (SELECT 1 FROM post WHERE user_id = ?1 AND id = ?2 AND status = 'published')`,
    ).bind(user, id),
  ]);
  if (!out?.meta.changes) throw new Failure(409, "Об этом посте уже всё известно");
  hurry(env, user, id, at, context);
  return Response.json({ ok: true });
}

async function insta(env: Env, user: string, username: string): Promise<Response> {
  if (!/^[A-Za-z0-9._]{1,30}$/.test(username)) throw new Failure(400, "Таких имён в Инстаграме не бывает");
  const found = await env.DB.prepare("SELECT id FROM account WHERE user_id = ?1 ORDER BY username <> ?2, username LIMIT 1")
    .bind(user, username)
    .first<{ id: string }>();
  const account = found && (await accountOf(env, user, found.id));
  if (!account) throw new Failure(409, "Нужен вход в Инстаграм");
  return Response.json(await new Meta(env).discover(account, username));
}
