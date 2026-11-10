/**
 * Dashboard sessions. After sign-in the backend's token is kept in a signed,
 * httpOnly cookie together with the organisation the platform owner is
 * looking at. The signature lets the proxy reject a forged cookie without a
 * round trip; the backend still checks the token on every request. Uses Web
 * Crypto so it runs in the proxy and in route handlers alike.
 */

export const SESSION_COOKIE = "vd_session";

export interface Session {
  /** The backend sign-in token (vs_…). Never sent to the browser's JS. */
  token: string;
  /** super_admin | org_admin | staff. */
  role: string;
  /** Organisation a platform owner is acting in; null = their default. */
  org: string | null;
  /** Expiry, ms since epoch (matches the backend token). */
  exp: number;
}

const encoder = new TextEncoder();

/** The signing secret; null when nothing is configured. */
function secret(): string | null {
  const s = process.env.SESSION_SECRET || process.env.DASHBOARD_PASSWORD || process.env.API_KEY;
  return s ? `vd:${s}` : null;
}

async function hmac(data: string): Promise<string> {
  const key = await crypto.subtle.importKey(
    "raw",
    encoder.encode(secret() ?? ""),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const sig = await crypto.subtle.sign("HMAC", key, encoder.encode(data));
  return Buffer.from(sig).toString("base64url");
}

/** Constant-time string comparison. */
export function safeEqual(a: string, b: string): boolean {
  const x = encoder.encode(a);
  const y = encoder.encode(b);
  let diff = x.length ^ y.length;
  for (let i = 0; i < Math.max(x.length, y.length); i++) diff |= (x[i] ?? 0) ^ (y[i] ?? 0);
  return diff === 0;
}

/** Whether sessions can be signed at all. */
export function sessionsConfigured(): boolean {
  return secret() !== null;
}

/** Cookie value for a session. */
export async function encodeSession(s: Session): Promise<string> {
  const payload = Buffer.from(JSON.stringify(s)).toString("base64url");
  return `${payload}.${await hmac(payload)}`;
}

/** The session in a cookie, if genuine and unexpired. */
export async function readSession(cookie: string | undefined): Promise<Session | null> {
  if (!cookie || !secret()) return null;
  const [payload, sig] = cookie.split(".");
  if (!payload || !sig || !safeEqual(sig, await hmac(payload))) return null;
  try {
    const s = JSON.parse(Buffer.from(payload, "base64url").toString()) as Session;
    if (typeof s.token !== "string" || typeof s.exp !== "number" || s.exp < Date.now()) return null;
    return s;
  } catch {
    return null;
  }
}

/** Cookie options shared by sign-in and organisation switching. */
export function cookieOptions(exp: number) {
  return {
    httpOnly: true,
    sameSite: "lax" as const,
    secure: process.env.NODE_ENV === "production" && process.env.INSECURE_COOKIES !== "1",
    path: "/",
    maxAge: Math.max(0, Math.floor((exp - Date.now()) / 1000)),
  };
}
