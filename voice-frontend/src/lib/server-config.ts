import "server-only";

import type { NextRequest } from "next/server";

import { SESSION_COOKIE, readSession, type Session } from "@/lib/session";

/** Where the Rust voice backend listens (server-side only). */
export const BACKEND_URL = (process.env.VOICE_API_URL ?? "http://127.0.0.1:8080").replace(/\/+$/, "");

/** The signed-in session of a request (null if none or invalid). */
export async function requestSession(request: NextRequest): Promise<Session | null> {
  return readSession(request.cookies.get(SESSION_COOKIE)?.value);
}

/**
 * Headers that act as the signed-in person on the backend: their token, and
 * for a platform owner the organisation they are looking at. The token never
 * reaches the browser.
 */
export function backendAuth(session: Session): Record<string, string> {
  const h: Record<string, string> = { authorization: `Bearer ${session.token}` };
  if (session.org) h["x-org-id"] = session.org;
  return h;
}

/** 401 in the backend's error shape. */
export function signInRequired(): Response {
  return Response.json({ error: { code: "unauthorized", message: "sign in to the dashboard" } }, { status: 401 });
}
