"use client";

import { useState } from "react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { AlertTriangleIcon, BookOpenIcon, PlusIcon } from "lucide-react";
import { toast } from "sonner";

import { EmptyState, ErrorAlert, LoadingBlock, PageHeader } from "@/components/common";
import { CrawlFields, DEFAULT_PAGES, siteName, startCrawl } from "@/components/kb-crawl";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { useApi } from "@/hooks/use-api";
import { apiSend, errorMessage } from "@/lib/api";
import { bytes, relative } from "@/lib/format";
import type { KnowledgeBase } from "@/lib/types";

export default function KnowledgePage() {
  const router = useRouter();
  const kbs = useApi<{ knowledge_bases: KnowledgeBase[]; embedding_model_ready: boolean }>("knowledge-bases");
  const kbAiTotal = (kbs.data?.knowledge_bases ?? []).reduce((sum, k) => sum + (k.ai_cost_inr ?? 0), 0);
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [from, setFrom] = useState<"empty" | "website">("empty");
  const [url, setUrl] = useState("");
  const [pages, setPages] = useState(DEFAULT_PAGES);
  const site = siteName(url);
  // From a website, the name defaults to the site's domain.
  const finalName = name.trim() || (from === "website" ? site : "");
  const ready = kbs.data?.embedding_model_ready ?? false;

  async function create(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      const kb = await apiSend<{ id: string }>("POST", "knowledge-bases", { name: finalName });
      if (from === "website") {
        try {
          await startCrawl(kb.id, url, pages);
          toast.success(`Knowledge base created, reading ${site}…`);
        } catch (err) {
          toast.error("Created, but the import did not start", { description: errorMessage(err) });
        }
      } else {
        toast.success("Knowledge base created");
      }
      // Next keeps this page mounted (hidden) after navigating, where the
      // dialog's close animation never ends: close it first, then go.
      setOpen(false);
      setBusy(false);
      setName("");
      setUrl("");
      setTimeout(() => router.push(`/knowledge/${kb.id}`), 200);
    } catch (err) {
      toast.error("Not created", { description: errorMessage(err) });
      setBusy(false);
    }
  }

  return (
    <>
      <PageHeader
        title="Knowledge bases"
        description={`Upload price lists, FAQs and brochures, or import a website. They are split into chunks, embedded (bge-m3, 1024-d) and stored in pgvector; agents search them during calls.${
          kbAiTotal > 0 ? ` AI optimising so far: ₹${kbAiTotal.toFixed(2)} across all knowledge bases.` : ""
        }`}
        actions={
          <Dialog open={open} onOpenChange={setOpen}>
            <DialogTrigger asChild>
              <Button>
                <PlusIcon data-icon="inline-start" />
                New knowledge base
              </Button>
            </DialogTrigger>
            <DialogContent>
              <form onSubmit={create} className="grid gap-4">
                <DialogHeader>
                  <DialogTitle>New knowledge base</DialogTitle>
                  <DialogDescription>Group the documents one agent answers from, e.g. one per business or product.</DialogDescription>
                </DialogHeader>
                <Tabs value={from} onValueChange={(v) => setFrom(v as "empty" | "website")}>
                  <TabsList className="w-full">
                    <TabsTrigger value="empty">Empty</TabsTrigger>
                    <TabsTrigger value="website" disabled={!ready}>
                      From a website
                    </TabsTrigger>
                  </TabsList>
                </Tabs>
                {from === "website" && <CrawlFields url={url} pages={pages} onUrl={setUrl} onPages={setPages} autoFocus />}
                <div className="grid gap-2">
                  <Label htmlFor="kb-name">Name</Label>
                  <Input
                    id="kb-name"
                    autoFocus={from === "empty"}
                    required={from === "empty"}
                    maxLength={200}
                    placeholder={from === "website" ? site || "Defaults to the site's name" : "Star Homes projects"}
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                  />
                </div>
                <DialogFooter>
                  <Button type="submit" disabled={busy || !finalName || (from === "website" && !site)}>
                    {busy ? "Creating…" : from === "website" ? "Create and import" : "Create"}
                  </Button>
                </DialogFooter>
              </form>
            </DialogContent>
          </Dialog>
        }
      />
      {kbs.data && !kbs.data.embedding_model_ready && (
        <Alert className="mb-4">
          <AlertTriangleIcon />
          <AlertTitle>Embedding model missing</AlertTitle>
          <AlertDescription>Uploads are disabled until the backend has the bge-m3 model (run scripts/download_models.sh).</AlertDescription>
        </Alert>
      )}
      {kbs.error && !kbs.data && <ErrorAlert error={kbs.error} title="Could not load knowledge bases" />}
      {kbs.loading && <LoadingBlock rows={3} />}
      {kbs.data?.knowledge_bases.length === 0 && (
        <EmptyState icon={BookOpenIcon} title="No knowledge bases yet">
          Create one, then drop in .pdf, .md or .txt files or import a website.
        </EmptyState>
      )}
      <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
        {kbs.data?.knowledge_bases.map((k) => (
          <Link key={k.id} href={`/knowledge/${k.id}`} className="group">
            <Card className="h-full transition-colors group-hover:border-foreground/20">
              <CardHeader>
                <CardTitle className="group-hover:underline">{k.name}</CardTitle>
                <CardDescription>Created {relative(k.created_at)}</CardDescription>
              </CardHeader>
              <CardContent className="grid grid-cols-3 gap-2 text-sm">
                <div>
                  <p className="text-lg font-semibold tabular-nums">
                    {k.ready_documents}
                    {k.documents !== k.ready_documents && <span className="text-sm font-normal text-muted-foreground">/{k.documents}</span>}
                  </p>
                  <p className="text-xs text-muted-foreground">documents</p>
                </div>
                <div>
                  <p className="text-lg font-semibold tabular-nums">{k.chunks}</p>
                  <p className="text-xs text-muted-foreground">chunks</p>
                </div>
                <div>
                  <p className="text-lg font-semibold tabular-nums">{bytes(k.size_bytes)}</p>
                  <p className="text-xs text-muted-foreground">uploaded</p>
                </div>
                {k.ai_cost_inr > 0 && (
                  <p className="col-span-3 text-xs text-muted-foreground">AI optimising: ₹{k.ai_cost_inr.toFixed(2)} in all</p>
                )}
              </CardContent>
            </Card>
          </Link>
        ))}
      </div>
    </>
  );
}
