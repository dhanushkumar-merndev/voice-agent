"use client";

import { useState } from "react";
import { Building2Icon, LogInIcon, PencilIcon, PlusIcon } from "lucide-react";
import { toast } from "sonner";

import { useMe } from "@/components/account/me-provider";
import { balanceLabel } from "@/components/billing";
import { EmptyState, ErrorAlert, LoadingBlock, PageHeader } from "@/components/common";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import { relative } from "@/lib/format";
import type { BillingMode, OrgFeatures, OrgSummary } from "@/lib/types";
import { cn } from "@/lib/utils";

const FEATURES: { key: keyof OrgFeatures; label: string }[] = [
  { key: "ai", label: "AI agent calls" },
  { key: "ivr", label: "IVR menus" },
  { key: "staff_calling", label: "Staff calling" },
  { key: "api", label: "API and MCP" },
];

const ALL_ON: OrgFeatures = { ai: true, ivr: true, staff_calling: true, api: true };

function slugify(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 63);
}

function FeatureChecks({ value, onChange }: { value: OrgFeatures; onChange: (v: OrgFeatures) => void }) {
  return (
    <div className="grid grid-cols-2 gap-2">
      {FEATURES.map((f) => (
        <label key={f.key} className="flex items-center gap-2 text-sm">
          <Checkbox checked={value[f.key]} onCheckedChange={(c) => onChange({ ...value, [f.key]: c === true })} />
          {f.label}
        </label>
      ))}
    </div>
  );
}

function NewOrgDialog({ open, onOpenChange, onCreated }: { open: boolean; onOpenChange: (o: boolean) => void; onCreated: () => void }) {
  const [name, setName] = useState("");
  const [slug, setSlug] = useState("");
  const [slugTouched, setSlugTouched] = useState(false);
  const [features, setFeatures] = useState<OrgFeatures>(ALL_ON);
  const [maxCalls, setMaxCalls] = useState("10");
  const [mode, setMode] = useState<BillingMode>("prepaid");
  const [adminName, setAdminName] = useState("");
  const [adminUser, setAdminUser] = useState("");
  const [adminPass, setAdminPass] = useState("");
  const [busy, setBusy] = useState(false);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      await apiSend("POST", "admin/orgs", {
        name: name.trim(),
        slug,
        features,
        max_concurrent_calls: Number(maxCalls) || 0,
        billing_mode: mode,
        admin: { display_name: adminName.trim(), username: adminUser.trim(), password: adminPass },
      });
      toast.success(`${name.trim()} created`, { description: `Its admin signs in as ${adminUser.trim().toLowerCase()}.` });
      setName("");
      setSlug("");
      setSlugTouched(false);
      setAdminName("");
      setAdminUser("");
      setAdminPass("");
      setFeatures(ALL_ON);
      setMode("prepaid");
      onCreated();
      onOpenChange(false);
    } catch (err) {
      toast.error("Not created", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[90svh] overflow-y-auto">
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>New organisation</DialogTitle>
            <DialogDescription>A business with its own agents, knowledge, numbers, team and bill.</DialogDescription>
          </DialogHeader>
          <div className="grid gap-4 sm:grid-cols-2">
            <div className="grid gap-2">
              <Label htmlFor="o-name">Name</Label>
              <Input
                id="o-name"
                required
                autoFocus
                maxLength={200}
                value={name}
                onChange={(e) => {
                  setName(e.target.value);
                  if (!slugTouched) setSlug(slugify(e.target.value));
                }}
              />
            </div>
            <div className="grid gap-2">
              <Label htmlFor="o-slug">Short name</Label>
              <Input
                id="o-slug"
                required
                pattern="[a-z0-9][a-z0-9\-]{1,62}"
                title="Lowercase letters, digits and dashes"
                value={slug}
                onChange={(e) => {
                  setSlugTouched(true);
                  setSlug(e.target.value.toLowerCase());
                }}
              />
            </div>
          </div>
          <div className="grid gap-2">
            <Label>Products</Label>
            <FeatureChecks value={features} onChange={setFeatures} />
          </div>
          <div className="grid gap-4 sm:grid-cols-2">
            <div className="grid gap-2">
              <Label htmlFor="o-max">Calls at the same time</Label>
              <Input id="o-max" type="number" min={0} max={1000} value={maxCalls} onChange={(e) => setMaxCalls(e.target.value)} />
              <p className="text-xs text-muted-foreground">0 means no limit of its own.</p>
            </div>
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
              <p className="text-xs text-muted-foreground">
                {mode === "prepaid" ? "Add money under Billing & rates before they can call." : "Rates and credit limit under Billing & rates."}
              </p>
            </div>
          </div>
          <Separator />
          <p className="text-sm font-medium">First admin</p>
          <div className="grid gap-4 sm:grid-cols-2">
            <div className="grid gap-2">
              <Label htmlFor="a-name">Name</Label>
              <Input id="a-name" required maxLength={100} value={adminName} onChange={(e) => setAdminName(e.target.value)} />
            </div>
            <div className="grid gap-2">
              <Label htmlFor="a-user">Username</Label>
              <Input
                id="a-user"
                required
                autoCapitalize="none"
                spellCheck={false}
                pattern="[A-Za-z0-9][A-Za-z0-9._\-]{2,63}"
                value={adminUser}
                onChange={(e) => setAdminUser(e.target.value)}
              />
            </div>
          </div>
          <div className="grid gap-2">
            <Label htmlFor="a-pass">Password</Label>
            <Input id="a-pass" type="password" autoComplete="new-password" required minLength={8} maxLength={128} value={adminPass} onChange={(e) => setAdminPass(e.target.value)} />
          </div>
          <DialogFooter>
            <Button type="submit" disabled={busy || !name.trim() || !slug || !adminUser.trim() || adminPass.length < 8 || !adminName.trim()}>
              {busy ? "Creating…" : "Create organisation"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function EditOrgDialog({ org, onOpenChange, onSaved }: { org: OrgSummary | null; onOpenChange: (o: boolean) => void; onSaved: () => void }) {
  const [state, setState] = useState<{ id: string; name: string; features: OrgFeatures; maxCalls: string; active: boolean } | null>(null);
  const [busy, setBusy] = useState(false);
  if (org && state?.id !== org.id) {
    setState({ id: org.id, name: org.name, features: { ...ALL_ON, ...org.features }, maxCalls: String(org.max_concurrent_calls), active: org.status === "active" });
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (!state) return;
    setBusy(true);
    try {
      await apiSend("PUT", `admin/orgs/${state.id}`, {
        name: state.name.trim(),
        features: state.features,
        max_concurrent_calls: Number(state.maxCalls) || 0,
        status: state.active ? "active" : "suspended",
      });
      toast.success("Saved");
      onSaved();
      onOpenChange(false);
    } catch (err) {
      toast.error("Not saved", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog
      open={!!org}
      onOpenChange={(o) => {
        if (!o) setState(null);
        onOpenChange(o);
      }}
    >
      <DialogContent>
        {state && (
          <form onSubmit={submit} className="grid gap-4">
            <DialogHeader>
              <DialogTitle>Edit {org?.name}</DialogTitle>
              <DialogDescription>Changes apply within 30 seconds.</DialogDescription>
            </DialogHeader>
            <div className="grid gap-2">
              <Label htmlFor="e-name">Name</Label>
              <Input id="e-name" required maxLength={200} value={state.name} onChange={(e) => setState({ ...state, name: e.target.value })} />
            </div>
            <div className="grid gap-2">
              <Label>Products</Label>
              <FeatureChecks value={state.features} onChange={(features) => setState({ ...state, features })} />
            </div>
            <div className="grid gap-2">
              <Label htmlFor="e-max">Calls at the same time</Label>
              <Input id="e-max" type="number" min={0} max={1000} className="w-32" value={state.maxCalls} onChange={(e) => setState({ ...state, maxCalls: e.target.value })} />
            </div>
            <div className="flex items-center justify-between gap-4 rounded-md border p-3">
              <div>
                <Label htmlFor="e-active">Active</Label>
                <p className="text-xs text-muted-foreground">When off, its people can only view; no calls and no changes.</p>
              </div>
              <Switch id="e-active" checked={state.active} onCheckedChange={(active) => setState({ ...state, active })} />
            </div>
            <DialogFooter>
              <Button type="submit" disabled={busy || !state.name.trim()}>
                {busy ? "Saving…" : "Save"}
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}

async function openOrg(id: string) {
  const res = await fetch("/api/auth/org", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ org_id: id }),
  });
  // A full page load, so no data from the previous organisation or session survives.
  // eslint-disable-next-line @next/next/no-location-assign-relative-destination
  if (res.ok) window.location.assign("/");
  else toast.error("Could not open that organisation");
}

export default function OrgsPage() {
  const { me } = useMe();
  const orgs = useApi<{ orgs: OrgSummary[] }>(me?.platform ? "admin/orgs" : null);
  const [creating, setCreating] = useState(false);
  const [editing, setEditing] = useState<OrgSummary | null>(null);

  if (me && !me.platform) return <ErrorAlert error="Only the platform admin can see this page." title="Not available" />;

  return (
    <>
      <PageHeader
        title="Organisations"
        description="Every business on the platform. Open one to work inside it."
        actions={
          <Button onClick={() => setCreating(true)}>
            <PlusIcon data-icon="inline-start" />
            New organisation
          </Button>
        }
      />
      {orgs.error && !orgs.data && <ErrorAlert error={orgs.error} title="Could not load organisations" />}
      {(orgs.loading || !me) && <LoadingBlock rows={3} />}
      {orgs.data?.orgs.length === 0 && (
        <EmptyState icon={Building2Icon} title="No organisations">
          Create the first one.
        </EmptyState>
      )}
      {!!orgs.data?.orgs.length && (
        <Card className="py-0">
          <CardContent className="px-0">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className="pl-4">Organisation</TableHead>
                  <TableHead className="hidden lg:table-cell">Products</TableHead>
                  <TableHead className="text-right">People</TableHead>
                  <TableHead className="text-right">Calls (30 days)</TableHead>
                  <TableHead className="hidden text-right md:table-cell">Wallet</TableHead>
                  <TableHead className="w-28 pr-4" />
                </TableRow>
              </TableHeader>
              <TableBody>
                {orgs.data.orgs.map((o) => (
                  <TableRow key={o.id}>
                    <TableCell className="pl-4">
                      <div className="flex flex-wrap items-center gap-2 font-medium">
                        {o.name}
                        {o.id === me?.org.id && <Badge variant="secondary">Open</Badge>}
                        {o.status === "suspended" && <Badge variant="destructive">Suspended</Badge>}
                      </div>
                      <div className="text-xs text-muted-foreground">
                        {o.slug} · created {relative(o.created_at)}
                      </div>
                    </TableCell>
                    <TableCell className="hidden lg:table-cell">
                      <div className="flex flex-wrap gap-1">
                        {FEATURES.filter((f) => o.features[f.key]).map((f) => (
                          <Badge key={f.key} variant="outline" className="font-normal">
                            {f.label}
                          </Badge>
                        ))}
                      </div>
                    </TableCell>
                    <TableCell className="text-right tabular-nums">{o.users}</TableCell>
                    <TableCell className="text-right tabular-nums">{o.calls_30d}</TableCell>
                    <TableCell className="hidden text-right md:table-cell">
                      <div className={cn("tabular-nums", balanceLabel(o.billing).tone && `font-medium ${balanceLabel(o.billing).tone}`)}>
                        {balanceLabel(o.billing).value}
                      </div>
                      <div className={o.billing.blocked ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
                        {o.billing.blocked ? "calls paused" : `${o.billing.mode} · ${balanceLabel(o.billing).label.toLowerCase()}`}
                      </div>
                    </TableCell>
                    <TableCell className="pr-4">
                      <div className="flex justify-end gap-1">
                        <Button variant="ghost" size="icon" aria-label={`Edit ${o.name}`} onClick={() => setEditing(o)}>
                          <PencilIcon />
                        </Button>
                        <Button variant="ghost" size="icon" aria-label={`Open ${o.name}`} disabled={o.id === me?.org.id} onClick={() => void openOrg(o.id)}>
                          <LogInIcon />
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
      <NewOrgDialog open={creating} onOpenChange={setCreating} onCreated={orgs.reload} />
      <EditOrgDialog org={editing} onOpenChange={(o) => !o && setEditing(null)} onSaved={orgs.reload} />
    </>
  );
}
