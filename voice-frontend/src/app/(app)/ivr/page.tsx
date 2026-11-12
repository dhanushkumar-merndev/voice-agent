"use client";

import { useState } from "react";
import { CopyIcon, ListTreeIcon, PencilIcon, PlusIcon, Trash2Icon, XIcon } from "lucide-react";
import { toast } from "sonner";

import { canManage, useMe } from "@/components/account/me-provider";
import { EmptyState, ErrorAlert, LoadingBlock, PageHeader } from "@/components/common";
import { ActionPicker, ListenButton, actionReady, describeAction, type Targets } from "@/components/ivr";
import { RecordingControl } from "@/components/recording";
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
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Separator } from "@/components/ui/separator";
import { Sheet, SheetContent, SheetDescription, SheetFooter, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import { Textarea } from "@/components/ui/textarea";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import type { Agent, IvrAction, IvrMenu, IvrOption, Options, Team } from "@/lib/types";

const KEYS = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "*", "#"];

type Draft = Omit<IvrMenu, "id" | "updated_at"> & { id?: string };

const EMPTY: Draft = {
  name: "",
  language: "en-IN",
  voice: null,
  prompt: "",
  options: [],
  no_input: { type: "hangup" },
  invalid_text: "",
  repeats: 2,
  timeout_secs: 6,
};

function MenuEditor({
  draft,
  onClose,
  onSaved,
  targets,
  languages,
}: {
  draft: Draft | null;
  onClose: () => void;
  onSaved: () => void;
  targets: Targets;
  languages: string[];
}) {
  const [m, setM] = useState<Draft>(EMPTY);
  const [loadedFor, setLoadedFor] = useState<Draft | null>(null);
  const [busy, setBusy] = useState(false);
  if (draft && draft !== loadedFor) {
    setLoadedFor(draft);
    setM(draft);
  }
  const set = (patch: Partial<Draft>) => setM((x) => ({ ...x, ...patch }));
  const setOption = (i: number, patch: Partial<IvrOption>) => set({ options: m.options.map((o, j) => (j === i ? { ...o, ...patch } : o)) });
  const freeKey = KEYS.find((k) => !m.options.some((o) => o.digit === k));
  const ready =
    m.name.trim() &&
    m.prompt.trim() &&
    m.options.every((o) => o.label.trim() && actionReady(o.action)) &&
    actionReady(m.no_input) &&
    new Set(m.options.map((o) => o.digit)).size === m.options.length;

  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    const { id, ...body } = m;
    try {
      await apiSend(id ? "PUT" : "POST", id ? `ivr-menus/${id}` : "ivr-menus", body);
      toast.success(id ? "Menu saved" : "Menu created");
      onSaved();
      onClose();
    } catch (err) {
      toast.error("Not saved", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Sheet open={!!draft} onOpenChange={(o) => !o && onClose()}>
      <SheetContent className="overflow-x-hidden overflow-y-auto data-[side=right]:w-full data-[side=right]:sm:max-w-2xl">
        <form onSubmit={save} className="grid gap-5 px-4 pb-4">
          <SheetHeader className="px-0">
            <SheetTitle>{m.id ? "Edit menu" : "New menu"}</SheetTitle>
            <SheetDescription>What callers hear, and what each key does.</SheetDescription>
          </SheetHeader>
          <div className="grid gap-4 sm:grid-cols-[1fr_10rem]">
            <div className="grid gap-2">
              <Label htmlFor="m-name">Name</Label>
              <Input id="m-name" required maxLength={100} value={m.name} onChange={(e) => set({ name: e.target.value })} placeholder="Main menu" />
            </div>
            <div className="grid gap-2">
              <Label>Language</Label>
              <Select value={m.language} onValueChange={(language) => set({ language })}>
                <SelectTrigger className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {languages.map((l) => (
                    <SelectItem key={l} value={l}>
                      {l}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </div>
          <div className="grid gap-2">
            <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
              <Label htmlFor="m-prompt">What callers hear</Label>
              <span className="flex flex-wrap items-center gap-1">
                <RecordingControl text={m.prompt} />
                <ListenButton text={m.prompt} language={m.language} voice={m.voice} />
              </span>
            </div>
            <Textarea
              id="m-prompt"
              required
              rows={3}
              maxLength={1000}
              value={m.prompt}
              onChange={(e) => set({ prompt: e.target.value })}
              placeholder="Welcome to Sunrise Clinic. For appointments, press 1. For our timings, press 2."
            />
            <p className="text-xs text-muted-foreground">Say every option here; callers can press a key at any time.</p>
          </div>

          <Separator />
          <div className="grid gap-3">
            <div className="flex items-center justify-between">
              <p className="text-sm font-medium">Keys</p>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={!freeKey}
                onClick={() => set({ options: [...m.options, { digit: freeKey ?? "1", label: "", action: { type: "hangup" } }] })}
              >
                <PlusIcon data-icon="inline-start" />
                Add key
              </Button>
            </div>
            {m.options.length === 0 && <p className="text-sm text-muted-foreground">No keys yet: callers only hear the message, then the no-key action runs.</p>}
            {m.options.map((o, i) => (
              <div key={i} className="grid min-w-0 gap-2 rounded-lg border p-3 sm:grid-cols-[5rem_minmax(0,1fr)_auto]">
                <Select value={o.digit} onValueChange={(digit) => setOption(i, { digit })}>
                  <SelectTrigger className="w-full" aria-label="Key">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {KEYS.map((k) => (
                      <SelectItem key={k} value={k} disabled={k !== o.digit && m.options.some((x) => x.digit === k)}>
                        {k}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <div className="grid min-w-0 gap-2">
                  <Input placeholder="Label, e.g. Appointments" maxLength={60} value={o.label} onChange={(e) => setOption(i, { label: e.target.value })} aria-label="Label" />
                  <ActionPicker idPrefix={`opt-${i}`} value={o.action} onChange={(a) => a && setOption(i, { action: a })} targets={targets} excludeMenu={m.id} />
                </div>
                <Button type="button" variant="ghost" size="icon-sm" aria-label={`Remove key ${o.digit}`} onClick={() => set({ options: m.options.filter((_, j) => j !== i) })}>
                  <XIcon />
                </Button>
              </div>
            ))}
          </div>

          <Separator />
          <div className="grid gap-4 sm:grid-cols-2">
            <div className="grid gap-2">
              <Label htmlFor="m-repeats">Play the message</Label>
              <Select value={String(m.repeats)} onValueChange={(v) => set({ repeats: Number(v) })}>
                <SelectTrigger id="m-repeats" className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {[1, 2, 3, 4, 5].map((n) => (
                    <SelectItem key={n} value={String(n)}>
                      {n === 1 ? "Once" : `${n} times`}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className="grid gap-2">
              <Label htmlFor="m-timeout">Wait for a key (seconds)</Label>
              <Input id="m-timeout" type="number" min={2} max={30} value={m.timeout_secs} onChange={(e) => set({ timeout_secs: Number(e.target.value) || 6 })} />
            </div>
          </div>
          <div className="grid gap-2">
            <Label>If no key is pressed</Label>
            <ActionPicker idPrefix="noinput" value={m.no_input} onChange={(a) => a && set({ no_input: a as IvrAction })} targets={targets} excludeMenu={m.id} />
          </div>
          <div className="grid gap-2">
            <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
              <Label htmlFor="m-invalid">For a key that is not listed</Label>
              <RecordingControl text={m.invalid_text.trim() || "Sorry, that is not an option."} />
            </div>
            <Input id="m-invalid" maxLength={300} value={m.invalid_text} onChange={(e) => set({ invalid_text: e.target.value })} placeholder="Default: “Sorry, that is not an option.”" />
          </div>
          <SheetFooter className="px-0">
            <Button type="submit" disabled={busy || !ready}>
              {busy ? "Saving…" : "Save menu"}
            </Button>
          </SheetFooter>
        </form>
      </SheetContent>
    </Sheet>
  );
}

export default function IvrPage() {
  const { me } = useMe();
  const menus = useApi<{ menus: IvrMenu[] }>("ivr-menus");
  const agents = useApi<{ agents: Agent[] }>("agents");
  const teams = useApi<{ teams: Team[] }>(me?.org.features.staff_calling ? "teams" : null);
  const options = useApi<Options>("options");
  const [editing, setEditing] = useState<Draft | null>(null);
  const [deleting, setDeleting] = useState<IvrMenu | null>(null);

  if (me && !canManage(me)) return <ErrorAlert error="Only admins can change IVR menus." title="Not available" />;

  const targets: Targets = {
    menus: menus.data?.menus ?? [],
    agents: agents.data?.agents ?? [],
    teams: teams.data?.teams ?? [],
  };
  const languages = options.data?.languages.map((l) => l.code).filter((c) => c !== "auto") ?? ["en-IN"];

  async function remove() {
    if (!deleting) return;
    try {
      await apiSend("DELETE", `ivr-menus/${deleting.id}`);
      toast.success("Menu deleted");
      menus.reload();
    } catch (e) {
      toast.error("Not deleted", { description: errorMessage(e) });
    } finally {
      setDeleting(null);
    }
  }

  return (
    <>
      <PageHeader
        title="IVR menus"
        description="“Press 1 for …” menus for incoming calls. Choose which number plays which menu under Phone numbers."
        actions={
          <Button onClick={() => setEditing({ ...EMPTY })}>
            <PlusIcon data-icon="inline-start" />
            New menu
          </Button>
        }
      />
      {menus.error && !menus.data && <ErrorAlert error={menus.error} title="Could not load menus" />}
      {menus.loading && <LoadingBlock rows={3} />}
      {menus.data?.menus.length === 0 && (
        <EmptyState icon={ListTreeIcon} title="No menus yet">
          Create a menu, then send one of your numbers to it.
        </EmptyState>
      )}
      <div className="grid gap-4 lg:grid-cols-2">
        {menus.data?.menus.map((m) => (
          <Card key={m.id}>
            <CardHeader>
              <CardTitle className="flex items-center gap-2">
                {m.name}
                <Badge variant="outline" className="font-normal">
                  {m.language}
                </Badge>
              </CardTitle>
              <CardDescription className="line-clamp-2">{m.prompt}</CardDescription>
              <CardAction className="flex gap-1">
                <ListenButton text={m.prompt} language={m.language} voice={m.voice} />
                <Button variant="ghost" size="icon-sm" aria-label={`Edit ${m.name}`} onClick={() => setEditing({ ...m })}>
                  <PencilIcon />
                </Button>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`Duplicate ${m.name}`}
                  title="Duplicate: start a new menu from this one (recordings carry over while the wording stays the same)"
                  onClick={() => setEditing({ ...m, id: undefined, name: `${m.name} (copy)`.slice(0, 100) })}
                >
                  <CopyIcon />
                </Button>
                <Button variant="ghost" size="icon-sm" aria-label={`Delete ${m.name}`} onClick={() => setDeleting(m)}>
                  <Trash2Icon />
                </Button>
              </CardAction>
            </CardHeader>
            <CardContent>
              <ul className="grid gap-1.5 text-sm">
                {m.options.map((o) => (
                  <li key={o.digit} className="flex items-baseline gap-2">
                    <kbd className="inline-flex size-6 shrink-0 items-center justify-center rounded border bg-muted font-mono text-xs">{o.digit}</kbd>
                    <span className="font-medium">{o.label}</span>
                    <span className="truncate text-muted-foreground">{describeAction(o.action, targets)}</span>
                  </li>
                ))}
                <li className="flex items-baseline gap-2 text-muted-foreground">
                  <span className="inline-flex h-6 shrink-0 items-center text-xs">No key:</span>
                  <span className="truncate">{describeAction(m.no_input, targets)}</span>
                </li>
              </ul>
            </CardContent>
          </Card>
        ))}
      </div>
      <MenuEditor draft={editing} onClose={() => setEditing(null)} onSaved={menus.reload} targets={targets} languages={languages} />
      <AlertDialog open={!!deleting} onOpenChange={(o) => !o && setDeleting(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {deleting?.name}?</AlertDialogTitle>
            <AlertDialogDescription>Calls already made keep their record. A menu still used by a number or another menu cannot be deleted.</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction onClick={() => void remove()}>Delete</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
