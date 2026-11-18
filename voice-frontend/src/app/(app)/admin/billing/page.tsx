"use client";

import { useState } from "react";
import { toast } from "sonner";

import { useMe } from "@/components/account/me-provider";
import { availableLabel, balanceLabel, pulseLabel, recentMonths } from "@/components/billing";
import { ErrorAlert, LoadingBlock, PageHeader, StatTile } from "@/components/common";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import { rupees } from "@/lib/format";
import { cn } from "@/lib/utils";
import type { BillingAccount, BillingMode, BillingOverview, Rates } from "@/lib/types";

type OrgRow = BillingOverview["orgs"][number];

const RATE_FIELDS: { key: keyof Rates; label: string; hint: string; step: string }[] = [
  { key: "ai_per_min", label: "AI agent fee", hint: "₹ per minute, on top of the call's real cost", step: "0.01" },
  { key: "staff_per_min", label: "Staff call fee", hint: "₹ per minute, on top of the call's real cost", step: "0.01" },
  { key: "ivr_per_min", label: "IVR and queue fee", hint: "₹ per minute, on top of the call's real cost", step: "0.01" },
  { key: "pulse_secs", label: "Billing step", hint: "seconds, at least 1 (60 = per minute, 1 = per second)", step: "1" },
  { key: "number_rental_per_month", label: "Phone number", hint: "₹ per month", step: "1" },
  { key: "gst_percent", label: "GST", hint: "percent", step: "0.01" },
];

type RateDraft = Record<keyof Rates, string>;

function toDraft(r: Partial<Rates> | null | undefined): RateDraft {
  const d = {} as RateDraft;
  for (const f of RATE_FIELDS) d[f.key] = r?.[f.key] !== undefined && r?.[f.key] !== null ? String(r[f.key]) : "";
  return d;
}

/** Numbers from a draft; empty fields are left out. */
function fromDraft(d: RateDraft): Partial<Rates> {
  const out: Partial<Rates> = {};
  for (const f of RATE_FIELDS) {
    const v = d[f.key].trim();
    if (v !== "") out[f.key] = Number(v);
  }
  return out;
}

function RateInputs({ draft, onChange, placeholders }: { draft: RateDraft; onChange: (d: RateDraft) => void; placeholders?: Rates }) {
  return (
    <div className="grid gap-3 sm:grid-cols-3">
      {RATE_FIELDS.map((f) => (
        <div key={f.key} className="grid gap-1.5">
          <Label htmlFor={`rate-${f.key}`}>{f.label}</Label>
          <Input
            id={`rate-${f.key}`}
            type="number"
            inputMode="decimal"
            min={f.key === "pulse_secs" ? 1 : 0}
            step={f.step}
            placeholder={placeholders ? String(placeholders[f.key]) : undefined}
            value={draft[f.key]}
            onChange={(e) => onChange({ ...draft, [f.key]: e.target.value })}
          />
          <p className="text-xs text-muted-foreground">{f.hint}</p>
        </div>
      ))}
    </div>
  );
}

function DefaultRates({ rates, onSaved }: { rates: Rates; onSaved: () => void }) {
  const [draft, setDraft] = useState<RateDraft>(() => toDraft(rates));
  const [busy, setBusy] = useState(false);

  async function save(e: React.FormEvent) {
    e.preventDefault();
    const next = fromDraft(draft);
    if (RATE_FIELDS.some((f) => next[f.key] === undefined || Number.isNaN(next[f.key]))) {
      toast.error("Fill in every rate");
      return;
    }
    setBusy(true);
    try {
      await apiSend("PUT", "admin/billing/rates", { rates: next });
      toast.success("Default rates saved", { description: "They apply to calls that end from now on." });
      onSaved();
    } catch (err) {
      toast.error("Not saved", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>Default rates</CardTitle>
        <CardDescription>
          Each call is charged its real cost (phone and AI) plus these fees, unless an organisation has its own. Before GST; fees billed {pulseLabel(rates.pulse_secs)}.
        </CardDescription>
      </CardHeader>
      <CardContent>
        <form onSubmit={save} className="grid gap-4">
          <RateInputs draft={draft} onChange={setDraft} />
          <div>
            <Button type="submit" disabled={busy}>
              {busy ? "Saving…" : "Save default rates"}
            </Button>
          </div>
        </form>
      </CardContent>
    </Card>
  );
}

function AddMoneyDialog({ org, onClose, onDone }: { org: OrgRow | null; onClose: () => void; onDone: () => void }) {
  const [kind, setKind] = useState<"topup" | "adjustment">("topup");
  const [amount, setAmount] = useState("");
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [last, setLast] = useState<string | null>(null);
  if ((org?.id ?? null) !== last) {
    setLast(org?.id ?? null);
    setKind("topup");
    setAmount("");
    setNote("");
  }
  const value = Number(amount);
  const valid = amount.trim() !== "" && Number.isFinite(value) && value !== 0 && (kind === "adjustment" ? note.trim() !== "" : value > 0);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (!org) return;
    setBusy(true);
    try {
      const acct = await apiSend<BillingAccount>("POST", `admin/orgs/${org.id}/credits`, { kind, amount_inr: value, note: note.trim() });
      toast.success(kind === "topup" ? `${rupees(value)} added to ${org.name}` : `${org.name} adjusted by ${rupees(value)}`, {
        description: `${balanceLabel(acct).label}: ${balanceLabel(acct).value}`,
      });
      onDone();
      onClose();
    } catch (err) {
      toast.error("Not saved", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open={!!org} onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>Add money · {org?.name}</DialogTitle>
            <DialogDescription>
              {org && `${balanceLabel(org.account).label} now ${balanceLabel(org.account).value}.`} Record money you received, or correct the balance.
            </DialogDescription>
          </DialogHeader>
          <div className="grid gap-2">
            <Label>Type</Label>
            <Select value={kind} onValueChange={(v) => setKind(v as typeof kind)}>
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="topup">{org?.account.mode === "postpaid" ? "Payment received" : "Top-up"}</SelectItem>
                <SelectItem value="adjustment">Adjustment (+ or −)</SelectItem>
              </SelectContent>
            </Select>
          </div>
          <div className="grid gap-2">
            <Label htmlFor="money-amount">Amount (₹)</Label>
            <Input
              id="money-amount"
              type="number"
              inputMode="decimal"
              step="0.01"
              min={kind === "topup" ? 0.01 : undefined}
              autoFocus
              required
              value={amount}
              onChange={(e) => setAmount(e.target.value)}
            />
            {kind === "adjustment" && <p className="text-xs text-muted-foreground">Negative takes money off, e.g. -50.</p>}
          </div>
          <div className="grid gap-2">
            <Label htmlFor="money-note">{kind === "adjustment" ? "Reason" : "Reference (optional)"}</Label>
            <Input
              id="money-note"
              maxLength={200}
              placeholder={kind === "adjustment" ? "Refund for a dropped call" : "UPI ref, invoice number"}
              value={note}
              onChange={(e) => setNote(e.target.value)}
            />
            <p className="text-xs text-muted-foreground">The organisation sees this on its statement.</p>
          </div>
          <DialogFooter>
            <Button type="submit" disabled={busy || !valid}>
              {busy ? "Saving…" : kind === "topup" ? "Add money" : "Adjust"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function SettingsDialog({ org, defaults, onClose, onDone }: { org: OrgRow | null; defaults: Rates; onClose: () => void; onDone: () => void }) {
  const [mode, setMode] = useState<BillingMode>("prepaid");
  const [limit, setLimit] = useState("");
  const [low, setLow] = useState("");
  const [rates, setRates] = useState<RateDraft>(() => toDraft(null));
  const [busy, setBusy] = useState(false);
  const [last, setLast] = useState<string | null>(null);
  if ((org?.id ?? null) !== last) {
    setLast(org?.id ?? null);
    if (org) {
      setMode(org.account.mode);
      setLimit(org.account.credit_limit === null ? "" : String(org.account.credit_limit));
      setLow(String(org.account.low_balance));
      setRates(toDraft(org.account.custom_rates));
    }
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (!org) return;
    const custom = fromDraft(rates);
    setBusy(true);
    try {
      await apiSend("PUT", `admin/orgs/${org.id}/billing`, {
        billing_mode: mode,
        credit_limit_inr: mode === "postpaid" && limit.trim() !== "" ? Number(limit) : null,
        low_balance_inr: Number(low || 0),
        rates: Object.keys(custom).length ? custom : null,
      });
      toast.success(`${org.name} billing saved`);
      onDone();
      onClose();
    } catch (err) {
      toast.error("Not saved", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open={!!org} onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-2xl">
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>Billing · {org?.name}</DialogTitle>
            <DialogDescription>Changes apply to calls that end from now on.</DialogDescription>
          </DialogHeader>
          <div className="grid gap-4 sm:grid-cols-3">
            <div className="grid gap-2">
              <Label>How they pay</Label>
              <Select value={mode} onValueChange={(v) => setMode(v as BillingMode)}>
                <SelectTrigger className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="prepaid">Prepaid (balance)</SelectItem>
                  <SelectItem value="postpaid">Postpaid (bill)</SelectItem>
                </SelectContent>
              </Select>
            </div>
            <div className="grid gap-2">
              <Label htmlFor="bill-limit">Credit limit (₹)</Label>
              <Input
                id="bill-limit"
                type="number"
                inputMode="decimal"
                min={0}
                step="1"
                disabled={mode === "prepaid"}
                placeholder={mode === "prepaid" ? "Prepaid only" : "No limit"}
                value={mode === "prepaid" ? "" : limit}
                onChange={(e) => setLimit(e.target.value)}
              />
            </div>
            <div className="grid gap-2">
              <Label htmlFor="bill-low">Warn below (₹)</Label>
              <Input id="bill-low" type="number" inputMode="decimal" min={0} step="1" value={low} onChange={(e) => setLow(e.target.value)} />
            </div>
          </div>
          <p className="-mt-2 text-xs text-muted-foreground">
            {mode === "prepaid"
              ? "Calls need a balance; a call is cut off when the balance runs out."
              : "Calls are added to what they owe; with a limit, calls pause when it is reached."}
          </p>
          <div className="grid gap-2">
            <p className="text-sm font-medium">Their own rates</p>
            <p className="-mt-1 text-xs text-muted-foreground">Leave a field empty to use the default (shown in grey).</p>
            <RateInputs draft={rates} onChange={setRates} placeholders={defaults} />
          </div>
          <DialogFooter>
            <Button type="submit" disabled={busy}>
              {busy ? "Saving…" : "Save"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export default function AdminBillingPage() {
  const { me } = useMe();
  const [month, setMonth] = useState<string>();
  const overview = useApi<BillingOverview>(`admin/billing/overview${month ? `?month=${month}` : ""}`, { refreshMs: 60_000 });
  // The server says which month is current; the picker counts back from it.
  const [current, setCurrent] = useState<string>();
  if (!current && !month && overview.data) setCurrent(overview.data.month);
  const months = recentMonths(current);
  const [money, setMoney] = useState<OrgRow | null>(null);
  const [settings, setSettings] = useState<OrgRow | null>(null);
  const o = overview.data;

  if (me && !me.platform) {
    return <ErrorAlert error="Only the platform admin can see this." title="Not available" />;
  }

  return (
    <>
      <PageHeader
        title="Billing & rates"
        description="What each organisation pays, what it really cost, and your margin."
        actions={
          <Select value={month ?? current} onValueChange={setMonth} disabled={!current}>
            <SelectTrigger className="w-40" aria-label="Month">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {months.map((m) => (
                <SelectItem key={m.value} value={m.value}>
                  {m.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        }
      />
      {overview.error && !o && <ErrorAlert error={overview.error} title="Could not load billing" />}
      {overview.loading && <LoadingBlock rows={4} />}
      {o && (
        <div className="grid gap-4">
          <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
            <StatTile label="Charged" value={rupees(o.totals.charged)} sub="incl. GST" />
            <StatTile label="Charged before GST" value={rupees(o.totals.charged_excl_gst)} sub="your revenue" />
            <StatTile label="Real cost" value={rupees(o.totals.real_cost_excl_gst)} sub="AI services and Plivo, before GST" />
            <StatTile
              label="Margin"
              value={<span className={cn(o.totals.margin_excl_gst < 0 && "text-destructive")}>{rupees(o.totals.margin_excl_gst)}</span>}
              sub={o.totals.charged_excl_gst > 0 ? `${Math.round((o.totals.margin_excl_gst / o.totals.charged_excl_gst) * 100)}% of revenue` : "before GST"}
            />
          </div>
          <Card className="py-0">
            <CardContent className="px-0">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead className="pl-4">Organisation</TableHead>
                    <TableHead>Wallet</TableHead>
                    <TableHead className="hidden text-right md:table-cell">Calls</TableHead>
                    <TableHead className="text-right">Revenue</TableHead>
                    <TableHead className="hidden text-right md:table-cell">Real cost</TableHead>
                    <TableHead className="text-right">Margin</TableHead>
                    <TableHead className="w-44 pr-4" />
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {o.orgs.map((r) => {
                    const b = balanceLabel(r.account);
                    return (
                      <TableRow key={r.id}>
                        <TableCell className="pl-4">
                          <div className="font-medium">{r.name}</div>
                          <div className="flex flex-wrap gap-1 pt-0.5">
                            <Badge variant="outline">{r.account.mode}</Badge>
                            {r.account.custom_rates && <Badge variant="secondary">own rates</Badge>}
                            {r.status === "suspended" && <Badge variant="destructive">suspended</Badge>}
                          </div>
                        </TableCell>
                        <TableCell>
                          <div className={cn("tabular-nums", b.tone && `font-medium ${b.tone}`)}>
                            {b.label} {b.value}
                          </div>
                          <div className={cn("text-xs", r.account.blocked ? "text-destructive" : "text-muted-foreground")}>
                            {r.account.blocked ? "calls paused" : `can spend ${availableLabel(r.account)}`}
                          </div>
                        </TableCell>
                        <TableCell className="hidden text-right tabular-nums md:table-cell">{r.calls}</TableCell>
                        <TableCell className="text-right tabular-nums">{rupees(r.charged_excl_gst)}</TableCell>
                        <TableCell className="hidden text-right tabular-nums md:table-cell">{rupees(r.real_cost_excl_gst)}</TableCell>
                        <TableCell className={cn("text-right tabular-nums", r.margin_excl_gst < 0 && "text-destructive")}>{rupees(r.margin_excl_gst)}</TableCell>
                        <TableCell className="pr-4">
                          <div className="flex justify-end gap-1">
                            <Button variant="outline" size="sm" onClick={() => setMoney(r)}>
                              Add money
                            </Button>
                            <Button variant="ghost" size="sm" onClick={() => setSettings(r)}>
                              Settings
                            </Button>
                          </div>
                        </TableCell>
                      </TableRow>
                    );
                  })}
                </TableBody>
              </Table>
            </CardContent>
          </Card>
          <p className="-mt-2 text-xs text-muted-foreground">
            Revenue and real cost are before GST. Real cost counts calls placed in the month; Plivo charges arrive a minute after each call.
          </p>
          <DefaultRates key={JSON.stringify(o.default_rates)} rates={o.default_rates} onSaved={overview.reload} />
          <AddMoneyDialog org={money} onClose={() => setMoney(null)} onDone={overview.reload} />
          <SettingsDialog org={settings} defaults={o.default_rates} onClose={() => setSettings(null)} onDone={overview.reload} />
        </div>
      )}
    </>
  );
}
