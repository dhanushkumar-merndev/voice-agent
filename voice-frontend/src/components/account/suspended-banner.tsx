"use client";

import { BanIcon, WalletIcon } from "lucide-react";

import { canManage, useMe } from "@/components/account/me-provider";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { rupees } from "@/lib/format";

/** Shown while the organisation is suspended: everything is read-only. */
export function SuspendedBanner() {
  const { me } = useMe();
  if (me?.org.status !== "suspended") return null;
  return (
    <Alert variant="destructive" className="mb-4">
      <BanIcon />
      <AlertTitle>This organisation is suspended</AlertTitle>
      <AlertDescription>
        {me.platform
          ? "You are viewing it as the platform admin. Resume it from Organisations."
          : "You can view calls and settings, but nothing can be changed and no calls can be made. Contact the platform admin."}
      </AlertDescription>
    </Alert>
  );
}

/** Shown when calls are paused for money, and to admins when money runs low. */
export function BillingBanner() {
  const { me } = useMe();
  const b = me?.billing;
  if (!b || me.org.status === "suspended") return null;
  const admin = canManage(me);
  const where = me.platform ? "Add money under Billing & rates." : admin ? "Ask the platform admin to add money." : "Tell your admin.";
  if (b.blocked) {
    return (
      <Alert variant="destructive" className="mb-4">
        <WalletIcon />
        <AlertTitle>New calls are paused</AlertTitle>
        <AlertDescription>
          {b.mode === "prepaid" ? "The balance is used up." : "The credit limit is used up."} {where}
        </AlertDescription>
      </Alert>
    );
  }
  if (b.low && admin) {
    return (
      <Alert className="mb-4">
        <WalletIcon />
        <AlertTitle>Running low</AlertTitle>
        <AlertDescription>
          {b.available !== null && b.available !== undefined ? `${rupees(b.available)} left to spend. ` : ""}
          Calls pause when it runs out. {where}
        </AlertDescription>
      </Alert>
    );
  }
  return null;
}
