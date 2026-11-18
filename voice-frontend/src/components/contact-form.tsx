"use client";

import { useState } from "react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { apiSend, errorMessage } from "@/lib/api";
import { normalizePhone } from "@/lib/phone";
import type { Contact } from "@/lib/types";

/** Add a contact, or edit `contact`. */
export function ContactDialog({
  contact,
  open,
  onOpenChange,
  onSaved,
}: {
  contact?: Omit<Contact, "campaigns">;
  open: boolean;
  onOpenChange: (o: boolean) => void;
  onSaved: (c: Contact) => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>{open && <ContactFormBody contact={contact} onSaved={onSaved} onDone={() => onOpenChange(false)} />}</DialogContent>
    </Dialog>
  );
}

function ContactFormBody({ contact, onSaved, onDone }: { contact?: Omit<Contact, "campaigns">; onSaved: (c: Contact) => void; onDone: () => void }) {
  const [phone, setPhone] = useState(contact?.phone ?? "");
  const [name, setName] = useState(contact?.name ?? "");
  const [location, setLocation] = useState(contact?.location ?? "");
  const [email, setEmail] = useState(contact?.email ?? "");
  const [tags, setTags] = useState(contact?.tags.join(", ") ?? "");
  const [notes, setNotes] = useState(contact?.notes ?? "");
  const [busy, setBusy] = useState(false);
  const checked = phone.trim() ? normalizePhone(phone) : undefined;

  async function save(e: React.FormEvent) {
    e.preventDefault();
    if (!checked?.phone) return;
    setBusy(true);
    const body = {
      phone: checked.phone,
      name,
      location,
      email,
      notes,
      tags: tags
        .split(",")
        .map((t) => t.trim())
        .filter(Boolean),
      details: contact?.details ?? {},
    };
    try {
      const saved = contact ? await apiSend<Contact>("PUT", `contacts/${contact.id}`, body) : await apiSend<Contact>("POST", "contacts", body);
      toast.success(contact ? "Contact saved" : "Contact added");
      onSaved(saved);
      onDone();
    } catch (err) {
      toast.error(contact ? "Not saved" : "Not added", { description: errorMessage(err) });
      setBusy(false);
    }
  }

  return (
    <form onSubmit={save} className="grid gap-4">
      <DialogHeader>
        <DialogTitle>{contact ? "Edit contact" : "Add contact"}</DialogTitle>
        <DialogDescription>One contact per phone number. Their calls with any agent show on their page.</DialogDescription>
      </DialogHeader>
      <div className="grid gap-4 sm:grid-cols-2">
        <div className="grid gap-2">
          <Label htmlFor="c-phone">Phone</Label>
          <Input id="c-phone" autoFocus required inputMode="tel" placeholder="98765 43210" value={phone} onChange={(e) => setPhone(e.target.value)} aria-invalid={!!checked?.error} />
          {checked?.error ? (
            <p className="text-xs text-destructive">{checked.error}</p>
          ) : checked?.phone && checked.phone !== phone.trim() ? (
            <p className="text-xs text-muted-foreground">Saved as {checked.phone}</p>
          ) : null}
        </div>
        <div className="grid gap-2">
          <Label htmlFor="c-name">Name</Label>
          <Input id="c-name" maxLength={100} placeholder="Priya Sharma" value={name} onChange={(e) => setName(e.target.value)} />
        </div>
        <div className="grid gap-2">
          <Label htmlFor="c-location">Location</Label>
          <Input id="c-location" maxLength={200} placeholder="Baner, Pune" value={location} onChange={(e) => setLocation(e.target.value)} />
        </div>
        <div className="grid gap-2">
          <Label htmlFor="c-email">Email</Label>
          <Input id="c-email" type="email" maxLength={200} value={email} onChange={(e) => setEmail(e.target.value)} />
        </div>
      </div>
      <div className="grid gap-2">
        <Label htmlFor="c-tags">Tags</Label>
        <Input id="c-tags" placeholder="wedding, expo 2026" value={tags} onChange={(e) => setTags(e.target.value)} />
        <p className="text-xs text-muted-foreground">Comma-separated. Filter the list by tag, or pick a tag when starting a campaign.</p>
      </div>
      <div className="grid gap-2">
        <Label htmlFor="c-notes">Notes</Label>
        <Textarea id="c-notes" rows={3} maxLength={2000} value={notes} onChange={(e) => setNotes(e.target.value)} />
      </div>
      <DialogFooter>
        <Button type="submit" disabled={busy || !checked?.phone}>
          {busy ? "Saving…" : contact ? "Save" : "Add contact"}
        </Button>
      </DialogFooter>
    </form>
  );
}
