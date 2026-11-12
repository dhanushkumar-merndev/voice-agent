"use client";

import { useEffect, useRef, useState } from "react";
import { Music2Icon, PauseIcon, PhoneIcon, PlayIcon } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import { cn } from "@/lib/utils";

type HoldSound = "music" | "ringing";

const OPTIONS: { value: HoldSound; label: string; hint: string; icon: typeof Music2Icon }[] = [
  { value: "music", label: "Music", hint: "Soft piano loop", icon: Music2Icon },
  { value: "ringing", label: "Ringing tone", hint: "Like a phone ringing", icon: PhoneIcon },
];

/** What callers and staff hear while a call connects, with a Listen button for each. */
export function HoldSoundCard() {
  const current = useApi<{ hold_sound: HoldSound }>("hold-sound");
  const [saving, setSaving] = useState<HoldSound | null>(null);
  const [playing, setPlaying] = useState<HoldSound | null>(null);
  const audio = useRef<HTMLAudioElement | null>(null);

  useEffect(() => () => audio.current?.pause(), []);

  async function choose(value: HoldSound) {
    if (value === current.data?.hold_sound) return;
    setSaving(value);
    try {
      await apiSend("PUT", "hold-sound", { hold_sound: value });
      current.reload();
      toast.success(value === "music" ? "Callers will hear music while connecting" : "Callers will hear a ringing tone while connecting");
    } catch (e) {
      toast.error("Not saved", { description: errorMessage(e) });
    } finally {
      setSaving(null);
    }
  }

  function listen(value: HoldSound) {
    audio.current?.pause();
    if (playing === value) {
      setPlaying(null);
      return;
    }
    const a = new Audio(`/api/v1/hold-sound/preview/${value}`);
    a.onended = () => setPlaying(null);
    a.onerror = () => {
      setPlaying(null);
      toast.error("Could not play");
    };
    audio.current = a;
    setPlaying(value);
    a.play().catch(() => setPlaying(null));
  }

  const selected = current.data?.hold_sound;
  return (
    <Card className="mt-6">
      <CardHeader>
        <CardTitle>Waiting sound</CardTitle>
        <CardDescription>What callers hear while waiting for a team member, and what you hear while the customer&apos;s phone rings.</CardDescription>
      </CardHeader>
      <CardContent className="grid gap-3 sm:grid-cols-2">
        {current.error && !current.data && <p className="text-sm text-destructive sm:col-span-2">{errorMessage(current.error)}</p>}
        {OPTIONS.map((o) => {
          const active = selected === o.value;
          return (
            <div
              key={o.value}
              className={cn("flex items-center gap-3 rounded-lg border p-3 transition-colors", active ? "border-primary bg-primary/5" : "hover:bg-muted/50")}
            >
              <button
                type="button"
                role="radio"
                aria-checked={active}
                disabled={!current.data || saving !== null}
                onClick={() => choose(o.value)}
                className="flex min-w-0 flex-1 items-center gap-3 text-left disabled:cursor-default"
              >
                <span className={cn("flex size-4 shrink-0 items-center justify-center rounded-full border", active && "border-primary")}>
                  {active && <span className="size-2 rounded-full bg-primary" />}
                </span>
                <o.icon className="size-4 shrink-0 text-muted-foreground" />
                <span className="min-w-0">
                  <span className="block text-sm font-medium">{o.label}</span>
                  <span className="block truncate text-xs text-muted-foreground">{saving === o.value ? "Saving…" : o.hint}</span>
                </span>
              </button>
              <Button type="button" size="sm" variant="ghost" onClick={() => listen(o.value)} aria-label={`${playing === o.value ? "Stop" : "Listen to"} ${o.label}`}>
                {playing === o.value ? <PauseIcon data-icon="inline-start" /> : <PlayIcon data-icon="inline-start" />}
                {playing === o.value ? "Stop" : "Listen"}
              </Button>
            </div>
          );
        })}
      </CardContent>
    </Card>
  );
}
