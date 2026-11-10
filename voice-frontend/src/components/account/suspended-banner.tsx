"use client";

import { BanIcon } from "lucide-react";

import { useMe } from "@/components/account/me-provider";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";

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
