"use client";

import { useEffect, useRef, useState } from "react";
import Link from "next/link";
import { ArrowLeftIcon, DownloadIcon, Music2Icon } from "lucide-react";

import { CALLER_RATING_LABEL, FLAG_AT } from "@/components/caller-stars";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import { duration, endReasonText, humanize, languageName, rupees } from "@/lib/format";
import type { CallDetail, LeadField, Me } from "@/lib/types";
import { cn } from "@/lib/utils";

const TZ = "Asia/Kolkata";

function when(iso: string | null | undefined, withYear = true) {
  if (!iso) return "—";
  return new Date(iso).toLocaleString("en-IN", {
    timeZone: TZ,
    day: "numeric",
    month: "short",
    ...(withYear ? { year: "numeric" } : {}),
    hour: "numeric",
    minute: "2-digit",
  });
}

function clock(iso: string) {
  return new Date(iso).toLocaleTimeString("en-IN", { timeZone: TZ, hour: "numeric", minute: "2-digit" });
}

const QUALITY: Record<string, { label: string; className: string }> = {
  high: { label: "Hot lead", className: "border-red-300 bg-red-50 text-red-700" },
  medium: { label: "Warm lead", className: "border-amber-300 bg-amber-50 text-amber-800" },
  low: { label: "Cold lead", className: "border-sky-300 bg-sky-50 text-sky-800" },
  none: { label: "Not interested", className: "border-neutral-300 bg-neutral-50 text-neutral-600" },
};

function mask(n: string) {
  return n.length > 4 ? `${n.slice(0, -4).replace(/\d/g, "•")}${n.slice(-4)}` : n;
}

function value(f: LeadField, v: unknown): string {
  if (v === null || v === undefined || v === "") return "—";
  if (f.type === "boolean") return v ? "Yes" : "No";
  if (f.type === "number" && typeof v === "number") return v.toLocaleString("en-IN");
  if (f.type === "date" && typeof v === "string" && /^\d{4}-\d{2}-\d{2}$/.test(v)) {
    return new Date(`${v}T00:00:00Z`).toLocaleDateString("en-IN", { timeZone: "UTC", weekday: "short", day: "numeric", month: "short", year: "numeric" });
  }
  return String(v);
}

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="mt-6 break-inside-avoid-page">
      <h2 className="mb-2 border-b border-neutral-200 pb-1 text-[11px] font-semibold tracking-wider text-neutral-500 uppercase">{title}</h2>
      {children}
    </section>
  );
}

function Rows({ rows }: { rows: [string, string][] }) {
  return (
    <dl className="grid grid-cols-[minmax(8rem,auto)_1fr] gap-x-6 gap-y-1.5 text-sm">
      {rows.map(([k, v]) => (
        <div key={k} className="contents">
          <dt className="text-neutral-500">{k}</dt>
          <dd className="font-medium text-neutral-900">{v}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Quotes text for a CSS `content` string. */
function cssString(text: string) {
  const safe = text
    .replace(/[\\"]/g, "\\$&")
    .replace(/[<>]/g, (ch) => `\\${ch.charCodeAt(0).toString(16)} `)
    .replace(/[\r\n]+/g, " ");
  return `"${safe}"`;
}

/**
 * Our own header and footer in the printed page margins: the title at the
 * top right and "Page 1 of 4" at the bottom right. Defining these replaces
 * the browser's own date, title, address and page-number lines (Chrome 131+).
 */
function PageMargins({ title }: { title: string }) {
  const box = "font: 8pt system-ui, sans-serif; color: #737373;";
  return (
    <style>{`@media print { @page {
      @top-left { content: ""; }
      @top-right { content: ${cssString(title)}; ${box} vertical-align: bottom; padding-bottom: 3mm; }
      @bottom-left { content: ""; }
      @bottom-right { content: "Page " counter(page) " of " counter(pages); ${box} vertical-align: top; padding-top: 3mm; }
    } }`}</style>
  );
}

function Option({ id, label, checked, onChange }: { id: string; label: string; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <div className="flex items-center gap-2">
      <Checkbox id={id} checked={checked} onCheckedChange={(v) => onChange(v === true)} />
      <Label htmlFor={id} className="font-normal">
        {label}
      </Label>
    </div>
  );
}

export function LeadReport({ id }: { id: string }) {
  const call = useApi<CallDetail>(`calls/${id}`);
  const me = useApi<Me>("me");
  const [showCost, setShowCost] = useState(true);
  const [fullPhone, setFullPhone] = useState(true);
  const [showTranscript, setShowTranscript] = useState(true);
  const [showAudio, setShowAudio] = useState(true);
  const [audio, setAudio] = useState<{ url: string; expires_at: string } | { error: string } | null>(null);
  const asked = useRef(false);
  const [onePage, setOnePage] = useState(true);
  const article = useRef<HTMLElement>(null);
  const pageSize = useRef<HTMLStyleElement>(null);

  // One long page: just before printing (button or Ctrl+P), size the page to
  // the report's height. The page is 210 mm wide, the same as on screen, so
  // the measured height is the printed height. PDF pages top out near 5 m;
  // longer reports continue on a second long page.
  useEffect(() => {
    const fit = () => {
      if (!pageSize.current) return;
      const h = article.current?.getBoundingClientRect().height ?? 0;
      pageSize.current.textContent =
        onePage && h > 0 ? `@media print { @page { size: 210mm ${Math.min(Math.ceil(h) + 8, 19000)}px; margin: 0; } }` : "";
    };
    fit();
    window.addEventListener("beforeprint", fit);
    return () => window.removeEventListener("beforeprint", fit);
  }, [onePage]);
  const c = call.data;
  const x = c?.extracted_fields ?? null;
  const name = x?.name || c?.lead_name || (c?.direction === "inbound" ? "Caller" : "Lead");

  // The browser offers the page title as the PDF's file name.
  useEffect(() => {
    if (!c) return;
    const day = new Date(c.created_at).toLocaleDateString("en-CA", { timeZone: TZ });
    document.title = `Lead report - ${name} - ${day}`;
  }, [c, name]);

  // One signed audio link per page view, made when the call has a recording.
  const hasRecording = !!c?.recording_url;
  useEffect(() => {
    if (!hasRecording || asked.current) return;
    asked.current = true;
    apiSend<{ url: string; expires_at: string }>("POST", `calls/${id}/recording-link`)
      .then(setAudio)
      .catch((e) => setAudio({ error: errorMessage(e) }));
  }, [hasRecording, id]);

  if (call.loading) return <p className="p-8 text-sm text-neutral-500">Loading report…</p>;
  if (!c) return <p className="p-8 text-sm text-red-600">{call.error ? errorMessage(call.error) : "Call not found"}</p>;

  const quality = x?.interest_level ? QUALITY[x.interest_level] : undefined;
  const turns = c.transcript.filter((t) => t.role !== "tool" && t.text.trim());
  const phone = fullPhone ? c.to : mask(c.to);
  const handledBy = c.handled_by === "staff" ? (c.staff_name ?? "Staff") : c.handled_by === "ivr" ? "Phone menu" : (c.agent_name ?? "AI agent");
  const details: [string, string][] = [
    ["Phone", phone],
    ["Call", `${c.direction === "inbound" ? "Incoming" : "Outgoing"} · ${when(c.created_at)}`],
    ["Length", c.answered_at ? duration(c.duration_secs) : "Not answered"],
    ["Handled by", handledBy],
    ["Language", languageName(c.detected_language ?? c.language)],
  ];
  const ended = endReasonText(c.end_reason) ?? (c.end_reason ? humanize(c.end_reason) : null);
  if (ended) details.push(["Ended", ended]);
  const collected: [string, string][] = c.collect_fields.map((f) => [f.label, value(f, x?.custom?.[f.key])]);
  const more: [string, string][] = [];
  if (x?.follow_up_date) more.push(["Follow-up", x.follow_up_date]);
  if (x?.budget) more.push(["Budget", x.budget]);
  if (x?.preferred_language) more.push(["Prefers", languageName(x.preferred_language)]);

  return (
    <div className="min-h-screen bg-neutral-100 text-neutral-900 [color-scheme:light] print:bg-white">
      <style ref={pageSize} />
      {!onePage && <PageMargins title={`Lead report · ${name} · ${when(c.created_at)}`} />}
      <div className="sticky top-0 z-10 border-b bg-white/95 backdrop-blur print:hidden">
        <div className="mx-auto flex max-w-[210mm] flex-wrap items-center gap-x-5 gap-y-2 px-4 py-3">
          <Button variant="ghost" size="sm" asChild>
            <Link href={`/calls/${c.call_id}`}>
              <ArrowLeftIcon data-icon="inline-start" />
              Back to call
            </Link>
          </Button>
          <Option id="cost" label="Cost" checked={showCost} onChange={setShowCost} />
          <Option id="phone" label="Full phone number" checked={fullPhone} onChange={setFullPhone} />
          <Option id="transcript" label="Transcript" checked={showTranscript} onChange={setShowTranscript} />
          {hasRecording && <Option id="audio" label="Audio download link" checked={showAudio} onChange={setShowAudio} />}
          <Option id="onepage" label="One long page" checked={onePage} onChange={setOnePage} />
          <div className="flex-1" />
          <Button size="sm" onClick={() => window.print()}>
            <DownloadIcon data-icon="inline-start" />
            Download PDF
          </Button>
        </div>
        <p className="mx-auto max-w-[210mm] px-4 pb-2 text-xs text-neutral-500">
          In the print window, pick <b>Save as PDF</b> as the destination. The file is made on this computer; nothing is uploaded. The audio itself is never in the PDF
          {hasRecording ? ", only a download link that expires (set in Team → Audio links)" : ""}.
        </p>
        {showAudio && audio && "error" in audio && (
          <p className="mx-auto max-w-[210mm] px-4 pb-2 text-xs text-amber-700">No audio link: {audio.error}</p>
        )}
      </div>

      <article
        ref={article}
        className={cn(
          "mx-auto my-6 max-w-[210mm] bg-white px-[14mm] py-[12mm] shadow-sm print:my-0 print:shadow-none",
          !onePage && "print:max-w-none print:p-0",
        )}
      >
        <header className="flex items-start justify-between gap-4 border-b-2 border-neutral-900 pb-3">
          <div>
            <p className="text-xs font-medium tracking-wider text-neutral-500 uppercase">{me.data?.org.name ?? "Lead report"}</p>
            <h1 className="mt-1 text-2xl font-semibold">{name}</h1>
            <p className="mt-0.5 text-sm text-neutral-600">Lead report · call on {when(c.created_at)}</p>
          </div>
          {quality && (
            <span className={`shrink-0 rounded-full border px-3 py-1 text-sm font-medium [print-color-adjust:exact] ${quality.className}`}>{quality.label}</span>
          )}
        </header>

        {showAudio && audio && "url" in audio && (
          <div className="mt-4 flex flex-wrap items-center gap-3 rounded-lg border border-neutral-300 px-4 py-3 break-inside-avoid">
            <a
              href={audio.url}
              className="inline-flex items-center gap-2 rounded-md bg-neutral-900 px-3 py-1.5 text-sm font-medium text-white no-underline [print-color-adjust:exact]"
            >
              <Music2Icon className="size-4" />
              Download call audio (MP3)
            </a>
            <span className="text-xs text-neutral-600">Link works until {when(audio.expires_at)}. Anyone with this PDF can use it until then.</span>
          </div>
        )}

        {x?.summary && (
          <Section title="Summary">
            <p className="text-sm leading-relaxed">{x.summary}</p>
          </Section>
        )}

        {collected.length > 0 && (
          <Section title="Lead details">
            <Rows rows={collected} />
          </Section>
        )}

        <Section title="Call">
          <Rows rows={[...details, ...more]} />
          {c.caller_rating && (
            <p className={`mt-2 text-sm ${c.caller_rating <= FLAG_AT ? "font-medium text-red-700" : "text-neutral-600"}`}>
              Caller behaviour: {"★".repeat(c.caller_rating)}
              {"☆".repeat(5 - c.caller_rating)} {CALLER_RATING_LABEL[c.caller_rating]}
              {c.caller_rating_reason ? ` (${c.caller_rating_reason})` : ""}
            </p>
          )}
        </Section>

        {x && x.objections.length > 0 && (
          <Section title="Concerns raised">
            <ul className="list-disc space-y-0.5 pl-5 text-sm">
              {x.objections.map((o) => (
                <li key={o}>{o}</li>
              ))}
            </ul>
          </Section>
        )}

        {(c.follow_ups.length > 0 || c.appointments.length > 0) && (
          <Section title="Next steps">
            <ul className="list-disc space-y-0.5 pl-5 text-sm">
              {c.appointments.map((a) => (
                <li key={a.starts_at}>
                  Appointment {when(a.starts_at)} ({a.duration_mins} min){a.status !== "booked" ? ` · ${humanize(a.status)}` : ""}
                </li>
              ))}
              {c.follow_ups.map((f) => (
                <li key={f.at + f.topic}>
                  Follow-up: {f.topic} ({when(f.at)})
                </li>
              ))}
            </ul>
          </Section>
        )}

        {showCost && (
          <Section title="Cost">
            {c.charge.total === null ? (
              <p className="text-sm text-neutral-600">{c.answered_at ? "Not priced yet." : "Not answered: no charge."}</p>
            ) : (
              <table className="w-full text-sm">
                <tbody>
                  {c.charge.lines.map((l) => (
                    <tr key={l.kind} className="border-b border-neutral-100">
                      <td className="py-1 text-neutral-600">{l.label}</td>
                      <td className="py-1 text-right tabular-nums">{duration(l.billed_secs)}</td>
                      <td className="py-1 text-right tabular-nums">{rupees(l.amount)}</td>
                    </tr>
                  ))}
                  {c.charge.gst !== undefined && (
                    <tr className="border-b border-neutral-100">
                      <td className="py-1 text-neutral-600">GST {c.charge.gst_percent}%</td>
                      <td />
                      <td className="py-1 text-right tabular-nums">{rupees(c.charge.gst)}</td>
                    </tr>
                  )}
                  <tr>
                    <td className="pt-1.5 font-semibold">Total</td>
                    <td />
                    <td className="pt-1.5 text-right font-semibold tabular-nums">{rupees(c.charge.total)}</td>
                  </tr>
                </tbody>
              </table>
            )}
          </Section>
        )}

        {showTranscript && (
          <Section title="Transcript">
            {turns.length === 0 ? (
              <p className="text-sm text-neutral-600">No conversation recorded.</p>
            ) : (
              <ol className="space-y-1.5 text-sm">
                {turns.map((t) => {
                  const agent = t.role === "assistant" || t.role === "staff";
                  const who = t.role === "staff" ? (c.staff_name ?? "Staff") : agent ? "Agent" : c.handled_by === "staff" ? "Customer" : "Caller";
                  return (
                    <li key={t.seq} className="grid grid-cols-[4.5rem_1fr] gap-3 break-inside-avoid">
                      <span className="pt-px text-xs text-neutral-500 tabular-nums">
                        {clock(t.at)}
                        <br />
                        <span className={agent ? "text-neutral-500" : "font-medium text-neutral-800"}>{who}</span>
                      </span>
                      <p className={agent ? "text-neutral-700" : "text-neutral-950"}>
                        {t.text}
                        {t.interrupted && <span className="text-neutral-400"> (cut off)</span>}
                      </p>
                    </li>
                  );
                })}
              </ol>
            )}
          </Section>
        )}

        <footer className="mt-8 border-t border-neutral-200 pt-2 text-[10px] text-neutral-400">
          Made {when(new Date().toISOString())} from call {c.call_id}. Summary and details were written by AI from the conversation; check before acting.
        </footer>
      </article>
    </div>
  );
}
