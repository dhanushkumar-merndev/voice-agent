"use client";

import { useState } from "react";
import { ChevronLeftIcon, ChevronRightIcon, DownloadIcon, ReceiptIcon } from "lucide-react";

import { canManage, useMe } from "@/components/account/me-provider";
import { LedgerTable, RatesTable, UsageTable, availableLabel, balanceLabel, recentMonths } from "@/components/billing";
import { EmptyState, ErrorAlert, LoadingBlock, PageHeader, StatTile } from "@/components/common";
import { Button } from "@/components/ui/button";
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { useApi } from "@/hooks/use-api";
import { rupees } from "@/lib/format";
import type { BillingSummary, LedgerPage } from "@/lib/types";

const PAGE = 25;

export default function BillingPage() {
  const { me } = useMe();
  const summary = useApi<BillingSummary>("billing", { refreshMs: 30_000 });
  const [offset, setOffset] = useState(0);
  const ledger = useApi<LedgerPage>(`billing/ledger?limit=${PAGE}&offset=${offset}`);
  const b = summary.data;
  const months = recentMonths(b?.this_month.month);
  const [picked, setMonth] = useState<string>();
  const month = picked ?? months[0]?.value;

  if (me && !canManage(me)) {
    return <ErrorAlert error="Only admins can see billing." title="Not available" />;
  }

  const balance = b && balanceLabel(b);

  return (
    <>
      <PageHeader
        title="Billing"
        description={
          b?.mode === "postpaid"
            ? "Calls are added to your bill; pay it to the platform admin."
            : "Calls are paid from your balance. Ask the platform admin to add money."
        }
        actions={
          <div className="flex items-center gap-2">
            <Select value={month} onValueChange={setMonth} disabled={!month}>
              <SelectTrigger className="w-40" aria-label="Statement month">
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
            <Button variant="outline" asChild disabled={!month}>
              <a href={`/api/v1/billing/statement.csv${month ? `?month=${month}` : ""}`} download>
                <DownloadIcon data-icon="inline-start" />
                Statement
              </a>
            </Button>
          </div>
        }
      />
      {summary.error && !b && <ErrorAlert error={summary.error} title="Could not load billing" />}
      {summary.loading && <LoadingBlock rows={3} />}
      {b && balance && (
        <div className="grid gap-4">
          <div className="grid gap-4 sm:grid-cols-3">
            <StatTile
              hero
              label={balance.label}
              value={<span className={balance.tone}>{balance.value}</span>}
              sub={b.mode === "prepaid" ? "Prepaid" : b.credit_limit === null ? "Postpaid" : `Postpaid · credit limit ${rupees(b.credit_limit)}`}
            />
            <StatTile
              label="Can still spend"
              value={availableLabel(b)}
              sub={
                b.blocked
                  ? "New calls are paused until money is added"
                  : b.held > 0
                    ? `${rupees(b.held)} of it is set aside for calls in progress`
                    : b.low
                      ? `Below your warning level of ${rupees(b.low_balance)}`
                      : "Before calls are paused"
              }
            />
            <StatTile
              label="Charged this month"
              value={rupees(b.this_month.total)}
              sub={`${b.this_month.charged_calls} calls · incl. ${rupees(b.this_month.gst)} GST`}
            />
          </div>
          <div className="grid gap-4 lg:grid-cols-[2fr_1fr] [&>*]:min-w-0">
            <Card>
              <CardHeader>
                <CardTitle>This month</CardTitle>
                <CardDescription>Charges by type of call</CardDescription>
              </CardHeader>
              <CardContent>
                <UsageTable usage={b.this_month} />
              </CardContent>
            </Card>
            <Card>
              <CardHeader>
                <CardTitle>Your rates</CardTitle>
                <CardDescription>Set by the platform admin</CardDescription>
              </CardHeader>
              <CardContent>
                <RatesTable rates={b.rates} />
              </CardContent>
            </Card>
          </div>
        </div>
      )}
      <Card className="mt-4 pb-0">
        <CardHeader>
          <CardTitle>Transactions</CardTitle>
          <CardDescription>Every charge and every amount added, newest first</CardDescription>
          {ledger.data && ledger.data.total > PAGE && (
            <CardAction className="flex items-center gap-1">
              <span className="mr-2 text-sm text-muted-foreground tabular-nums">
                {offset + 1}–{Math.min(offset + PAGE, ledger.data.total)} of {ledger.data.total}
              </span>
              <Button variant="outline" size="icon-sm" aria-label="Newer" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - PAGE))}>
                <ChevronLeftIcon />
              </Button>
              <Button
                variant="outline"
                size="icon-sm"
                aria-label="Older"
                disabled={offset + PAGE >= ledger.data.total}
                onClick={() => setOffset(offset + PAGE)}
              >
                <ChevronRightIcon />
              </Button>
            </CardAction>
          )}
        </CardHeader>
        <CardContent className="px-0">
          {ledger.error && !ledger.data && (
            <div className="px-6 pb-6">
              <ErrorAlert error={ledger.error} />
            </div>
          )}
          {ledger.loading && (
            <div className="px-6 pb-6">
              <LoadingBlock rows={2} />
            </div>
          )}
          {ledger.data?.entries.length === 0 && (
            <div className="px-6 pb-6">
              <EmptyState icon={ReceiptIcon} title="Nothing yet">
                Charges appear here as soon as a call ends.
              </EmptyState>
            </div>
          )}
          {!!ledger.data?.entries.length && <LedgerTable entries={ledger.data.entries} />}
        </CardContent>
      </Card>
    </>
  );
}
