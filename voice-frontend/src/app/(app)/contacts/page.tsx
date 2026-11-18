"use client";

import { useEffect, useState } from "react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { ChevronLeftIcon, ChevronRightIcon, ContactRoundIcon, FileSpreadsheetIcon, PlusIcon, SearchIcon, XIcon } from "lucide-react";

import { canManage, useMe } from "@/components/account/me-provider";
import { EmptyState, ErrorAlert, InterestBadge, LoadingBlock, PageHeader } from "@/components/common";
import { ContactDialog } from "@/components/contact-form";
import { SheetImport } from "@/components/sheet-import";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/hooks/use-api";
import { apiSend } from "@/lib/api";
import { relative } from "@/lib/format";
import { CONTACT_COLUMNS, type CheckedRow } from "@/lib/lead-import";
import { formatPhone } from "@/lib/phone";
import { cn } from "@/lib/utils";
import type { ContactList } from "@/lib/types";

const PAGE = 50;

/** A checked sheet row as the import API takes it. */
function toContact(r: CheckedRow) {
  const { phone, name, location, email, notes, tags } = r.values;
  return {
    phone,
    name,
    location,
    email,
    notes,
    tags: (tags ?? "")
      .split(/[,;]/)
      .map((t) => t.trim())
      .filter(Boolean),
    details: r.details,
  };
}

export default function ContactsPage() {
  const router = useRouter();
  const { me } = useMe();
  const manage = canManage(me);
  const [typed, setTyped] = useState("");
  const [q, setQ] = useState("");
  const [tag, setTag] = useState<string>();
  const [offset, setOffset] = useState(0);
  const [adding, setAdding] = useState(false);
  const [importing, setImporting] = useState(false);

  // Search as you type, once typing pauses.
  useEffect(() => {
    const t = setTimeout(() => {
      setQ(typed.trim());
      setOffset(0);
    }, 300);
    return () => clearTimeout(t);
  }, [typed]);

  const query = new URLSearchParams({ limit: String(PAGE), offset: String(offset) });
  if (q) query.set("q", q);
  if (tag) query.set("tag", tag);
  const list = useApi<ContactList>(`contacts?${query}`);
  const total = list.data?.total ?? 0;
  const filtered = !!q || !!tag;

  return (
    <>
      <PageHeader
        title="Contacts"
        description="Everyone you call, once per phone number. Open a contact to see every call with them, from any agent."
        actions={
          manage && (
            <>
              <Button variant="outline" onClick={() => setImporting(true)}>
                <FileSpreadsheetIcon data-icon="inline-start" />
                Import
              </Button>
              <Button onClick={() => setAdding(true)}>
                <PlusIcon data-icon="inline-start" />
                Add contact
              </Button>
            </>
          )
        }
      />

      <div className="mb-4 grid gap-3">
        <div className="relative max-w-md">
          <SearchIcon className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input className="pl-8" placeholder="Search name, place or phone" value={typed} onChange={(e) => setTyped(e.target.value)} aria-label="Search contacts" />
        </div>
        {!!list.data?.tags.length && (
          <div className="flex flex-wrap gap-1.5">
            {list.data.tags.map((t) => (
              <button
                key={t.tag}
                type="button"
                onClick={() => {
                  setTag(tag === t.tag ? undefined : t.tag);
                  setOffset(0);
                }}
              >
                <Badge variant={tag === t.tag ? "default" : "outline"} className={cn("cursor-pointer gap-1 font-normal", tag !== t.tag && "hover:bg-muted")}>
                  {t.tag}
                  <span className="tabular-nums opacity-70">{t.contacts}</span>
                  {tag === t.tag && <XIcon className="size-3" />}
                </Badge>
              </button>
            ))}
          </div>
        )}
      </div>

      {list.error && !list.data && <ErrorAlert error={list.error} title="Could not load contacts" />}
      {list.loading && <LoadingBlock rows={5} />}
      {list.data && list.data.contacts.length === 0 && (
        <EmptyState icon={ContactRoundIcon} title={filtered ? "No contacts match" : "No contacts yet"}>
          {filtered ? "Try another search or tag." : "Add people one by one, or import an Excel or CSV file with their phone numbers."}
        </EmptyState>
      )}
      {list.data && list.data.contacts.length > 0 && (
        <Card className="py-0">
          <CardContent className="px-0">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className="pl-4">Name</TableHead>
                  <TableHead>Phone</TableHead>
                  <TableHead className="hidden md:table-cell">Location</TableHead>
                  <TableHead className="hidden lg:table-cell">Tags</TableHead>
                  <TableHead className="text-right">Calls</TableHead>
                  <TableHead className="hidden sm:table-cell">Last result</TableHead>
                  <TableHead className="hidden pr-4 text-right md:table-cell">Last call</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {list.data.contacts.map((c) => (
                  <TableRow key={c.id} className="cursor-pointer" onClick={() => router.push(`/contacts/${c.id}`)}>
                    <TableCell className="max-w-48 truncate pl-4 font-medium">
                      <Link href={`/contacts/${c.id}`} className="hover:underline" onClick={(e) => e.stopPropagation()}>
                        {c.name || <span className="font-normal text-muted-foreground">No name</span>}
                      </Link>
                    </TableCell>
                    <TableCell className="tabular-nums">{formatPhone(c.phone)}</TableCell>
                    <TableCell className="hidden max-w-48 truncate text-muted-foreground md:table-cell">{c.location ?? "—"}</TableCell>
                    <TableCell className="hidden lg:table-cell">
                      <div className="flex max-w-64 flex-wrap gap-1">
                        {c.tags.slice(0, 4).map((t) => (
                          <Badge key={t} variant="secondary" className="font-normal">
                            {t}
                          </Badge>
                        ))}
                        {c.tags.length > 4 && <span className="text-xs text-muted-foreground">+{c.tags.length - 4}</span>}
                      </div>
                    </TableCell>
                    <TableCell className="text-right tabular-nums">{c.calls}</TableCell>
                    <TableCell className="hidden sm:table-cell">
                      <InterestBadge level={c.last_interest} />
                    </TableCell>
                    <TableCell className="hidden pr-4 text-right text-sm text-muted-foreground md:table-cell">{c.last_call_at ? relative(c.last_call_at) : "Never"}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      )}
      {total > PAGE && (
        <div className="mt-4 flex items-center justify-end gap-2 text-sm">
          <span className="text-muted-foreground">
            {offset + 1}–{Math.min(offset + PAGE, total)} of {total}
          </span>
          <Button variant="outline" size="icon" aria-label="Previous page" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - PAGE))}>
            <ChevronLeftIcon />
          </Button>
          <Button variant="outline" size="icon" aria-label="Next page" disabled={offset + PAGE >= total} onClick={() => setOffset(offset + PAGE)}>
            <ChevronRightIcon />
          </Button>
        </div>
      )}

      <ContactDialog open={adding} onOpenChange={setAdding} onSaved={(c) => router.push(`/contacts/${c.id}`)} />
      <SheetImport
        open={importing}
        onOpenChange={setImporting}
        title="Import contacts"
        description="A number already in Contacts is not copied: its empty fields are filled in and new tags added. Other columns are kept as extra details."
        fields={CONTACT_COLUMNS}
        templateName="contacts-template"
        onImport={async (rows) => {
          const res = await apiSend<{ created: number; merged: number; errors: { row: number; error: string }[] }>("POST", "contacts/import", {
            contacts: rows.map(toContact),
          });
          list.reload();
          return {
            message: `${res.created} added, ${res.merged} updated`,
            errors: res.errors,
          };
        }}
      />
    </>
  );
}
