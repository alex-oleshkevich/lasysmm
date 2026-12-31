import type { Env } from "./env.ts";

const VERSION = "v27.0";

/**
 * login: доступ отозван. later: можно повторить. refused: отказ.
 * isSure: Инстаграм ответил, что команду не выполнил. Иначе она могла пройти.
 */
export class MetaError extends Error {
  constructor(
    readonly kind: "login" | "later" | "refused",
    message: string,
    readonly isSure = true,
  ) {
    super(message);
  }
}

export interface Account {
  id: string;
  username: string;
  picture: string;
  token: string;
}

export interface Media {
  id: string;
  caption: string;
  at: number;
}

type Json = Record<string, any>;

export class Meta {
  /** Worker может обратиться наружу ограниченное число раз за запуск. */
  left: number;

  constructor(private env: Env) {
    this.left = Number(env.CALLS_PER_RUN);
  }

  loginUrl(state: string): string {
    const query = new URLSearchParams({
      client_id: this.env.META_APP_ID,
      config_id: this.env.META_CONFIG_ID,
      redirect_uri: `${this.env.PUBLIC_URL}/callback`,
      response_type: "code",
      override_default_response_type: "true",
      state,
    });
    return `${this.env.DIALOG_URL}/${VERSION}/dialog/oauth?${query}`;
  }

  private async call(method: "GET" | "POST", path: string, token: string, fields: Record<string, string>): Promise<Json> {
    this.left -= 1;
    let url = `${this.env.GRAPH_URL}/${VERSION}/${path}`;
    const headers: Record<string, string> = {};
    if (token) headers["Authorization"] = `Bearer ${token}`;
    const init: RequestInit = { method, headers, redirect: "manual", signal: AbortSignal.timeout(30_000) };
    if (method === "GET") {
      url += `?${new URLSearchParams(fields)}`;
    } else {
      headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(fields);
    }
    let response: Response;
    let answer: Json;
    try {
      response = await fetch(url, init);
      answer = await response.json<Json>();
    } catch {
      throw new MetaError("later", "Инстаграм не отвечает", false);
    }
    if (response.ok && answer && !answer["error"]) return answer;
    throw refusal(response.status, answer?.["error"] ?? {});
  }

  /** Доступ выдан бизнесу клиента и один на все аккаунты, которые человек отметил на странице входа. */
  async accounts(code: string): Promise<Account[]> {
    const got = await this.call("GET", "oauth/access_token", "", {
      client_id: this.env.META_APP_ID,
      client_secret: this.env.META_APP_SECRET,
      redirect_uri: `${this.env.PUBLIC_URL}/callback`,
      code,
    });
    const token = String(got["access_token"] ?? "");
    const found = await this.call("GET", "me/assigned_instagram_accounts", token, {
      fields: "id,username,profile_picture_url",
      limit: "100",
    });
    return ((found["data"] ?? []) as Json[])
      .filter((one) => one["id"] && one["username"])
      .map((one) => ({
        id: String(one["id"]),
        username: String(one["username"]),
        picture: String(one["profile_picture_url"] ?? ""),
        token,
      }));
  }

  async container(account: Account, fields: Record<string, string>): Promise<string> {
    return idOf(await this.call("POST", `${account.id}/media`, account.token, fields));
  }

  async status(account: Account, container: string): Promise<string> {
    const answer = await this.call("GET", container, account.token, { fields: "status_code" });
    return String(answer["status_code"] ?? "");
  }

  async publish(account: Account, container: string): Promise<string> {
    return idOf(await this.call("POST", `${account.id}/media_publish`, account.token, { creation_id: container }));
  }

  async link(account: Account, media: string): Promise<string> {
    const found = await this.call("GET", media, account.token, { fields: "permalink" });
    const link = String(found["permalink"] ?? "");
    return link.startsWith("https://www.instagram.com/") ? link : "";
  }

  /** Сторис в общем списке постов не видно. */
  async recent(account: Account, isStory: boolean): Promise<Media[]> {
    const found = await this.call("GET", `${account.id}/${isStory ? "stories" : "media"}`, account.token, {
      fields: "id,caption,timestamp",
      limit: "25",
    });
    return ((found["data"] ?? []) as Json[]).map((one) => ({
      id: String(one["id"]),
      caption: String(one["caption"] ?? "").trim(),
      at: Date.parse(String(one["timestamp"] ?? "")) / 1000,
    }));
  }

  async hasComment(account: Account, media: string, text: string): Promise<boolean> {
    const found = await this.call("GET", `${media}/comments`, account.token, { fields: "text", limit: "50" });
    return ((found["data"] ?? []) as Json[]).some((one) => String(one["text"] ?? "").trim() === text.trim());
  }

  async comment(account: Account, media: string, text: string): Promise<void> {
    await this.call("POST", `${media}/comments`, account.token, { message: text });
  }

  async discover(account: Account, username: string): Promise<Json> {
    const fields =
      `business_discovery.username(${username}){username,name,biography,website,followers_count,media_count,` +
      "media.limit(25){caption,like_count,comments_count,media_type,media_url,permalink,timestamp}}";
    return (await this.call("GET", account.id, account.token, { fields }))["business_discovery"] ?? {};
  }
}

function idOf(answer: Json): string {
  if (typeof answer["id"] === "string" && answer["id"]) return answer["id"];
  throw new MetaError("later", "Инстаграм ответил непонятно", false);
}

/** Коды: developers.facebook.com/docs/instagram-platform/instagram-graph-api/reference/error-codes */
function refusal(status: number, error: Json): MetaError {
  const said = error["error_user_msg"] || error["message"];
  const text = typeof said === "string" ? said.slice(0, 300) : "Инстаграм отказал без объяснений";
  const code = Number(error["code"] ?? 0);
  const subcode = Number(error["error_subcode"] ?? 0);
  if (code === 102 || code === 190) return new MetaError("login", "Инстаграм просит войти заново");
  if (subcode === 2207051) return new MetaError("refused", "Инстаграм счёл это спамом и пока не даёт публиковать");
  if (subcode === 2207042) return new MetaError("refused", "Инстаграм больше не принимает посты в этот аккаунт сегодня");
  // Общие сбои: команда могла и выполниться.
  if (status >= 500 || [-2, -1, 0, 1, 2].includes(code)) return new MetaError("later", text, false);
  if ([4, 17, 32, 341, 613, 9007].includes(code) || error["is_transient"] === true) return new MetaError("later", text);
  return new MetaError("refused", text);
}
