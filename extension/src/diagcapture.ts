// Opt-in diagnostic capture pre-stripper, value-free field inventory builder,
// and chunking helper. Invoked only on explicit popup export; never on Fill.
import { scrubContactTokens } from "./legal";
import type { FillReport } from "./fillreportwire";

export const DIAG_CHUNK_BYTES = 256 * 1024;
export const MAX_DIAG_CHUNKS = 16;
export const MAX_DIAG_PAYLOAD_BYTES = 2 * 1024 * 1024;
export const MAX_DIAG_INVENTORY_ROWS = 200;
export const MAX_DIAG_FRAMES = 8;

export interface DiagnosticFieldRow {
  kind: string;
  widget: string;
  cls: string;
  label: string;
  name: string;
  automationId: string;
  autocomplete: string;
  required: boolean;
  options: number;
}

export interface DiagnosticFrameCapture {
  frame_id: number;
  host: string;
  portal: string;
  html: string;
  inventory: DiagnosticFieldRow[];
  inventory_total?: number;
  inventory_truncated?: boolean;
  trace?: FillReport;
}

export interface DiagnosticCapturePayload {
  version: 1;
  portal: string;
  host: string;
  captured_at: string;
  html: string;
  inventory: DiagnosticFieldRow[];
  inventory_total?: number;
  inventory_truncated?: boolean;
  trace?: FillReport;
  frames?: DiagnosticFrameCapture[];
}

export interface DiagnosticFieldSource {
  info: {
    kind: string;
    label: string;
    name: string;
    automationId: string;
    autocomplete: string;
    options: readonly string[];
    required: boolean;
  };
  widget: string;
}

const STRIP_ATTRS = new Set([
  "value", "checked", "selected", "aria-checked", "aria-selected",
  "aria-valuenow", "aria-valuetext", "data-value", "data-selected-value",
  "data-initial-value", "data-automation-value",
]);
const DROP_TAGS = new Set(["script", "noscript", "iframe", "object", "embed"]);
const VOID_TAGS = new Set(["area", "base", "br", "col", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"]);
const MAX_DOM_DEPTH = 128;

function escText(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function escAttr(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/"/g, "&quot;");
}

function isChoiceEl(el: Element): boolean {
  const tag = el.tagName.toLowerCase();
  const aid = el.getAttribute("data-automation-id");
  if (aid === "selectedItem") return true;
  if (tag === "li" && (el.parentNode as Element | null)?.getAttribute?.("data-automation-id") === "selectedItemList") return true;
  if (tag === "button" && el.getAttribute("aria-haspopup") === "listbox") return true;
  const role = el.getAttribute("role");
  return role === "combobox" || (role === "option" && el.getAttribute("aria-selected") === "true");
}

function serializeNode(node: Node, clearChoice: boolean, rawText: boolean, depth: number): string {
  if (depth > MAX_DOM_DEPTH) return "";
  if (node.nodeType === 8) return "";
  if (node.nodeType === 3) {
    if (clearChoice) return "";
    const txt = node.textContent ?? "";
    return rawText ? txt : escText(txt);
  }
  if (node.nodeType !== 1) return "";
  const el = node as Element;
  const tag = el.tagName.toLowerCase();
  if (DROP_TAGS.has(tag)) return "";
  if (tag === "template" && el.getAttribute("shadowrootmode")?.toLowerCase() !== "open") return "";

  const clearHere = clearChoice || isChoiceEl(el);
  let out = `<${tag}`;
  for (const a of Array.from(el.attributes)) {
    const k = a.name.toLowerCase();
    if (k.startsWith("on") || STRIP_ATTRS.has(k)
      || ((k === "href" || k === "src" || k === "action" || k === "formaction") && /^\s*javascript:/i.test(a.value))) {
      continue;
    }
    out += ` ${a.name}="${escAttr(a.value)}"`;
  }
  out += ">";
  if (VOID_TAGS.has(tag)) return out;
  if (tag === "textarea") return `${out}</textarea>`;

  const sr = (el as HTMLElement).shadowRoot;
  if (sr && sr.mode !== "closed") {
    out += '<template shadowrootmode="open">';
    for (const c of Array.from(sr.childNodes)) out += serializeNode(c, clearHere, false, depth + 1);
    out += "</template>";
  }
  const childRaw = tag === "style";
  for (const c of Array.from(el.childNodes)) out += serializeNode(c, clearHere, childRaw, depth + 1);
  return `${out}</${tag}>`;
}

export function prestripDocument(doc: Document): string {
  const root = doc.documentElement;
  if (!root) return "<!DOCTYPE html><html><body></body></html>";
  return `<!DOCTYPE html>\n${serializeNode(root, false, false, 0)}`;
}

export function buildFieldInventory(
  refs: readonly DiagnosticFieldSource[],
  classifySensitivity: (info: DiagnosticFieldSource["info"]) => string,
): DiagnosticFieldRow[] {
  return refs.slice(0, MAX_DIAG_INVENTORY_ROWS).map(r => {
    const cls = classifySensitivity(r.info);
    const withheld = cls !== "standard";
    return {
      kind: r.info.kind,
      widget: r.widget,
      cls,
      label: withheld ? "" : scrubContactTokens(r.info.label || "").replace(/\s+/g, " ").trim().slice(0, 120),
      name: withheld ? "" : (r.info.name || "").slice(0, 80),
      automationId: withheld ? "" : (r.info.automationId || "").slice(0, 80),
      autocomplete: withheld ? "" : (r.info.autocomplete || "").slice(0, 64),
      required: !!r.info.required,
      options: r.info.options?.length ?? 0,
    };
  });
}

export function chunkDiagnosticPayload(json: string, maxBytes = DIAG_CHUNK_BYTES): string[] {
  const enc = new TextEncoder();
  const total = enc.encode(json).byteLength;
  if (total > MAX_DIAG_PAYLOAD_BYTES) throw new Error("diagnostic capture too large");
  if (total <= maxBytes) return [json];
  const out: string[] = [];
  for (let i = 0; i < json.length;) {
    let end = Math.min(json.length, i + maxBytes);
    if (end < json.length && json.charCodeAt(end - 1) >= 0xd800 && json.charCodeAt(end - 1) <= 0xdbff) end--;
    let s = json.slice(i, end);
    while (enc.encode(s).byteLength > maxBytes && end > i + 1) {
      end = i + Math.max(1, Math.floor((end - i) * (maxBytes / enc.encode(s).byteLength) * 0.95));
      if (end < json.length && json.charCodeAt(end - 1) >= 0xd800 && json.charCodeAt(end - 1) <= 0xdbff) end--;
      s = json.slice(i, end);
    }
    out.push(s);
    i = end;
    if (out.length > MAX_DIAG_CHUNKS) throw new Error("diagnostic capture too many chunks");
  }
  return out;
}
