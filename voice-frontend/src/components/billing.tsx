"use client";

import Link from "next/link";

import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { dateTime, duration, rupees } from "@/lib/format";
import { cn } from "@/lib/utils";
import type { BillingAccount, LedgerEntry, LedgerKind, MonthUsage, Rates } from "@/lib/types";

export const LEDGER_LABEL: Record<LedgerKind, string> = {
  call: "Call",
  number_rental: "Number rent",
  topup: "Money added",
  adjustment: "Adjustment",
};

export function pulseLabel(secs: number) {
  if (secs === 60) return "per started minute";
  if (secs === 1) return "per second";
  return `in ${secs}-second steps`;
}

/**
 * The headline money figure for an account: balance (prepaid) or what is
 * owed (postpaid). `tone` colours it: red below zero, green above.
 */
export function balanceLabel(a: Pick<BillingAccount, "mode" | "balance">) {
  const tone = a.balance < 0 ? "text-destructive" : a.balance > 0 ? "text-emerald-600 dark:text-emerald-400" : "";
  if (a.mode === "prepaid") return { label: "Balance", value: rupees(a.balance), tone };
  if (a.balance < 0) return { label: "Owed", value: rupees(-a.balance), tone };
  return { label: "In credit", value: rupees(a.balance), tone };
}

/** What can still be spent before calls stop. */
export function availableLabel(a: Pick<BillingAccount, "available">) {
  return a.available === null ? "No limit" : rupees(Math.max(0, a.available));
}

export function RatesTable({ rates }: { rates: Rates }) {
  const rows: [string, string][] = [
    ["AI agent", `cost + ${rupees(rates.ai_per_min)}/min`],
    ["Staff calls", `cost + ${rupees(rates.staff_per_min)}/min`],
    ["IVR menu and queue", `cost + ${rupees(rates.ivr_per_min)}/min`],
    ["Phone number", `${rupees(rates.number_rental_per_month)}/month`],
  ];
  return (
    <Table>
      <TableBody>
        {rows.map(([k, v]) => (
          <TableRow key={k}>
            <TableCell className="py-1.5">{k}</TableCell>
            <TableCell className="py-1.5 text-right tabular-nums">{v}</TableCell>
          </TableRow>
        ))}
        <TableRow>
          <TableCell className="py-1.5 text-muted-foreground" colSpan={2}>
            Before {rates.gst_percent}% GST · billed {pulseLabel(rates.pulse_secs)}
          </TableCell>
        </TableRow>
      </TableBody>
    </Table>
  );
}

export function UsageTable({ usage }: { usage: MonthUsage }) {
  if (usage.by_kind.length === 0 && !usage.numbers) {
    return <p className="py-6 text-center text-sm text-muted-foreground">No charged calls this month yet.</p>;
  }
  return (
    <Table>
      <TableHeader>
        <TableRow>
          <TableHead>Type</TableHead>
          <TableHead className="text-right">Calls</TableHead>
          <TableHead className="text-right">Minutes</TableHead>
          <TableHead className="text-right">Billed min</TableHead>
          <TableHead className="text-right">Before GST</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {usage.by_kind.map((k) => (
          <TableRow key={k.kind}>
            <TableCell>{k.label}</TableCell>
            <TableCell className="text-right tabular-nums">{k.calls}</TableCell>
            <TableCell className="text-right tabular-nums">{k.minutes}</TableCell>
            <TableCell className="text-right tabular-nums">{k.billed_minutes}</TableCell>
            <TableCell className="text-right tabular-nums">{rupees(k.amount)}</TableCell>
          </TableRow>
        ))}
        {usage.numbers > 0 && (
          <TableRow>
            <TableCell colSpan={4}>
              Number rent ({usage.numbers} {usage.numbers === 1 ? "number" : "numbers"}, incl. GST)
            </TableCell>
            <TableCell className="text-right tabular-nums">{rupees(usage.number_rental)}</TableCell>
          </TableRow>
        )}
        <TableRow>
          <TableCell colSpan={4}>GST on calls</TableCell>
          <TableCell className="text-right tabular-nums">{rupees(usage.gst)}</TableCell>
        </TableRow>
        <TableRow>
          <TableCell colSpan={4} className="font-medium">
            Total charged
          </TableCell>
          <TableCell className="text-right font-semibold tabular-nums">{rupees(usage.total)}</TableCell>
        </TableRow>
      </TableBody>
    </Table>
  );
}

function entryText(e: LedgerEntry) {
  if (e.kind !== "call") return e.note || LEDGER_LABEL[e.kind];
  const who = [e.lead_name, e.to].filter(Boolean).join(" · ");
  return (
    <>
      {e.call_id ? (
        <Link className="hover:underline" href={`/calls/${e.call_id}`}>
          {who || "Call"}
        </Link>
      ) : (
        who || "Call"
      )}
      <div className="text-xs text-muted-foreground">
        {e.note}
        {e.duration_secs !== null && !e.note && ` · ${duration(e.duration_secs)}`}
      </div>
    </>
  );
}

export function LedgerTable({ entries }: { entries: LedgerEntry[] }) {
  return (
    <Table>
      <TableHeader>
        <TableRow>
          <TableHead className="pl-4">When</TableHead>
          <TableHead>Type</TableHead>
          <TableHead>Details</TableHead>
          <TableHead className="text-right">Amount</TableHead>
          <TableHead className="hidden pr-4 text-right sm:table-cell">Balance</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {entries.map((e) => (
          <TableRow key={e.id}>
            <TableCell className="pl-4 text-sm whitespace-nowrap text-muted-foreground">{dateTime(e.at)}</TableCell>
            <TableCell className="whitespace-nowrap">{LEDGER_LABEL[e.kind]}</TableCell>
            <TableCell className="max-w-72 truncate">{entryText(e)}</TableCell>
            <TableCell className={cn("text-right tabular-nums", e.amount > 0 && "text-emerald-600 dark:text-emerald-400")}>
              {e.amount > 0 ? "+" : ""}
              {rupees(e.amount)}
            </TableCell>
            <TableCell className="hidden pr-4 text-right tabular-nums sm:table-cell">{rupees(e.balance_after)}</TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}

/** `n` months as `YYYY-MM`, newest first, ending with `current` (from the server). */
export function recentMonths(current: string | undefined, n = 12): { value: string; label: string }[] {
  const m = current?.match(/^(\d{4})-(\d{2})$/);
  if (!m) return [];
  const [year, month] = [Number(m[1]), Number(m[2]) - 1];
  const out = [];
  for (let i = 0; i < n; i++) {
    const d = new Date(Date.UTC(year, month - i, 1));
    const value = `${d.getUTCFullYear()}-${String(d.getUTCMonth() + 1).padStart(2, "0")}`;
    const label = d.toLocaleDateString("en-IN", { month: "long", year: "numeric", timeZone: "UTC" });
    out.push({ value, label });
  }
  return out;
}
