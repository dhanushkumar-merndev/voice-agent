"use client";

import { useRef, useState } from "react";
import { LoaderIcon, Volume2Icon } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { RecordingControl } from "@/components/recording";
import { errorMessage } from "@/lib/api";
import type { Agent, IvrAction, IvrMenu } from "@/lib/types";

/** What a route can point at, with the lists the picker needs. */
export interface Targets {
  menus: Pick<IvrMenu, "id" | "name">[];
  agents: Pick<Agent, "id" | "name">[];
  teams: { id: string; name: string }[];
}

type Kind = IvrAction["type"];

const KIND_LABEL: Record<Kind, string> = {
  menu: "Play a menu",
  agent: "AI agent",
  team: "Ring a team",
  message: "Say a message and hang up",
  voicemail: "Take a voicemail",
  hangup: "Hang up",
};

/** One line for a route: "AI agent · Front desk". */
export function describeAction(a: IvrAction | null | undefined, t?: Partial<Targets>): string {
  if (!a) return "Not answered";
  const name = (list: { id: string; name: string }[] | undefined, id: string) => list?.find((x) => x.id === id)?.name ?? "deleted";
  switch (a.type) {
    case "menu":
      return `Menu · ${name(t?.menus, a.id)}`;
    case "agent":
      return `AI agent · ${name(t?.agents, a.id)}`;
    case "team":
      return `Team · ${name(t?.teams, a.id)}`;
    case "message":
      return `Message · “${a.text.length > 40 ? `${a.text.slice(0, 40)}…` : a.text}”`;
    case "voicemail":
      return "Voicemail";
    case "hangup":
      return "Hang up";
  }
}

function blank(kind: Kind, t: Targets): IvrAction | null {
  switch (kind) {
    case "menu":
      return t.menus[0] ? { type: "menu", id: t.menus[0].id } : null;
    case "agent":
      return t.agents[0] ? { type: "agent", id: t.agents[0].id } : null;
    case "team":
      return t.teams[0] ? { type: "team", id: t.teams[0].id } : null;
    case "message":
      return { type: "message", text: "" };
    case "voicemail":
      return { type: "voicemail" };
    case "hangup":
      return { type: "hangup" };
  }
}

/**
 * Picks what happens: a menu, an agent, a team, a message, voicemail or
 * hang up. `exclude` hides a menu (the one being edited, for no-input).
 */
export function ActionPicker({
  value,
  onChange,
  targets,
  allowNone,
  excludeMenu,
  idPrefix,
}: {
  value: IvrAction | null;
  onChange: (a: IvrAction | null) => void;
  targets: Targets;
  /** Offer "Not answered" (a number with no route). */
  allowNone?: boolean;
  excludeMenu?: string;
  idPrefix: string;
}) {
  const menus = targets.menus.filter((m) => m.id !== excludeMenu);
  const t = { ...targets, menus };
  const kinds: Kind[] = ["menu", "agent", "team", "message", "voicemail", "hangup"];
  const available = (k: Kind) => (k === "menu" ? menus.length > 0 : k === "agent" ? t.agents.length > 0 : k === "team" ? t.teams.length > 0 : true);
  const kind = value?.type ?? "none";

  return (
    <div className="grid gap-2">
      <Select
        value={kind}
        onValueChange={(k) => onChange(k === "none" ? null : blank(k as Kind, t))}
      >
        <SelectTrigger className="w-full" id={`${idPrefix}-kind`} aria-label="What happens">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {allowNone && <SelectItem value="none">Not answered</SelectItem>}
          {kinds.map((k) => (
            <SelectItem key={k} value={k} disabled={!available(k)}>
              {KIND_LABEL[k]}
              {!available(k) && " (none yet)"}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      {value && (value.type === "menu" || value.type === "agent" || value.type === "team") && (
        <Select value={value.id} onValueChange={(id) => onChange({ ...value, id })}>
          <SelectTrigger className="w-full" aria-label="Which one">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {(value.type === "menu" ? t.menus : value.type === "agent" ? t.agents : t.teams).map((x) => (
              <SelectItem key={x.id} value={x.id}>
                {x.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
      {value?.type === "agent" && (
        <Input
          placeholder="First words (optional), e.g. Hello, thanks for calling Sunrise Clinic."
          maxLength={100}
          value={value.greeting ?? ""}
          onChange={(e) => onChange({ ...value, greeting: e.target.value || undefined })}
          aria-label="Agent's first words"
        />
      )}
      {value?.type === "message" && (
        <Textarea
          placeholder="We are open Monday to Saturday, 9 am to 6 pm. Thank you for calling."
          maxLength={500}
          rows={2}
          value={value.text}
          onChange={(e) => onChange({ ...value, text: e.target.value })}
          aria-label="Message"
        />
      )}
      {value?.type === "message" && value.text.trim() && <RecordingControl text={value.text} />}
      {value?.type === "voicemail" && (
        <Input
          placeholder="Custom prompt (optional); default: “Please leave your message after the tone.”"
          maxLength={300}
          value={value.prompt ?? ""}
          onChange={(e) => onChange({ ...value, prompt: e.target.value || undefined })}
          aria-label="Voicemail prompt"
        />
      )}
      {value?.type === "voicemail" && (
        <RecordingControl text={value.prompt?.trim() || "Please leave your message after the tone. Press hash or hang up when you are done."} />
      )}
    </div>
  );
}

/** Whether an action is complete enough to save. */
export function actionReady(a: IvrAction | null): boolean {
  if (!a) return true;
  if (a.type === "message") return a.text.trim().length > 0;
  return true;
}

/** Plays a line as callers will hear it (made once, then cached). */
export function ListenButton({ text, language, voice }: { text: string; language: string; voice?: string | null }) {
  const [busy, setBusy] = useState(false);
  const audio = useRef<HTMLAudioElement | null>(null);

  async function play() {
    setBusy(true);
    try {
      const res = await fetch("/api/v1/ivr-menus/preview", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ text, language, voice: voice || undefined }),
      });
      if (!res.ok) {
        const body = await res.json().catch(() => null);
        throw new Error(body?.error?.message ?? `HTTP ${res.status}`);
      }
      const url = URL.createObjectURL(await res.blob());
      audio.current?.pause();
      audio.current = new Audio(url);
      audio.current.onended = () => URL.revokeObjectURL(url);
      await audio.current.play();
    } catch (e) {
      toast.error("Could not play", { description: errorMessage(e) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Button type="button" variant="outline" size="sm" onClick={() => void play()} disabled={busy || !text.trim()}>
      {busy ? <LoaderIcon className="animate-spin" data-icon="inline-start" /> : <Volume2Icon data-icon="inline-start" />}
      Listen
    </Button>
  );
}
