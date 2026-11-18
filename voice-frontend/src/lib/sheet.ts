// Spreadsheets in the browser: read the first sheet of an .xlsx or a .csv
// file into rows of text, and write rows back as .xlsx or .csv. An .xlsx
// file is a zip of XML parts; fflate unzips and zips it.
import { strFromU8, strToU8, unzipSync, zipSync } from "fflate";

export type Rows = string[][];

/** Largest file read (a 5,000-row sheet is well under this). */
export const MAX_SHEET_BYTES = 10 * 1024 * 1024;

/** Reads .xlsx, .csv or .txt (comma, semicolon or tab separated). */
export async function readSheet(file: File): Promise<Rows> {
  if (file.size > MAX_SHEET_BYTES) throw new Error("The file is larger than 10 MB.");
  const name = file.name.toLowerCase();
  if (name.endsWith(".xlsx")) return readXlsx(new Uint8Array(await file.arrayBuffer()));
  if (name.endsWith(".xls")) throw new Error("Old .xls files are not supported: save it as .xlsx or .csv.");
  return parseCsv(await file.text());
}

/** CSV with quotes, "" escapes and newlines inside quotes; the separator is guessed from the first line. */
export function parseCsv(text: string): Rows {
  const src = text.replace(/^﻿/, "");
  const nl = src.search(/\r?\n/);
  const first = nl < 0 ? src : src.slice(0, nl);
  const sep = [",", ";", "\t"].reduce((best, s) => (first.split(s).length > first.split(best).length ? s : best), ",");
  const rows: Rows = [];
  let row: string[] = [];
  let cell = "";
  let quoted = false;
  for (let i = 0; i < src.length; i++) {
    const ch = src[i];
    if (quoted) {
      if (ch === '"' && src[i + 1] === '"') {
        cell += '"';
        i++;
      } else if (ch === '"') quoted = false;
      else cell += ch;
    } else if (ch === '"' && cell === "") quoted = true;
    else if (ch === sep) {
      row.push(cell);
      cell = "";
    } else if (ch === "\n" || ch === "\r") {
      if (ch === "\r" && src[i + 1] === "\n") i++;
      row.push(cell);
      rows.push(row);
      row = [];
      cell = "";
    } else cell += ch;
  }
  if (cell !== "" || row.length) {
    row.push(cell);
    rows.push(row);
  }
  return dropEmpty(rows);
}

function dropEmpty(rows: Rows): Rows {
  const out = rows.map((r) => r.map((c) => c.trim()));
  while (out.length && out[out.length - 1].every((c) => c === "")) out.pop();
  return out.filter((r, i) => i === 0 || r.some((c) => c !== ""));
}

function xml(bytes: Uint8Array | undefined): Document | null {
  return bytes ? new DOMParser().parseFromString(strFromU8(bytes), "application/xml") : null;
}

/** Text of an element's <t> descendants (rich text runs included). */
function textOf(el: Element): string {
  return Array.from(el.getElementsByTagName("t"))
    .map((t) => t.textContent ?? "")
    .join("");
}

/** "BC12" → column 54 (0-based). */
function columnIndex(ref: string): number {
  let n = 0;
  for (const ch of ref.replace(/\d+$/, "")) n = n * 26 + (ch.charCodeAt(0) - 64);
  return n - 1;
}

/** Built-in and custom number formats that show a date. */
function dateStyles(styles: Document | null): Set<number> {
  const out = new Set<number>();
  if (!styles) return out;
  const custom = new Map<number, string>();
  for (const f of Array.from(styles.getElementsByTagName("numFmt"))) custom.set(Number(f.getAttribute("numFmtId")), f.getAttribute("formatCode") ?? "");
  const xfs = styles.getElementsByTagName("cellXfs")[0];
  if (!xfs) return out;
  Array.from(xfs.getElementsByTagName("xf")).forEach((xf, i) => {
    const id = Number(xf.getAttribute("numFmtId") ?? 0);
    const code = custom.get(id) ?? "";
    const builtin = (id >= 14 && id <= 22) || (id >= 45 && id <= 47);
    if (builtin || (/[dmy]/i.test(code.replace(/\[[^\]]*\]|"[^"]*"/g, "")) && !/^[#0.,%\s]*$/.test(code))) out.add(i);
  });
  return out;
}

/** Excel's day number (1900 system) → "2026-11-27". */
export function serialToIso(serial: number): string {
  const ms = Math.round((serial - 25569) * 86_400_000);
  return new Date(ms).toISOString().slice(0, 10);
}

export function readXlsx(data: Uint8Array): Rows {
  let files: Record<string, Uint8Array>;
  try {
    files = unzipSync(data, { filter: (f) => f.name.startsWith("xl/") });
  } catch {
    throw new Error("This is not a readable .xlsx file.");
  }
  const workbook = xml(files["xl/workbook.xml"]);
  const sheet = workbook?.getElementsByTagName("sheet")[0];
  if (!workbook || !sheet) throw new Error("The workbook has no sheets.");
  // The first sheet's file comes from its relationship id.
  const rid = sheet.getAttribute("r:id") ?? sheet.getAttributeNS("http://schemas.openxmlformats.org/officeDocument/2006/relationships", "id");
  const rels = xml(files["xl/_rels/workbook.xml.rels"]);
  let target = "worksheets/sheet1.xml";
  for (const r of Array.from(rels?.getElementsByTagName("Relationship") ?? [])) if (r.getAttribute("Id") === rid) target = r.getAttribute("Target") ?? target;
  const path = target.startsWith("/") ? target.slice(1) : `xl/${target}`;
  const doc = xml(files[path]);
  if (!doc) throw new Error("The first sheet could not be read.");
  const shared = Array.from(xml(files["xl/sharedStrings.xml"])?.getElementsByTagName("si") ?? []).map(textOf);
  const dates = dateStyles(xml(files["xl/styles.xml"]));

  const rows: Rows = [];
  for (const r of Array.from(doc.getElementsByTagName("row"))) {
    const index = Number(r.getAttribute("r") ?? rows.length + 1) - 1;
    if (index > 100_000) break;
    const row: string[] = [];
    for (const c of Array.from(r.getElementsByTagName("c"))) {
      const col = columnIndex(c.getAttribute("r") ?? "A");
      if (col > 200) continue;
      const t = c.getAttribute("t");
      const v = c.getElementsByTagName("v")[0]?.textContent ?? "";
      let value: string;
      if (t === "s") value = shared[Number(v)] ?? "";
      else if (t === "inlineStr") value = textOf(c);
      else if (t === "b") value = v === "1" ? "TRUE" : "FALSE";
      else if (t === "str" || t === "e") value = v;
      else if (v !== "" && dates.has(Number(c.getAttribute("s") ?? -1))) value = serialToIso(Number(v));
      else value = v;
      row[col] = value;
    }
    rows[index] = Array.from(row, (x) => x ?? "");
  }
  return dropEmpty(Array.from(rows, (x) => x ?? []));
}

const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

function columnName(i: number): string {
  let s = "";
  for (let n = i + 1; n > 0; n = Math.floor((n - 1) / 26)) s = String.fromCharCode(65 + ((n - 1) % 26)) + s;
  return s;
}

/** A one-sheet .xlsx; every cell is text, the first row bold. */
export function writeXlsx(rows: Rows, sheetName = "Sheet1"): Blob {
  const widths = rows[0]?.map((_, i) => Math.min(60, Math.max(10, ...rows.map((r) => (r[i] ?? "").length + 2)))) ?? [];
  const sheetRows = rows
    .map(
      (r, ri) =>
        `<row r="${ri + 1}">${r
          .map((v, ci) => `<c r="${columnName(ci)}${ri + 1}" t="inlineStr"${ri === 0 ? ' s="1"' : ""}><is><t xml:space="preserve">${esc(v ?? "")}</t></is></c>`)
          .join("")}</row>`,
    )
    .join("");
  const ns = 'xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"';
  const rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
  const files = {
    "[Content_Types].xml": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>`,
    "_rels/.rels": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="${rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>`,
    "xl/workbook.xml": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook ${ns} xmlns:r="${rel}"><sheets><sheet name="${esc(sheetName.slice(0, 31))}" sheetId="1" r:id="rId1"/></sheets></workbook>`,
    "xl/_rels/workbook.xml.rels": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="${rel}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="${rel}/styles" Target="styles.xml"/></Relationships>`,
    "xl/styles.xml": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet ${ns}><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border/></borders><cellStyleXfs count="1"><xf/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0"/><xf numFmtId="0" fontId="1" applyFont="1"/></cellXfs></styleSheet>`,
    "xl/worksheets/sheet1.xml": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet ${ns}><sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews><cols>${widths
      .map((w, i) => `<col min="${i + 1}" max="${i + 1}" width="${w}" customWidth="1"/>`)
      .join("")}</cols><sheetData>${sheetRows}</sheetData></worksheet>`,
  };
  const zipped = zipSync(Object.fromEntries(Object.entries(files).map(([k, v]) => [k, strToU8(v)])));
  return new Blob([zipped as BlobPart], { type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" });
}

export function writeCsv(rows: Rows): Blob {
  const cell = (v: string) => (/[",\n\r]/.test(v) ? `"${v.replace(/"/g, '""')}"` : v);
  return new Blob(["﻿" + rows.map((r) => r.map((v) => cell(v ?? "")).join(",")).join("\r\n")], { type: "text/csv;charset=utf-8" });
}

export function download(blob: Blob, filename: string) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
