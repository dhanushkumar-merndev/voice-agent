"use client";

import { createContext, useCallback, useContext, useEffect, useRef, useState } from "react";

import { useMe } from "@/components/account/me-provider";
import { apiSend } from "@/lib/api";
import type { DeskCallState, DeskOffer } from "@/lib/types";

/**
 * The staff member's desk: one WebSocket to the voice backend (ticket from
 * /v1/desk/ticket) carrying presence, call offers and the state of their
 * own call. Audio never goes through the browser: the system rings the
 * person's mobile.
 */
interface Desk {
  /** Staff calling is on for the organisation and this is a person. */
  available: boolean;
  connected: boolean;
  online: boolean;
  busy: "offered" | "ringing" | "on_call" | null;
  callsToday: number;
  hasPhone: boolean;
  offer: DeskOffer | null;
  call: DeskCallState | null;
  error: string | null;
  setOnline: (online: boolean) => void;
  accept: () => void;
  decline: () => void;
  clearCall: () => void;
}

const DeskContext = createContext<Desk | null>(null);

/** Optional override when the browser reaches the backend at another address. */
const WS_BASE = process.env.NEXT_PUBLIC_DESK_WS_BASE;

/** The ticket's URL, at `base` instead of its own address when given. */
function wsUrl(url: string, base: string | null): string {
  const b = WS_BASE ?? base;
  if (!b) return url;
  const u = new URL(url);
  return `${b.replace(/\/$/, "")}${u.pathname}${u.search}`;
}

/** The local backend's address, when the dashboard runs on the same machine (see /api/desk/config). */
async function directBase(): Promise<string | null> {
  try {
    const r = await fetch("/api/desk/config");
    return r.ok ? ((await r.json()) as { ws_base: string | null }).ws_base : null;
  } catch {
    return null;
  }
}

export function DeskProvider({ children }: { children: React.ReactNode }) {
  const { me } = useMe();
  const available = !!me?.user && !!me.org.features.staff_calling && me.org.status === "active";
  const [connected, setConnected] = useState(false);
  const [online, setOnlineState] = useState(false);
  const [busy, setBusy] = useState<Desk["busy"]>(null);
  const [callsToday, setCallsToday] = useState(0);
  const [hasPhone, setHasPhone] = useState(true);
  const [offer, setOffer] = useState<DeskOffer | null>(null);
  const [call, setCall] = useState<DeskCallState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const socket = useRef<WebSocket | null>(null);
  // What the person chose, re-sent after a reconnect.
  const wantOnline = useRef(false);

  const send = useCallback((msg: unknown) => {
    const ws = socket.current;
    if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify(msg));
  }, []);

  useEffect(() => {
    if (!available) return;
    let stopped = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    let attempt = 0;
    try {
      wantOnline.current = sessionStorage.getItem("desk-online") === "1";
    } catch {}

    let direct: string | null | undefined;

    async function open() {
      try {
        if (direct === undefined) direct = await directBase();
        const t = await apiSend<{ url: string; has_phone: boolean }>("POST", "desk/ticket");
        if (stopped) return;
        setHasPhone(t.has_phone);
        // Direct to the local backend when possible; every other try uses the
        // public address too, in case only that one works.
        const url = wsUrl(t.url, direct && attempt % 2 === 0 ? direct : null);
        const ws = new WebSocket(url);
        let opened = false;
        socket.current = ws;
        ws.onopen = () => {
          opened = true;
          attempt = 0;
          setConnected(true);
          setError(null);
          if (wantOnline.current) ws.send(JSON.stringify({ type: "online", online: true }));
        };
        ws.onmessage = (ev) => {
          let m: Record<string, unknown>;
          try {
            m = JSON.parse(String(ev.data));
          } catch {
            return;
          }
          switch (m.type) {
            case "state":
              setOnlineState(Boolean(m.online));
              setBusy((m.busy as Desk["busy"]) ?? null);
              setCallsToday(Number(m.calls_today ?? 0));
              if (m.busy !== "offered") setOffer(null);
              break;
            case "offer":
              setOffer(m as unknown as DeskOffer);
              break;
            case "offer_closed":
              setOffer((o) => (o && o.offer_id === m.offer_id ? null : o));
              break;
            case "call_state":
              setCall((prev) => {
                const next = m as unknown as DeskCallState;
                const same = prev?.call_id === next.call_id;
                return { ...next, since_ms: next.state === "connected" ? (same && prev.since_ms) || Date.now() : same ? prev.since_ms : undefined };
              });
              setOffer(null);
              break;
          }
        };
        ws.onclose = () => {
          setConnected(false);
          setOffer(null);
          if (socket.current === ws) socket.current = null;
          if (!opened && !stopped && attempt >= 1) {
            setError(`Can't reach the call server at ${new URL(url).host}. Is the backend running? Calls from outside also need the tunnel or domain in PUBLIC_BASE_URL.`);
          }
          if (!stopped) {
            attempt += 1;
            retry = setTimeout(() => void open(), Math.min(15_000, 1000 * 2 ** attempt));
          }
        };
      } catch (e) {
        if (stopped) return;
        setError(e instanceof Error ? e.message : String(e));
        attempt += 1;
        retry = setTimeout(() => void open(), Math.min(30_000, 2000 * 2 ** attempt));
      }
    }
    void open();
    return () => {
      stopped = true;
      if (retry) clearTimeout(retry);
      socket.current?.close();
      socket.current = null;
    };
  }, [available]);

  const setOnline = useCallback(
    (on: boolean) => {
      wantOnline.current = on;
      try {
        sessionStorage.setItem("desk-online", on ? "1" : "0");
      } catch {}
      send({ type: "online", online: on });
    },
    [send],
  );
  const accept = useCallback(() => {
    if (offer) send({ type: "accept", offer_id: offer.offer_id });
  }, [offer, send]);
  const decline = useCallback(() => {
    if (offer) send({ type: "decline", offer_id: offer.offer_id });
    setOffer(null);
  }, [offer, send]);
  const clearCall = useCallback(() => setCall(null), []);

  return (
    <DeskContext.Provider
      value={{
        available,
        connected,
        online,
        busy,
        callsToday,
        // The signed-in person's own record is fresher than the ticket's
        // answer (they may have just added or removed their number).
        hasPhone: me?.user ? !!me.user.phone : hasPhone,
        offer,
        call,
        error,
        setOnline,
        accept,
        decline,
        clearCall,
      }}
    >
      {children}
    </DeskContext.Provider>
  );
}

export function useDesk(): Desk {
  const d = useContext(DeskContext);
  if (!d) throw new Error("useDesk outside DeskProvider");
  return d;
}
