"use client";

import { createContext, useContext } from "react";

import { useApi } from "@/hooks/use-api";
import type { Me } from "@/lib/types";

interface MeState {
  me: Me | undefined;
  loading: boolean;
  reload: () => void;
}

const MeContext = createContext<MeState>({ me: undefined, loading: true, reload: () => {} });

/** Loads /v1/me once for the whole app (sidebar, pages, role checks). */
export function MeProvider({ children }: { children: React.ReactNode }) {
  const me = useApi<Me>("me");
  return <MeContext value={{ me: me.data, loading: me.loading, reload: me.reload }}>{children}</MeContext>;
}

export function useMe() {
  return useContext(MeContext);
}

/** Can change the organisation's settings, people and keys. */
export function canManage(me: Me | undefined): boolean {
  return !!me && (me.platform || me.role === "org_admin");
}

export const ROLE_LABEL: Record<string, string> = {
  super_admin: "Platform admin",
  org_admin: "Admin",
  staff: "Staff",
  root: "Root key",
  api_key: "API key",
};
