"use client";

import { useMemo, useRef, useState } from "react";
import { AlertTriangleIcon, CheckCircle2Icon, DownloadIcon, FileSpreadsheetIcon, Loader2Icon, XCircleIcon } from "lucide-react";
import { toast } from "sonner";

import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { checkRows, mapHeaders, templateRows, type CheckedRow, type Column } from "@/lib/lead-import";
import { download, readSheet, writeCsv, writeXlsx } from "@/lib/sheet";
import { cn } from "@/lib/utils";

/** Most rows sent at once (the server's limit). */
export const MAX_ROWS = 5000;
const PREVIEW = 300;

/** What the server said about the rows it was sent; `row` is 1-based in the sent order. */
export interface ImportResult {
  message: string;
  errors?: { row: number; error: string }[];
}

/** Downloads the template as .xlsx or .csv. */
export function TemplateButtons({ fields, name }: { fields: Column[]; name: string }) {
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm">
      <span className="text-muted-foreground">Template:</span>
      <Button type="button" variant="outline" size="sm" onClick={() => download(writeXlsx(templateRows(fields), name), `${name}.xlsx`)}>
        <DownloadIcon data-icon="inline-start" />
        Excel
      </Button>
      <Button type="button" variant="outline" size="sm" onClick={() => download(writeCsv(templateRows(fields)), `${name}.csv`)}>
        <DownloadIcon data-icon="inline-start" />
        CSV
      </Button>
    </div>
  );
}

/**
 * Choose a file → every row is checked in the browser (green or red) →
 * the good rows are sent. The server checks them again; its row errors are
 * shown against the sheet's row numbers.
 */
export function SheetImport({
  open,
  onOpenChange,
  title,
  description,
  fields,
  templateName,
  existing,
  extra,
  submitLabel = "Import",
  onImport,
}: {
  open: boolean;
  onOpenChange: (o: boolean) => void;
  title: string;
  description: string;
  fields: Column[];
  templateName: string;
  /** Phones refused as "already in this campaign". */
  existing?: Set<string>;
  /** Extra options shown above the import button. */
  extra?: React.ReactNode;
  submitLabel?: string;
  onImport: (rows: CheckedRow[]) => Promise<ImportResult>;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[90vh] grid-rows-[auto_1fr_auto] sm:max-w-4xl">
        {/* Mounted only while open, so every opening starts clean. */}
        {open && (
          <SheetImportBody
            title={title}
            description={description}
            fields={fields}
            templateName={templateName}
            existing={existing}
            extra={extra}
            submitLabel={submitLabel}
            onImport={onImport}
            onDone={() => onOpenChange(false)}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

function SheetImportBody({
  title,
  description,
  fields,
  templateName,
  existing,
  extra,
  submitLabel,
  onImport,
  onDone,
}: {
  title: string;
  description: string;
  fields: Column[];
  templateName: string;
  existing?: Set<string>;
  extra?: React.ReactNode;
  submitLabel: string;
  onImport: (rows: CheckedRow[]) => Promise<ImportResult>;
  onDone: () => void;
}) {
  const input = useRef<HTMLInputElement>(null);
  const [file, setFile] = useState<string>();
  const [sheet, setSheet] = useState<string[][]>();
  const [readError, setReadError] = useState<string>();
  const [onlyProblems, setOnlyProblems] = useState(false);
  const [busy, setBusy] = useState(false);
  const [serverErrors, setServerErrors] = useState<Map<number, string>>(new Map());
  const [dragging, setDragging] = useState(false);
  // Set after the server refused some rows: the rest are already imported.
  const [finished, setFinished] = useState(false);

  const map = useMemo(() => (sheet ? mapHeaders(sheet[0] ?? [], fields) : undefined), [sheet, fields]);
  const rows = useMemo(() => (sheet && map ? checkRows(sheet, fields, map, existing) : []), [sheet, map, fields, existing]);
  const good = rows.filter((r) => r.errors.length === 0 && !serverErrors.has(r.line));
  const bad = rows.length - good.length;
  const extras = map?.columns.filter((c): c is { extra: string } => !!c && "extra" in c).map((c) => c.extra) ?? [];
  const shown = (onlyProblems ? rows.filter((r) => r.errors.length || serverErrors.has(r.line)) : rows).slice(0, PREVIEW);

  async function choose(f: File | undefined) {
    if (!f) return;
    setReadError(undefined);
    setServerErrors(new Map());
    setFinished(false);
    try {
      const data = await readSheet(f);
      if (data.length < 2) throw new Error("The file has no rows under the header.");
      if (data.length - 1 > MAX_ROWS) throw new Error(`The file has ${data.length - 1} rows; at most ${MAX_ROWS} per import. Split it into smaller files.`);
      setSheet(data);
      setFile(f.name);
    } catch (e) {
      setSheet(undefined);
      setFile(f.name);
      setReadError(e instanceof Error ? e.message : String(e));
    }
  }

  async function submit() {
    setBusy(true);
    try {
      const sent = good;
      const res = await onImport(sent);
      const errs = new Map<number, string>();
      for (const e of res.errors ?? []) {
        const r = sent[e.row - 1];
        if (r) errs.set(r.line, e.error);
      }
      if (errs.size) {
        setServerErrors(errs);
        setOnlyProblems(true);
        setFinished(true);
        toast.warning(res.message, { description: `${errs.size} row${errs.size === 1 ? " was" : "s were"} refused; see the red rows.` });
      } else {
        toast.success(res.message);
        onDone();
      }
    } catch (e) {
      toast.error("Import failed", { description: e instanceof Error ? e.message : String(e) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <DialogHeader>
        <DialogTitle>{title}</DialogTitle>
        <DialogDescription>{description}</DialogDescription>
      </DialogHeader>

      <div className="grid min-h-0 content-start gap-4 overflow-y-auto pr-1">
        <TemplateButtons fields={fields} name={templateName} />
        <button
          type="button"
          onClick={() => input.current?.click()}
          onDragOver={(e) => {
            e.preventDefault();
            setDragging(true);
          }}
          onDragLeave={() => setDragging(false)}
          onDrop={(e) => {
            e.preventDefault();
            setDragging(false);
            void choose(e.dataTransfer.files[0]);
          }}
          className={cn(
            "flex items-center justify-center gap-3 rounded-xl border-2 border-dashed p-5 text-sm transition-colors",
            dragging ? "border-primary bg-primary/5" : "hover:border-foreground/30 hover:bg-muted/40",
          )}
        >
          <FileSpreadsheetIcon className="size-6 shrink-0 text-muted-foreground" />
          <span>
            <span className="font-medium">{file ?? "Choose an Excel or CSV file"}</span>
            <span className="block text-muted-foreground">
              {fields
                .filter((f) => f.required)
                .map((f) => f.label)
                .join(" and ")}{" "}
              required · first sheet, first row is the header · up to {MAX_ROWS.toLocaleString("en-IN")} rows
            </span>
          </span>
        </button>
        <input
          ref={input}
          type="file"
          accept=".xlsx,.csv,.txt,application/vnd.openxmlformats-officedocument.spreadsheetml.sheet,text/csv"
          className="hidden"
          onChange={(e) => {
            void choose(e.target.files?.[0]);
            e.target.value = "";
          }}
        />

        {readError && (
          <Alert variant="destructive">
            <XCircleIcon />
            <AlertTitle>Could not read {file}</AlertTitle>
            <AlertDescription>{readError}</AlertDescription>
          </Alert>
        )}

        {map && map.missing.length > 0 && (
          <Alert variant="destructive">
            <AlertTriangleIcon />
            <AlertTitle>Missing column{map.missing.length === 1 ? "" : "s"}: {map.missing.map((m) => m.label).join(", ")}</AlertTitle>
            <AlertDescription>Name the header {map.missing.map((m) => `"${m.label}"`).join(" and ")}, or start from the template.</AlertDescription>
          </Alert>
        )}

        {sheet && map && map.missing.length === 0 && (
          <>
            <div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-sm">
              <span className="flex items-center gap-1.5">
                <CheckCircle2Icon className="size-4 text-emerald-600" />
                {good.length} ready
              </span>
              {bad > 0 && (
                <span className="flex items-center gap-1.5 text-destructive">
                  <XCircleIcon className="size-4" />
                  {bad} with problems (skipped)
                </span>
              )}
              {extras.length > 0 && <span className="text-muted-foreground">Kept as extra details: {extras.join(", ")}</span>}
              {bad > 0 && (
                <label className="ml-auto flex items-center gap-2">
                  <Switch checked={onlyProblems} onCheckedChange={setOnlyProblems} />
                  Only problems
                </label>
              )}
            </div>
            <div className="overflow-x-auto rounded-lg border">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead className="w-12 pl-3">Row</TableHead>
                    {fields.map((f) => (
                      <TableHead key={f.key}>{f.label}</TableHead>
                    ))}
                    <TableHead className="pr-3">Check</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {shown.map((r) => {
                    const errors = serverErrors.has(r.line) ? [...r.errors, serverErrors.get(r.line)!] : r.errors;
                    return (
                      <TableRow key={r.line} className={cn(errors.length > 0 && "bg-destructive/5")}>
                        <TableCell className="pl-3 text-muted-foreground tabular-nums">{r.line}</TableCell>
                        {fields.map((f) => (
                          <TableCell key={f.key} className="max-w-48 truncate">
                            {r.values[f.key] ?? <span className="text-muted-foreground">—</span>}
                          </TableCell>
                        ))}
                        <TableCell className="pr-3">
                          {errors.length ? (
                            <span className="text-xs whitespace-normal text-destructive">{errors.join("; ")}</span>
                          ) : (
                            <Badge variant="outline" className="border-emerald-600/40 text-emerald-700 dark:text-emerald-400">
                              OK
                            </Badge>
                          )}
                        </TableCell>
                      </TableRow>
                    );
                  })}
                </TableBody>
              </Table>
            </div>
            {(onlyProblems ? bad : rows.length) > PREVIEW && <p className="text-xs text-muted-foreground">Showing the first {PREVIEW} rows.</p>}
          </>
        )}
        {extra}
      </div>

      <DialogFooter>
        <Label className="mr-auto self-center text-xs font-normal text-muted-foreground">Rows with problems are skipped; fix them in the file and import it again.</Label>
        {finished ? (
          <Button onClick={onDone}>Close</Button>
        ) : (
          <Button onClick={submit} disabled={busy || !good.length || !!map?.missing.length}>
            {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
            {submitLabel} {good.length > 0 ? good.length.toLocaleString("en-IN") : ""} row{good.length === 1 ? "" : "s"}
          </Button>
        )}
      </DialogFooter>
    </>
  );
}
