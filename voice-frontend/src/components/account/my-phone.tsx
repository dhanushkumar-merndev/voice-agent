"use client";

import { useState } from "react";
import { toast } from "sonner";

import { useMe } from "@/components/account/me-provider";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { apiSend, errorMessage } from "@/lib/api";
import { toE164 } from "@/lib/format";

/** Your own mobile: the phone rung when you accept a call or press Call. */
export function MyPhoneDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const { me, reload } = useMe();
  const [phone, setPhone] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const value = phone ?? me?.user?.phone ?? "";

  async function save(next: string | null) {
    setBusy(true);
    try {
      await apiSend("PUT", "me/phone", { phone: next });
      toast.success(next ? "Mobile number saved" : "Mobile number removed", {
        description: next ? "Calls you accept or place ring this phone." : undefined,
      });
      setPhone(null);
      reload();
      onOpenChange(false);
    } catch (err) {
      toast.error("Not saved", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(o) => {
        if (!o) setPhone(null);
        onOpenChange(o);
      }}
    >
      <DialogContent>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void save(value.trim() ? toE164(value) : null);
          }}
          className="grid gap-4"
        >
          <DialogHeader>
            <DialogTitle>My mobile number</DialogTitle>
            <DialogDescription>
              When you press Call or accept a waiting call, your business number rings this phone; answer it to talk. Customers never see this number.
            </DialogDescription>
          </DialogHeader>
          <div className="grid gap-2">
            <Label htmlFor="my-phone">Mobile</Label>
            <Input id="my-phone" type="tel" inputMode="tel" autoComplete="tel" placeholder="+91 98765 43210" value={value} onChange={(e) => setPhone(e.target.value)} />
          </div>
          <DialogFooter className="gap-2">
            {me?.user?.phone && (
              <Button type="button" variant="ghost" disabled={busy} onClick={() => void save(null)}>
                Remove
              </Button>
            )}
            <Button type="submit" disabled={busy || !value.trim()}>
              {busy ? "Saving…" : "Save"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
