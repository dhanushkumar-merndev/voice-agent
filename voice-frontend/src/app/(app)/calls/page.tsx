"use client";

import { useState } from "react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { ChevronLeftIcon, ChevronRightIcon, PhoneCallIcon, PhoneIncomingIcon, PhoneOutgoingIcon } from "lucide-react";

import { CallerStars } from "@/components/caller-stars";
import { EmptyState, ErrorAlert, InterestBadge, LoadingBlock, Money, PageHeader, StatusBadge } from "@/components/common";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/hooks/use-api";
import { dateTime, duration, humanize, languageName, ms, rupees } from "@/lib/format";
import type { Agent, CallList } from "@/lib/types";

const PAGE = 25;
const STATUSES = ["completed", "in_progress", "ringing", "queued", "no_answer", "busy", "failed"];

export default function CallsPage() {
  const router = useRouter();
  const [status, setStatus] = useState("all");
  const [agent, setAgent] = useState("all");
  const [direction, setDirection] = useState("all");
  const [offset, setOffset] = useState(0);
  const query = new URLSearchParams({ limit: String(PAGE), offset: String(offset) });
  if (status === "flagged") query.set("flagged", "true");
  else if (status !== "all") query.set("status", status);
  if (agent !== "all") query.set("agent_id", agent);
  if (direction !== "all") query.set("direction", direction);
  const calls = useApi<CallList>(`calls?${query}`, {
    refreshMs: (d) => (d?.calls.some((c) => c.in_progress) ? 3000 : 20_000),
  });
  const agents = useApi<{ agents: Agent[] }>("agents");
  const total = calls.data?.total ?? 0;

  return (
    <>
      <PageHeader
        title="Calls"
        description={calls.data ? `${total} call${total === 1 ? "" : "s"}` : undefined}
        actions={
          <>
            <Select
              value={direction}
              onValueChange={(v) => {
                setDirection(v);
                setOffset(0);
              }}
            >
              <SelectTrigger className="w-36" aria-label="Direction">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">In and out</SelectItem>
                <SelectItem value="outbound">Outgoing</SelectItem>
                <SelectItem value="inbound">Incoming</SelectItem>
              </SelectContent>
            </Select>
            <Select
              value={agent}
              onValueChange={(v) => {
                setAgent(v);
                setOffset(0);
              }}
            >
              <SelectTrigger className="w-44" aria-label="Agent">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">All agents</SelectItem>
                {agents.data?.agents.map((a) => (
                  <SelectItem key={a.id} value={a.id}>
                    {a.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Select
              value={status}
              onValueChange={(v) => {
                setStatus(v);
                setOffset(0);
              }}
            >
              <SelectTrigger className="w-40" aria-label="Status">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">All statuses</SelectItem>
                <SelectItem value="flagged">Flagged callers</SelectItem>
                {STATUSES.map((s) => (
                  <SelectItem key={s} value={s}>
                    {humanize(s)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </>
        }
      />
      {calls.error && !calls.data && <ErrorAlert error={calls.error} title="Could not load calls" />}
      {calls.loading && <LoadingBlock rows={6} />}
      {calls.data && calls.data.calls.length === 0 && (
        <EmptyState icon={PhoneCallIcon} title="No calls match">
          <Link className="underline" href="/calls/new">
            Place a call
          </Link>
        </EmptyState>
      )}
      {calls.data && calls.data.calls.length > 0 && (
        <Card className="py-0">
          <CardContent className="px-0">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className="pl-4">Status</TableHead>
                  <TableHead>Customer</TableHead>
                  <TableHead className="hidden md:table-cell">Handled by</TableHead>
                  <TableHead className="hidden md:table-cell">Caller behaviour</TableHead>
                  <TableHead className="hidden lg:table-cell">Language</TableHead>
                  <TableHead>Interest</TableHead>
                  <TableHead className="text-right">Length</TableHead>
                  <TableHead className="hidden text-right sm:table-cell">Response</TableHead>
                  <TableHead className="text-right">Charge</TableHead>
                  <TableHead className="hidden pr-4 text-right md:table-cell">Placed</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {calls.data.calls.map((c) => (
                  <TableRow key={c.call_id} className="cursor-pointer" onClick={() => router.push(`/calls/${c.call_id}`)}>
                    <TableCell className="pl-4">
                      <StatusBadge status={c.status} live={c.in_progress} />
                    </TableCell>
                    <TableCell>
                      <Link href={`/calls/${c.call_id}`} className="inline-flex items-center gap-1.5 font-medium hover:underline" onClick={(e) => e.stopPropagation()}>
                        {c.direction === "inbound" ? (
                          <PhoneIncomingIcon className="size-3.5 text-muted-foreground" aria-label="Incoming" />
                        ) : (
                          <PhoneOutgoingIcon className="size-3.5 text-muted-foreground" aria-label="Outgoing" />
                        )}
                        {c.lead_name || (c.direction === "inbound" ? "Caller" : "—")}
                      </Link>
                      <div className="text-xs text-muted-foreground tabular-nums">
                        {c.to}
                        {c.ivr_label && ` · pressed ${c.ivr_label}`}
                      </div>
                    </TableCell>
                    <TableCell className="hidden md:table-cell">
                      {c.handled_by === "ivr" ? (
                        <span className="text-muted-foreground">IVR only</span>
                      ) : c.handled_by === "staff" ? (
                        (c.staff_name ?? "Staff")
                      ) : (
                        (c.agent_name ?? <span className="text-muted-foreground">—</span>)
                      )}
                    </TableCell>
                    <TableCell className="hidden md:table-cell">
                      {c.caller_rating ? (
                        <CallerStars rating={c.caller_rating} reason={c.caller_rating_reason} />
                      ) : (
                        <span className="text-muted-foreground">—</span>
                      )}
                    </TableCell>
                    <TableCell className="hidden lg:table-cell">{languageName(c.detected_language ?? c.language)}</TableCell>
                    <TableCell>
                      <InterestBadge level={c.interest_level} />
                    </TableCell>
                    <TableCell className="text-right tabular-nums">{duration(c.duration_secs)}</TableCell>
                    <TableCell className="hidden text-right tabular-nums sm:table-cell">{ms(c.voice_to_voice_p50_ms)}</TableCell>
                    <TableCell className="text-right tabular-nums">
                      {c.charge !== null ? rupees(c.charge) : c.charge_pending ? <span className="text-muted-foreground">pending</span> : "—"}
                      {c.cost_excl_gst !== undefined && (
                        <div className="text-xs text-muted-foreground">
                          cost <Money excl={c.cost_excl_gst} incl={c.cost_incl_gst} />
                          {c.telephony_pending && " · phone pending"}
                        </div>
                      )}
                    </TableCell>
                    <TableCell className="hidden pr-4 text-right text-sm text-muted-foreground md:table-cell">{dateTime(c.created_at)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      )}
      {total > PAGE && (
        <div className="mt-4 flex items-center justify-end gap-2 text-sm">
          <span className="text-muted-foreground">
            {offset + 1}–{Math.min(offset + PAGE, total)} of {total}
          </span>
          <Button variant="outline" size="icon" aria-label="Previous page" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - PAGE))}>
            <ChevronLeftIcon />
          </Button>
          <Button variant="outline" size="icon" aria-label="Next page" disabled={offset + PAGE >= total} onClick={() => setOffset(offset + PAGE)}>
            <ChevronRightIcon />
          </Button>
        </div>
      )}
    </>
  );
}
