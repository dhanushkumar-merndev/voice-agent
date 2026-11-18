"use client";

import { useState } from "react";
import Link from "next/link";
import { CalendarCheckIcon, CircleAlertIcon, DownloadIcon, FileTextIcon, HeadsetIcon, PhoneIncomingIcon, PhoneOffIcon } from "lucide-react";
import { toast } from "sonner";

import { CallerStars } from "@/components/caller-stars";
import { TurnLatencyChart } from "@/components/charts";
import { ErrorAlert, InterestBadge, LoadingBlock, PageHeader, StatusBadge } from "@/components/common";
import { CallReviewCard } from "@/components/training";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Table, TableBody, TableCell, TableRow } from "@/components/ui/table";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import { compact, dateTime, duration, endReasonText, humanize, inr, languageName, ms, rupees, time } from "@/lib/format";
import { cn } from "@/lib/utils";
import type { CallDetail, LeadField, RelayStats } from "@/lib/types";

/** Audio through the relay in a few words: lost frames and the longest pause, each way. */
function RelayLine({ r }: { r: RelayStats }) {
  const worst = Math.max(r.to_staff.worst_gap_ms, r.to_customer.worst_gap_ms);
  const lost = Math.max(r.to_staff.lost_percent, r.to_customer.lost_percent);
  const good = lost < 2 && worst < 300;
  return (
    <p className="mb-4 text-xs text-muted-foreground">
      <span className={cn("font-medium", good ? "text-foreground" : "text-amber-600 dark:text-amber-400")}>{good ? "Audio relay healthy" : "Audio relay had trouble"}</span>
      {" · "}lost {r.to_customer.lost_percent.toFixed(1)}% to the customer, {r.to_staff.lost_percent.toFixed(1)}% to staff · longest pause {worst} ms
    </p>
  );
}

function mask(n: string) {
  return n.length > 4 ? `${n.slice(0, -4).replace(/\d/g, "•")}${n.slice(-4)}` : n;
}

/** Poll fast while live, slower while post-call work (extraction, phone charge, recording) is pending. */
function refreshFor(c: CallDetail | undefined) {
  if (!c) return 3000;
  if (c.in_progress || ["queued", "ringing", "in_progress"].includes(c.status)) return 2000;
  const recent = c.ended_at && Date.now() - new Date(c.ended_at).getTime() < 5 * 60_000;
  const pending =
    !c.extracted_fields || c.charge.pending || !!c.cost?.telephony.pending || !c.recording_url || (c.answered_at !== null && !c.review);
  return recent && pending ? 5000 : undefined;
}

export function CallView({ id }: { id: string }) {
  const call = useApi<CallDetail>(`calls/${id}`, { refreshMs: refreshFor });
  const c = call.data;
  const [hangingUp, setHangingUp] = useState(false);

  async function hangup() {
    setHangingUp(true);
    try {
      await apiSend("POST", `calls/${id}/hangup`);
      toast.success("Hanging up");
      call.reload();
    } catch (e) {
      toast.error("Could not hang up", { description: errorMessage(e) });
    } finally {
      setHangingUp(false);
    }
  }

  if (call.loading) return <LoadingBlock rows={5} />;
  if (!c) return <ErrorAlert error={call.error ?? "Call not found"} title="Could not load the call" />;
  const live = c.in_progress || ["queued", "ringing", "in_progress"].includes(c.status);

  return (
    <>
      <PageHeader
        title={c.extracted_fields?.name || c.lead_name || (c.direction === "inbound" ? "Caller" : "Call")}
        description={
          <span className="flex flex-wrap items-center gap-2">
            <StatusBadge status={c.status} live={live} />
            {c.direction === "inbound" && (
              <span className="inline-flex items-center gap-1">
                <PhoneIncomingIcon className="size-3.5" />
                Incoming{c.business_number && ` on ${c.business_number}`}
              </span>
            )}
            <span className="tabular-nums">{mask(c.to)}</span>
            <span>·</span>
            <span>{dateTime(c.created_at)}</span>
            {c.staff_name && (
              <>
                <span>·</span>
                <span className="inline-flex items-center gap-1">
                  <HeadsetIcon className="size-3.5" />
                  {c.staff_name}
                </span>
              </>
            )}
            {c.agent_name && c.handled_by !== "staff" && (
              <>
                <span>·</span>
                <Link className="underline" href={`/agents/${c.agent_id}`}>
                  {c.agent_name}
                </Link>
              </>
            )}
          </span>
        }
        actions={
          live ? (
            <AlertDialog>
              <AlertDialogTrigger asChild>
                <Button variant="destructive" disabled={hangingUp}>
                  <PhoneOffIcon data-icon="inline-start" />
                  Hang up
                </Button>
              </AlertDialogTrigger>
              <AlertDialogContent>
                <AlertDialogHeader>
                  <AlertDialogTitle>End this call now?</AlertDialogTitle>
                  <AlertDialogDescription>The caller will be disconnected immediately.</AlertDialogDescription>
                </AlertDialogHeader>
                <AlertDialogFooter>
                  <AlertDialogCancel>Keep talking</AlertDialogCancel>
                  <AlertDialogAction onClick={hangup}>Hang up</AlertDialogAction>
                </AlertDialogFooter>
              </AlertDialogContent>
            </AlertDialog>
          ) : (
            <div className="flex flex-wrap gap-2">
              <Button variant="outline" asChild>
                <Link href={`/report/calls/${c.call_id}`} target="_blank" title="Lead details, summary, transcript and cost as a PDF to share">
                  <FileTextIcon data-icon="inline-start" />
                  Lead PDF
                </Link>
              </Button>
              {c.direction === "outbound" && (
                <Button variant="outline" asChild>
                  <Link href={c.agent_id ? `/calls/new?agent=${c.agent_id}` : "/calls/new"}>Call again</Link>
                </Button>
              )}
            </div>
          )
        }
      />

      <div className="mb-4 grid grid-cols-2 gap-3 sm:grid-cols-4">
        <Fact label="Length" value={duration(c.duration_secs)} sub={humanize(c.end_reason)} />
        <Fact label="Charge" value={c.charge.total === null ? "—" : rupees(c.charge.total)} sub={chargeSub(c)} hint={chargeHint(c)} />
        {c.handled_by === "staff" ? (
          <Fact label="Talked with" value={c.staff_name ?? "Staff"} sub={c.connected_at ? `connected ${time(c.connected_at)}` : undefined} />
        ) : (
          <Fact label="Response time" value={ms(c.latency.voice_to_voice_ms.p50)} sub={`median · p95 ${ms(c.latency.voice_to_voice_ms.p95)}`} />
        )}
        <Fact label="Language" value={languageName(c.detected_language ?? c.language)} sub={c.voice ?? undefined} />
      </div>

      {c.caller_rating && (
        <div
          className={cn(
            "mb-4 flex flex-wrap items-center gap-x-3 gap-y-1 rounded-lg border px-4 py-3",
            c.caller_flagged && "border-red-500/50 bg-red-500/5",
          )}
        >
          <span className="text-sm font-medium">Caller behaviour</span>
          <CallerStars rating={c.caller_rating} size="md" showLabel />
          {c.caller_rating_reason && <span className="text-sm text-muted-foreground">{c.caller_rating_reason}</span>}
        </div>
      )}

      {c.relay_stats && <RelayLine r={c.relay_stats} />}

      {!live && (["failed", "no_answer", "busy"].includes(c.status) || c.error_detail) && (
        <Alert variant={c.status === "failed" ? "destructive" : "default"} className="mb-4">
          <CircleAlertIcon />
          <AlertTitle>{endReasonText(c.end_reason) ?? (c.status === "failed" ? "The call failed." : humanize(c.end_reason))}</AlertTitle>
          {c.error_detail && <AlertDescription>Phone provider said: {c.error_detail}</AlertDescription>}
        </Alert>
      )}

      <div className="grid gap-4 lg:grid-cols-[1fr_24rem]">
        <Card className="min-w-0">
          <CardHeader>
            <CardTitle>Transcript</CardTitle>
            <CardDescription>
              {live ? "Updates live" : `${c.transcript.filter((t) => t.role !== "tool").length} turns`}
            </CardDescription>
          </CardHeader>
          <CardContent>
            <Transcript c={c} />
          </CardContent>
        </Card>

        <div className="grid content-start gap-4">
          {c.direction === "inbound" && <IvrPath c={c} />}
          <Recording c={c} />
          <Lead c={c} />
          {c.handled_by === "ai" && <CallReviewCard key={`${c.review?.reviewed_at ?? ""}-${c.rating ?? ""}`} c={c} reload={call.reload} />}
          {(c.appointments.length > 0 || c.follow_ups.length > 0) && (
            <Card>
              <CardHeader>
                <CardTitle>Bookings & follow-ups</CardTitle>
              </CardHeader>
              <CardContent className="grid gap-2 text-sm">
                {c.appointments.map((a) => (
                  <div key={a.starts_at} className="flex items-center gap-2">
                    <CalendarCheckIcon className="size-4 text-muted-foreground" />
                    <span className="font-medium">{dateTime(a.starts_at)}</span>
                    <span className="text-muted-foreground">
                      {a.name} · {a.duration_mins} min
                    </span>
                    <Badge variant="outline" className="ml-auto capitalize">
                      {a.status}
                    </Badge>
                  </div>
                ))}
                {c.follow_ups.map((f) => (
                  <p key={f.at} className="text-muted-foreground">
                    Send on WhatsApp: <span className="text-foreground">{f.topic}</span>
                  </p>
                ))}
              </CardContent>
            </Card>
          )}
          <Charge c={c} />
          {c.cost && <Cost c={c} />}
        </div>
      </div>

      {c.handled_by !== "staff" && (
        <Card className="mt-4">
          <CardHeader>
            <CardTitle>Response time per turn</CardTitle>
          <CardDescription>Caller stops speaking → first agent audio sent</CardDescription>
        </CardHeader>
        <CardContent className="grid gap-4 lg:grid-cols-[1fr_20rem]">
          <TurnLatencyChart turns={c.latency.per_turn} />
          <Table>
            <TableBody>
              {[
                ["Voice to voice", c.latency.voice_to_voice_ms],
                ["Speech-to-text final", c.latency.stt_final_ms],
                ["LLM first token", c.latency.llm_first_token_ms],
                ["Voice first byte", c.latency.tts_first_byte_ms],
              ].map(([label, p]) => {
                const v = p as CallDetail["latency"]["stt_final_ms"];
                return (
                  <TableRow key={label as string}>
                    <TableCell>{label as string}</TableCell>
                    <TableCell className="text-right tabular-nums">{ms(v.p50)}</TableCell>
                    <TableCell className="text-right tabular-nums text-muted-foreground">p95 {ms(v.p95)}</TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </CardContent>
      </Card>
      )}
    </>
  );
}

const HANDLED: Record<CallDetail["handled_by"], string> = {
  ai: "AI agent",
  staff: "Staff",
  ivr: "IVR only (menu, message or voicemail)",
};

/** Keys the caller pressed and who took the call. */
function IvrPath({ c }: { c: CallDetail }) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>Incoming call</CardTitle>
        <CardDescription>
          Handled by {c.handled_by === "staff" && c.staff_name ? c.staff_name : HANDLED[c.handled_by]}
          {c.ivr_secs !== null && c.ivr_secs > 0 && ` · ${duration(c.ivr_secs)} in menus`}
        </CardDescription>
      </CardHeader>
      <CardContent>
        {c.ivr_path?.length ? (
          <ol className="grid gap-1.5 text-sm">
            {c.ivr_path.map((s, i) => (
              <li key={i} className="flex items-baseline gap-2">
                <kbd className="inline-flex size-6 shrink-0 items-center justify-center rounded border bg-muted font-mono text-xs">{s.digit ?? "–"}</kbd>
                <span className="font-medium">{s.label ?? "Not an option"}</span>
                <span className="truncate text-muted-foreground">in {s.menu}</span>
                <span className="ml-auto text-xs text-muted-foreground tabular-nums">{(s.at_ms / 1000).toFixed(0)} s</span>
              </li>
            ))}
          </ol>
        ) : (
          <p className="text-sm text-muted-foreground">No menu: the number went straight to {HANDLED[c.handled_by].toLowerCase()}.</p>
        )}
      </CardContent>
    </Card>
  );
}

function Fact({ label, value, sub, hint }: { label: string; value: React.ReactNode; sub?: string; hint?: React.ReactNode }) {
  const card = (
    <div className={cn("rounded-xl border bg-card p-3", hint && "cursor-help")} tabIndex={hint ? 0 : undefined}>
      <p className="text-xs text-muted-foreground">{label}</p>
      <p className="mt-0.5 text-lg font-semibold tabular-nums">{value}</p>
      {sub && <p className="truncate text-xs text-muted-foreground">{sub}</p>}
    </div>
  );
  if (!hint) return card;
  return (
    <Tooltip>
      <TooltipTrigger asChild>{card}</TooltipTrigger>
      <TooltipContent side="bottom">{hint}</TooltipContent>
    </Tooltip>
  );
}

/** Hover breakdown of a call's charge: cost, fee, before GST, GST, total. */
function chargeHint(c: CallDetail): React.ReactNode {
  const k = c.charge;
  if (k.total === null || k.before_billing || k.subtotal === undefined) return undefined;
  const rows: [string, number][] = [
    ...(k.cost !== undefined ? ([["Calls and AI", k.cost]] as [string, number][]) : []),
    ...(k.fee !== undefined ? ([["Fee", k.fee]] as [string, number][]) : []),
    ["Before GST", k.subtotal],
    [`GST ${k.gst_percent ?? 0}%`, k.gst ?? 0],
  ];
  // Per minute of actual talk, so the price can be compared across calls.
  const secs = k.lines.reduce((sum, l) => sum + l.secs, 0);
  const mins = secs / 60;
  return (
    <div className="grid min-w-44 gap-0.5 tabular-nums">
      {rows.map(([label, v]) => (
        <div key={label} className="flex justify-between gap-6">
          <span>{label}</span>
          <span>{rupees(v)}</span>
        </div>
      ))}
      <div className="mt-1 flex justify-between gap-6 border-t border-current/20 pt-1 font-semibold">
        <span>Total</span>
        <span>{rupees(k.total)}</span>
      </div>
      {mins > 0 && (
        <div className="mt-1 grid gap-0.5 border-t border-current/20 pt-1">
          <div className="flex justify-between gap-6">
            <span>Talk time</span>
            <span>{duration(secs)}</span>
          </div>
          <div className="flex justify-between gap-6 font-semibold">
            <span>Per minute</span>
            <span>{rupees(k.total / mins)}</span>
          </div>
          <div className="flex justify-between gap-6 opacity-80">
            <span>Per minute before GST</span>
            <span>{rupees(k.subtotal / mins)}</span>
          </div>
        </div>
      )}
    </div>
  );
}

function Transcript({ c }: { c: CallDetail }) {
  const turns = c.transcript.filter((t) => t.role !== "tool");
  if (turns.length === 0) {
    return <p className="py-8 text-center text-sm text-muted-foreground">{c.in_progress ? "Waiting for the first words…" : "No conversation recorded."}</p>;
  }
  return (
    <ol className="grid gap-3">
      {turns.map((t) => {
        const agent = t.role === "assistant" || t.role === "staff";
        const who = t.role === "staff" ? (c.staff_name ?? "Staff") : agent ? "Agent" : c.handled_by === "staff" ? "Customer" : "Caller";
        return (
          <li key={t.seq} className={cn("flex", agent ? "justify-start" : "justify-end")}>
            <div className={cn("max-w-[85%] rounded-2xl px-3.5 py-2 text-sm", agent ? "rounded-tl-sm bg-muted" : "rounded-tr-sm bg-primary text-primary-foreground")}>
              <p className="whitespace-pre-wrap">
                {t.text}
                {t.interrupted && <span className="ml-1 opacity-60">— interrupted</span>}
              </p>
              <p className={cn("mt-1 text-[11px]", agent ? "text-muted-foreground" : "text-primary-foreground/70")}>
                {who} · {time(t.at)}
                {t.language && t.language !== "en-IN" ? ` · ${languageName(t.language)}` : ""}
              </p>
              {t.live_text && t.live_text !== t.text && (
                <p className={cn("mt-1 border-t pt-1 text-[11px]", agent ? "text-muted-foreground" : "border-primary-foreground/20 text-primary-foreground/70")}>
                  Heard live: {t.live_text}
                </p>
              )}
            </div>
          </li>
        );
      })}
    </ol>
  );
}

function Recording({ c }: { c: CallDetail }) {
  // Both links go through the dashboard, which fetches a fresh signed
  // storage link each time, so they keep working however long the page is open.
  const src = `/api/recordings/${c.call_id}`;
  return (
    <Card>
      <CardHeader>
        <CardTitle>Recording</CardTitle>
        {c.recording_url && (
          <CardAction>
            <Button variant="ghost" size="icon-sm" aria-label="Download recording" title="Download recording" asChild>
              <a href={`${src}?download=1`} download>
                <DownloadIcon />
              </a>
            </Button>
          </CardAction>
        )}
      </CardHeader>
      <CardContent>
        {c.recording_url ? (
          <audio controls preload="none" className="w-full" src={src} />
        ) : (
          <p className="text-sm text-muted-foreground">
            {c.answered_at ? (c.in_progress ? "Available after the call." : "Arrives about 20 seconds after the call ends…") : "No recording (call not answered)."}
          </p>
        )}
      </CardContent>
    </Card>
  );
}

function fieldValue(f: LeadField, v: unknown) {
  if (v === null || v === undefined || v === "") return <span className="text-muted-foreground">—</span>;
  if (f.type === "boolean") return v ? "Yes" : "No";
  if (f.type === "number" && typeof v === "number") return v.toLocaleString("en-IN");
  return String(v);
}

function Lead({ c }: { c: CallDetail }) {
  const x = c.extracted_fields;
  // When the page was opened: enough to tell a long-failed extraction.
  const [openedAt] = useState(() => Date.now());
  if (!x) {
    return (
      <Card>
        <CardHeader>
          <CardTitle>Lead</CardTitle>
        </CardHeader>
        <CardContent>
          <p className="text-sm text-muted-foreground">
            {c.in_progress
              ? "Extracted when the call ends."
              : !c.answered_at
                ? "Nothing to extract."
                : c.ended_at && openedAt - new Date(c.ended_at).getTime() > 3_600_000
                  ? "Lead details could not be extracted."
                  : "Extracting lead details…"}
          </p>
        </CardContent>
      </Card>
    );
  }
  const rows: [string, React.ReactNode][] = [
    ["Name", x.name ?? "—"],
    ["Follow-up", x.follow_up_date ?? "—"],
    ["Budget", x.budget ?? "—"],
    ["Language", languageName(x.preferred_language)],
  ];
  return (
    <Card>
      <CardHeader>
        <CardTitle>Lead</CardTitle>
        <CardAction>
          <InterestBadge level={x.interest_level} />
        </CardAction>
      </CardHeader>
      <CardContent className="grid gap-4 text-sm">
        <p>{x.summary}</p>
        {c.collect_fields.length > 0 && (
          <div>
            <p className="mb-1 text-xs font-medium uppercase tracking-wide text-muted-foreground">Collected by the agent</p>
            <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
              {c.collect_fields.map((f) => (
                <div key={f.key} className="contents">
                  <dt className="text-muted-foreground">{f.label}</dt>
                  <dd className="font-medium">{fieldValue(f, x.custom?.[f.key])}</dd>
                </div>
              ))}
            </dl>
          </div>
        )}
        <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
          {rows.map(([k, v]) => (
            <div key={k} className="contents">
              <dt className="text-muted-foreground">{k}</dt>
              <dd>{v}</dd>
            </div>
          ))}
        </dl>
        {x.objections.length > 0 && (
          <div>
            <p className="mb-1 text-xs font-medium uppercase tracking-wide text-muted-foreground">Objections</p>
            <ul className="list-disc space-y-0.5 pl-4">
              {x.objections.map((o) => (
                <li key={o}>{o}</li>
              ))}
            </ul>
          </div>
        )}
      </CardContent>
    </Card>
  );
}

function chargeSub(c: CallDetail): string | undefined {
  const k = c.charge;
  if (k.before_billing) return "placed before billing started";
  if (k.total === null) return k.pending ? "calculating…" : c.ended_at ? undefined : "after the call ends";
  return k.gst_percent ? `incl. ${k.gst_percent}% GST` : undefined;
}

/** Minutes for a billing line: whole minutes when billed per minute. */
function billedLabel(secs: number, pulse?: number) {
  if (pulse && pulse % 60 === 0) return `${secs / 60} min`;
  return duration(secs);
}

/** What the organisation pays for this call. */
function Charge({ c }: { c: CallDetail }) {
  const k = c.charge;
  if (k.total === null || k.before_billing) return null;
  return (
    <Card>
      <CardHeader>
        <CardTitle>Charge</CardTitle>
        <CardDescription>
          Phone and AI cost, plus a fee{" "}
          {k.pulse_secs === 60 ? "per started minute" : k.pulse_secs === 1 ? "per second" : `in ${k.pulse_secs}-second steps`}
        </CardDescription>
      </CardHeader>
      <CardContent>
        <Table>
          <TableBody>
            {k.lines.length === 0 && (
              <TableRow>
                <TableCell className="py-1.5 text-muted-foreground" colSpan={2}>
                  Not answered: no charge.
                </TableCell>
              </TableRow>
            )}
            {k.lines.map((l) => (
              <TableRow key={l.kind}>
                <TableCell className="py-1.5">
                  {l.label}
                  <div className="text-xs text-muted-foreground">
                    {l.cost !== undefined
                      ? `Calls and AI ${rupees(l.cost)} + fee ${billedLabel(l.billed_secs, k.pulse_secs)} × ${rupees(l.rate_per_min)}/min · talked ${duration(l.secs)}`
                      : `${billedLabel(l.billed_secs, k.pulse_secs)} × ${rupees(l.rate_per_min)}/min · talked ${duration(l.secs)}`}
                  </div>
                </TableCell>
                <TableCell className="py-1.5 text-right tabular-nums">{rupees(l.amount)}</TableCell>
              </TableRow>
            ))}
            {k.lines.length > 0 && (
              <>
                <TableRow>
                  <TableCell className="py-1.5">GST {k.gst_percent}%</TableCell>
                  <TableCell className="py-1.5 text-right tabular-nums">{rupees(k.gst ?? 0)}</TableCell>
                </TableRow>
                <TableRow>
                  <TableCell className="py-1.5 font-medium">Total</TableCell>
                  <TableCell className="py-1.5 text-right font-semibold tabular-nums">{rupees(k.total)}</TableCell>
                </TableRow>
              </>
            )}
          </TableBody>
        </Table>
      </CardContent>
    </Card>
  );
}

/** What the call really cost the platform (platform admin only). */
function Cost({ c }: { c: CallDetail }) {
  const k = c.cost;
  const usage = c.usage;
  if (!k || !usage) return null;
  const rows: [string, number | null, string?][] = [
    ["Speech-to-text", k.ai.stt, `${Math.round(usage.stt_seconds)}s audio`],
    ["Re-transcription", k.ai.stt_retranscribe],
    ["Text-to-speech", k.ai.tts, `${compact(usage.tts_chars)} chars${k.ai.tts_cached_chars ? `, ${k.ai.tts_cached_chars} cached free` : ""}`],
    ["Greeting audio", k.ai.tts_greeting, k.ai.tts_greeting > 0 ? "new greeting, cached for next calls" : "cached, free"],
    ["LLM", k.ai.llm, k.ai.llm_estimated > 0 ? `incl. ${inr(k.ai.llm_estimated)} estimated for interrupted replies` : undefined],
    ...(k.ai.stt_staff > 0 ? [["Transcription, both sides", k.ai.stt_staff] as [string, number]] : []),
    ...(k.ai.tts_ivr > 0 ? [["Menu voice", k.ai.tts_ivr, "new lines, cached for next calls"] as [string, number, string]] : []),
    ...(k.ai.stt_voicemail > 0 ? [["Voicemail transcription", k.ai.stt_voicemail] as [string, number]] : []),
    ["Lead extraction", k.ai.extraction],
    ["Call review", k.ai.review],
    [
      "Phone call",
      k.telephony.call,
      k.telephony.pending
        ? "waiting for Plivo"
        : k.telephony.billed_secs !== null
          ? `${k.telephony.billed_secs}s billed${k.telephony.unused_paid_secs ? `, ${k.telephony.unused_paid_secs}s unused` : ""}`
          : undefined,
    ],
  ];
  return (
    <Card>
      <CardHeader>
        <CardTitle>Real cost</CardTitle>
        <CardDescription>Only you see this · ₹, before GST unless noted</CardDescription>
      </CardHeader>
      <CardContent>
        <Table>
          <TableBody>
            {(c.handled_by === "ai" ? rows : rows.filter(([, v]) => v !== 0)).map(([label, v, note]) => (
              <TableRow key={label}>
                <TableCell className="py-1.5">
                  {label}
                  {note && <div className="text-xs text-muted-foreground">{note}</div>}
                </TableCell>
                <TableCell className="py-1.5 text-right tabular-nums">{inr(v, { precise: true })}</TableCell>
              </TableRow>
            ))}
            <TableRow>
              <TableCell className="py-1.5 font-medium">Total</TableCell>
              <TableCell className="py-1.5 text-right font-medium tabular-nums">{inr(k.total_excl_gst, { precise: true })}</TableCell>
            </TableRow>
            <TableRow>
              <TableCell className="py-1.5 font-medium">Incl. {k.gst_percent}% GST</TableCell>
              <TableCell className="py-1.5 text-right font-semibold tabular-nums">{inr(k.total_incl_gst)}</TableCell>
            </TableRow>
          </TableBody>
        </Table>
      </CardContent>
    </Card>
  );
}
