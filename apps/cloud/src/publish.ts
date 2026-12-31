import { now, type Env } from "./env.ts";
import { Meta, MetaError, type Account } from "./meta.ts";
import { open, random } from "./secrets.ts";

const LATE = 3600;
/** Самый длинный шаг: десять кадров карусели и ещё немного. */
const STEP_CALLS = 14;
const TOO_LONG = 1800;

interface File {
  id: string;
  kind: "jpg" | "mp4";
}

export interface Post {
  user_id: string;
  id: string;
  account: string;
  kind: "post" | "carousel" | "story" | "reel";
  caption: string;
  comment: string;
  due_at: number;
  files: string;
  status: string;
  media: string;
  children: string;
  container: string;
  container_at: number;
  sent_at: number;
  sends: number;
  attempts: number;
  claim: string;
}

/** Пост перехватил другой запуск: наш ничего больше не пишет. */
class Lost extends Error {}

/** Делает всё, чему пришло время, пока есть время и обращения. `only` — один пост, только что присланный. */
export async function drain(env: Env, seconds: number, only?: { user: string; post: string }): Promise<void> {
  const meta = new Meta(env);
  const end = now() + seconds;
  while (meta.left >= STEP_CALLS && now() < end) {
    const post = await claim(env, only);
    if (post) {
      try {
        await new Step(env, meta, post).run();
      } catch (error) {
        if (error instanceof Lost) continue;
        // Захват истечёт сам, и пост возьмёт следующий запуск.
        console.error("шаг не удался", post.id, error instanceof Error ? error.message : "");
      }
      continue;
    }
    const next = await wakes(env, end, only);
    if (next === null) return;
    await new Promise((done) => setTimeout(done, Math.max(1, next - now()) * 1000));
  }
}

/** Первым идёт тот, кого дольше не обслуживали: сотня постов одного человека не задержит остальных. */
async function claim(env: Env, only?: { user: string; post: string }): Promise<Post | null> {
  const post = await env.DB.prepare(
    `UPDATE post SET claim = ?4, claim_until = ?1 + ?5 WHERE rowid = (
         SELECT post.rowid FROM post JOIN user ON user.id = post.user_id
         WHERE wakes_at <= ?1 AND claim_until <= ?1 AND (?2 = '' OR user_id = ?2 AND post.id = ?3)
         ORDER BY served_at, wakes_at LIMIT 1
     ) RETURNING *`,
  )
    .bind(now(), only?.user ?? "", only?.post ?? "", random(), Number(env.LEASE_SECONDS))
    .first<Post>();
  if (post) await env.DB.prepare("UPDATE user SET served_at = ? WHERE id = ?").bind(Date.now(), post.user_id).run();
  return post;
}

async function wakes(env: Env, end: number, only?: { user: string; post: string }): Promise<number | null> {
  const found = await env.DB.prepare(
    `SELECT min(max(wakes_at, claim_until)) AS at FROM post WHERE wakes_at <= ?1 AND claim_until <= ?1 AND (?2 = '' OR user_id = ?2 AND id = ?3)`,
  )
    .bind(end, only?.user ?? "", only?.post ?? "")
    .first<{ at: number | null }>();
  return found?.at ?? null;
}

export async function accountOf(env: Env, user: string, id: string): Promise<Account | null> {
  const row = await env.DB.prepare("SELECT id, username, picture, token FROM account WHERE user_id = ? AND id = ?")
    .bind(user, id)
    .first<Account>();
  return row && { ...row, token: await open(env, row.token, `${user}:${id}`) };
}

class Step {
  constructor(
    private env: Env,
    private meta: Meta,
    private post: Post,
  ) {}

  async run(): Promise<void> {
    const account = await accountOf(this.env, this.post.user_id, this.post.account);
    if (this.post.status === "published") return this.comment(account);
    if (this.post.sent_at) return this.check(account);
    const { container, children, attempts, due_at } = this.post;
    if (!container && children === "[]" && !attempts && now() - due_at > LATE) {
      return this.fail("late", "Пост не вышел вовремя, время прошло");
    }
    if (!account) return this.fail("login", "Инстаграм просит войти заново");
    try {
      await (container ? this.send(account) : this.prepare(account));
    } catch (error) {
      if (!(error instanceof MetaError)) throw error;
      await this.stumble(error);
    }
  }

  /** Каждая запись проверяет захват и продлевает его. Опоздавший запуск не пишет ничего. */
  private async write(fields: Partial<Record<string, string | number | null>>, isLast = true): Promise<void> {
    const all = { ...fields, claim_until: isLast ? 0 : now() + Number(this.env.LEASE_SECONDS) };
    const set = Object.keys(all).map((name) => `${name} = ?`);
    const { user_id, id, claim } = this.post;
    const done = await this.env.DB.prepare(`UPDATE post SET ${set.join(", ")} WHERE user_id = ? AND id = ? AND claim = ?`)
      .bind(...Object.values(all), user_id, id, claim)
      .run();
    if (!done.meta.changes) throw new Lost();
    Object.assign(this.post, all);
  }

  private fail(reason: string, error: string): Promise<void> {
    return this.write({ status: "failed", reason, error, wakes_at: null });
  }

  /** Сколько ждать перед новой попыткой. Попытки кончились — ничего. */
  private pause(): number | undefined {
    return this.env.RETRY_SECONDS.split(",").map(Number)[this.post.attempts];
  }

  /** До команды «опубликовать» повторять можно смело. */
  private async stumble(error: MetaError): Promise<void> {
    const wait = this.pause();
    if (error.kind === "later" && wait) {
      return this.write({ attempts: this.post.attempts + 1, error: error.message, wakes_at: now() + wait });
    }
    await this.fail(error.kind === "login" ? "login" : "other", error.message);
  }

  private async prepare(account: Account): Promise<void> {
    const files = JSON.parse(this.post.files) as File[];
    const source = (file: File): Record<string, string> => ({
      [file.kind === "mp4" ? "video_url" : "image_url"]: `${this.env.PUBLIC_URL}/media/${file.id}.${file.kind}`,
    });
    const { kind, caption } = this.post;
    const file = files[0];
    if (!file) return this.fail("other", "У поста пропал файл");
    if (kind !== "carousel") {
      const type: Record<string, string> =
        kind === "story" ? { media_type: "STORIES" } : kind === "reel" ? { media_type: "REELS", caption } : { caption };
      const container = await this.meta.container(account, { ...source(file), ...type });
      return this.write({ container, container_at: now(), wakes_at: now() });
    }
    const children = JSON.parse(this.post.children) as string[];
    if (children.length < files.length) {
      if (!children.length) await this.write({ container_at: now() }, false);
      for (const file of files.slice(children.length)) {
        const type: Record<string, string> = file.kind === "mp4" ? { media_type: "VIDEO" } : {};
        children.push(await this.meta.container(account, { ...source(file), ...type, is_carousel_item: "true" }));
        await this.write({ children: JSON.stringify(children) }, false);
      }
      return this.write({ wakes_at: now() });
    }
    if (!(await this.isReady(account, children))) return;
    const container = await this.meta.container(account, { media_type: "CAROUSEL", children: children.join(","), caption });
    await this.write({ container, container_at: now(), wakes_at: now() });
  }

  /** `false` — ждать дальше или уже не нужно, запись сделана. */
  private async isReady(account: Account, containers: string[]): Promise<boolean> {
    const statuses = await Promise.all(containers.map((container) => this.meta.status(account, container)));
    if (statuses.every((status) => status === "FINISHED")) return true;
    const age = now() - this.post.container_at;
    if (statuses.includes("EXPIRED")) {
      await this.write({ children: "[]", container: "", wakes_at: now() });
    } else if (statuses.includes("ERROR")) {
      await this.fail("other", "Инстаграм не смог обработать файл");
    } else if (age > TOO_LONG) {
      await this.fail("other", "Инстаграм слишком долго обрабатывает файл");
    } else {
      await this.write({ wakes_at: now() + Math.min(60, Math.max(3, Math.floor(age / 4))) });
    }
    return false;
  }

  private async send(account: Account): Promise<void> {
    if (await this.isReady(account, [this.post.container])) await this.publish(account);
  }

  /** Сначала запись, потом команда: если ответа не будет, следующий запуск знает, что она могла дойти. */
  private async publish(account: Account): Promise<void> {
    await this.write({ sent_at: now(), sends: this.post.sends + 1 }, false);
    let media: string;
    try {
      media = await this.meta.publish(account, this.post.container);
    } catch (error) {
      if (!(error instanceof MetaError)) throw error;
      // Отказ на повторную команду ничего не говорит о первой.
      if (error.isSure && this.post.sends === 1) {
        await this.write({ sent_at: 0, sends: 0 }, false);
        throw error;
      }
      return this.write({ wakes_at: now() + 5 });
    }
    await this.out(account, media);
  }

  /** Команда ушла, ответа не было. Новый контейнер дал бы второй пост, поэтому только спрашиваем. */
  private async check(account: Account | null): Promise<void> {
    if (!account) return this.unknown("login", "Инстаграм просит войти заново. Вышел ли пост, неизвестно");
    try {
      // Правду знает контейнер. Такой же пост в ленте человек мог выложить и сам.
      const status = await this.meta.status(account, this.post.container).catch((error: unknown) => {
        if (error instanceof MetaError && error.kind === "refused") return "";
        throw error;
      });
      if (status === "PUBLISHED") return await this.out(account, await this.find(account).catch(() => ""));
      const age = now() - this.post.sent_at;
      const settle = Number(this.env.SETTLE_SECONDS);
      if (status === "FINISHED" && age >= settle && this.post.sends < 2) return await this.publish(account);
      if (["FINISHED", "IN_PROGRESS"].includes(status) && age < settle * 2) {
        return await this.write({ wakes_at: now() + Math.max(3, Math.ceil(settle / 8)) });
      }
      const media = status ? "" : await this.find(account);
      if (media) return await this.out(account, media);
    } catch (error) {
      if (!(error instanceof MetaError)) throw error;
      if (error.kind === "login") return this.unknown("login", "Инстаграм просит войти заново. Вышел ли пост, неизвестно");
      if (error.kind === "later" && now() - this.post.sent_at < LATE) return this.write({ wakes_at: now() + 30 });
    }
    await this.unknown("unknown", "Инстаграм не ответил, вышел ли пост. Посмотрите в аккаунте");
  }

  private unknown(reason: string, error: string): Promise<void> {
    return this.write({ status: "unknown", reason, error, wakes_at: null });
  }

  /** Похожих постов может быть несколько. Комментарий под чужим хуже, чем никакого, поэтому берём только единственный. */
  private async find(account: Account): Promise<string> {
    // Посты без подписи не различить: сторис среди них все.
    if (!this.post.caption.trim()) return "";
    const since = this.post.sent_at - 60;
    const recent = await this.meta.recent(account, this.post.kind === "story");
    const same = recent.filter((one) => one.caption === this.post.caption.trim() && one.at >= since);
    const unknown = [];
    for (const { id } of same) {
      const known = await this.env.DB.prepare("SELECT 1 FROM post WHERE account = ? AND media = ? LIMIT 1").bind(account.id, id).first();
      if (!known) unknown.push(id);
    }
    return unknown.length === 1 ? unknown[0]! : "";
  }

  private async out(account: Account, media: string): Promise<void> {
    const waits = this.post.comment.trim() !== "";
    // Если запуск оборвётся здесь, следующий узнает о посте по контейнеру.
    const link = media ? await this.meta.link(account, media).catch(() => "") : "";
    await this.write(
      { status: "published", media, link, error: "", reason: "", attempts: 0, comment_status: waits ? "waiting" : "none", wakes_at: waits ? now() : null },
    );
    // Инстаграм уже забрал файлы себе.
    await this.env.DB.prepare(
      `UPDATE upload SET is_trash = 1 WHERE user_id = ?1 AND post_id = ?2
         AND EXISTS (SELECT 1 FROM post WHERE user_id = ?1 AND id = ?2 AND status = 'published')`,
    )
      .bind(this.post.user_id, this.post.id)
      .run();
  }

  /** Сначала смотрим, не появился ли комментарий: прошлый ответ мог потеряться. */
  private async comment(account: Account | null): Promise<void> {
    const done = (comment_status: string, reason = "", error = "") => this.write({ comment_status, reason, error, wakes_at: null });
    if (!account) return done("failed", "login", "Первый комментарий не оставился: Инстаграм просит войти заново");
    try {
      let { media } = this.post;
      if (!media) {
        media = this.post.sent_at ? await this.find(account) : "";
        if (!media) return await done("failed", "other", "Инстаграм не вернул номер поста, оставьте комментарий сами");
        const link = await this.meta.link(account, media).catch(() => "");
        await this.write({ media, link }, false);
      }
      if (!(await this.meta.hasComment(account, media, this.post.comment))) {
        await this.meta.comment(account, media, this.post.comment);
      }
      await done("done");
    } catch (error) {
      if (!(error instanceof MetaError)) throw error;
      const wait = this.pause();
      if (error.kind === "later" && wait) {
        return this.write({ attempts: this.post.attempts + 1, wakes_at: now() + wait });
      }
      await done("failed", error.kind === "login" ? "login" : "other", `Первый комментарий не оставился: ${error.message}`);
    }
  }
}

/** Файлы снятых и вышедших постов, брошенные загрузки и старые записи. */
export async function sweep(env: Env): Promise<void> {
  const day = now() - 86_400;
  // Приложение полгода не заходило: ключ потерян или его удалили.
  const isLeft = "user_id IN (SELECT id FROM user WHERE seen_at < ?) AND user_id NOT IN (SELECT user_id FROM post WHERE wakes_at IS NOT NULL)";
  const long = now() - 180 * 86_400;
  await env.DB.batch([
    env.DB.prepare("UPDATE upload SET is_trash = 1 WHERE is_trash = 0 AND post_id IS NULL AND made_at < ?").bind(now() - 3 * 3600),
    env.DB.prepare(
      `UPDATE upload SET is_trash = 1 WHERE is_trash = 0 AND post_id IS NOT NULL AND NOT EXISTS (
           SELECT 1 FROM post WHERE user_id = upload.user_id AND id = upload.post_id AND status <> 'published'
       )`,
    ),
    env.DB.prepare("DELETE FROM login WHERE made_at < ?").bind(day),
    env.DB.prepare(`UPDATE upload SET is_trash = 1 WHERE ${isLeft}`).bind(long),
    env.DB.prepare(`DELETE FROM account WHERE ${isLeft}`).bind(long),
  ]);
  await clean(env);
}

export async function clean(env: Env): Promise<void> {
  const { results } = await env.DB.prepare("SELECT id, r2_id, is_done FROM upload WHERE is_trash = 1 LIMIT 20").all<{
    id: string;
    r2_id: string;
    is_done: number;
  }>();
  for (const { id, r2_id, is_done } of results) {
    // Незаконченную загрузку R2 через неделю бросает и сам.
    if (!is_done) await env.FILES.resumeMultipartUpload(id, r2_id).abort().catch(() => {});
    await env.FILES.delete(id);
    await env.DB.batch([
      env.DB.prepare("DELETE FROM part WHERE upload_id = ?").bind(id),
      env.DB.prepare("DELETE FROM upload WHERE id = ?").bind(id),
    ]);
  }
}
