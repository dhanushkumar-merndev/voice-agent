"use client";

import Link from "next/link";
import { ActivityIcon, HeadsetIcon, PhoneIncomingIcon, PhoneOutgoingIcon } from "lucide-react";

import { EmptyState, ErrorAlert, LoadingBlock, PageHeader } from "@/components/common";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/hooks/use-api";
import type { LiveBoard, LiveCall, LiveStaff } from "@/lib/types";
import { cn } from "@/lib/utils";

function clock(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

/** "Shown to Asha · 3 s left", "Talking with Bala", "In the menu"… */
function stageText(c: LiveCall, now: number): string {
  const s = c.stage;
  const left = s.until_ms ? ` · ${Math.max(0, Math.ceil((s.until_ms - now) / 1000))} s left` : "";
  switch (s.name) {
    case "dialing":
      return "Dialling";
    case "ringing":
      return "Ringing";
    case "menu":
      return "In the menu";
    case "queue":
      return `Waiting for staff${left}`;
    case "offered":
      return `Shown to ${s.user_name ?? "staff"}${left}`;
    case "ringing_staff":
      return `Ringing ${s.user_name ?? "staff"}'s mobile${left}`;
    case "talking":
      return `Talking with ${s.user_name ?? "staff"}`;
    case "ai":
      return `With AI${c.agent_name ? ` · ${c.agent_name}` : ""}`;
    case "message":
      return "Hearing a message";
    case "voicemail":
      return "Leaving a voicemail";
  }
}

const STAGE_TONE: Partial<Record<LiveCall["stage"]["name"], string>> = {
  queue: "bg-amber-500",
  offered: "bg-amber-500",
  ringing_staff: "bg-sky-500",
  talking: "bg-emerald-500",
  ai: "bg-violet-500",
};

function staffText(s: LiveStaff): { text: string; tone: string } {
  if (s.busy === "on_call") return { text: "On a call", tone: "bg-emerald-500" };
  if (s.busy === "ringing") return { text: "Mobile ringing", tone: "bg-sky-500" };
  if (s.busy === "offered") return { text: "Being offered a call", tone: "bg-amber-500" };
  if (s.online) return { text: "Available", tone: "bg-emerald-500/50" };
  return { text: "Offline", tone: "bg-muted-foreground/30" };
}

export default function LivePage() {
  const board = useApi<LiveBoard>("live", { refreshMs: 1000 });
  const b = board.data;
  const now = b?.now_ms ?? 0;
  const waiting = b?.calls.filter((c) => ["queue", "offered", "ringing_staff"].includes(c.stage.name)).length ?? 0;
  const available = b?.staff.filter((s) => s.online && !s.busy).length ?? 0;

  return (
    <>
      <PageHeader title="Live" description="Calls in progress and who is free to take one. Updates every second." />
      {board.error && !b && <ErrorAlert error={board.error} title="Could not load live calls" />}
      {board.loading && <LoadingBlock rows={4} />}
      {b && (
        <div className="grid gap-4 lg:grid-cols-[1fr_22rem]">
          <Card className="min-w-0 py-0">
            <CardHeader className="pt-6">
              <CardTitle>Calls now</CardTitle>
              <CardDescription>
                {b.calls.length} live · {waiting} waiting for staff
              </CardDescription>
            </CardHeader>
            <CardContent className="px-0">
              {b.calls.length === 0 ? (
                <div className="px-6 pb-6">
                  <EmptyState icon={ActivityIcon} title="No calls right now">
                    Incoming and outgoing calls appear here as they happen.
                  </EmptyState>
                </div>
              ) : (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead className="pl-4">Caller</TableHead>
                      <TableHead>Now</TableHead>
                      <TableHead className="hidden sm:table-cell">Option</TableHead>
                      <TableHead className="pr-4 text-right">Time</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {b.calls.map((c) => {
                      const Icon = c.direction === "inbound" ? PhoneIncomingIcon : PhoneOutgoingIcon;
                      return (
                        <TableRow key={c.call_id}>
                          <TableCell className="pl-4">
                            <Link href={`/calls/${c.call_id}`} className="flex items-center gap-2 hover:underline">
                              <Icon className="size-4 shrink-0 text-muted-foreground" aria-label={c.direction} />
                              <span className="min-w-0">
                                <span className="block truncate font-medium">{c.name || c.number}</span>
                                {c.name && <span className="block text-xs text-muted-foreground tabular-nums">{c.number}</span>}
                              </span>
                            </Link>
                          </TableCell>
                          <TableCell>
                            <span className="flex items-center gap-2">
                              <span className={cn("size-2 shrink-0 rounded-full", STAGE_TONE[c.stage.name] ?? "bg-muted-foreground/40")} aria-hidden />
                              {stageText(c, now)}
                            </span>
                          </TableCell>
                          <TableCell className="hidden sm:table-cell">{c.ivr_label ?? <span className="text-muted-foreground">—</span>}</TableCell>
                          <TableCell className="pr-4 text-right tabular-nums">{clock((now - c.stage.since_ms) / 1000)}</TableCell>
                        </TableRow>
                      );
                    })}
                  </TableBody>
                </Table>
              )}
            </CardContent>
          </Card>

          <Card>
            <CardHeader>
              <CardTitle>Staff</CardTitle>
              <CardDescription>
                {available} available of {b.staff.length}
              </CardDescription>
            </CardHeader>
            <CardContent className="grid gap-2">
              {b.staff.length === 0 && (
                <p className="flex items-center gap-2 text-sm text-muted-foreground">
                  <HeadsetIcon className="size-4" />
                  No one has opened the dashboard yet today.
                </p>
              )}
              {b.staff.map((s) => {
                const st = staffText(s);
                return (
                  <div key={s.user_id} className="flex items-center gap-3 rounded-md border px-3 py-2">
                    <span className={cn("size-2.5 shrink-0 rounded-full", st.tone)} aria-hidden />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-sm font-medium">{s.name}</p>
                      <p className="text-xs text-muted-foreground">
                        {st.text}
                        {!s.busy && s.online && s.idle_secs !== null && ` · free ${clock(s.idle_secs)}`}
                      </p>
                    </div>
                    <Badge variant="secondary" className="tabular-nums" title="Calls today">
                      {s.calls_today}
                    </Badge>
                  </div>
                );
              })}
            </CardContent>
          </Card>
        </div>
      )}
    </>
  );
}
