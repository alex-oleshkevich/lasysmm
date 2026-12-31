// Настоящий workerd с D1 и R2 на этом компьютере и поддельный Инстаграм из dev/fake.py.
import { spawn, spawnSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";

const HERE = new URL("..", import.meta.url).pathname;
const wait = (ms) => new Promise((done) => setTimeout(done, ms));

async function freePort() {
  const server = createServer();
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const { port } = server.address();
  await new Promise((done) => server.close(done));
  return port;
}

export class Stand {
  static async start() {
    const stand = new Stand();
    stand.dir = mkdtempSync(join(tmpdir(), "lasysmm-cloud-"));
    writeFileSync(join(stand.dir, "1.jpg"), "");
    const [fake, server] = [await freePort(), await freePort()];
    stand.insta = `http://127.0.0.1:${fake}`;
    stand.url = `http://127.0.0.1:${server}`;
    stand.port = server;
    stand.token = randomBytes(32).toString("base64");
    stand.fake = spawn("python3", [join(HERE, "../../dev/fake.py"), String(fake)], { env: { ...process.env, FAKE_PHOTOS: stand.dir }, stdio: "ignore" });
    const made = spawnSync("npx", ["wrangler", "d1", "migrations", "apply", "lasysmm", "--local", "--persist-to", stand.dir], { cwd: HERE, encoding: "utf8", env: { ...process.env, CI: "1" } });
    if (made.status) throw new Error(made.stdout + made.stderr);
    await stand.up();
    return stand;
  }

  async up() {
    const vars = {
      PUBLIC_URL: this.url, GRAPH_URL: this.insta, DIALOG_URL: this.insta, META_APP_ID: "1", META_CONFIG_ID: "2",
      META_APP_SECRET: "s", TOKEN_KEY: this.token, LEASE_SECONDS: "3", SETTLE_SECONDS: "2", RETRY_SECONDS: "1,1,1", USER_BYTES: "50000000",
    };
    const flags = Object.entries(vars).flatMap(([name, value]) => ["--var", `${name}:${value}`]);
    this.log = "";
    this.worker = spawn(
      "npx",
      ["wrangler", "dev", "--test-scheduled", "--port", String(this.port), "--inspector-port", "0", "--persist-to", this.dir, "--show-interactive-dev-session=false", ...flags],
      { cwd: HERE, detached: true, stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, CI: "1" } },
    );
    for (const pipe of [this.worker.stdout, this.worker.stderr]) pipe.on("data", (text) => (this.log += text));
    for (let i = 0; i < 200; i++) {
      if (await fetch(this.url).then((answer) => answer.ok, () => false)) return;
      await wait(150);
    }
    throw new Error(`Worker не поднялся:\n${this.log}`);
  }

  async kill() {
    const gone = new Promise((done) => this.worker.once("exit", done));
    process.kill(-this.worker.pid, "SIGKILL");
    await gone;
  }

  async stop() {
    await this.kill();
    this.fake.kill();
    rmSync(this.dir, { recursive: true, force: true });
  }

  tick() {
    return fetch(`${this.url}/__scheduled?cron=*+*+*+*+*`).then((answer) => answer.text());
  }

  async break(how = {}) {
    await fetch(`${this.insta}/insta/break`, { method: "POST", body: JSON.stringify({ code: 0, ...how }) });
  }

  async hand(post) {
    await fetch(`${this.insta}/insta/hand`, { method: "POST", body: JSON.stringify(post) });
  }

  async seen() {
    return (await fetch(`${this.insta}/insta`)).json();
  }

  async user() {
    // Предел регистраций считается по адресу и держится минуту.
    const answer = await fetch(`${this.url}/users`, { method: "POST" });
    if (!answer.ok) throw new Error(`${answer.status} ${await answer.text()}`);
    return new User(this, (await answer.json()).key);
  }
}

export class User {
  constructor(stand, key) {
    Object.assign(this, { stand, key });
  }

  async ask(method, path, body) {
    const isRaw = body instanceof Uint8Array;
    const answer = await fetch(`${this.stand.url}/${path}`, {
      method,
      headers: { Authorization: `Bearer ${this.key}` },
      body: body === undefined ? undefined : isRaw ? body : JSON.stringify(body),
    });
    const text = await answer.text();
    let json;
    try { json = JSON.parse(text); } catch { json = text; }
    return { status: answer.status, body: json };
  }

  /** Открывает страницу входа и возвращает то, что пришло бы на 127.0.0.1. */
  async startLogin(can_publish = true) {
    const [verifier, state] = [randomBytes(32), randomBytes(32)].map((one) => one.toString("base64url"));
    const challenge = createHash("sha256").update(verifier).digest("base64url");
    const { body } = await this.ask("POST", "login", { can_publish, port: 45678, challenge, state });
    const dialog = await fetch(body.url, { redirect: "manual" });
    const callback = dialog.headers.get("location");
    const back = await fetch(callback, { redirect: "manual" });
    return { back: new URL(back.headers.get("location")), verifier, state, callback };
  }

  async login(can_publish = true) {
    const { back, verifier } = await this.startLogin(can_publish);
    return this.ask("POST", "login/finish", { code: back.searchParams.get("code"), verifier });
  }

  async upload(kind, data) {
    const made = await this.ask("POST", "uploads", { kind, size: data.length });
    if (made.status !== 200) return made;
    const { id, part } = made.body;
    for (let n = 1; (n - 1) * part < data.length; n++) {
      const sent = await this.ask("PUT", `uploads/${id}/${n}`, data.subarray((n - 1) * part, n * part));
      if (sent.status !== 200) return sent;
    }
    const done = await this.ask("POST", `uploads/${id}`);
    return done.status === 200 ? id : done;
  }

  async put(id, { files, ...kit }) {
    const given = { rev: `r-${id}`, account: "777", kind: "post", caption: `Подпись ${id}`, comment: "", due_at: Math.floor(Date.now() / 1000), ...kit };
    return this.ask("PUT", `posts/${id}`, { ...given, files });
  }

  async post(id) {
    return (await this.ask("GET", `posts?ids=${id}`)).body[0];
  }

  async settle(id, isDone = (post) => post.status !== "scheduled" && post.comment_status !== "waiting", seconds = 40) {
    for (let i = 0; i < seconds * 4; i++) {
      const post = await this.post(id);
      if (post && isDone(post)) return post;
      if (i % 8 === 7) void this.stand.tick().catch(() => {});
      await wait(250);
    }
    throw new Error(`Пост ${id} не дошёл до конца: ${JSON.stringify(await this.post(id))}\n${this.stand.log.slice(-2000)}`);
  }
}

export const jpg = (size = 5000) => Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), randomBytes(size)]);
export const mp4 = (size) => Buffer.concat([Buffer.from([0, 0, 0, 24]), Buffer.from("ftypisom"), randomBytes(size)]);
export { wait };
