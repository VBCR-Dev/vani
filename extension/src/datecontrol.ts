// Unified date control adapter: shared DateControlSpec model, detector, ISO normalizer,
// target-format writer helpers, and calendar-verified readback across all four date picker
// families (native, split-date, masked text, and editable dialog). Pure DOM-light helpers:
// no chrome APIs, testable directly under `bun test`.
import { type DatePart, composeDate, monthIndex, parseDate } from "./sections";

export type DateControlWidget = "native" | "split-date" | "masked-text" | "editable-dialog";
export type DateGranularity = "full" | "month-year" | "year-only";
export type DateTokenOrder = "mdy" | "dmy" | "ymd" | "my" | "ym" | "y";
export type DateSeparator = "/" | "-" | "." | "";

export interface DateControlSpec {
  widget: DateControlWidget;
  granularity: DateGranularity;
  order: DateTokenOrder;
  separator: DateSeparator;
  /** True when focusing or writing can open a calendar dialog/grid popup that needs Escape dismissal. */
  dismissDialog: boolean;
  /** Native input type when widget === "native". */
  nativeType?: "date" | "month" | "week";
  /** Ordered part roles when widget === "split-date". */
  parts?: DatePart[];
}

export interface ParsedDateParts {
  y: string;
  m: string;
  d: string;
}

interface MaskMatch {
  granularity: DateGranularity;
  order: DateTokenOrder;
  separator: DateSeparator;
}

const MASK_MDY = /(?:^|[^a-z0-9])mm?\s*([/.-])\s*dd?\s*\1\s*yyyy(?:$|[^a-z0-9])/i;
const MASK_DMY = /(?:^|[^a-z0-9])dd?\s*([/.-])\s*mm?\s*\1\s*yyyy(?:$|[^a-z0-9])/i;
const MASK_YMD = /(?:^|[^a-z0-9])yyyy\s*([/.-])\s*mm?\s*\1\s*dd?(?:$|[^a-z0-9])/i;
const MASK_MY = /(?:^|[^a-z0-9])mm?\s*([/.-])\s*yyyy(?:$|[^a-z0-9])/i;
const MASK_YM = /(?:^|[^a-z0-9])yyyy\s*([/.-])\s*mm?(?:$|[^a-z0-9])/i;

const PATTERN_YMD = /^\^?\\d\{4\}([/.-])\\d\{1,2\}\1\\d\{1,2\}\$?$/;
const PATTERN_MY = /^\^?\\d\{1,2\}([/.-])\\d\{4\}\$?$/;
const PATTERN_YM = /^\^?\\d\{4\}([/.-])\\d\{1,2\}\$?$/;

const DATE_HINT_RE = /\b(date|dob|birth|birthday|birthdate|start|end|from|to|graduation|grad|available|availability|expir\w*|issued?|effective|hire|employment|attended|completion|timeline|deadline)\b/i;

/** Parse an explicit date mask ("MM/DD/YYYY", "DD-MM-YYYY", "YYYY-MM-DD", "MM/YYYY", "YYYY-MM") from text. */
export function parseDateMask(text: string): MaskMatch | null {
  const s = text.trim();
  if (!s) return null;
  let m = MASK_MDY.exec(s);
  if (m) return { granularity: "full", order: "mdy", separator: m[1] as DateSeparator };
  m = MASK_DMY.exec(s);
  if (m) return { granularity: "full", order: "dmy", separator: m[1] as DateSeparator };
  m = MASK_YMD.exec(s);
  if (m) return { granularity: "full", order: "ymd", separator: m[1] as DateSeparator };
  m = MASK_MY.exec(s);
  if (m) return { granularity: "month-year", order: "my", separator: m[1] as DateSeparator };
  m = MASK_YM.exec(s);
  if (m) return { granularity: "month-year", order: "ym", separator: m[1] as DateSeparator };
  return null;
}

/** Parse a regex `pattern` attribute when it unambiguously encodes a date order. */
function parseDatePattern(pattern: string): MaskMatch | null {
  const s = pattern.trim();
  if (!s) return null;
  let m = PATTERN_YMD.exec(s);
  if (m) return { granularity: "full", order: "ymd", separator: m[1] as DateSeparator };
  m = PATTERN_MY.exec(s);
  if (m) return { granularity: "month-year", order: "my", separator: m[1] as DateSeparator };
  m = PATTERN_YM.exec(s);
  if (m) return { granularity: "month-year", order: "ym", separator: m[1] as DateSeparator };
  return null;
}

/** Build a DateControlSpec for a merged split-date group. */
export function splitDateSpec(parts: readonly DatePart[], dismissDialog: boolean): DateControlSpec {
  const hasMonth = parts.includes("month");
  const hasDay = parts.includes("day");
  if (!hasMonth && !hasDay) {
    return { widget: "split-date", granularity: "year-only", order: "y", separator: "", dismissDialog, parts: [...parts] };
  }
  if (!hasDay) {
    const order: DateTokenOrder = parts.indexOf("year") >= 0 && parts.indexOf("year") < parts.indexOf("month") ? "ym" : "my";
    return { widget: "split-date", granularity: "month-year", order, separator: "", dismissDialog, parts: [...parts] };
  }
  const seq = parts.map(p => p[0]).join("");
  const order: DateTokenOrder = seq === "dmy" ? "dmy" : seq === "ymd" ? "ymd" : "mdy";
  return { widget: "split-date", granularity: "full", order, separator: "", dismissDialog, parts: [...parts] };
}

/**
 * Detect whether a single input element is a native, masked text, or editable dialog date control.
 * Returns null for non-date inputs (including numeric/short text fields like "DD-214", "4.0", "2024-2025").
 */
export function detectSingleDateControl(
  el: HTMLElement,
  info: { label: string; name: string; autocomplete: string; automationId: string },
  editableDialog: boolean,
): DateControlSpec | null {
  if (el.localName !== "input") return null;
  const input = el as HTMLInputElement;
  const type = (input.type || "text").toLowerCase();

  if (type === "date") {
    return { widget: "native", granularity: "full", order: "ymd", separator: "-", dismissDialog: editableDialog, nativeType: "date" };
  }
  if (type === "month") {
    return { widget: "native", granularity: "month-year", order: "ym", separator: "-", dismissDialog: editableDialog, nativeType: "month" };
  }
  if (type === "week") {
    return { widget: "native", granularity: "full", order: "ymd", separator: "-", dismissDialog: false, nativeType: "week" };
  }

  // Non-text native types (email, tel, url, number, password, checkbox, radio, file, hidden) are never masked text dates.
  if (type !== "text" && type !== "") return null;

  const maskHints = [
    el.getAttribute("placeholder") ?? "",
    el.getAttribute("aria-placeholder") ?? "",
    el.getAttribute("data-date-format") ?? "",
    el.getAttribute("data-format") ?? "",
    el.getAttribute("aria-label") ?? "",
    el.getAttribute("title") ?? "",
    info.label,
  ];

  let mask: MaskMatch | null = null;
  for (const h of maskHints) {
    mask = parseDateMask(h);
    if (mask) break;
  }
  if (!mask) {
    const pat = el.getAttribute("pattern") ?? "";
    if (pat) mask = parseDatePattern(pat);
  }

  if (editableDialog) {
    if (mask) {
      return { widget: "editable-dialog", granularity: mask.granularity, order: mask.order, separator: mask.separator, dismissDialog: true };
    }
    const hp = el.getAttribute("aria-haspopup");
    const looksLikeDate = hp === "grid"
      || info.autocomplete === "bday"
      || DATE_HINT_RE.test(info.label)
      || DATE_HINT_RE.test(info.name)
      || DATE_HINT_RE.test(info.automationId);
    if (!looksLikeDate) return null;
    return { widget: "editable-dialog", granularity: "full", order: "ymd", separator: "-", dismissDialog: true };
  }

  if (!mask) return null;
  return { widget: "masked-text", granularity: mask.granularity, order: mask.order, separator: mask.separator, dismissDialog: false };
}

/** True when (year, month 1..12, day 1..31) is a real calendar date (leap-year aware). */
export function isValidCalendarDate(y: number, m: number, d: number): boolean {
  if (!Number.isInteger(y) || y < 1000 || y > 9999) return false;
  if (!Number.isInteger(m) || m < 1 || m > 12) return false;
  if (!Number.isInteger(d) || d < 1 || d > 31) return false;
  const maxDay = new Date(Date.UTC(y, m, 0)).getUTCDate();
  return d <= maxDay;
}

function validateParts(yStr: string, mStr: string, dStr: string): ParsedDateParts | null {
  if (!/^\d{4}$/.test(yStr)) return null;
  const y = Number(yStr);
  if (!mStr) return dStr ? null : { y: yStr, m: "", d: "" };
  const mi = monthIndex(mStr);
  if (!mi) return null;
  const mm = String(mi).padStart(2, "0");
  if (!dStr) return { y: yStr, m: mm, d: "" };
  if (!/^\d{1,2}$/.test(dStr)) return null;
  const d = Number(dStr);
  if (!isValidCalendarDate(y, mi, d)) return null;
  return { y: yStr, m: mm, d: String(d).padStart(2, "0") };
}

/**
 * Parse a raw string from a date control according to its DateControlSpec.
 * Enforces real calendar dates and honors spec.order (MDY vs DMY) without swapping month and day.
 */
export function parseDateForSpec(raw: string, spec: DateControlSpec): ParsedDateParts | null {
  const s = raw.trim();
  if (!s) return null;

  if (spec.granularity === "year-only") {
    return /^\d{4}$/.test(s) ? { y: s, m: "", d: "" } : null;
  }

  if (spec.granularity === "month-year") {
    // 4-digit year first: YYYY-MM, YYYY/MM, YYYY.MM
    let m = /^(\d{4})[/.-](\d{1,2})$/.exec(s);
    if (m) return validateParts(m[1]!, m[2]!, "");
    // Month first: MM/YYYY, M/YYYY, MM-YYYY, MM.YYYY
    m = /^(\d{1,2})[/.-](\d{4})$/.exec(s);
    if (m) return validateParts(m[2]!, m[1]!, "");
    return null;
  }

  // Full date:
  // 1. ISO / YMD (4-digit year first is unambiguous).
  let m = /^(\d{4})[/.-](\d{1,2})[/.-](\d{1,2})$/.exec(s);
  if (m) return validateParts(m[1]!, m[2]!, m[3]!);

  // 2. 3-part with 4-digit year last: disambiguated strictly by spec.order.
  m = /^(\d{1,2})[/.-](\d{1,2})[/.-](\d{4})$/.exec(s);
  if (m) {
    if (spec.order === "dmy") return validateParts(m[3]!, m[2]!, m[1]!);
    return validateParts(m[3]!, m[1]!, m[2]!);
  }

  return null;
}

/**
 * Normalize a raw value from a date control into canonical ISO format ("YYYY-MM-DD", "YYYY-MM", or "YYYY"),
 * matching `sections.composeDate`. Returns "" when empty, incomplete, placeholder text, or invalid.
 */
export function normalizeDateForSpec(raw: string, spec: DateControlSpec): string {
  const p = parseDateForSpec(raw, spec);
  if (!p) return "";
  return composeDate(p, spec.granularity === "year-only");
}

/** Parse a saved bank date answer and validate its calendar components. */
function parseValidSavedDate(saved: string): ParsedDateParts | null {
  const p = parseDate(saved);
  if (!p) return null;
  return validateParts(p.y, p.m, p.d);
}

/**
 * Format a saved ISO (or parseable) date answer for the target DateControlSpec.
 * Returns null when the saved answer is invalid or lacks the required granularity (e.g. YYYY-MM for a full-date input).
 */
export function formatDateForSpec(saved: string, spec: DateControlSpec): string | null {
  const p = parseValidSavedDate(saved);
  if (!p) return null;
  const sep = spec.separator;
  if (spec.granularity === "year-only") return p.y;
  if (spec.granularity === "month-year") {
    if (!p.m) return null;
    return spec.order === "ym" ? `${p.y}${sep}${p.m}` : `${p.m}${sep}${p.y}`;
  }
  if (!p.m || !p.d) return null;
  if (spec.order === "dmy") return `${p.d}${sep}${p.m}${sep}${p.y}`;
  if (spec.order === "mdy") return `${p.m}${sep}${p.d}${sep}${p.y}`;
  return `${p.y}${sep}${p.m}${sep}${p.d}`;
}

/**
 * Ordered digit sequence (no separators) for bounded keystroke fallback on strict masked inputs.
 * Example: "2024-05-01" -> "05012024" (mdy), "01052024" (dmy), "20240501" (ymd), "052024" (my).
 */
export function digitsForSpec(saved: string, spec: DateControlSpec): string | null {
  const p = parseValidSavedDate(saved);
  if (!p) return null;
  if (spec.granularity === "year-only") return p.y;
  if (spec.granularity === "month-year") {
    if (!p.m) return null;
    return spec.order === "ym" ? `${p.y}${p.m}` : `${p.m}${p.y}`;
  }
  if (!p.m || !p.d) return null;
  if (spec.order === "dmy") return `${p.d}${p.m}${p.y}`;
  if (spec.order === "mdy") return `${p.m}${p.d}${p.y}`;
  return `${p.y}${p.m}${p.d}`;
}

/**
 * Verify that a date control's current readback string `now` represents the exact same
 * calendar date as `saved` at `spec.granularity`. Rejects mangled, truncated, or swapped dates.
 */
export function verifyDateReadback(now: string, saved: string, spec: DateControlSpec): boolean {
  const want = parseValidSavedDate(saved);
  if (!want) return false;
  const got = parseDateForSpec(now, spec);
  if (!got) return false;
  if (got.y !== want.y) return false;
  if (spec.granularity === "year-only") return true;
  if (!want.m || got.m !== want.m) return false;
  if (spec.granularity === "month-year") return true;
  return Boolean(want.d) && got.d === want.d;
}
