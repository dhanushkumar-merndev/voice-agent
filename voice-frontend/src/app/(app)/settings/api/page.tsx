"use client";

import { useState } from "react";
import { CheckIcon, CopyIcon, KeyRoundIcon, PlusIcon } from "lucide-react";
import { toast } from "sonner";

import { canManage, useMe } from "@/components/account/me-provider";
import { EmptyState, ErrorAlert, LoadingBlock, PageHeader } from "@/components/common";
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
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import { relative } from "@/lib/format";
import type { ApiKey } from "@/lib/types";

const ACCESS = {
  read: { scopes: ["read"], label: "Read only", hint: "See calls, transcripts, agents and usage." },
  call: { scopes: ["read", "call"], label: "Read and place calls", hint: "Also start, end and rate calls." },
  manage: { scopes: ["read", "call", "manage"], label: "Full access", hint: "Also change agents and knowledge bases." },
} as const;

type Access = keyof typeof ACCESS;

function accessOf(scopes: string[]): string {
  if (scopes.includes("manage")) return ACCESS.manage.label;
  if (scopes.includes("call")) return ACCESS.call.label;
  return ACCESS.read.label;
}

function CopyButton({ text, label = "Copy" }: { text: string; label?: string }) {
  const [done, setDone] = useState(false);
  return (
    <Button
      type="button"
      variant="outline"
      size="sm"
      onClick={async () => {
        await navigator.clipboard.writeText(text);
        setDone(true);
        setTimeout(() => setDone(false), 1500);
      }}
    >
      {done ? <CheckIcon data-icon="inline-start" /> : <CopyIcon data-icon="inline-start" />}
      {done ? "Copied" : label}
    </Button>
  );
}

function Snippet({ code }: { code: string }) {
  return (
    <div className="relative">
      <pre className="overflow-x-auto rounded-md bg-muted p-3 pr-24 text-xs leading-relaxed">
        <code>{code}</code>
      </pre>
      <div className="absolute top-2 right-2">
        <CopyButton text={code} />
      </div>
    </div>
  );
}

export default function ApiKeysPage() {
  const { me } = useMe();
  const keys = useApi<{ keys: ApiKey[] }>("api-keys");
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [access, setAccess] = useState<Access>("call");
  const [busy, setBusy] = useState(false);
  const [created, setCreated] = useState<ApiKey | null>(null);

  async function create(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      const key = await apiSend<ApiKey>("POST", "api-keys", { name: name.trim(), scopes: ACCESS[access].scopes });
      setCreated(key);
      setName("");
      keys.reload();
    } catch (err) {
      toast.error("Not created", { description: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  async function revoke(k: ApiKey) {
    try {
      await apiSend("DELETE", `api-keys/${k.id}`);
      toast.success(`"${k.name}" revoked`, { description: "It stopped working immediately." });
      keys.reload();
    } catch (err) {
      toast.error("Not revoked", { description: errorMessage(err) });
    }
  }

  if (me && !canManage(me)) {
    return <ErrorAlert error="Only admins can manage API keys." title="Not available" />;
  }

  const base = me?.api_base_url ?? "https://your-server";
  const apiDisabled = me && !me.org.features.api;

  return (
    <>
      <PageHeader
        title="API keys"
        description="Let your own software, or an AI assistant through MCP, use this organisation's calls and agents."
        actions={
          <Dialog
            open={open}
            onOpenChange={(o) => {
              setOpen(o);
              if (!o) setCreated(null);
            }}
          >
            <DialogTrigger asChild>
              <Button disabled={!!apiDisabled}>
                <PlusIcon data-icon="inline-start" />
                New key
              </Button>
            </DialogTrigger>
            <DialogContent>
              {created?.key ? (
                <div className="grid gap-4">
                  <DialogHeader>
                    <DialogTitle>Copy your key now</DialogTitle>
                    <DialogDescription>This is the only time it is shown. Store it somewhere safe; if it is lost, revoke it and make a new one.</DialogDescription>
                  </DialogHeader>
                  <div className="flex items-center gap-2">
                    <Input readOnly value={created.key} className="font-mono text-xs" onFocus={(e) => e.target.select()} />
                    <CopyButton text={created.key} />
                  </div>
                  <DialogFooter>
                    <Button onClick={() => setOpen(false)}>Done</Button>
                  </DialogFooter>
                </div>
              ) : (
                <form onSubmit={create} className="grid gap-4">
                  <DialogHeader>
                    <DialogTitle>New API key</DialogTitle>
                    <DialogDescription>Give each app or person its own key, so you can revoke one without breaking the others.</DialogDescription>
                  </DialogHeader>
                  <div className="grid gap-2">
                    <Label htmlFor="key-name">Name</Label>
                    <Input id="key-name" autoFocus required maxLength={100} placeholder="CRM integration" value={name} onChange={(e) => setName(e.target.value)} />
                  </div>
                  <div className="grid gap-2">
                    <Label>Access</Label>
                    <Select value={access} onValueChange={(v) => setAccess(v as Access)}>
                      <SelectTrigger className="w-full">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {(Object.keys(ACCESS) as Access[]).map((a) => (
                          <SelectItem key={a} value={a}>
                            {ACCESS[a].label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    <p className="text-xs text-muted-foreground">{ACCESS[access].hint}</p>
                  </div>
                  <DialogFooter>
                    <Button type="submit" disabled={busy || !name.trim()}>
                      {busy ? "Creating…" : "Create key"}
                    </Button>
                  </DialogFooter>
                </form>
              )}
            </DialogContent>
          </Dialog>
        }
      />
      {apiDisabled && (
        <ErrorAlert error="API access is not enabled for this organisation. Ask the platform admin to turn it on." title="API access is off" />
      )}
      {keys.error && !keys.data && <ErrorAlert error={keys.error} title="Could not load keys" />}
      {keys.loading && <LoadingBlock rows={2} />}
      {keys.data?.keys.length === 0 && (
        <EmptyState icon={KeyRoundIcon} title="No keys yet">
          Create one to call the API from your own software.
        </EmptyState>
      )}
      {!!keys.data?.keys.length && (
        <Card className="mb-6 py-0">
          <CardContent className="px-0">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className="pl-4">Name</TableHead>
                  <TableHead>Access</TableHead>
                  <TableHead className="hidden md:table-cell">Last used</TableHead>
                  <TableHead className="w-28 pr-4" />
                </TableRow>
              </TableHeader>
              <TableBody>
                {keys.data.keys.map((k) => (
                  <TableRow key={k.id} className={k.revoked_at ? "text-muted-foreground" : undefined}>
                    <TableCell className="pl-4">
                      <div className="font-medium">{k.name}</div>
                      <div className="font-mono text-xs text-muted-foreground">{k.prefix}…</div>
                    </TableCell>
                    <TableCell>
                      {k.revoked_at ? <Badge variant="outline">Revoked {relative(k.revoked_at)}</Badge> : <Badge variant="secondary">{accessOf(k.scopes)}</Badge>}
                    </TableCell>
                    <TableCell className="hidden md:table-cell">{k.last_used_at ? relative(k.last_used_at) : "Never"}</TableCell>
                    <TableCell className="pr-4 text-right">
                      {!k.revoked_at && (
                        <AlertDialog>
                          <AlertDialogTrigger asChild>
                            <Button variant="ghost" size="sm">
                              Revoke
                            </Button>
                          </AlertDialogTrigger>
                          <AlertDialogContent>
                            <AlertDialogHeader>
                              <AlertDialogTitle>Revoke &ldquo;{k.name}&rdquo;?</AlertDialogTitle>
                              <AlertDialogDescription>Anything using this key stops working immediately. This cannot be undone.</AlertDialogDescription>
                            </AlertDialogHeader>
                            <AlertDialogFooter>
                              <AlertDialogCancel>Keep it</AlertDialogCancel>
                              <AlertDialogAction onClick={() => void revoke(k)}>Revoke</AlertDialogAction>
                            </AlertDialogFooter>
                          </AlertDialogContent>
                        </AlertDialog>
                      )}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      )}
      <Card>
        <CardHeader>
          <CardTitle>Using a key</CardTitle>
          <CardDescription>Send it as a Bearer token. Every request only sees this organisation.</CardDescription>
        </CardHeader>
        <CardContent className="grid gap-3">
          <Snippet code={`curl ${base}/v1/calls?limit=5 \\\n  -H "Authorization: Bearer vk_your_key"`} />
          <Snippet
            code={`curl -X POST ${base}/v1/calls \\\n  -H "Authorization: Bearer vk_your_key" \\\n  -H "Content-Type: application/json" \\\n  -d '{"to": "+919876543210", "lead_name": "Ravi", "agent_id": "<agent id>"}'`}
          />
        </CardContent>
      </Card>
      <Card className="mt-6">
        <CardHeader>
          <CardTitle>Connect an AI assistant (MCP)</CardTitle>
          <CardDescription>
            Claude, Cursor and other MCP clients can list agents, place calls, read transcripts and summaries, and see live calls. A key with Read access only gets the read
            tools; placing or ending calls needs Read and place calls.
          </CardDescription>
        </CardHeader>
        <CardContent className="grid gap-3">
          <p className="text-sm font-medium">Claude Code</p>
          <Snippet code={`claude mcp add --transport http voice ${base}/mcp \\\n  --header "Authorization: Bearer vk_your_key"`} />
          <p className="text-sm font-medium">Other clients (JSON config)</p>
          <Snippet
            code={JSON.stringify({ mcpServers: { voice: { type: "http", url: `${base}/mcp`, headers: { Authorization: "Bearer vk_your_key" } } } }, null, 2)}
          />
          <p className="text-xs text-muted-foreground">
            Tools: list_agents, place_call, get_call, list_calls, hangup_call, list_knowledge_bases, search_knowledge, live_status, list_ivr_menus, get_usage (Full access keys).
          </p>
        </CardContent>
      </Card>
    </>
  );
}
