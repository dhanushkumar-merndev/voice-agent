// Checking an imported spreadsheet before it is sent: headers are matched
// loosely ("Mobile No." → phone), each row is checked like the server
// does, and repeated numbers are caught. Unknown columns are kept as extra
// details.
import { normalizePhone } from "@/lib/phone";
import { serialToIso, type Rows } from "@/lib/sheet";

export interface Column {
  key: string;
  label: string;
  required?: boolean;
  kind?: "phone" | "date" | "email" | "tags" | "text";
  max?: number;
  /** Other header names people use for it. */
  aliases: string[];
  /** The template's example row. */
  example: string;
  hint?: string;
}

const PHONE: Column = {
  key: "phone",
  label: "Phone",
  required: true,
  kind: "phone",
  aliases: ["mobile", "mobile no", "mobile number", "phone number", "phone no", "contact", "contact number", "number", "whatsapp", "cell"],
  example: "+91 98765 43210",
  hint: "10-digit Indian numbers get +91 added",
};
const NAME: Column = { key: "name", label: "Name", kind: "text", max: 100, aliases: ["full name", "customer", "customer name", "lead", "lead name", "client", "client name"], example: "Priya Sharma" };
const LOCATION: Column = { key: "location", label: "Location", kind: "text", max: 200, aliases: ["city", "area", "address", "place", "locality"], example: "Baner, Pune" };
const NOTES: Column = { key: "notes", label: "Notes", kind: "text", max: 2000, aliases: ["note", "remarks", "comment", "comments", "message", "requirement"], example: "Asked about live counters" };

/** Columns of a Contacts import. */
export const CONTACT_COLUMNS: Column[] = [
  PHONE,
  NAME,
  LOCATION,
  { key: "email", label: "Email", kind: "email", max: 200, aliases: ["e-mail", "mail", "email id", "email address"], example: "priya@example.com" },
  { key: "tags", label: "Tags", kind: "tags", aliases: ["tag", "labels", "label", "group", "segment"], example: "wedding, expo 2026", hint: "comma-separated" },
  NOTES,
];

/** Columns of a campaign's lead import. */
export const LEAD_COLUMNS: Column[] = [
  PHONE,
  { ...NAME, required: true },
  LOCATION,
  { key: "event_date", label: "Event date", kind: "date", aliases: ["date", "event", "function date", "party date", "booking date"], example: "27/11/2026", hint: "dd/mm/yyyy" },
  { key: "occasion", label: "Occasion", kind: "text", max: 100, aliases: ["event type", "function", "party type", "type"], example: "Birthday Party" },
  { key: "guests", label: "Guests", kind: "text", max: 50, aliases: ["guest count", "no of guests", "pax", "people", "headcount", "number of guests"], example: "11-20" },
  NOTES,
];

const norm = (s: string) => s.toLowerCase().replace(/[^a-z0-9]/g, "");

export interface HeaderMap {
  /** For each sheet column: the field it fills, or an extra-detail key, or null to ignore. */
  columns: ({ field: Column } | { extra: string } | null)[];
  missing: Column[];
}

/** Matches the header row to the fields. */
export function mapHeaders(header: string[], fields: Column[]): HeaderMap {
  const used = new Set<string>();
  const columns = header.map((h) => {
    const n = norm(h);
    if (!n) return null;
    const field = fields.find((f) => !used.has(f.key) && (norm(f.key) === n || norm(f.label) === n || f.aliases.some((a) => norm(a) === n)));
    if (field) {
      used.add(field.key);
      return { field };
    }
    const extra = h
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "_")
      .replace(/^_|_$/g, "")
      .slice(0, 60);
    return extra ? { extra } : null;
  });
  return { columns, missing: fields.filter((f) => f.required && !used.has(f.key)) };
}

const MONTHS = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

function iso(y: number, m: number, d: number): string | null {
  if (y < 100) y += 2000;
  const dt = new Date(Date.UTC(y, m - 1, d));
  if (dt.getUTCFullYear() !== y || dt.getUTCMonth() !== m - 1 || dt.getUTCDate() !== d) return null;
  return dt.toISOString().slice(0, 10);
}

/** "27/11/2026", "27-11-26", "2026-11-27", "27 Nov 2026", "Nov 27, 2026" or an Excel day number → "2026-11-27". Day comes before month. */
export function parseDate(raw: string): string | null {
  const s = raw.trim();
  let m: RegExpExecArray | null;
  if ((m = /^(\d{4})-(\d{1,2})-(\d{1,2})(?:[ T].*)?$/.exec(s))) return iso(+m[1], +m[2], +m[3]);
  if ((m = /^(\d{1,2})[/.\-](\d{1,2})[/.\-](\d{2}|\d{4})$/.exec(s))) return iso(+m[3], +m[2], +m[1]);
  if ((m = /^(\d{1,2})(?:st|nd|rd|th)?[\s\-]+([a-z]{3})[a-z]*\.?[\s\-,]+(\d{2}|\d{4})$/i.exec(s))) {
    const mon = MONTHS.indexOf(m[2].toLowerCase());
    return mon < 0 ? null : iso(+m[3], mon + 1, +m[1]);
  }
  if ((m = /^([a-z]{3})[a-z]*\.?\s+(\d{1,2})(?:st|nd|rd|th)?,?\s+(\d{4})$/i.exec(s))) {
    const mon = MONTHS.indexOf(m[1].toLowerCase());
    return mon < 0 ? null : iso(+m[3], mon + 1, +m[2]);
  }
  if (/^\d{5}(\.\d+)?$/.test(s)) {
    const n = Number(s);
    if (n > 36500 && n < 73000) return serialToIso(Math.floor(n));
  }
  return null;
}

export interface CheckedRow {
  /** Row number in the sheet (the header is row 1). */
  line: number;
  values: Record<string, string>;
  /** Columns that are not fields. */
  details: Record<string, string>;
  errors: string[];
}

/** Checks every data row. `existing` phones (already in a campaign) are refused too. */
export function checkRows(rows: Rows, fields: Column[], map: HeaderMap, existing: Set<string> = new Set()): CheckedRow[] {
  const seen = new Map<string, number>();
  return rows.slice(1).map((cells, i) => {
    const line = i + 2;
    const values: Record<string, string> = {};
    const details: Record<string, string> = {};
    const errors: string[] = [];
    map.columns.forEach((col, ci) => {
      const v = (cells[ci] ?? "").trim();
      if (!col || !v) return;
      if ("extra" in col) details[col.extra] = v.slice(0, 500);
      else values[col.field.key] = v;
    });
    for (const f of fields) {
      const v = values[f.key];
      if (!v) {
        if (f.required) errors.push(`${f.label} is missing`);
        continue;
      }
      if (f.kind === "phone") {
        const r = normalizePhone(v);
        if (r.error) errors.push(r.error);
        else {
          values[f.key] = r.phone!;
          const first = seen.get(r.phone!);
          if (first) errors.push(`same phone as row ${first}`);
          else if (existing.has(r.phone!)) errors.push("already in this campaign");
          else seen.set(r.phone!, line);
        }
      } else if (f.kind === "date") {
        const d = parseDate(v);
        if (d) values[f.key] = d;
        else errors.push(`${f.label} "${v}" is not a date (use dd/mm/yyyy)`);
      } else if (f.kind === "email") {
        if (!/^[^\s@]+@[^\s@]+\.[^\s@.]+$/.test(v)) errors.push(`${f.label} is not an email address`);
      } else if (f.max && v.length > f.max) {
        errors.push(`${f.label} is longer than ${f.max} characters`);
      }
    }
    return { line, values, details, errors };
  });
}

/** The downloadable template: headers plus one example row. */
export function templateRows(fields: Column[]): Rows {
  return [fields.map((f) => (f.required ? `${f.label}*` : f.label)), fields.map((f) => f.example)];
}
