import { NextResponse, type NextRequest } from "next/server";

import { BACKEND_URL, backendAuth, requestSession } from "@/lib/server-config";
import { SESSION_COOKIE } from "@/lib/session";

/** POST: ends the backend sign-in and clears the session cookie. */
export async function POST(request: NextRequest) {
  const session = await requestSession(request);
  if (session) {
    // Best effort: the cookie goes either way.
    await fetch(`${BACKEND_URL}/v1/auth/logout`, {
      method: "POST",
      headers: backendAuth(session, request),
      cache: "no-store",
      signal: AbortSignal.timeout(5_000),
    }).catch(() => undefined);
  }
  const response = NextResponse.json({ ok: true });
  response.cookies.delete(SESSION_COOKIE);
  return response;
}
