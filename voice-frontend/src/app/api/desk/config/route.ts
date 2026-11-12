import type { NextRequest } from "next/server";

import { BACKEND_URL } from "@/lib/server-config";

const LOCAL = new Set(["localhost", "127.0.0.1", "[::1]", "::1"]);

/**
 * Where the browser can open the desk's live connection directly. When the
 * dashboard is opened on the same machine as the backend, that is the local
 * backend, so the desk works without the public tunnel; otherwise `null`
 * (the ticket's public address is used).
 */
export function GET(request: NextRequest) {
  const pageHost = (request.headers.get("host") ?? "").replace(/:\d+$/, "");
  const backend = new URL(BACKEND_URL);
  const direct = LOCAL.has(pageHost) && LOCAL.has(backend.hostname);
  return Response.json({ ws_base: direct ? `${backend.protocol === "https:" ? "wss" : "ws"}://${backend.host}` : null });
}
