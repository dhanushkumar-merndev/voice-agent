"use client";

import { useState } from "react";
import { CableIcon, PhoneIcon, PlusIcon, Trash2Icon } from "lucide-react";
import { toast } from "sonner";

import { useMe } from "@/components/account/me-provider";
import { EmptyState, ErrorAlert, LoadingBlock, PageHeader } from "@/components/common";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import type { AdminNumbers, OrgSummary, PhoneNumber } from "@/lib/types";

const POOL = "pool";

function OrgSelect({ value, onChange, orgs, id }: { value: string | null; onChange: (v: string | null) => void; orgs: OrgSummary[]; id?: string }) {
  return (
    <Select value={value ?? POOL} onValueChange={(v) => onChange(v === POOL ? null : v)}>
      <SelectTrigger className="w-full" id={id} aria-label="Organisation">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value={POOL}>Not assigned</SelectItem>
        {orgs.map((o) => (
          <SelectItem key={o.id} value={o.id}>
            {o.name}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function AddNumberDialog({ open, onOpenChange, orgs, onAdded }: { open: boolean; onOpenChange: (o: boolean) => void; orgs: OrgSummary[]; onAdded: () => void }) {
  const [number, setNumber] = useState("+91");
  const [label, setLabel] = useState("");
  const [org, setOrg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      await apiSend("POST", "admin/numbers", { number: number.replace(/\s/g, ""), label: label.trim(), org_id: org });
      toast.success(`${number} added`, { description: org ? "This month's rent is charged to the organisation." : undefined });
      setNumber("+91");
      setLabel("");
      setOrg(null);
      onAdded();
      onOpenChange(false);
    } catch (err) {
      toast.error("Not added", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>Add number</DialogTitle>
            <DialogDescription>A number you rented on your Plivo account.</DialogDescription>
          </DialogHeader>
          <div className="grid gap-2">
            <Label htmlFor="an-number">Number</Label>
            <Input id="an-number" required inputMode="tel" pattern="\+[1-9][0-9 ]{7,18}" value={number} onChange={(e) => setNumber(e.target.value)} />
          </div>
          <div className="grid gap-2">
            <Label htmlFor="an-label">Label</Label>
            <Input id="an-label" maxLength={100} value={label} onChange={(e) => setLabel(e.target.value)} placeholder="Bengaluru line" />
          </div>
          <div className="grid gap-2">
            <Label htmlFor="an-org">Organisation</Label>
            <OrgSelect id="an-org" value={org} onChange={setOrg} orgs={orgs} />
          </div>
          <DialogFooter>
            <Button type="submit" disabled={busy}>
              {busy ? "Adding…" : "Add number"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export default function AdminNumbersPage() {
  const { me } = useMe();
  const data = useApi<AdminNumbers>("admin/numbers", { enabled: !!me?.platform });
  const orgs = useApi<{ orgs: OrgSummary[] }>("admin/orgs", { enabled: !!me?.platform });
  const [adding, setAdding] = useState(false);
  const [connecting, setConnecting] = useState<PhoneNumber | null>(null);
  const [deleting, setDeleting] = useState<PhoneNumber | null>(null);

  if (me && !me.platform) return <ErrorAlert error="Only the platform admin manages numbers." title="Not available" />;

  async function assign(n: PhoneNumber, org: string | null) {
    try {
      await apiSend("PUT", `admin/numbers/${n.id}`, { org_id: org });
      toast.success(org ? `${n.number} assigned` : `${n.number} back in the pool`, {
        description: org ? "Its route was cleared; the organisation chooses where calls go." : undefined,
      });
      data.reload();
    } catch (e) {
      toast.error("Not changed", { description: errorMessage(e) });
    }
  }

  async function connect() {
    if (!connecting) return;
    try {
      await apiSend("POST", `admin/numbers/${connecting.id}/connect`);
      toast.success(`${connecting.number} now sends calls here`);
    } catch (e) {
      toast.error("Not connected", { description: errorMessage(e) });
    } finally {
      setConnecting(null);
    }
  }

  async function remove() {
    if (!deleting) return;
    try {
      await apiSend("DELETE", `admin/numbers/${deleting.id}`);
      toast.success(`${deleting.number} removed`);
      data.reload();
    } catch (e) {
      toast.error("Not removed", { description: errorMessage(e) });
    } finally {
      setDeleting(null);
    }
  }

  const orgList = orgs.data?.orgs ?? [];

  return (
    <>
      <PageHeader
        title="Numbers"
        description="Your Plivo numbers and which organisation uses each. Rent is charged to the organisation monthly."
        actions={
          <Button onClick={() => setAdding(true)}>
            <PlusIcon data-icon="inline-start" />
            Add number
          </Button>
        }
      />
      {data.error && !data.data && <ErrorAlert error={data.error} title="Could not load numbers" />}
      {data.loading && <LoadingBlock rows={3} />}
      {data.data && (
        <div className="grid gap-4">
          <Card>
            <CardHeader>
              <CardTitle>Incoming calls</CardTitle>
              <CardDescription>
                Plivo sends calls on these numbers to this server through one Plivo application. <strong>Connect</strong> sets it up for a number, or set these URLs on the application yourself (method POST).
              </CardDescription>
            </CardHeader>
            <CardContent className="grid gap-1 font-mono text-xs break-all">
              <span>Answer URL: {data.data.answer_url}</span>
              <span>Hangup URL: {data.data.hangup_url}</span>
              {!data.data.plivo_configured && <span className="font-sans text-amber-600 dark:text-amber-400">Plivo is not configured on this server.</span>}
            </CardContent>
          </Card>
          {data.data.numbers.length === 0 ? (
            <EmptyState icon={PhoneIcon} title="No numbers yet">
              Add the numbers you rented on Plivo.
            </EmptyState>
          ) : (
            <Card className="py-0">
              <CardContent className="px-0">
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead className="pl-6">Number</TableHead>
                      <TableHead>Label</TableHead>
                      <TableHead className="w-64">Organisation</TableHead>
                      <TableHead className="w-24 pr-6" />
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {data.data.numbers.map((n) => (
                      <TableRow key={n.id}>
                        <TableCell className="pl-6 font-mono tabular-nums">{n.number}</TableCell>
                        <TableCell>{n.label || <span className="text-muted-foreground">—</span>}</TableCell>
                        <TableCell>
                          <OrgSelect value={n.org_id} onChange={(o) => void assign(n, o)} orgs={orgList} />
                        </TableCell>
                        <TableCell className="pr-6">
                          <div className="flex justify-end gap-1">
                            <Button variant="ghost" size="icon-sm" aria-label={`Connect ${n.number} to this server`} disabled={!data.data?.plivo_configured} onClick={() => setConnecting(n)}>
                              <CableIcon />
                            </Button>
                            <Button variant="ghost" size="icon-sm" aria-label={`Remove ${n.number}`} onClick={() => setDeleting(n)}>
                              <Trash2Icon />
                            </Button>
                          </div>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </CardContent>
            </Card>
          )}
        </div>
      )}
      <AddNumberDialog open={adding} onOpenChange={setAdding} orgs={orgList} onAdded={data.reload} />
      <AlertDialog open={!!connecting} onOpenChange={(o) => !o && setConnecting(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Send calls on {connecting?.number} to this server?</AlertDialogTitle>
            <AlertDialogDescription>
              This changes your Plivo account: it creates (or updates) the application “voice-agents-inbound” with the answer and hangup URLs above and links this number to it. Whatever the number did before stops. No call is placed.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction onClick={() => void connect()}>Connect</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      <AlertDialog open={!!deleting} onOpenChange={(o) => !o && setDeleting(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Remove {deleting?.number}?</AlertDialogTitle>
            <AlertDialogDescription>Calls to it will be rejected. This does not release the number on Plivo; do that in the Plivo console to stop paying for it.</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction onClick={() => void remove()}>Remove</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
