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
 * The visitor's address for the backend, which limits sign-ins and wrong
 * keys per address. Without it every visitor would look like the dashboard
 * server itself and share one allowance. The proxy in front of the
 * dashboard (Caddy) appends the address it saw as the last entry of
 * `X-Forwarded-For`; opened directly on this machine there is none.
 */
export function visitorAddress(request: NextRequest): Record<string, string> {
  const last = request.headers.get("x-forwarded-for")?.split(",").pop()?.trim();
  return last ? { "x-forwarded-for": last } : {};
}

/**
 * Headers that act as the signed-in person on the backend: their token, for
 * a platform owner the organisation they are looking at, and the visitor's
 * address. The token never reaches the browser.
 */
export function backendAuth(session: Session, request: NextRequest): Record<string, string> {
  const h: Record<string, string> = { authorization: `Bearer ${session.token}`, ...visitorAddress(request) };
  if (session.org) h["x-org-id"] = session.org;
  return h;
}

/** 401 in the backend's error shape. */
export function signInRequired(): Response {
  return Response.json({ error: { code: "unauthorized", message: "sign in to the dashboard" } }, { status: 401 });
}
