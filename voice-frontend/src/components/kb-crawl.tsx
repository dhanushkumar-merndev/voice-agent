"use client";

import { useEffect, useId, useRef, useState } from "react";
import { AlertTriangleIcon, CheckCircle2Icon, ChevronDownIcon, GlobeIcon, Loader2Icon, SparklesIcon, XCircleIcon } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Progress } from "@/components/ui/progress";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import { relative } from "@/lib/format";
import { cn } from "@/lib/utils";
import type { KbCrawl, KbDetails, KbDocumentRun } from "@/lib/types";

export const DEFAULT_PAGES = 50;
export const MAX_PAGES = 200;

/** "chefpy.com" from "https://www.chefpy.com/menus.php"; "" when not an address. */
export function siteName(raw: string): string {
  const s = raw.trim();
  if (!s) return "";
  try {
    return new URL(s.includes("://") ? s : `https://${s}`).hostname.replace(/^www\./, "");
  } catch {
    return "";
  }
}

/** Starts a website import; resolves to the crawl id. */
export async function startCrawl(kbId: string, url: string, maxPages: number) {
  return apiSend<{ crawl_id: string }>("POST", `knowledge-bases/${kbId}/crawl`, { url: url.trim(), max_pages: maxPages });
}

/** The address and page-limit inputs, shared by both dialogs. */
export function CrawlFields({
  url,
  pages,
  onUrl,
  onPages,
  autoFocus,
}: {
  url: string;
  pages: number;
  onUrl: (v: string) => void;
  onPages: (v: number) => void;
  autoFocus?: boolean;
}) {
  const uid = useId();
  return (
    <>
      <div className="grid gap-2">
        <Label htmlFor={`${uid}-url`}>Website address</Label>
        <Input id={`${uid}-url`} autoFocus={autoFocus} required maxLength={2000} placeholder="https://chefpy.com" value={url} onChange={(e) => onUrl(e.target.value)} />
        <p className="text-xs text-muted-foreground">
          Pages on the same site are read from its links and sitemap. Login, cart and social pages are skipped, and so are pages the site&apos;s robots.txt blocks.
        </p>
      </div>
      <div className="grid gap-2">
        <Label htmlFor={`${uid}-pages`}>Most pages to read</Label>
        <Input
          id={`${uid}-pages`}
          type="number"
          min={1}
          max={MAX_PAGES}
          className="w-28"
          value={pages}
          onChange={(e) => onPages(Math.max(1, Math.min(MAX_PAGES, Number(e.target.value) || 1)))}
        />
      </div>
      <p className="flex gap-2 rounded-md bg-muted px-3 py-2 text-xs text-muted-foreground">
        <SparklesIcon className="mt-0.5 size-3.5 shrink-0" />
        <span>
          Each page is cleaned up by AI into short notes the agent can answer from, and a business overview is written. A page is kept as read if the AI would
          lose a price, phone number or email. About ₹1–2 for 10 pages.
        </span>
      </p>
    </>
  );
}

/** "Import from website" dialog on a knowledge base page. */
export function CrawlDialog({ kbId, open, onOpenChange, onStarted }: { kbId: string; open: boolean; onOpenChange: (o: boolean) => void; onStarted: () => void }) {
  const [url, setUrl] = useState("");
  const [pages, setPages] = useState(DEFAULT_PAGES);
  const [busy, setBusy] = useState(false);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      await startCrawl(kbId, url, pages);
      toast.success(`Reading ${siteName(url) || "the website"}…`);
      onOpenChange(false);
      setUrl("");
      onStarted();
    } catch (err) {
      toast.error("Import not started", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>Import from a website</DialogTitle>
            <DialogDescription>Each page becomes a document. Importing the same site again replaces its pages instead of adding copies.</DialogDescription>
          </DialogHeader>
          <CrawlFields url={url} pages={pages} onUrl={setUrl} onPages={setPages} autoFocus />
          <DialogFooter>
            <Button type="submit" disabled={busy || !siteName(url)}>
              {busy ? "Starting…" : "Import"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

const running = (c?: KbCrawl) => c?.status === "crawling" || c?.status === "optimising" || c?.status === "saving";

/**
 * The latest website import of a knowledge base, polled every 2 s while it
 * runs. `onProgress` fires whenever more pages are saved or it finishes, so
 * the page can refresh its document list. Bump `restart` after starting an
 * import to resume polling.
 */
export function CrawlProgress({ kbId, restart, onProgress }: { kbId: string; restart: number; onProgress: () => void }) {
  const crawls = useApi<{ crawls: KbCrawl[] }>(`knowledge-bases/${kbId}/crawls`, {
    refreshMs: (d) => (running(d?.crawls[0]) ? 2000 : undefined),
  });
  const { reload } = crawls;
  useEffect(() => {
    if (restart) reload();
  }, [restart, reload]);

  const c = crawls.data?.crawls[0];
  const seen = useRef("");
  const key = c ? `${c.id}:${c.status}:${c.pages_saved}` : "";
  const [showNotes, setShowNotes] = useState(false);
  const notify = useRef(onProgress);
  useEffect(() => {
    notify.current = onProgress;
  });
  useEffect(() => {
    if (!key) return;
    // The first load only records where things stand.
    if (seen.current && seen.current !== key) notify.current();
    seen.current = key;
  }, [key]);

  const [showSkipped, setShowSkipped] = useState(false);
  const [openedAt] = useState(() => Date.now());
  if (!c) return null;
  // A finished import stays on show for a day, then the card goes away.
  if (!running(c) && c.finished_at && openedAt - new Date(c.finished_at).getTime() > 86_400_000) return null;

  const site = siteName(c.url);
  const saving = c.status === "saving";
  const total = Math.max(c.pages_found - c.pages_skipped, 1);
  return (
    <Card className="py-4">
      <CardContent className="grid gap-3 px-4">
        <div className="flex items-start gap-3">
          {running(c) ? (
            <Loader2Icon className="mt-0.5 size-5 shrink-0 animate-spin text-muted-foreground" />
          ) : c.status === "done" ? (
            <CheckCircle2Icon className="mt-0.5 size-5 shrink-0 text-emerald-600" />
          ) : (
            <XCircleIcon className="mt-0.5 size-5 shrink-0 text-destructive" />
          )}
          <div className="grid min-w-0 flex-1 gap-0.5">
            <p className="font-medium">
              {c.status === "crawling" && `Reading ${site}…`}
              {c.status === "optimising" && `Optimising pages with AI… ${c.pages_optimised} done`}
              {saving && `Adding pages from ${site}…`}
              {c.status === "done" && `Imported ${c.pages_saved} page${c.pages_saved === 1 ? "" : "s"} from ${site}`}
              {c.status === "failed" && `Import from ${site} failed`}
            </p>
            <p className="text-sm text-muted-foreground">
              {c.pages_found} read · {c.pages_saved} added · {c.pages_skipped} skipped
              {c.finished_at ? ` · ${relative(c.finished_at)}` : ""}
            </p>
            {(c.status === "saving" || c.status === "done") && (
              <p className="flex items-center gap-1.5 text-sm text-muted-foreground">
                <SparklesIcon className="size-3.5" />
                {c.pages_optimised > 0
                  ? `${c.pages_optimised} page${c.pages_optimised === 1 ? "" : "s"} cleaned up by AI, with a business overview · ₹${c.ai_cost_inr.toFixed(2)}`
                  : "Pages kept as read (the AI could not improve them)"}
              </p>
            )}
            {c.error && <p className={cn("text-sm", c.status === "failed" ? "text-destructive" : "text-amber-600")}>{c.error}</p>}
          </div>
          <a href={c.url} target="_blank" rel="noreferrer noopener" className="shrink-0 text-muted-foreground hover:text-foreground" title={c.url} aria-label={`Open ${site}`}>
            <GlobeIcon className="size-4" />
          </a>
        </div>
        {saving && <Progress value={(c.pages_saved / total) * 100} />}
        {c.ai_notes.length > 0 && !running(c) && (
          <div className="grid gap-2">
            <Button variant="ghost" size="sm" className="w-fit gap-1 px-2 text-muted-foreground" onClick={() => setShowNotes((s) => !s)}>
              <ChevronDownIcon className={cn("size-4 transition-transform", showNotes && "rotate-180")} />
              {showNotes ? "Hide" : "Show"} pages kept as read ({c.ai_notes.length})
            </Button>
            {showNotes && (
              <ul className="grid max-h-64 gap-1 overflow-y-auto text-sm">
                {c.ai_notes.map((s) => (
                  <li key={s.url + s.reason} className="grid gap-0.5 rounded-md border px-3 py-2 sm:grid-cols-[1fr_auto] sm:gap-3">
                    <span className="truncate">{s.url.replace(/^https?:\/\/(www\.)?/, "")}</span>
                    <span className="text-muted-foreground">{s.reason}</span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
        {c.skipped.length > 0 && !running(c) && (
          <div className="grid gap-2">
            <Button variant="ghost" size="sm" className="w-fit gap-1 px-2 text-muted-foreground" onClick={() => setShowSkipped((s) => !s)}>
              <ChevronDownIcon className={cn("size-4 transition-transform", showSkipped && "rotate-180")} />
              {showSkipped ? "Hide" : "Show"} skipped pages
            </Button>
            {showSkipped && (
              <ul className="grid max-h-64 gap-1 overflow-y-auto text-sm">
                {c.skipped.map((s) => (
                  <li key={s.url} className="grid gap-0.5 rounded-md border px-3 py-2 sm:grid-cols-[1fr_auto] sm:gap-3">
                    <a href={s.url} target="_blank" rel="noreferrer noopener" className="truncate hover:underline">
                      {s.url.replace(/^https?:\/\/(www\.)?/, "")}
                    </a>
                    <span className="text-muted-foreground">{s.reason}</span>
                  </li>
                ))}
                {c.pages_skipped > c.skipped.length && <li className="px-3 text-muted-foreground">…and {c.pages_skipped - c.skipped.length} more</li>}
              </ul>
            )}
          </div>
        )}
      </CardContent>
    </Card>
  );
}

const RESULT_LABEL: Record<KbCrawl["ai_pages"][number]["result"], string> = {
  optimised: "Optimised",
  kept: "Kept as read",
  overview: "Overview written",
  no_overview: "No overview",
};

/**
 * What the AI has cost this knowledge base in all, with a breakdown by
 * import and by page. Shown once any import used the AI.
 */
export function KbAiCost({ kbId, total }: { kbId: string; total: number }) {
  const [open, setOpen] = useState(false);
  const crawls = useApi<{ ai_cost_total_inr: number; crawls: KbCrawl[]; document_runs: KbDocumentRun[] }>(`knowledge-bases/${kbId}/crawls`);
  const sum = crawls.data?.ai_cost_total_inr ?? total;
  if (sum <= 0) return null;
  const imports = (crawls.data?.crawls ?? []).filter((c) => c.ai_pages.length > 0 || c.ai_cost_inr > 0);
  const runs = crawls.data?.document_runs ?? [];
  return (
    <>
      <Button variant="outline" onClick={() => setOpen(true)} title="What the AI cost, by import and page">
        <SparklesIcon data-icon="inline-start" />
        AI cost ₹{sum.toFixed(2)}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>AI cost: ₹{sum.toFixed(2)}</DialogTitle>
            <DialogDescription>
              What optimising this knowledge base with AI cost (website imports and uploaded files), before GST. Searching it during calls costs nothing extra.
            </DialogDescription>
          </DialogHeader>
          <div className="grid gap-4">
            {imports.map((c) => (
              <div key={c.id} className="grid gap-2">
                <div className="flex flex-wrap items-baseline justify-between gap-2 text-sm">
                  <span className="font-medium">
                    {siteName(c.url)} · {relative(c.created_at)}
                  </span>
                  <span className="tabular-nums text-muted-foreground">
                    {c.pages_optimised} optimised · ₹{c.ai_cost_inr.toFixed(2)}
                  </span>
                </div>
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Page</TableHead>
                      <TableHead>Result</TableHead>
                      <TableHead className="text-right">Cost</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {c.ai_pages.map((p) => (
                      <TableRow key={p.name}>
                        <TableCell className="max-w-56 truncate" title={p.url}>
                          {p.name}
                        </TableCell>
                        <TableCell className="whitespace-normal">
                          <span className={cn(p.result === "kept" || p.result === "no_overview" ? "text-amber-600" : "text-emerald-600")}>
                            {RESULT_LABEL[p.result]}
                          </span>
                          {p.reason && <span className="block text-xs text-muted-foreground">{p.reason}</span>}
                        </TableCell>
                        <TableCell className="text-right tabular-nums">₹{p.cost_inr.toFixed(2)}</TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </div>
            ))}
            {runs.length > 0 && (
              <div className="grid gap-2">
                <div className="flex flex-wrap items-baseline justify-between gap-2 text-sm">
                  <span className="font-medium">Uploaded files</span>
                  <span className="tabular-nums text-muted-foreground">
                    ₹{runs.reduce((a, r) => a + r.cost_inr, 0).toFixed(2)}
                  </span>
                </div>
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>File</TableHead>
                      <TableHead>Result</TableHead>
                      <TableHead className="text-right">Cost</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {runs.map((r) => (
                      <TableRow key={r.created_at + r.name}>
                        <TableCell className="max-w-56 truncate" title={relative(r.created_at)}>
                          {r.name}
                        </TableCell>
                        <TableCell className="whitespace-normal">
                          <span className={cn(r.result === "kept" ? "text-amber-600" : "text-emerald-600")}>
                            {RESULT_LABEL[r.result]}
                          </span>
                          {r.reason && <span className="block text-xs text-muted-foreground">{r.reason}</span>}
                        </TableCell>
                        <TableCell className="text-right tabular-nums">₹{r.cost_inr.toFixed(2)}</TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </div>
            )}
            {crawls.data && crawls.data.crawls.length >= 10 && (
              <p className="text-xs text-muted-foreground">The last 10 imports are listed; the total includes every import.</p>
            )}
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setOpen(false)}>
              Close
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}

/**
 * Key details callers ask about (business name, address, hours…) that the
 * latest website import did not find. Answers become a "Business details"
 * document the agent can search.
 */
export function KbDetailsCard({ kbId }: { kbId: string }) {
  const info = useApi<KbDetails>(`knowledge-bases/${kbId}/details`);
  if (!info.data) return null;
  const missing = info.data.missing ?? [];
  const items = [...new Set([...missing, ...Object.keys(info.data.details)])];
  if (items.length === 0) return null;
  return <DetailsForm kbId={kbId} items={items} missing={missing} saved={info.data.details} onSaved={info.reload} />;
}

function DetailsForm({
  kbId,
  items,
  missing,
  saved,
  onSaved,
}: {
  kbId: string;
  items: string[];
  missing: string[];
  saved: Record<string, string>;
  onSaved: () => void;
}) {
  const [values, setValues] = useState<Record<string, string>>(saved);
  const [busy, setBusy] = useState(false);
  const open = missing.filter((m) => !saved[m]?.trim());
  const dirty = items.some((i) => (values[i] ?? "").trim() !== (saved[i] ?? "").trim());

  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      const details = Object.fromEntries(items.map((i) => [i, (values[i] ?? "").trim()]));
      await apiSend("PUT", `knowledge-bases/${kbId}/details`, { details });
      toast.success("Business details saved", { description: "The agent can now answer these." });
      onSaved();
    } catch (err) {
      toast.error("Not saved", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Card className={cn(open.length > 0 && "border-amber-500/50")}>
      <CardContent>
        <form onSubmit={save} className="grid gap-4">
          <div className="flex gap-3">
            <AlertTriangleIcon className={cn("mt-0.5 size-5 shrink-0", open.length > 0 ? "text-amber-600" : "text-muted-foreground")} />
            <div className="grid gap-1">
              <p className="font-medium">
                {open.length > 0
                  ? `${open.length} key ${open.length === 1 ? "detail is" : "details are"} missing from the website`
                  : "Business details"}
              </p>
              <p className="text-sm text-muted-foreground">
                Callers often ask about these, but the website does not say. Add what you can; the agent will answer from it. Leave the rest
                empty.
              </p>
            </div>
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            {items.map((item) => (
              <div key={item} className="grid gap-1.5">
                <Label htmlFor={`detail-${item}`}>{item}</Label>
                <Input
                  id={`detail-${item}`}
                  value={values[item] ?? ""}
                  maxLength={1000}
                  placeholder={PLACEHOLDERS[item] ?? ""}
                  onChange={(e) => setValues((v) => ({ ...v, [item]: e.target.value }))}
                />
              </div>
            ))}
          </div>
          <div className="flex justify-end">
            <Button type="submit" disabled={busy || !dirty}>
              {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
              Save details
            </Button>
          </div>
        </form>
      </CardContent>
    </Card>
  );
}

const PLACEHOLDERS: Record<string, string> = {
  "Business name": "Star Homes",
  "Address or location": "12 MG Road, Hassan, Karnataka 573201",
  "Areas served": "Bangalore, Mysore and Hassan",
  "Phone number": "+91 98765 43210",
  "Email or WhatsApp": "hello@example.com, WhatsApp +91 98765 43210",
  "Working hours": "9 AM to 9 PM, every day",
  "Services offered": "Home chefs for parties, daily cooks, catering",
  Prices: "Small party (up to 20 guests) from ₹7,500",
  "How to book": "Call or WhatsApp; 30% advance confirms the date",
  "Payment methods": "UPI, cash, bank transfer",
  "Cancellation or refund policy": "Full refund up to 48 hours before the event",
};
