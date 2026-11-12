"use client";

import { useEffect, useRef, useState } from "react";
import Link from "next/link";
import { PhoneCallIcon, PhoneIcon, PhoneIncomingIcon, PhoneOffIcon, XIcon } from "lucide-react";
import { toast } from "sonner";

import { useDesk } from "@/components/desk/desk-provider";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Progress } from "@/components/ui/progress";
import { Switch } from "@/components/ui/switch";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { apiSend, errorMessage } from "@/lib/api";
import { cn } from "@/lib/utils";

/** Online switch for the header. */
export function DeskToggle() {
  const d = useDesk();
  if (!d.available) return null;
  const label = !d.connected ? (d.error ? "Can't connect" : "Connecting…") : d.busy === "on_call" ? "On a call" : d.busy === "ringing" ? "Phone ringing" : d.online ? "Online" : "Offline";
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <label className="flex items-center gap-2 rounded-md border px-2 py-1 text-sm">
          <span className={cn("size-2 rounded-full", d.busy ? "bg-amber-500" : d.online && d.connected ? "bg-emerald-500" : "bg-muted-foreground/40")} aria-hidden />
          <span className="hidden sm:inline">{label}</span>
          <Switch checked={d.online} disabled={!d.connected || !d.hasPhone} onCheckedChange={d.setOnline} aria-label="Take calls" />
        </label>
      </TooltipTrigger>
      <TooltipContent className="max-w-xs">
        {!d.connected && d.error
          ? d.error
          : d.hasPhone
          ? `Online: waiting calls are offered to you; we ring your mobile when you accept. ${d.callsToday} call${d.callsToday === 1 ? "" : "s"} today.`
          : "Add your mobile number first: account menu (bottom left) → My mobile number."}
      </TooltipContent>
    </Tooltip>
  );
}

/** "Call a customer": rings your mobile, then the customer. */
export function DialButton() {
  const d = useDesk();
  const [open, setOpen] = useState(false);
  const [to, setTo] = useState("+91");
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  if (!d.available) return null;

  async function dial(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      await apiSend("POST", "desk/calls", {
        to: to.replace(/\s/g, ""),
        name: name.trim(),
      });
      toast.success("Ringing your phone", {
        description: "Pick up; we then call the customer from your business number.",
      });
      setOpen(false);
      setTo("+91");
      setName("");
    } catch (err) {
      toast.error("Could not call", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <Button variant="outline" size="sm" onClick={() => setOpen(true)} disabled={!d.hasPhone || !!d.busy}>
        <PhoneIcon data-icon="inline-start" />
        <span className="hidden sm:inline">Call</span>
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent>
          <form onSubmit={dial} className="grid gap-4">
            <DialogHeader>
              <DialogTitle>Call a customer</DialogTitle>
              <DialogDescription>We ring your mobile first, then the customer. They see your business number, the call is recorded and transcribed.</DialogDescription>
            </DialogHeader>
            <div className="grid gap-2">
              <Label htmlFor="dial-to">Number</Label>
              <Input id="dial-to" required autoFocus inputMode="tel" pattern="\+[1-9][0-9 ]{7,18}" value={to} onChange={(e) => setTo(e.target.value)} />
            </div>
            <div className="grid gap-2">
              <Label htmlFor="dial-name">Name (optional)</Label>
              <Input id="dial-name" maxLength={100} value={name} onChange={(e) => setName(e.target.value)} />
            </div>
            <DialogFooter>
              <Button type="submit" disabled={busy}>
                <PhoneCallIcon data-icon="inline-start" />
                {busy ? "Calling…" : "Call"}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </>
  );
}

/** A short two-tone ring, repeated while an offer is on screen. */
function useRingtone(active: boolean) {
  useEffect(() => {
    if (!active) return;
    let ctx: AudioContext | undefined;
    try {
      ctx = new AudioContext();
    } catch {
      return;
    }
    const ring = () => {
      if (!ctx) return;
      for (const [i, f] of [480, 620].entries()) {
        const o = ctx.createOscillator();
        const g = ctx.createGain();
        o.frequency.value = f;
        g.gain.value = 0.08;
        o.connect(g).connect(ctx.destination);
        const at = ctx.currentTime + i * 0.25;
        o.start(at);
        o.stop(at + 0.2);
      }
    };
    ring();
    const t = setInterval(ring, 1200);
    return () => {
      clearInterval(t);
      void ctx?.close();
    };
  }, [active]);
}

/** The waiting call: Accept (Enter) or Decline before the time runs out. */
export function IncomingOffer() {
  const d = useDesk();
  const offer = d.offer;
  const [left, setLeft] = useState(1);
  const acceptRef = useRef<HTMLButtonElement>(null);
  useRingtone(!!offer);

  useEffect(() => {
    if (!offer) return;
    const tick = () => setLeft(Math.max(0, (offer.expires_ms - Date.now()) / (offer.secs * 1000)));
    tick();
    const t = setInterval(tick, 100);
    acceptRef.current?.focus();
    if (typeof Notification !== "undefined" && Notification.permission === "granted" && document.visibilityState === "hidden") {
      new Notification("Incoming call", {
        body: `${offer.label ?? offer.team} · ${offer.caller}`,
        tag: offer.offer_id,
      });
    }
    return () => clearInterval(t);
  }, [offer]);

  useEffect(() => {
    if (!offer) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Enter") {
        e.preventDefault();
        d.accept();
      } else if (e.key === "Escape") {
        d.decline();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [offer, d]);

  // Ask once for notifications when the person goes Online.
  useEffect(() => {
    if (d.online && typeof Notification !== "undefined" && Notification.permission === "default") {
      void Notification.requestPermission();
    }
  }, [d.online]);

  if (!offer) return null;
  return (
    <div role="alertdialog" aria-label="Incoming call" className="fixed right-4 bottom-4 z-50 w-[min(24rem,calc(100vw-2rem))] rounded-xl border bg-card p-4 shadow-xl">
      <div className="flex items-start gap-3">
        <div className="flex size-10 shrink-0 animate-pulse items-center justify-center rounded-full bg-emerald-500/15 text-emerald-600 dark:text-emerald-400">
          <PhoneIncomingIcon className="size-5" />
        </div>
        <div className="min-w-0 flex-1">
          <p className="font-semibold">{offer.label ? `${offer.label} call` : "Incoming call"}</p>
          <p className="truncate text-sm text-muted-foreground tabular-nums">
            {offer.caller} · {offer.team}
          </p>
        </div>
      </div>
      <Progress value={left * 100} className="mt-3 h-1" aria-label="Time left" />
      <div className="mt-3 grid grid-cols-2 gap-2">
        <Button variant="outline" onClick={d.decline}>
          Decline
        </Button>
        <Button ref={acceptRef} onClick={d.accept} className="bg-emerald-600 text-white hover:bg-emerald-700">
          <PhoneCallIcon data-icon="inline-start" />
          Accept
        </Button>
      </div>
      <p className="mt-2 text-center text-xs text-muted-foreground">Enter to accept · then pick up your mobile</p>
    </div>
  );
}

const CALL_TEXT: Record<string, string> = {
  ringing_you: "Ringing your mobile — pick up",
  dialing_customer: "Calling the customer…",
  connected: "Connected",
  missed: "You did not pick up; the call moved on",
  ended: "Call ended",
};

/** The person's own call, with Hang up. */
export function CallStrip() {
  const d = useDesk();
  const c = d.call;
  const [now, setNow] = useState(0);
  const since = c?.since_ms;

  useEffect(() => {
    if (!since) return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [since]);

  useEffect(() => {
    if (c?.state === "ended" || c?.state === "missed") {
      const t = setTimeout(d.clearCall, 4000);
      return () => clearTimeout(t);
    }
  }, [c?.state, d.clearCall]);

  if (!c) return null;
  const live = c.state === "ringing_you" || c.state === "dialing_customer" || c.state === "connected";
  const secs = since ? Math.max(0, Math.floor((now - since) / 1000)) : 0;

  async function hangup() {
    if (!c) return;
    try {
      await apiSend("POST", `calls/${c.call_id}/hangup`);
    } catch (e) {
      toast.error("Could not hang up", { description: errorMessage(e) });
    }
  }

  return (
    <div className={cn("fixed top-16 left-1/2 z-40 flex max-w-[calc(100vw-2rem)] -translate-x-1/2 items-center gap-3 whitespace-nowrap md:top-[7px] rounded-full border px-4 py-2 shadow-lg", live ? "bg-card" : "bg-muted")}>
      <PhoneCallIcon className={cn("size-4", c.state === "connected" && "text-emerald-600 dark:text-emerald-400")} />
      <span className="text-sm">
        {CALL_TEXT[c.state]}
        {(c.caller || c.to) && <span className="text-muted-foreground tabular-nums"> · {c.caller ?? c.to}</span>}
        {c.state === "connected" && (
          <span className="ml-1 tabular-nums">
            {Math.floor(secs / 60)}:{String(secs % 60).padStart(2, "0")}
          </span>
        )}
      </span>
      <Link href={`/calls/${c.call_id}`} className="text-sm underline">
        Details
      </Link>
      {live ? (
        <Button size="sm" variant="destructive" onClick={() => void hangup()}>
          <PhoneOffIcon data-icon="inline-start" />
          Hang up
        </Button>
      ) : (
        <Button size="icon-sm" variant="ghost" onClick={d.clearCall} aria-label="Close">
          <XIcon />
        </Button>
      )}
    </div>
  );
}
