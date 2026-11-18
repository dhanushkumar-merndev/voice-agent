"use client";

import { useState } from "react";
import { PencilIcon, PlusIcon, Trash2Icon, UsersIcon } from "lucide-react";
import { toast } from "sonner";

import { ROLE_LABEL, canManage, useMe } from "@/components/account/me-provider";
import { EmptyState, ErrorAlert, LoadingBlock, PageHeader } from "@/components/common";
import { HoldSoundCard } from "@/components/team/hold-sound-card";
import { SharingCard } from "@/components/team/sharing-card";
import { TeamsCard } from "@/components/team/teams-card";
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
import { Card, CardContent } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import { relative, toE164 } from "@/lib/format";
import type { Role, User } from "@/lib/types";

type Draft = {
  display_name: string;
  username: string;
  password: string;
  role: Role;
  phone: string;
  active: boolean;
};

const EMPTY: Draft = { display_name: "", username: "", password: "", role: "staff", phone: "", active: true };

function PersonDialog({
  open,
  onOpenChange,
  editing,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  editing: User | null;
  onSaved: () => void;
}) {
  const { me } = useMe();
  const [d, setD] = useState<Draft>(EMPTY);
  const [busy, setBusy] = useState(false);
  const [lastOpen, setLastOpen] = useState<string | null>(null);
  // Reset the form each time it opens, for a new person or the one being edited.
  const key = open ? (editing?.id ?? "new") : null;
  if (key !== lastOpen) {
    setLastOpen(key);
    if (key)
      setD(
        editing
          ? { display_name: editing.display_name, username: editing.username, password: "", role: editing.role, phone: editing.phone ?? "", active: editing.active }
          : EMPTY,
      );
  }
  const isSelf = !!editing && editing.id === me?.user?.id;
  const set = <K extends keyof Draft>(k: K, v: Draft[K]) => setD((x) => ({ ...x, [k]: v }));

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    const phone = d.phone.trim() ? toE164(d.phone) : null;
    try {
      if (editing) {
        await apiSend("PUT", `users/${editing.id}`, {
          display_name: d.display_name.trim(),
          role: d.role,
          phone,
          active: d.active,
          ...(d.password ? { password: d.password } : {}),
        });
        toast.success("Saved");
      } else {
        await apiSend("POST", "users", {
          display_name: d.display_name.trim(),
          username: d.username.trim(),
          password: d.password,
          role: d.role,
          phone,
        });
        toast.success(`${d.display_name.trim()} added`, { description: `They sign in as ${d.username.trim().toLowerCase()}.` });
      }
      onSaved();
      onOpenChange(false);
    } catch (err) {
      toast.error("Not saved", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  const passwordOk = editing ? d.password === "" || d.password.length >= 8 : d.password.length >= 8;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>{editing ? `Edit ${editing.display_name}` : "Add a person"}</DialogTitle>
            <DialogDescription>
              Staff take and make calls. Admins also manage agents, knowledge, the team and API keys.
            </DialogDescription>
          </DialogHeader>
          <div className="grid gap-2">
            <Label htmlFor="p-name">Name</Label>
            <Input id="p-name" required maxLength={100} autoFocus value={d.display_name} onChange={(e) => set("display_name", e.target.value)} />
          </div>
          <div className="grid gap-2">
            <Label htmlFor="p-user">Username</Label>
            <Input
              id="p-user"
              required
              disabled={!!editing}
              autoCapitalize="none"
              spellCheck={false}
              pattern="[A-Za-z0-9][A-Za-z0-9._\-]{2,63}"
              title="3-64 letters, digits, dot, dash or underscore"
              value={d.username}
              onChange={(e) => set("username", e.target.value)}
            />
          </div>
          <div className="grid gap-2">
            <Label htmlFor="p-pass">{editing ? "New password (leave empty to keep)" : "Password"}</Label>
            <Input
              id="p-pass"
              type="password"
              autoComplete="new-password"
              required={!editing}
              minLength={editing && !d.password ? undefined : 8}
              maxLength={128}
              value={d.password}
              onChange={(e) => set("password", e.target.value)}
            />
          </div>
          <div className="grid gap-4 sm:grid-cols-2">
            <div className="grid gap-2">
              <Label>Role</Label>
              <Select value={d.role} onValueChange={(v) => set("role", v as Role)} disabled={isSelf}>
                <SelectTrigger className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="staff">Staff</SelectItem>
                  <SelectItem value="org_admin">Admin</SelectItem>
                </SelectContent>
              </Select>
            </div>
            <div className="grid gap-2">
              <Label htmlFor="p-phone">Mobile</Label>
              <Input id="p-phone" type="tel" inputMode="tel" placeholder="98765 43210" value={d.phone} onChange={(e) => set("phone", e.target.value)} />
            </div>
          </div>
          <p className="-mt-2 text-xs text-muted-foreground">
            The mobile rings when this person accepts or places a call. Customers only ever see your business number.
          </p>
          {editing && !isSelf && (
            <div className="flex items-center justify-between gap-4 rounded-md border p-3">
              <div>
                <Label htmlFor="p-active">Can sign in</Label>
                <p className="text-xs text-muted-foreground">Turning this off signs them out everywhere.</p>
              </div>
              <Switch id="p-active" checked={d.active} onCheckedChange={(v) => set("active", v)} />
            </div>
          )}
          <DialogFooter>
            <Button type="submit" disabled={busy || !d.display_name.trim() || (!editing && !d.username.trim()) || !passwordOk}>
              {busy ? "Saving…" : editing ? "Save" : "Add"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export default function TeamPage() {
  const { me } = useMe();
  const users = useApi<{ users: User[] }>("users");
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState<User | null>(null);

  async function remove(u: User) {
    try {
      await apiSend("DELETE", `users/${u.id}`);
      toast.success(`${u.display_name} removed`);
      users.reload();
    } catch (err) {
      toast.error("Not removed", { description: errorMessage(err) });
    }
  }

  if (me && !canManage(me)) {
    return <ErrorAlert error="Only admins can manage the team." title="Not available" />;
  }

  return (
    <>
      <PageHeader
        title="Team"
        description={`People who sign in to ${me?.org.name ?? "this organisation"}.`}
        actions={
          <Button
            onClick={() => {
              setEditing(null);
              setOpen(true);
            }}
          >
            <PlusIcon data-icon="inline-start" />
            Add person
          </Button>
        }
      />
      {users.error && !users.data && <ErrorAlert error={users.error} title="Could not load the team" />}
      {users.loading && <LoadingBlock rows={3} />}
      {users.data?.users.length === 0 && (
        <EmptyState icon={UsersIcon} title="No one yet">
          Add an admin or staff member. They sign in with the username and password you set.
        </EmptyState>
      )}
      {!!users.data?.users.length && (
        <Card className="py-0">
          <CardContent className="px-0">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className="pl-4">Name</TableHead>
                  <TableHead>Role</TableHead>
                  <TableHead className="hidden md:table-cell">Mobile</TableHead>
                  <TableHead className="hidden md:table-cell">Last sign-in</TableHead>
                  <TableHead className="w-24 pr-4" />
                </TableRow>
              </TableHeader>
              <TableBody>
                {users.data.users.map((u) => (
                  <TableRow key={u.id} className={u.active ? undefined : "text-muted-foreground"}>
                    <TableCell className="pl-4">
                      <div className="font-medium">{u.display_name}</div>
                      <div className="text-xs text-muted-foreground">@{u.username}</div>
                    </TableCell>
                    <TableCell>
                      <div className="flex flex-wrap gap-1">
                        <Badge variant={u.role === "org_admin" ? "default" : "secondary"}>{ROLE_LABEL[u.role]}</Badge>
                        {!u.active && <Badge variant="outline">Disabled</Badge>}
                      </div>
                    </TableCell>
                    <TableCell className="hidden tabular-nums md:table-cell">{u.phone ?? <span className="text-muted-foreground">Not set</span>}</TableCell>
                    <TableCell className="hidden md:table-cell">{u.last_login_at ? relative(u.last_login_at) : "Never"}</TableCell>
                    <TableCell className="pr-4">
                      <div className="flex justify-end gap-1">
                        <Button
                          variant="ghost"
                          size="icon"
                          aria-label={`Edit ${u.display_name}`}
                          onClick={() => {
                            setEditing(u);
                            setOpen(true);
                          }}
                        >
                          <PencilIcon />
                        </Button>
                        {u.id !== me?.user?.id && (
                          <AlertDialog>
                            <AlertDialogTrigger asChild>
                              <Button variant="ghost" size="icon" aria-label={`Remove ${u.display_name}`}>
                                <Trash2Icon />
                              </Button>
                            </AlertDialogTrigger>
                            <AlertDialogContent>
                              <AlertDialogHeader>
                                <AlertDialogTitle>Remove {u.display_name}?</AlertDialogTitle>
                                <AlertDialogDescription>
                                  They are signed out and cannot sign in again. Their past calls stay. To keep the account for later, turn off &ldquo;Can sign in&rdquo; instead.
                                </AlertDialogDescription>
                              </AlertDialogHeader>
                              <AlertDialogFooter>
                                <AlertDialogCancel>Keep</AlertDialogCancel>
                                <AlertDialogAction onClick={() => void remove(u)}>Remove</AlertDialogAction>
                              </AlertDialogFooter>
                            </AlertDialogContent>
                          </AlertDialog>
                        )}
                      </div>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      )}
      {me?.org.features.staff_calling && users.data && (
        <TeamsCard
          people={
            // The platform admin belongs to no organisation, but may answer this one's calls.
            me.user?.role === "super_admin"
              ? [
                  ...users.data.users,
                  {
                    ...me.user,
                    display_name: `${me.user.display_name} (you)`,
                    active: true,
                    last_login_at: null,
                    created_at: "",
                  },
                ]
              : users.data.users
          }
        />
      )}
      {me?.org.features.staff_calling && <HoldSoundCard />}
      <SharingCard />
      <PersonDialog open={open} onOpenChange={setOpen} editing={editing} onSaved={users.reload} />
    </>
  );
}
