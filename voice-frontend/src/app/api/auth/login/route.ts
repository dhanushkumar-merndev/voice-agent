import { NextResponse, type NextRequest } from "next/server";

import { BACKEND_URL, visitorAddress } from "@/lib/server-config";
import { SESSION_COOKIE, cookieOptions, encodeSession, sessionsConfigured } from "@/lib/session";

interface BackendLogin {
  token: string;
  expires_at: string;
  user: { role: string };
}

/** POST {username, password}: signs in on the backend and keeps its token in the session cookie. */
export async function POST(request: NextRequest) {
  if (!sessionsConfigured()) {
    return NextResponse.json(
      { error: { message: "SESSION_SECRET (or API_KEY) is not set on the dashboard server" } },
      { status: 503 },
    );
  }
  const body = (await request.json().catch(() => ({}))) as { username?: unknown; password?: unknown };
  const username = typeof body.username === "string" ? body.username : "";
  const password = typeof body.password === "string" ? body.password : "";
  let res: Response;
  try {
    res = await fetch(`${BACKEND_URL}/v1/auth/login`, {
      method: "POST",
      // With the visitor's address: sign-in attempts are limited per address.
      headers: { "content-type": "application/json", ...visitorAddress(request) },
      body: JSON.stringify({ username, password, device: "web" }),
      cache: "no-store",
      signal: AbortSignal.timeout(15_000),
    });
  } catch {
    return NextResponse.json({ error: { message: "The voice backend is not reachable" } }, { status: 502 });
  }
  const data = (await res.json().catch(() => null)) as (BackendLogin & { error?: { message?: string } }) | null;
  if (!res.ok || !data?.token) {
    return NextResponse.json(
      { error: { message: data?.error?.message ?? "Sign-in failed" } },
      { status: res.status === 200 ? 502 : res.status },
    );
  }
  const exp = new Date(data.expires_at).getTime();
  const cookie = await encodeSession({ token: data.token, role: data.user.role, org: null, exp });
  const response = NextResponse.json({ ok: true, role: data.user.role });
  response.cookies.set(SESSION_COOKIE, cookie, cookieOptions(exp));
  return response;
}
