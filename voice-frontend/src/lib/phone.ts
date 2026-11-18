// Phone numbers as people type them, the same rules as the server
// (voice-backend services/phone.rs): "98765 43210", "+91-98765-43210",
// "09876543210" and "919876543210" all become "+919876543210".

export const DEFAULT_COUNTRY = "+91";

/** `{ phone }` in E.164, or `{ error }` saying what is wrong. */
export function normalizePhone(raw: string): { phone: string; error?: undefined } | { phone?: undefined; error: string } {
  const trimmed = raw.trim();
  let s = trimmed.replace(/[\s\-().\/ ]/g, "");
  // Spreadsheets turn 9876543210 into "9876543210.0".
  if (/^\d+\.0$/.test(trimmed)) s = trimmed.slice(0, -2);
  if (!s) return { error: "phone is empty" };
  if (s.startsWith("00")) s = `+${s.slice(2)}`;
  let number: string;
  if (s.startsWith("+")) {
    if (!/^\d+$/.test(s.slice(1))) return { error: "phone may only contain digits after +" };
    number = s;
  } else {
    if (!/^\d+$/.test(s)) return { error: "phone may only contain digits, spaces, dashes and a leading +" };
    if (s.length === 10) number = DEFAULT_COUNTRY + s;
    else if (s.length === 11 && s.startsWith("0")) number = DEFAULT_COUNTRY + s.slice(1);
    else if (s.length === 12 && s.startsWith("91")) number = `+${s}`;
    else return { error: "add the country code, e.g. +91 98765 43210" };
  }
  if (number.startsWith("+91")) {
    const local = number.slice(3);
    if (local.length !== 10) return { error: "Indian numbers have 10 digits after +91" };
    if (!/^[6-9]/.test(local)) return { error: "Indian mobile numbers start with 6, 7, 8 or 9" };
  }
  if (!/^\+[1-9]\d{7,14}$/.test(number)) return { error: "not a valid phone number" };
  return { phone: number };
}

/** "+919876543210" → "+91 98765 43210". */
export function formatPhone(e164: string): string {
  const m = /^\+91(\d{5})(\d{5})$/.exec(e164);
  return m ? `+91 ${m[1]} ${m[2]}` : e164;
}
