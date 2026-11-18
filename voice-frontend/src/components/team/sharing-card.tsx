"use client";

import { useState } from "react";
import { toast } from "sonner";

import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";

interface Sharing {
  recording_link_hours: number;
  max_hours: number;
  public_base_url: string;
}

const CHOICES: { hours: number; label: string }[] = [
  { hours: 0, label: "Off: no audio links in PDFs" },
  { hours: 1, label: "1 hour" },
  { hours: 6, label: "6 hours" },
  { hours: 24, label: "1 day" },
  { hours: 72, label: "3 days" },
  { hours: 168, label: "7 days" },
  { hours: 720, label: "30 days" },
];

/** How long the call-audio download link in a shared lead PDF keeps working. */
export function SharingCard() {
  const s = useApi<Sharing>("settings/sharing");
  const [saving, setSaving] = useState(false);
  const hours = s.data?.recording_link_hours;
  const choices = hours === undefined || CHOICES.some((c) => c.hours === hours) ? CHOICES : [...CHOICES, { hours, label: `${hours} hours` }];
  const local = !!s.data && /localhost|127\.0\.0\.1/.test(s.data.public_base_url);

  async function save(value: string) {
    setSaving(true);
    try {
      await apiSend("PUT", "settings/sharing", { recording_link_hours: Number(value) });
      s.reload();
      toast.success(value === "0" ? "Audio links turned off; links already shared stop working" : "Saved");
    } catch (e) {
      toast.error("Not saved", { description: errorMessage(e) });
    } finally {
      setSaving(false);
    }
  }

  return (
    <Card className="mt-6">
      <CardHeader>
        <CardTitle>Audio links in lead PDFs</CardTitle>
        <CardDescription>
          A lead PDF can carry a button to download the call&apos;s audio. Anyone with the PDF can use it until it expires. Making the time shorter, or turning links off, also
          ends links already shared.
        </CardDescription>
      </CardHeader>
      <CardContent className="grid gap-2">
        {s.error && !s.data && <p className="text-sm text-destructive">{errorMessage(s.error)}</p>}
        <div className="flex flex-wrap items-center gap-3">
          <span className="text-sm">Links work for</span>
          <Select value={hours === undefined ? undefined : String(hours)} onValueChange={save} disabled={!s.data || saving}>
            <SelectTrigger className="w-64" aria-label="How long audio links work">
              <SelectValue placeholder="Loading…" />
            </SelectTrigger>
            <SelectContent>
              {choices.map((c) => (
                <SelectItem key={c.hours} value={String(c.hours)}>
                  {c.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        {s.data && (
          <p className="text-xs text-muted-foreground">
            Links open at {s.data.public_base_url}
            {local ? ", which only works on this computer: set a public address on the server first." : ". They stop working if this address changes."}
          </p>
        )}
      </CardContent>
    </Card>
  );
}
