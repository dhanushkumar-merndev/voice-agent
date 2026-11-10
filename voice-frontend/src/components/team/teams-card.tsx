"use client";

import { useState } from "react";
import { HeadsetIcon, PencilIcon, PlusIcon, Trash2Icon } from "lucide-react";
import { toast } from "sonner";

import { ActionPicker, actionReady, describeAction, type Targets } from "@/components/ivr";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import type { Agent, IvrAction, IvrMenu, Team, User } from "@/lib/types";

type Draft = {
  name: string;
  strategy: Team["strategy"];
  offer_secs: number;
  phone_ring_secs: number;
  max_wait_secs: number;
  direct_ring: boolean;
  fallback: IvrAction | null;
  member_ids: string[];
};

const EMPTY: Draft = {
  name: "",
  strategy: "least_calls",
  offer_secs: 5,
  phone_ring_secs: 20,
  max_wait_secs: 90,
  direct_ring: false,
  fallback: { type: "voicemail" },
  member_ids: [],
};

const STRATEGY: Record<Team["strategy"], string> = {
  least_calls: "One at a time, fewest calls today first",
  ring_all: "Everyone at once, first to accept",
};

function NumberField({ id, label, value, min, max, onChange }: { id: string; label: string; value: number; min: number; max: number; onChange: (v: number) => void }) {
  return (
    <div className="grid gap-2">
      <Label htmlFor={id}>{label}</Label>
      <Input id={id} type="number" required min={min} max={max} value={value} onChange={(e) => onChange(Number(e.target.value))} />
    </div>
  );
}

function TeamDialog({
  open,
  onOpenChange,
  editing,
  people,
  targets,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  editing: Team | null;
  people: User[];
  targets: Targets;
  onSaved: () => void;
}) {
  const [d, setD] = useState<Draft>(EMPTY);
  const [busy, setBusy] = useState(false);
  const [lastOpen, setLastOpen] = useState<string | null>(null);
  const key = open ? (editing?.id ?? "new") : null;
  if (key !== lastOpen) {
    setLastOpen(key);
    if (key)
      setD(
        editing
          ? {
              name: editing.name,
              strategy: editing.strategy,
              offer_secs: editing.offer_secs,
              phone_ring_secs: editing.phone_ring_secs,
              max_wait_secs: editing.max_wait_secs,
              direct_ring: editing.direct_ring,
              fallback: editing.fallback,
              member_ids: editing.members.map((m) => m.id),
            }
          : EMPTY,
      );
  }
  const set = <K extends keyof Draft>(k: K, v: Draft[K]) => setD((x) => ({ ...x, [k]: v }));
  const toggle = (id: string, on: boolean) => set("member_ids", on ? [...d.member_ids, id] : d.member_ids.filter((x) => x !== id));
  // A team's fallback cannot be another team.
  const fallbackTargets: Targets = { ...targets, teams: [] };

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    const body = {
      ...d,
      name: d.name.trim(),
      fallback: d.fallback ?? { type: "hangup" },
    };
    try {
      if (editing) await apiSend("PUT", `teams/${editing.id}`, body);
      else await apiSend("POST", "teams", body);
      toast.success(editing ? "Saved" : `${body.name} created`);
      onSaved();
      onOpenChange(false);
    } catch (err) {
      toast.error("Not saved", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  const active = people.filter((p) => p.active);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>{editing ? `Edit ${editing.name}` : "New call team"}</DialogTitle>
            <DialogDescription>Calls sent to this team (from a menu key or a number) are offered to its members who are Online.</DialogDescription>
          </DialogHeader>
          <div className="grid gap-2">
            <Label htmlFor="t-name">Name</Label>
            <Input id="t-name" required maxLength={100} autoFocus placeholder="Sales" value={d.name} onChange={(e) => set("name", e.target.value)} />
          </div>
          <div className="grid gap-2">
            <Label>How calls are offered</Label>
            <Select value={d.strategy} onValueChange={(v) => set("strategy", v as Team["strategy"])}>
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {(Object.keys(STRATEGY) as Team["strategy"][]).map((s) => (
                  <SelectItem key={s} value={s}>
                    {STRATEGY[s]}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="grid gap-4 sm:grid-cols-3">
            <NumberField id="t-offer" label="Seconds to accept" value={d.offer_secs} min={3} max={60} onChange={(v) => set("offer_secs", v)} />
            <NumberField id="t-ring" label="Seconds to pick up" value={d.phone_ring_secs} min={10} max={60} onChange={(v) => set("phone_ring_secs", v)} />
            <NumberField id="t-wait" label="Longest wait" value={d.max_wait_secs} min={15} max={600} onChange={(v) => set("max_wait_secs", v)} />
          </div>
          <p className="-mt-2 text-xs text-muted-foreground">
            Each person has {d.offer_secs} s to press Accept, then {d.phone_ring_secs} s to answer their mobile. After {d.max_wait_secs} s of waiting the caller gets the fallback
            below.
          </p>
          <div className="flex items-center justify-between gap-4 rounded-md border p-3">
            <div>
              <Label htmlFor="t-direct">Ring mobiles directly</Label>
              <p className="text-xs text-muted-foreground">Skip the screen: ring members&apos; mobiles in turn, even when they are not Online.</p>
            </div>
            <Switch id="t-direct" checked={d.direct_ring} onCheckedChange={(v) => set("direct_ring", v)} />
          </div>
          <div className="grid gap-2">
            <Label>If no one takes the call</Label>
            <ActionPicker idPrefix="t-fallback" value={d.fallback} onChange={(a) => set("fallback", a)} targets={fallbackTargets} />
          </div>
          <fieldset className="grid gap-2">
            <legend className="mb-2 text-sm font-medium">Members</legend>
            {active.length === 0 && <p className="text-sm text-muted-foreground">Add people to the team first.</p>}
            <div className="grid gap-2 sm:grid-cols-2">
              {active.map((p) => (
                <label key={p.id} className="flex items-center gap-2 rounded-md border px-3 py-2 text-sm">
                  <Checkbox checked={d.member_ids.includes(p.id)} onCheckedChange={(v) => toggle(p.id, v === true)} />
                  <span className="min-w-0 flex-1 truncate">{p.display_name}</span>
                  {!p.phone && (
                    <Badge variant="outline" className="text-xs">
                      no mobile
                    </Badge>
                  )}
                </label>
              ))}
            </div>
          </fieldset>
          <DialogFooter>
            <Button type="submit" disabled={busy || !d.name.trim() || !actionReady(d.fallback)}>
              {busy ? "Saving…" : editing ? "Save" : "Create"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

/** Call teams: who gets offered calls sent to "Ring a team". */
export function TeamsCard({ people }: { people: User[] }) {
  const teams = useApi<{ teams: Team[] }>("teams");
  const menus = useApi<{ menus: IvrMenu[] }>("ivr-menus");
  const agents = useApi<{ agents: Agent[] }>("agents");
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState<Team | null>(null);
  const targets: Targets = {
    menus: menus.data?.menus ?? [],
    agents: agents.data?.agents ?? [],
    teams: teams.data?.teams ?? [],
  };

  async function remove(t: Team) {
    try {
      await apiSend("DELETE", `teams/${t.id}`);
      toast.success(`${t.name} deleted`);
      teams.reload();
    } catch (err) {
      toast.error("Not deleted", { description: errorMessage(err) });
    }
  }

  return (
    <Card className="mt-6">
      <CardHeader>
        <CardTitle>Call teams</CardTitle>
        <CardDescription>Groups that take incoming calls. Point a menu key or a number at a team.</CardDescription>
        <CardAction>
          <Button
            variant="outline"
            onClick={() => {
              setEditing(null);
              setOpen(true);
            }}
          >
            <PlusIcon data-icon="inline-start" />
            New team
          </Button>
        </CardAction>
      </CardHeader>
      <CardContent className="grid gap-3">
        {teams.error && !teams.data && <p className="text-sm text-destructive">{errorMessage(teams.error)}</p>}
        {teams.data?.teams.length === 0 && (
          <div className="flex items-center gap-3 rounded-md border border-dashed p-4 text-sm text-muted-foreground">
            <HeadsetIcon className="size-5 shrink-0" />
            No teams yet. Create one, add people with a mobile number, then choose &ldquo;Ring a team&rdquo; in a menu.
          </div>
        )}
        {teams.data?.teams.map((t) => (
          <div key={t.id} className="flex flex-wrap items-start gap-3 rounded-md border p-3">
            <div className="min-w-0 flex-1">
              <div className="font-medium">{t.name}</div>
              <p className="text-sm text-muted-foreground">
                {STRATEGY[t.strategy]} · {t.offer_secs} s to accept
                {t.direct_ring ? " · rings mobiles" : ""} · then {describeAction(t.fallback, targets).toLowerCase()}
              </p>
              <div className="mt-2 flex flex-wrap gap-1">
                {t.members.length === 0 && <Badge variant="outline">No members</Badge>}
                {t.members.map((m) => (
                  <Badge key={m.id} variant={m.active && m.has_phone ? "secondary" : "outline"} title={!m.has_phone ? "No mobile number" : undefined}>
                    {m.name}
                    {!m.has_phone && " · no mobile"}
                  </Badge>
                ))}
              </div>
            </div>
            <div className="flex gap-1">
              <Button
                variant="ghost"
                size="icon"
                aria-label={`Edit ${t.name}`}
                onClick={() => {
                  setEditing(t);
                  setOpen(true);
                }}
              >
                <PencilIcon />
              </Button>
              <Button variant="ghost" size="icon" aria-label={`Delete ${t.name}`} onClick={() => void remove(t)}>
                <Trash2Icon />
              </Button>
            </div>
          </div>
        ))}
      </CardContent>
      <TeamDialog open={open} onOpenChange={setOpen} editing={editing} people={people} targets={targets} onSaved={teams.reload} />
    </Card>
  );
}
