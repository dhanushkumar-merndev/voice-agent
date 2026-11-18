"use client";

import { useState } from "react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { ArrowLeftIcon, PencilIcon, PhoneIncomingIcon, PhoneOutgoingIcon, Trash2Icon } from "lucide-react";
import { toast } from "sonner";

import { canManage, useMe } from "@/components/account/me-provider";
import { ErrorAlert, InterestBadge, LoadingBlock, PageHeader, StatusBadge } from "@/components/common";
import { ContactDialog } from "@/components/contact-form";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import { dateTime, duration, humanize, relative } from "@/lib/format";
import { formatPhone } from "@/lib/phone";
import type { ContactCall, ContactDetail } from "@/lib/types";

/** Shown first among a call's fields, like a CRM row. */
const KEY_FIELDS = ["event_date", "occasion", "guests", "location", "city"];

/** "2026-11-27" → "27 Nov 2026"; anything else unchanged. */
function niceDate(s: string): string {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(s)) return s;
  const d = new Date(`${s}T00:00:00Z`);
  return Number.isNaN(d.getTime()) ? s : d.toLocaleDateString("en-IN", { day: "numeric", month: "short", year: "numeric", timeZone: "UTC" });
}

function value(v: unknown): string {
  if (v === null || v === undefined || v === "") return "";
  if (typeof v === "string") return niceDate(v);
  if (Array.isArray(v)) return v.map(String).join(", ");
  if (typeof v === "object") return JSON.stringify(v);
  return String(v);
}

export function ContactView({ id }: { id: string }) {
  const router = useRouter();
  const { me } = useMe();
  const manage = canManage(me);
  const contact = useApi<ContactDetail>(`contacts/${id}`);
  const [editing, setEditing] = useState(false);

  async function remove() {
    try {
      await apiSend("DELETE", `contacts/${id}`);
      toast.success("Contact deleted");
      router.push("/contacts");
    } catch (e) {
      toast.error("Not deleted", { description: errorMessage(e) });
    }
  }

  if (contact.loading) return <LoadingBlock rows={4} />;
  const c = contact.data;
  if (!c) return <ErrorAlert error={contact.error ?? "Contact not found"} title="Could not load the contact" />;
  const details = Object.entries(c.details);

  return (
    <>
      <Link href="/contacts" className="mb-2 inline-flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground">
        <ArrowLeftIcon className="size-4" />
        Contacts
      </Link>
      <PageHeader
        title={c.name || formatPhone(c.phone)}
        description={`${formatPhone(c.phone)} · ${c.calls} call${c.calls === 1 ? "" : "s"}${c.last_call_at ? ` · last ${relative(c.last_call_at)}` : ""}`}
        actions={
          manage && (
            <>
              <Button variant="outline" onClick={() => setEditing(true)}>
                <PencilIcon data-icon="inline-start" />
                Edit
              </Button>
              <AlertDialog>
                <AlertDialogTrigger asChild>
                  <Button variant="ghost" className="text-destructive">
                    <Trash2Icon data-icon="inline-start" />
                    Delete
                  </Button>
                </AlertDialogTrigger>
                <AlertDialogContent>
                  <AlertDialogHeader>
                    <AlertDialogTitle>Delete {c.name || formatPhone(c.phone)}?</AlertDialogTitle>
                    <AlertDialogDescription>The contact is removed. Their calls, recordings and transcripts stay in Calls.</AlertDialogDescription>
                  </AlertDialogHeader>
                  <AlertDialogFooter>
                    <AlertDialogCancel>Cancel</AlertDialogCancel>
                    <AlertDialogAction onClick={remove}>Delete</AlertDialogAction>
                  </AlertDialogFooter>
                </AlertDialogContent>
              </AlertDialog>
            </>
          )
        }
      />

      <div className="grid gap-4 lg:grid-cols-[20rem_1fr]">
        <Card className="content-start lg:self-start">
          <CardHeader>
            <CardTitle>Details</CardTitle>
            <CardDescription>
              Added {relative(c.created_at)} {c.source === "manual" ? "by hand" : c.source === "import" ? "from a file" : "from a campaign"}
            </CardDescription>
          </CardHeader>
          <CardContent>
            <dl className="grid gap-3 text-sm">
              <Item label="Phone">
                <span className="tabular-nums">{formatPhone(c.phone)}</span>
              </Item>
              <Item label="Location">{c.location}</Item>
              <Item label="Email">{c.email && <a href={`mailto:${c.email}`} className="hover:underline">{c.email}</a>}</Item>
              {c.tags.length > 0 && (
                <Item label="Tags">
                  <div className="flex flex-wrap gap-1">
                    {c.tags.map((t) => (
                      <Badge key={t} variant="secondary" className="font-normal">
                        {t}
                      </Badge>
                    ))}
                  </div>
                </Item>
              )}
              {details.map(([k, v]) => (
                <Item key={k} label={humanize(k)}>
                  {niceDate(v)}
                </Item>
              ))}
              {c.notes && (
                <Item label="Notes">
                  <span className="whitespace-pre-wrap">{c.notes}</span>
                </Item>
              )}
            </dl>
          </CardContent>
        </Card>

        <div className="grid content-start gap-3">
          <h2 className="text-sm font-medium text-muted-foreground">Calls</h2>
          {c.history.length === 0 ? (
            <Card>
              <CardContent className="py-6 text-center text-sm text-muted-foreground">No calls with this number yet.</CardContent>
            </Card>
          ) : (
            c.history.map((h) => <CallCard key={h.call_id} call={h} />)
          )}
        </div>
      </div>

      <ContactDialog contact={c} open={editing} onOpenChange={setEditing} onSaved={(saved) => contact.setData({ ...saved, history: c.history, campaigns: c.campaigns })} />
    </>
  );
}

function Item({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="grid gap-0.5">
      <dt className="text-xs text-muted-foreground">{label}</dt>
      <dd className="break-words">{children || <span className="text-muted-foreground">—</span>}</dd>
    </div>
  );
}

function CallCard({ call }: { call: ContactCall }) {
  const fields = Object.entries(call.fields).filter(([k, v]) => k !== "call_outcome" && value(v));
  fields.sort(([a], [b]) => {
    const ia = KEY_FIELDS.indexOf(a);
    const ib = KEY_FIELDS.indexOf(b);
    return (ia < 0 ? 99 : ia) - (ib < 0 ? 99 : ib);
  });
  const Icon = call.direction === "inbound" ? PhoneIncomingIcon : PhoneOutgoingIcon;
  return (
    <Link href={`/calls/${call.call_id}`} className="group">
      <Card className="gap-3 py-4 transition-colors group-hover:border-foreground/20">
        <CardContent className="grid gap-3 px-4">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5 text-sm">
            <Icon className="size-4 text-muted-foreground" aria-label={call.direction === "inbound" ? "Incoming" : "Outgoing"} />
            <span className="font-medium group-hover:underline">{dateTime(call.created_at)}</span>
            <span className="text-muted-foreground">
              {call.handled_by === "ai" ? (call.agent_name ?? "AI agent") : humanize(call.handled_by)}
              {call.duration_secs ? ` · ${duration(call.duration_secs)}` : ""}
            </span>
            <StatusBadge status={call.status} />
            <span className="ml-auto flex items-center gap-2">
              {call.outcome && <Badge variant="outline">{value(call.outcome)}</Badge>}
              <InterestBadge level={call.interest_level} />
            </span>
          </div>
          {fields.length > 0 && (
            <dl className="grid grid-cols-2 gap-x-4 gap-y-2 text-sm sm:grid-cols-3 xl:grid-cols-4">
              {fields.map(([k, v]) => (
                <div key={k} className="min-w-0">
                  <dt className="text-xs text-muted-foreground">{humanize(k)}</dt>
                  <dd className="truncate">{value(v)}</dd>
                </div>
              ))}
            </dl>
          )}
          {call.summary && <p className="text-sm text-muted-foreground">{call.summary}</p>}
        </CardContent>
      </Card>
    </Link>
  );
}
