"use client";

import { useEffect, useRef, useState } from "react";
import { LoaderIcon, MicIcon, UploadIcon, XIcon } from "lucide-react";
import { toast } from "sonner";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";

export interface LineRecording {
  id: string;
  text: string;
  duration_ms: number;
  updated_at: string;
}

/** How the server matches a line: lower case, spaces collapsed. */
export function textKey(text: string): string {
  return text.split(/\s+/).filter(Boolean).join(" ").toLowerCase();
}

const CHANGED = "recordings-changed";
const MAX_SECS = 120;

/** Any audio file the browser can play → 8 kHz mono 16-bit WAV (phone quality), base64. */
export async function toPhoneWav(file: File): Promise<string> {
  const ctx = new AudioContext();
  let decoded: AudioBuffer;
  try {
    decoded = await ctx.decodeAudioData(await file.arrayBuffer());
  } catch {
    throw new Error("This file could not be read as audio.");
  } finally {
    void ctx.close();
  }
  if (decoded.duration > MAX_SECS) throw new Error(`The recording is longer than ${MAX_SECS} seconds.`);
  const frames = Math.max(1, Math.ceil(decoded.duration * 8000));
  const offline = new OfflineAudioContext(1, frames, 8000);
  const src = offline.createBufferSource();
  src.buffer = decoded;
  src.connect(offline.destination);
  src.start();
  const pcm = (await offline.startRendering()).getChannelData(0);

  const data = new DataView(new ArrayBuffer(44 + pcm.length * 2));
  const ascii = (at: number, s: string) => [...s].forEach((c, i) => data.setUint8(at + i, c.charCodeAt(0)));
  ascii(0, "RIFF");
  data.setUint32(4, 36 + pcm.length * 2, true);
  ascii(8, "WAVEfmt ");
  data.setUint32(16, 16, true);
  data.setUint16(20, 1, true);
  data.setUint16(22, 1, true);
  data.setUint32(24, 8000, true);
  data.setUint32(28, 16000, true);
  data.setUint16(32, 2, true);
  data.setUint16(34, 16, true);
  ascii(36, "data");
  data.setUint32(40, pcm.length * 2, true);
  pcm.forEach((v, i) => data.setInt16(44 + i * 2, Math.max(-1, Math.min(1, v)) * 0x7fff, true));

  const bytes = new Uint8Array(data.buffer);
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
}

/**
 * Upload your own recording for a line (a real voice instead of the synthesized one).
 * It plays wherever this exact text is spoken; edit the text and the synthesized voice is used again.
 */
export function RecordingControl({ text }: { text: string }) {
  const list = useApi<{ recordings: LineRecording[] }>("recordings");
  const { reload } = list;
  const input = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    window.addEventListener(CHANGED, reload);
    return () => window.removeEventListener(CHANGED, reload);
  }, [reload]);

  const key = textKey(text);
  const rec = key ? list.data?.recordings.find((r) => textKey(r.text) === key) : undefined;

  async function upload(file: File) {
    setBusy(true);
    try {
      const audio = await toPhoneWav(file);
      await apiSend("POST", "recordings", { text: text.trim(), audio });
      window.dispatchEvent(new Event(CHANGED));
      toast.success("Recording saved", { description: "Callers hear it wherever this exact line is spoken." });
    } catch (e) {
      toast.error("Recording not saved", { description: errorMessage(e) });
    } finally {
      setBusy(false);
      if (input.current) input.current.value = "";
    }
  }

  async function remove() {
    if (!rec) return;
    setBusy(true);
    try {
      await apiSend("DELETE", `recordings/${rec.id}`);
      window.dispatchEvent(new Event(CHANGED));
      toast.success("Recording removed", { description: "The synthesized voice is used again." });
    } catch (e) {
      toast.error("Not removed", { description: errorMessage(e) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <span className="inline-flex items-center gap-1">
      <input
        ref={input}
        type="file"
        accept="audio/*"
        hidden
        onChange={(e) => {
          const f = e.target.files?.[0];
          if (f) void upload(f);
        }}
      />
      {rec ? (
        <>
          <Badge variant="secondary" title="Callers hear your recording for this line">
            <MicIcon />
            Recorded · {(rec.duration_ms / 1000).toFixed(1)} s
          </Badge>
          <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => input.current?.click()}>
            {busy ? <LoaderIcon className="animate-spin" data-icon="inline-start" /> : null}
            Replace
          </Button>
          <Button type="button" size="icon-sm" variant="ghost" disabled={busy} onClick={() => void remove()} aria-label="Remove recording">
            <XIcon />
          </Button>
        </>
      ) : (
        <Button type="button" size="sm" variant="ghost" disabled={busy || !key} onClick={() => input.current?.click()} title="Use your own recording for this line">
          {busy ? <LoaderIcon className="animate-spin" data-icon="inline-start" /> : <UploadIcon data-icon="inline-start" />}
          Upload recording
        </Button>
      )}
    </span>
  );
}
