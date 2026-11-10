"use client";

import { useState } from "react";
import { PencilIcon, PhoneIncomingIcon } from "lucide-react";
import { toast } from "sonner";

import { canManage, useMe } from "@/components/account/me-provider";
import { EmptyState, ErrorAlert, LoadingBlock, PageHeader } from "@/components/common";
import { ActionPicker, actionReady, describeAction, type Targets } from "@/components/ivr";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import type { Agent, IvrAction, IvrMenu, PhoneNumber, Team } from "@/lib/types";

function RouteDialog({ number, onClose, onSaved, targets }: { number: PhoneNumber | null; onClose: () => void; onSaved: () => void; targets: Targets }) {
  const [label, setLabel] = useState("");
  const [route, setRoute] = useState<IvrAction | null>(null);
  const [loadedFor, setLoadedFor] = useState<string>();
  const [busy, setBusy] = useState(false);
  if (number && number.id !== loadedFor) {
    setLoadedFor(number.id);
    setLabel(number.label);
    setRoute(number.route);
  }

  async function save(e: React.FormEvent) {
    e.preventDefault();
    if (!number) return;
    setBusy(true);
    try {
      await apiSend("PUT", `numbers/${number.id}`, { label: label.trim(), route });
      toast.success(`${number.number} saved`);
      onSaved();
      onClose();
    } catch (err) {
      toast.error("Not saved", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog
      open={!!number}
      onOpenChange={(o) => {
        if (!o) {
          setLoadedFor(undefined);
          onClose();
        }
      }}
    >
      <DialogContent>
        <form onSubmit={save} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>{number?.number}</DialogTitle>
            <DialogDescription>What happens when a customer calls this number.</DialogDescription>
          </DialogHeader>
          <div className="grid gap-2">
            <Label htmlFor="n-label">Label</Label>
            <Input id="n-label" maxLength={100} value={label} onChange={(e) => setLabel(e.target.value)} placeholder="Main line" />
          </div>
          <div className="grid gap-2">
            <Label>When someone calls</Label>
            <ActionPicker idPrefix="route" value={route} onChange={setRoute} targets={targets} allowNone />
          </div>
          <DialogFooter>
            <Button type="submit" disabled={busy || !actionReady(route)}>
              {busy ? "Saving…" : "Save"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export default function NumbersPage() {
  const { me } = useMe();
  const numbers = useApi<{ numbers: PhoneNumber[] }>("numbers");
  const menus = useApi<{ menus: IvrMenu[] }>("ivr-menus");
  const agents = useApi<{ agents: Agent[] }>("agents");
  const teams = useApi<{ teams: Team[] }>(me?.org.features.staff_calling ? "teams" : null);
  const [editing, setEditing] = useState<PhoneNumber | null>(null);

  if (me && !canManage(me)) return <ErrorAlert error="Only admins can change phone numbers." title="Not available" />;

  const targets: Targets = { menus: menus.data?.menus ?? [], agents: agents.data?.agents ?? [], teams: teams.data?.teams ?? [] };

  return (
    <>
      <PageHeader title="Phone numbers" description="Your business numbers. Customers see these when you call, and calls to them go where you choose." />
      {numbers.error && !numbers.data && <ErrorAlert error={numbers.error} title="Could not load numbers" />}
      {numbers.loading && <LoadingBlock rows={2} />}
      {numbers.data?.numbers.length === 0 && (
        <EmptyState icon={PhoneIncomingIcon} title="No numbers yet">
          The platform admin gives your organisation its numbers.
        </EmptyState>
      )}
      {!!numbers.data?.numbers.length && (
        <Card className="py-0">
          <CardContent className="px-0">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className="pl-6">Number</TableHead>
                  <TableHead>Label</TableHead>
                  <TableHead>When someone calls</TableHead>
                  <TableHead className="w-12 pr-6" />
                </TableRow>
              </TableHeader>
              <TableBody>
                {numbers.data.numbers.map((n) => (
                  <TableRow key={n.id}>
                    <TableCell className="pl-6 font-mono tabular-nums">{n.number}</TableCell>
                    <TableCell>{n.label || <span className="text-muted-foreground">—</span>}</TableCell>
                    <TableCell className={n.route ? "" : "text-muted-foreground"}>{describeAction(n.route, targets)}</TableCell>
                    <TableCell className="pr-6">
                      <Button variant="ghost" size="icon-sm" aria-label={`Edit ${n.number}`} onClick={() => setEditing(n)}>
                        <PencilIcon />
                      </Button>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      )}
      <RouteDialog number={editing} onClose={() => setEditing(null)} onSaved={numbers.reload} targets={targets} />
    </>
  );
}
