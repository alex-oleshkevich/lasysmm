import type { Env } from "./env.ts";

const bytes = (text: string) => new TextEncoder().encode(text);

export function base64url(data: Uint8Array): string {
  return data.toBase64({ alphabet: "base64url", omitPadding: true });
}

export function random(): string {
  return base64url(crypto.getRandomValues(new Uint8Array(32)));
}

export async function sha256(text: string): Promise<string> {
  return base64url(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes(text))));
}

async function key(env: Env): Promise<CryptoKey> {
  const raw = Uint8Array.fromBase64(env.TOKEN_KEY);
  if (raw.length !== 32) throw new Error("TOKEN_KEY должен быть из 32 байт");
  return crypto.subtle.importKey("raw", raw, "AES-GCM", false, ["encrypt", "decrypt"]);
}

/** Шифр привязан к месту: строку, переставленную к другому человеку, не прочитать. */
export async function seal(env: Env, text: string, place: string): Promise<string> {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const sealed = await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: bytes(place) }, await key(env), bytes(text));
  return `1.${base64url(iv)}.${base64url(new Uint8Array(sealed))}`;
}

export async function open(env: Env, sealed: string, place: string): Promise<string> {
  const [version, iv, data] = sealed.split(".");
  if (version !== "1" || !iv || !data) throw new Error("незнакомый шифр");
  const read = (text: string) => Uint8Array.fromBase64(text, { alphabet: "base64url" });
  const plain = await crypto.subtle.decrypt(
    { name: "AES-GCM", iv: read(iv), additionalData: bytes(place) },
    await key(env),
    read(data),
  );
  return new TextDecoder().decode(plain);
}
