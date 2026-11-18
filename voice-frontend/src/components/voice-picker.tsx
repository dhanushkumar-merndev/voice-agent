"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import { CheckIcon, LoaderIcon, PlayIcon, SearchIcon, SquareIcon, TriangleAlertIcon } from "lucide-react";
import { toast } from "sonner";

import { useMe } from "@/components/account/me-provider";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { apiSend, errorMessage } from "@/lib/api";
import { languageName, relative } from "@/lib/format";
import type { Options, TtsModel, TtsVoice } from "@/lib/types";

const DEFAULT = "default";
const ALL = "all";

export interface VoiceChoice {
  voice: string | null;
  model: string | null;
}

interface Sample {
  model: string;
  voice: string;
  language: string;
  text?: string;
}

const keyOf = (s: Sample) => `${s.model}|${s.voice}|${s.language}|${s.text ?? ""}`;

/** Plays voice samples (as callers hear them: 8 kHz phone audio). Clips are
 *  kept for the page's life, so a second play is instant and free. */
function usePlayer() {
  const cache = useRef(new Map<string, string>());
  const audio = useRef<HTMLAudioElement | null>(null);
  const [loading, setLoading] = useState<string | null>(null);
  const [playing, setPlaying] = useState<string | null>(null);

  useEffect(() => {
    const clips = cache.current;
    return () => {
      audio.current?.pause();
      clips.forEach((url) => URL.revokeObjectURL(url));
    };
  }, []);

  function stop() {
    audio.current?.pause();
    setPlaying(null);
  }

  async function play(s: Sample) {
    const key = keyOf(s);
    if (playing === key) return stop();
    stop();
    let url = cache.current.get(key);
    if (!url) {
      setLoading(key);
      try {
        const res = await fetch("/api/v1/voices/preview", {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(s),
        });
        if (!res.ok) {
          const body = await res.json().catch(() => null);
          throw new Error(body?.error?.message ?? `HTTP ${res.status}`);
        }
        url = URL.createObjectURL(await res.blob());
        cache.current.set(key, url);
      } catch (e) {
        toast.error("Could not play the sample", { description: errorMessage(e) });
        return;
      } finally {
        setLoading(null);
      }
    }
    const a = new Audio(url);
    audio.current = a;
    a.onended = () => setPlaying((p) => (p === key ? null : p));
    setPlaying(key);
    await a.play().catch(() => setPlaying(null));
  }

  return { play, stop, state: (s: Sample) => (loading === keyOf(s) ? "loading" : playing === keyOf(s) ? "playing" : "idle") };
}

type Player = ReturnType<typeof usePlayer>;

function PlayButton({ player, sample, label }: { player: Player; sample: Sample | null; label?: string }) {
  const st = sample ? player.state(sample) : "idle";
  const icon = st === "loading" ? <LoaderIcon className="animate-spin" /> : st === "playing" ? <SquareIcon /> : <PlayIcon />;
  if (label) {
    return (
      <Button type="button" variant="outline" size="sm" disabled={!sample || st === "loading"} onClick={() => sample && void player.play(sample)}>
        {icon}
        {st === "playing" ? "Stop" : label}
      </Button>
    );
  }
  return (
    <Button
      type="button"
      variant="outline"
      size="icon-sm"
      aria-label={st === "playing" ? "Stop" : "Play sample"}
      disabled={!sample || st === "loading"}
      onClick={() => sample && void player.play(sample)}
    >
      {icon}
    </Button>
  );
}

/** The language a voice demonstrates in: the agent's, else the filter's,
 *  else the voice's first. */
function demoLanguage(v: TtsVoice, agentLanguage: string, filter: string): string {
  if (agentLanguage !== "auto" && v.languages.includes(agentLanguage)) return agentLanguage;
  if (filter !== ALL && v.languages.includes(filter)) return filter;
  return v.languages[0] ?? "en-IN";
}

/** "Simran · conversation". */
function voiceLabel(v: TtsVoice): string {
  return v.style ? `${v.name} · ${v.style}` : v.name;
}

/** Picks the agent's TTS model and voice, with a spoken sample of each. */
export function VoicePicker({
  options,
  language,
  greeting,
  value,
  onChange,
}: {
  options: Options;
  /** The agent's language (`auto` or BCP-47). */
  language: string;
  /** The agent's greeting, for "Hear my greeting". */
  greeting: string;
  value: VoiceChoice;
  onChange: (v: VoiceChoice) => void;
}) {
  const player = usePlayer();
  const [open, setOpen] = useState(false);
  const catalog = useMemo(() => options.tts_catalog ?? [], [options.tts_catalog]);
  const current = useMemo(() => {
    if (!value.voice) return null;
    const m = catalog.find((c) => c.model === value.model) ?? catalog.find((c) => c.voices.some((v) => v.id === value.voice));
    const v = m?.voices.find((x) => x.id === value.voice);
    return m && v ? { model: m, voice: v } : null;
  }, [catalog, value]);

  // What plays for the chosen voice (or the language's own default voice).
  const chosenSample = (text?: string): Sample | null => {
    if (current) {
      const lang = demoLanguage(current.voice, language, ALL);
      return { model: current.model.model, voice: current.voice.id, language: lang, text };
    }
    const code = language === "auto" ? options.fallback_language : language;
    const def = options.languages.find((l) => l.code === code) ?? options.languages.find((l) => l.code === options.fallback_language);
    return def ? { model: def.model, voice: def.speaker, language: def.code, text } : null;
  };

  const singleLanguageOnAuto = language === "auto" && current && !current.model.multilingual;
  const retired = current && current.model.retired.includes(current.voice.id);

  return (
    <div className="grid gap-2">
      <Label>Voice</Label>
      <div className="flex flex-wrap items-center gap-2 rounded-lg border p-2">
        <div className="min-w-0 flex-1 px-1">
          {current ? (
            <>
              <p className="truncate text-sm font-medium">{voiceLabel(current.voice)}</p>
              <p className="truncate text-xs text-muted-foreground">
                {current.model.label} · {current.voice.languages.length > 3 ? "all languages" : current.voice.languages.map(languageName).join(", ")}
              </p>
            </>
          ) : value.voice ? (
            <>
              <p className="truncate text-sm font-medium">{value.voice}</p>
              <p className="truncate text-xs text-muted-foreground">{value.model ?? "model unknown"}</p>
            </>
          ) : (
            <>
              <p className="text-sm font-medium">Default</p>
              <p className="text-xs text-muted-foreground">The best voice for each language, switching with the caller</p>
            </>
          )}
        </div>
        <PlayButton player={player} sample={chosenSample()} />
        <Button type="button" variant="outline" size="sm" onClick={() => setOpen(true)}>
          Choose voice
        </Button>
      </div>
      {greeting.trim() && (
        <div>
          <PlayButton player={player} sample={chosenSample(greeting.trim())} label="Hear my greeting" />
        </div>
      )}
      {singleLanguageOnAuto && (
        <p className="flex items-start gap-1.5 text-xs text-amber-600 dark:text-amber-400">
          <TriangleAlertIcon className="mt-0.5 size-3.5 shrink-0" />
          This voice is made for {current.voice.languages.map(languageName).join(" and ")}, but the language is Auto-detect: it keeps speaking if the caller switches language. Pick
          a Bulbul v3 voice (speaks every language) or Default.
        </p>
      )}
      {retired && (
        <p className="flex items-start gap-1.5 text-xs text-amber-600 dark:text-amber-400">
          <TriangleAlertIcon className="mt-0.5 size-3.5 shrink-0" />
          Sarvam no longer lists this voice; calls may fail. Pick another one.
        </p>
      )}
      <VoiceDialog
        open={open}
        onOpenChange={setOpen}
        options={options}
        language={language}
        value={value}
        player={player}
        onPick={(v) => {
          onChange(v);
          setOpen(false);
        }}
      />
    </div>
  );
}

function VoiceDialog({
  open,
  onOpenChange,
  ...rest
}: {
  open: boolean;
  onOpenChange: (o: boolean) => void;
  options: Options;
  language: string;
  value: VoiceChoice;
  player: Player;
  onPick: (v: VoiceChoice) => void;
}) {
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => {
        if (!o) rest.player.stop();
        onOpenChange(o);
      }}
    >
      <DialogContent className="flex max-h-[85vh] flex-col gap-3 sm:max-w-2xl">
        {/* Mounted only while open, so every opening starts fresh. */}
        <VoiceDialogBody {...rest} />
      </DialogContent>
    </Dialog>
  );
}

function VoiceDialogBody({
  options,
  language,
  value,
  player,
  onPick,
}: {
  options: Options;
  language: string;
  value: VoiceChoice;
  player: Player;
  onPick: (v: VoiceChoice) => void;
}) {
  const catalog = options.tts_catalog ?? [];
  const [tab, setTab] = useState<string>(value.voice ? (value.model ?? catalog[0]?.model ?? DEFAULT) : DEFAULT);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<string>(language === "auto" ? ALL : language);

  const model: TtsModel | undefined = catalog.find((m) => m.model === tab);
  const voices = useMemo(() => {
    if (!model) return [];
    const q = query.trim().toLowerCase();
    return model.voices.filter((v) => (filter === ALL || v.languages.includes(filter)) && (!q || v.id.includes(q) || v.style.includes(q) || v.name.toLowerCase().includes(q)));
  }, [model, query, filter]);
  const languages = model?.languages ?? options.languages.map((l) => l.code);

  return (
    <>
      <DialogHeader>
        <DialogTitle>Choose a voice</DialogTitle>
        <DialogDescription>Press play to hear each voice the way callers hear it on the phone. The list updates daily from Sarvam.</DialogDescription>
      </DialogHeader>
      <Tabs value={tab} onValueChange={setTab}>
        <TabsList className="w-full">
          <TabsTrigger value={DEFAULT}>Default</TabsTrigger>
          {catalog.map((m) => (
            <TabsTrigger key={m.model} value={m.model}>
              {m.label}
            </TabsTrigger>
          ))}
        </TabsList>
      </Tabs>
      {tab === DEFAULT ? (
        <div className="grid gap-2 overflow-y-auto pr-1">
          <p className="text-xs text-muted-foreground">Each language uses its own voice and the call switches voice when the caller switches language. Best for Auto-detect.</p>
          {options.languages
            .filter((l) => language === "auto" || l.code === language)
            .map((l) => {
              const sample = { model: l.model, voice: l.speaker, language: l.code };
              return (
                <div key={l.code} className="flex items-center gap-3 rounded-md border px-3 py-2">
                  <PlayButton player={player} sample={sample} />
                  <div className="min-w-0 flex-1">
                    <p className="text-sm font-medium">{languageName(l.code)}</p>
                    <p className="truncate text-xs text-muted-foreground">
                      {l.speaker} · {l.model}
                    </p>
                  </div>
                </div>
              );
            })}
          <div className="pt-1">
            <Button type="button" onClick={() => onPick({ voice: null, model: null })}>
              {!value.voice && <CheckIcon data-icon="inline-start" />}
              Use default voices
            </Button>
          </div>
        </div>
      ) : model ? (
        <>
          <p className="text-xs text-muted-foreground">
            {model.about} ₹{model.inr_per_1k_chars} per 1,000 characters spoken.
          </p>
          <div className="flex flex-wrap gap-2">
            <div className="relative min-w-48 flex-1">
              <SearchIcon className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input className="pl-8" placeholder="Search name or style (sales, customer…)" value={query} onChange={(e) => setQuery(e.target.value)} />
            </div>
            <Select value={filter} onValueChange={setFilter}>
              <SelectTrigger className="w-44">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>All languages</SelectItem>
                {languages.map((l) => (
                  <SelectItem key={l} value={l}>
                    {languageName(l)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="grid gap-1.5 overflow-y-auto pr-1">
            {voices.length === 0 && <p className="py-6 text-center text-sm text-muted-foreground">No voice matches.</p>}
            {voices.map((v) => {
              const chosen = value.voice === v.id && (value.model ?? model.model) === model.model;
              const lang = demoLanguage(v, language, filter);
              const gone = model.retired.includes(v.id);
              return (
                <div key={v.id} className={`flex items-center gap-3 rounded-md border px-3 py-2 ${chosen ? "border-primary bg-primary/5" : ""}`}>
                  <PlayButton player={player} sample={{ model: model.model, voice: v.id, language: lang }} />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-medium">
                      {voiceLabel(v)}
                      {gone && (
                        <Badge variant="outline" className="ml-2 text-amber-600">
                          may no longer exist
                        </Badge>
                      )}
                    </p>
                    <p className="truncate font-mono text-xs text-muted-foreground">
                      {v.id} · {model.multilingual ? `sample in ${languageName(lang)}` : v.languages.map(languageName).join(", ")}
                    </p>
                  </div>
                  <Button type="button" size="sm" variant={chosen ? "default" : "outline"} onClick={() => onPick({ voice: v.id, model: model.model })}>
                    {chosen ? <CheckIcon data-icon="inline-start" /> : null}
                    {chosen ? "Chosen" : "Use"}
                  </Button>
                </div>
              );
            })}
          </div>
          <p className="text-xs text-muted-foreground">
            {voices.length} of {model.voices.length} voices
          </p>
        </>
      ) : null}
      <SyncLine />
    </>
  );
}

/** When the voice list was last read from Sarvam; platform admins can
 *  read it again now (new voices then show after reloading the page). */
function SyncLine() {
  const { me } = useMe();
  const [state, setState] = useState<{ when?: string; busy: boolean; note?: string }>({ busy: false });
  const platform = !!me?.platform;

  useEffect(() => {
    if (!platform) return;
    let gone = false;
    fetch("/api/v1/admin/voices", { cache: "no-store" })
      .then((r) => (r.ok ? r.json() : null))
      .then((b) => !gone && setState((s) => ({ ...s, when: b?.last_sync?.fetched_at })))
      .catch(() => {});
    return () => {
      gone = true;
    };
  }, [platform]);

  if (!platform) return null;
  async function refresh() {
    setState((s) => ({ ...s, busy: true }));
    try {
      const r = await apiSend<{ added: Record<string, string[]>; counts: Record<string, number> }>("POST", "admin/voices");
      const added = Object.values(r.added).flat().length;
      setState({ busy: false, when: new Date().toISOString(), note: added ? `${added} new voice(s); reload the page to see them` : "no new voices" });
    } catch (e) {
      setState((s) => ({ ...s, busy: false }));
      toast.error("Voice list not refreshed", { description: errorMessage(e) });
    }
  }
  return (
    <p className="text-xs text-muted-foreground">
      Voice list read from Sarvam {state.when ? relative(state.when) : "not yet"} (daily).{" "}
      <button type="button" className="underline disabled:opacity-50" disabled={state.busy} onClick={() => void refresh()}>
        {state.busy ? "Refreshing…" : "Refresh now"}
      </button>
      {state.note ? ` · ${state.note}` : ""}
    </p>
  );
}
