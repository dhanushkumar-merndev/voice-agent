import { NextResponse, type NextRequest } from "next/server";

import { BACKEND_URL, requestSession, signInRequired, visitorAddress } from "@/lib/server-config";
import { SESSION_COOKIE, cookieOptions, encodeSession } from "@/lib/session";

const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** POST {org_id}: the platform owner switches the organisation they are looking at. */
export async function POST(request: NextRequest) {
  const session = await requestSession(request);
  if (!session) return signInRequired();
  if (session.role !== "super_admin") {
    return NextResponse.json({ error: { message: "Only the platform admin can switch organisations" } }, { status: 403 });
  }
  const origin = request.headers.get("origin");
  if (origin && new URL(origin).host !== request.headers.get("host")) {
    return NextResponse.json({ error: { message: "cross-site request" } }, { status: 403 });
  }
  const body = (await request.json().catch(() => ({}))) as { org_id?: unknown };
  const org = typeof body.org_id === "string" && ID.test(body.org_id) ? body.org_id : null;
  if (org) {
    // Check it exists (and the token still works) before switching.
    const res = await fetch(`${BACKEND_URL}/v1/me`, {
      headers: { authorization: `Bearer ${session.token}`, "x-org-id": org, ...visitorAddress(request) },
      cache: "no-store",
      signal: AbortSignal.timeout(10_000),
    }).catch(() => null);
    if (!res?.ok) {
      return NextResponse.json({ error: { message: "That organisation could not be opened" } }, { status: res?.status ?? 502 });
    }
  }
  const response = NextResponse.json({ ok: true });
  response.cookies.set(SESSION_COOKIE, await encodeSession({ ...session, org }), cookieOptions(session.exp));
  return response;
}
