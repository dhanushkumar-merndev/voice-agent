"use client";

import { Suspense, useState } from "react";
import Link from "next/link";
import { usePathname } from "next/navigation";
import {
  ActivityIcon,
  BookOpenIcon,
  BotIcon,
  GaugeIcon,
  Building2Icon,
  ChevronsUpDownIcon,
  ContactRoundIcon,
  KeyRoundIcon,
  LandmarkIcon,
  LayoutDashboardIcon,
  ListTreeIcon,
  LogOutIcon,
  PhoneCallIcon,
  PhoneIcon,
  PhoneIncomingIcon,
  PhoneOutgoingIcon,
  SmartphoneIcon,
  UsersIcon,
  WalletIcon,
} from "lucide-react";
import { toast } from "sonner";

import { ROLE_LABEL, canManage, useMe } from "@/components/account/me-provider";
import { ChangePasswordDialog } from "@/components/account/change-password";
import { MyPhoneDialog } from "@/components/account/my-phone";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarRail,
} from "@/components/ui/sidebar";
import type { Me } from "@/lib/types";

interface NavItem {
  href: string;
  label: string;
  icon: typeof BotIcon;
  show?: (me: Me | undefined) => boolean;
}

const WORK: NavItem[] = [
  { href: "/", label: "Dashboard", icon: LayoutDashboardIcon },
  { href: "/calls", label: "Calls", icon: PhoneCallIcon },
  { href: "/contacts", label: "Contacts", icon: ContactRoundIcon },
  { href: "/live", label: "Live", icon: ActivityIcon, show: (me) => !!me?.org.features.staff_calling || !!me?.org.features.ivr },
  { href: "/metrics", label: "Metrics", icon: GaugeIcon, show: canManage },
  { href: "/agents", label: "Agents", icon: BotIcon },
  { href: "/knowledge", label: "Knowledge bases", icon: BookOpenIcon },
  { href: "/ivr", label: "IVR menus", icon: ListTreeIcon, show: canManage },
  { href: "/numbers", label: "Phone numbers", icon: PhoneIncomingIcon, show: canManage },
];

const SETTINGS: NavItem[] = [
  { href: "/team", label: "Team", icon: UsersIcon, show: canManage },
  { href: "/billing", label: "Billing", icon: WalletIcon, show: canManage },
  { href: "/settings/api", label: "API keys", icon: KeyRoundIcon, show: canManage },
  { href: "/admin/orgs", label: "Organisations", icon: Building2Icon, show: (me) => !!me?.platform },
  { href: "/admin/numbers", label: "Numbers", icon: PhoneIcon, show: (me) => !!me?.platform },
  { href: "/admin/billing", label: "Billing & rates", icon: LandmarkIcon, show: (me) => !!me?.platform },
];

/** The nav links; the current page is read at request time, so it streams in. */
function NavItems({ items, pathname, me }: { items: NavItem[]; pathname?: string; me: Me | undefined }) {
  const active = (href: string) => pathname !== undefined && (href === "/" ? pathname === "/" : pathname.startsWith(href));
  return items
    .filter((item) => !item.show || item.show(me))
    .map((item) => (
      <SidebarMenuItem key={item.href}>
        <SidebarMenuButton asChild isActive={active(item.href)} tooltip={item.label}>
          <Link href={item.href}>
            <item.icon />
            <span>{item.label}</span>
          </Link>
        </SidebarMenuButton>
      </SidebarMenuItem>
    ));
}

function ActiveNavItems(props: { items: NavItem[]; me: Me | undefined }) {
  return <NavItems {...props} pathname={usePathname()} />;
}

async function switchOrg(orgId: string) {
  const res = await fetch("/api/auth/org", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ org_id: orgId }),
  });
  if (!res.ok) {
    const body = await res.json().catch(() => null);
    toast.error("Could not switch", { description: body?.error?.message });
    return;
  }
  // A full reload so every page refetches for the new organisation.
  // A full page load, so no data from the previous organisation or session survives.
  // eslint-disable-next-line @next/next/no-location-assign-relative-destination
  window.location.assign("/");
}

/** Brand, plus the organisation switcher for the platform admin. */
function OrgHeader({ me }: { me: Me | undefined }) {
  const brand = (
    <>
      <div className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-primary text-primary-foreground">
        <PhoneOutgoingIcon className="size-4" />
      </div>
      <div className="grid min-w-0 flex-1 leading-tight">
        <span className="truncate font-semibold">{me?.org.name ?? "Voice Agents"}</span>
        <span className="truncate text-xs text-muted-foreground">
          {me?.org.status === "suspended" ? "Suspended" : me?.platform ? "Platform admin" : "Voice Agents"}
        </span>
      </div>
    </>
  );
  if (!me?.platform || !me.orgs) {
    return (
      <SidebarMenuButton size="lg" asChild>
        <Link href="/">{brand}</Link>
      </SidebarMenuButton>
    );
  }
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <SidebarMenuButton size="lg" tooltip="Switch organisation">
          {brand}
          <ChevronsUpDownIcon className="ml-auto" />
        </SidebarMenuButton>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-64">
        <DropdownMenuLabel>Organisations</DropdownMenuLabel>
        {me.orgs.map((o) => (
          <DropdownMenuItem key={o.id} disabled={o.id === me.org.id} onSelect={() => void switchOrg(o.id)}>
            <span className="truncate">{o.name}</span>
            {o.status === "suspended" && <span className="ml-auto text-xs text-muted-foreground">suspended</span>}
          </DropdownMenuItem>
        ))}
        <DropdownMenuSeparator />
        <DropdownMenuItem asChild>
          <Link href="/admin/orgs">Manage organisations</Link>
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function AppSidebar() {
  const { me } = useMe();
  const [passwordOpen, setPasswordOpen] = useState(false);
  const [phoneOpen, setPhoneOpen] = useState(false);

  async function logout() {
    await fetch("/api/auth/logout", { method: "POST" });
    // A full page load, so no data from the previous organisation or session survives.
    // eslint-disable-next-line @next/next/no-location-assign-relative-destination
    window.location.assign("/login");
  }

  const name = me?.user?.display_name ?? ROLE_LABEL[me?.role ?? ""] ?? "Signed in";
  const settings = SETTINGS.filter((i) => !i.show || i.show(me));

  return (
    <Sidebar collapsible="icon">
      <SidebarHeader>
        <SidebarMenu>
          <SidebarMenuItem>
            <OrgHeader me={me} />
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>
      <SidebarContent>
        <SidebarGroup>
          <SidebarGroupContent>
            <SidebarMenu>
              <Suspense fallback={<NavItems items={WORK} me={me} />}>
                <ActiveNavItems items={WORK} me={me} />
              </Suspense>
            </SidebarMenu>
          </SidebarGroupContent>
        </SidebarGroup>
        {settings.length > 0 && (
          <SidebarGroup>
            <SidebarGroupLabel>Settings</SidebarGroupLabel>
            <SidebarGroupContent>
              <SidebarMenu>
                <Suspense fallback={<NavItems items={SETTINGS} me={me} />}>
                  <ActiveNavItems items={SETTINGS} me={me} />
                </Suspense>
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
        )}
      </SidebarContent>
      <SidebarFooter>
        <SidebarMenu>
          <SidebarMenuItem>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <SidebarMenuButton size="lg" tooltip={name}>
                  <div className="flex size-8 shrink-0 items-center justify-center rounded-full bg-muted text-sm font-medium">
                    {name.slice(0, 1).toUpperCase()}
                  </div>
                  <div className="grid min-w-0 flex-1 leading-tight">
                    <span className="truncate text-sm">{name}</span>
                    <span className="truncate text-xs text-muted-foreground">{ROLE_LABEL[me?.role ?? ""] ?? ""}</span>
                  </div>
                  <ChevronsUpDownIcon className="ml-auto" />
                </SidebarMenuButton>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="start" side="top" className="w-56">
                {me?.user && (
                  <>
                    <DropdownMenuLabel className="font-normal text-muted-foreground">@{me.user.username}</DropdownMenuLabel>
                    <DropdownMenuItem onSelect={() => setPasswordOpen(true)}>
                      <KeyRoundIcon />
                      Change password
                    </DropdownMenuItem>
                    <DropdownMenuItem onSelect={() => setPhoneOpen(true)}>
                      <SmartphoneIcon />
                      My mobile number
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                  </>
                )}
                <DropdownMenuItem onSelect={() => void logout()}>
                  <LogOutIcon />
                  Sign out
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarFooter>
      <SidebarRail />
      <ChangePasswordDialog open={passwordOpen} onOpenChange={setPasswordOpen} />
      <MyPhoneDialog open={phoneOpen} onOpenChange={setPhoneOpen} />
    </Sidebar>
  );
}
