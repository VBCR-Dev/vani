// Dedicated login-form detector and sign-in field writer.
// Isolated from general form scanning (extract.ts), matching (match.ts), and Bank storage (bank.ts).
// Shares only read-only composed roots (composeddom.ts) and ChallengeGate status (gates.ts).
// Identifies visible 1-field or 2-field sign-in forms across light DOM, open/closed shadow roots,
// and verified same-origin iframes while excluding new-password, registration, OTP/MFA, CAPTCHA,
// and search forms. Never clicks any submit/sign-in button.
import { setText, setTextAsTyped } from "./fill";
import {
  collectScanRoots,
  composedClosest,
  composedParent,
  composedQueryAll,
  filterSameOriginRoots,
} from "./composeddom";
import { detectChallengeGate, type ChallengeGate } from "./gates";

export interface LoginFormMatch {
  emailInput: HTMLInputElement | null;
  passwordInput: HTMLInputElement | null;
  fieldCount: 1 | 2;
}

export interface LoginScanContext {
  roots?: readonly ParentNode[];
  challengeGate?: ChallengeGate | null;
}

const EXCLUDE_PASSWORD_AC = /\bnew-password\b/i;
const EXCLUDE_OTP_RE = /\b(one[\s-]?time|otp|passcode|verification[\s_-]?code|security[\s_-]?code|2fa|mfa|totp|authenticator|auth[\s_-]?code)\b/i;
const EXCLUDE_CAPTCHA_RE = /\b(captcha|recaptcha|hcaptcha|turnstile)\b/i;
const EXCLUDE_REGISTER_RE = /\b(create[\s_-]?account|sign[\s_-]?up|register|registration|confirm[\s_-]?password|re[\s-]?enter[\s_-]?password|repeat[\s_-]?password|verify[\s_-]?password|new[\s_-]?password|reset[\s_-]?password|change[\s_-]?password|forgot[\s_-]?password)\b/i;
const EMAIL_OR_USER_RE = /\b(e[\s-]?mail|user[\s_-]?name|user[\s_-]?id|login|sign[\s_-]?in|account)\b/i;
const SIGNIN_CONTEXT_RE = /\b(sign[\s_-]?in|log[\s_-]?in|login|signin)\b/i;
const SEARCH_RE = /\b(search|keyword|query|filter|find[\s_-]?jobs?)\b/i;
const SKIP_INPUT_TYPES = new Set(["hidden", "submit", "button", "reset", "checkbox", "radio", "file", "image", "range", "color", "date", "time", "datetime-local", "month", "week", "search"]);
const MODAL_SELECTOR = 'dialog[open], [role="dialog"], [role="alertdialog"], [aria-modal="true"]';
const HEADING_SELECTOR = 'h1, h2, h3, legend, [role="heading"]';
/** Wording of a control that moves a whole form on. A show-password toggle, a clear or a help button has none of it. */
const ACTION_RE = /\b(sign[\s_-]?(in|up)|log[\s_-]?in|login|create[\s_-]?account|register|registration|continue|next|proceed|submit)\b/i;
const MAX_LABELLED_BY = 16;
const MAX_SCOPE_DEPTH = 64;
const CONTEXT_SELECTOR = 'h1, h2, h3, legend, button, input[type="submit"], [role="heading"]';

function localNameOf(el: Element): string {
  const ln = (el as { localName?: string }).localName;
  if (typeof ln === "string" && ln) return ln.toLowerCase();
  const tn = (el as { tagName?: string }).tagName;
  return typeof tn === "string" ? tn.toLowerCase() : "";
}

function isHiddenElement(el: Element): boolean {
  if ((el as HTMLElement).hidden || el.getAttribute("aria-hidden") === "true") return true;
  if (composedClosest(el, '[hidden], [aria-hidden="true"], [data-vani-ui]')) return true;
  const win = el.ownerDocument?.defaultView;
  if (win && typeof win.getComputedStyle === "function") {
    const cs = win.getComputedStyle(el);
    if (cs.display === "none" || cs.visibility === "hidden" || cs.opacity === "0") return true;
  }
  const style = el.getAttribute("style") ?? "";
  if (/display\s*:\s*none|visibility\s*:\s*hidden/i.test(style)) return true;
  return false;
}

function isVisibleInput(el: HTMLInputElement): boolean {
  if (el.disabled || el.readOnly) return false;
  if (isHiddenElement(el)) return false;
  const win = el.ownerDocument?.defaultView;
  if (win) {
    let frameEl: Element | null = null;
    try {
      frameEl = (win as { frameElement?: Element | null }).frameElement ?? null;
    } catch {
      return false;
    }
    if (frameEl && frameEl.nodeType === 1 && isHiddenElement(frameEl)) return false;
  }
  return true;
}

/** Label and id lookups over the roots already collected: each root is indexed at most once, so a lookup never walks the DOM again. */
interface LabelLookup {
  byId(el: Element, id: string): Element | null;
  labelFor(el: Element, id: string): Element | null;
}

function createLabelLookup(roots: readonly ParentNode[]): LabelLookup {
  const labels = new Map<ParentNode, Map<string, Element>>();
  const ids = new Map<ParentNode, Map<string, Element>>();
  const indexOf = (cache: Map<ParentNode, Map<string, Element>>, root: ParentNode, selector: string, attr: string): Map<string, Element> => {
    let index = cache.get(root);
    if (index) return index;
    index = new Map();
    cache.set(root, index);
    try {
      for (const el of Array.from(root.querySelectorAll(selector))) {
        const key = el.getAttribute(attr);
        if (key && !index.has(key)) index.set(key, el);
      }
    } catch { /* an unreadable root labels nothing */ }
    return index;
  };
  // The input's own root first, then its document, then the document's other known shadow roots. Never another frame's.
  const near = (el: Element): Set<ParentNode> => {
    const doc = el.ownerDocument;
    const own = typeof el.getRootNode === "function" ? (el.getRootNode() as unknown as ParentNode) : doc;
    const out = new Set<ParentNode>([own, doc]);
    for (const r of roots) if ((r as unknown as Node).ownerDocument === doc) out.add(r);
    return out;
  };
  return {
    byId(el, id) {
      for (const root of near(el)) {
        const direct = (root as { getElementById?: (i: string) => Element | null }).getElementById;
        const hit = typeof direct === "function" ? direct.call(root, id) : indexOf(ids, root, "[id]", "id").get(id);
        if (hit) return hit;
      }
      return null;
    },
    labelFor(el, id) {
      for (const root of near(el)) {
        const hit = indexOf(labels, root, "label[for]", "for").get(id);
        if (hit) return hit;
      }
      return null;
    },
  };
}

function labelTextOf(el: HTMLInputElement, lookup: LabelLookup): string {
  const parts: string[] = [];
  const aria = el.getAttribute("aria-label");
  if (aria) parts.push(aria);
  const labelledBy = el.getAttribute("aria-labelledby");
  if (labelledBy) {
    for (const id of labelledBy.trim().split(/\s+/, MAX_LABELLED_BY)) {
      if (!id) continue;
      const ref = lookup.byId(el, id);
      if (ref?.textContent) parts.push(ref.textContent);
    }
  }
  const idAttr = el.getAttribute("id") || el.id;
  if (idAttr) {
    const lbl = lookup.labelFor(el, idAttr);
    if (lbl?.textContent) parts.push(lbl.textContent);
  }
  const parentLabel = composedClosest(el, "label");
  if (parentLabel?.textContent) parts.push(parentLabel.textContent);
  const ph = el.getAttribute("placeholder");
  if (ph) parts.push(ph);
  const name = el.getAttribute("name");
  if (name) parts.push(name);
  if (idAttr) parts.push(idAttr);
  const auto = el.getAttribute("data-automation-id");
  if (auto) parts.push(auto);
  return parts.join(" ").replace(/\s+/g, " ").trim();
}

function containerContextText(scope: ParentNode, excludeNestedForms: boolean): string {
  const parts: string[] = [];
  const nodes = composedQueryAll<HTMLElement>(scope, CONTEXT_SELECTOR);
  let count = 0;
  for (let i = 0; i < nodes.length && count < 20; i++) {
    const n = nodes[i]!;
    if (composedClosest(n, "[data-vani-ui]")) continue;
    if (excludeNestedForms && composedClosest(n, "form")) continue;
    const t = localNameOf(n) === "input" ? ((n as unknown as HTMLInputElement).value ?? n.getAttribute("value") ?? "") : (n.textContent ?? "");
    if (t.trim()) {
      parts.push(t.trim());
      count++;
    }
  }
  return parts.join(" ").replace(/\s+/g, " ").trim();
}

function isExcludedInput(el: HTMLInputElement, text: string): boolean {
  const ac = (el.getAttribute("autocomplete") ?? "").toLowerCase();
  if (EXCLUDE_PASSWORD_AC.test(ac) || ac.includes("one-time-code")) return true;
  if (EXCLUDE_OTP_RE.test(text) || EXCLUDE_CAPTCHA_RE.test(text)) return true;
  if (EXCLUDE_REGISTER_RE.test(text)) return true;
  return false;
}

function isEmailOrUserCandidate(el: HTMLInputElement, text: string): boolean {
  const type = (el.getAttribute("type") ?? "text").toLowerCase();
  if (type === "password" || SKIP_INPUT_TYPES.has(type)) return false;
  if (type !== "email" && type !== "text" && type !== "tel" && type !== "") return false;
  const ac = (el.getAttribute("autocomplete") ?? "").toLowerCase();
  if (ac.includes("username") || ac.includes("email")) return true;
  if (type === "email") return true;
  if (SEARCH_RE.test(text)) return false;
  return EMAIL_OR_USER_RE.test(text);
}

type BoundaryKind = "modal" | "form" | "container";

const isFieldInput = (el: HTMLInputElement): boolean =>
  ["", "text", "email", "tel", "password"].includes((el.getAttribute("type") ?? "text").toLowerCase());
const isPasswordInput = (el: HTMLInputElement): boolean => (el.getAttribute("type") ?? "").toLowerCase() === "password";

/** Whether a button is what a form ends with, by its type attribute or its wording. */
function isActionControl(el: Element): boolean {
  if ((el.getAttribute("type") ?? "").toLowerCase() === "submit") return true;
  return ACTION_RE.test(`${(el.textContent ?? "").slice(0, 200)} ${el.getAttribute("aria-label") ?? ""}`);
}

/** The containers around an input, nearest first: elements and shadow roots, stopping before the body. */
function scopesAbove(el: Element): ParentNode[] {
  const out: ParentNode[] = [];
  let cur: Element = el;
  for (let d = 0; d < MAX_SCOPE_DEPTH; d++) {
    if (!cur.parentElement && typeof cur.getRootNode === "function") {
      const root = cur.getRootNode();
      if (root.nodeType === 11) out.push(root as unknown as ParentNode);
    }
    const up = composedParent(cur);
    if (!up) break;
    const tag = localNameOf(up);
    if (tag === "body" || tag === "html") break;
    out.push(up);
    cur = up;
  }
  return out;
}

/**
 * Finds the group each input belongs to. An input outside any form or modal belongs to the nearest container holding a heading
 * or a form's action button; a wrapper around one field and its show/hide toggle is not one.
 */
function createBoundaries(visibleInputs: readonly HTMLInputElement[]): (el: HTMLInputElement) => { scope: ParentNode; kind: BoundaryKind } {
  const loose = new Map<HTMLInputElement, ParentNode[]>();
  const counts = new Map<ParentNode, { fields: number; passwords: number }>();
  for (const el of visibleInputs) {
    if (composedClosest(el, "form") || composedClosest(el, MODAL_SELECTOR)) continue;
    const scopes = scopesAbove(el);
    loose.set(el, scopes);
    if (!isFieldInput(el)) continue;
    for (const s of scopes) {
      const c = counts.get(s) ?? { fields: 0, passwords: 0 };
      c.fields++;
      if (isPasswordInput(el)) c.passwords++;
      counts.set(s, c);
    }
  }
  const fieldsIn = (s: ParentNode): number => counts.get(s)?.fields ?? 0;
  const headed = new Map<ParentNode, boolean>();
  const hasHeading = (s: ParentNode): boolean => {
    let v = headed.get(s);
    if (v === undefined) {
      try { v = s.querySelector(HEADING_SELECTOR) !== null; } catch { v = false; }
      headed.set(s, v);
    }
    return v;
  };
  const bounded = new Map<ParentNode, boolean>();
  const isBoundary = (s: ParentNode): boolean => {
    let v = bounded.get(s);
    if (v === undefined) {
      v = hasHeading(s) || ((s as unknown as Node).nodeType === 11 && fieldsIn(s) >= 2);
      try { v ||= Array.from(s.querySelectorAll('button, input[type="submit"]')).some(isActionControl); } catch { /* not a boundary */ }
      bounded.set(s, v);
    }
    return v;
  };

  return el => {
    const scopes = loose.get(el);
    if (!scopes) {
      const form = composedClosest(el, "form");
      return form ? { scope: form, kind: "form" } : { scope: composedClosest(el, MODAL_SELECTOR) ?? el.ownerDocument, kind: "modal" };
    }
    const at = scopes.findIndex(isBoundary);
    if (at < 0) return { scope: el.ownerDocument, kind: "container" };
    const first = scopes[at]!;
    // A password alone in its container may be one of a registration's two, or share only its row with the button: look further out.
    if (isPasswordInput(el) && fieldsIn(first) === 1) {
      const outer = scopes.slice(at + 1).find(s => isBoundary(s) && ((counts.get(s)?.passwords ?? 0) > 1 || (!hasHeading(first) && fieldsIn(s) > 1)));
      if (outer) return { scope: outer, kind: "container" };
    }
    return { scope: first, kind: "container" };
  };
}

function analyzeCluster(
  scope: ParentNode,
  visibleInputs: readonly HTMLInputElement[],
  hrefPath: string,
  excludeNestedForms: boolean,
  lookup: LabelLookup,
): LoginFormMatch | null {
  if (visibleInputs.length === 0) return null;

  const passwords: HTMLInputElement[] = [];
  const textInputs: HTMLInputElement[] = [];

  for (const input of visibleInputs) {
    const type = (input.getAttribute("type") ?? "text").toLowerCase();
    if (SKIP_INPUT_TYPES.has(type)) continue;
    const text = labelTextOf(input, lookup);
    if (isExcludedInput(input, text)) return null;
    if (type === "password") {
      passwords.push(input);
    } else if (type === "email" || type === "text" || type === "tel" || type === "") {
      textInputs.push(input);
    }
  }

  // Two or more password inputs in one cluster indicates registration or password-change (confirm password).
  if (passwords.length > 1) return null;
  // A multi-field application or registration form has 3+ text/password fields.
  if (passwords.length + textInputs.length > 2) return null;

  const ctxText = containerContextText(scope, excludeNestedForms);
  if (EXCLUDE_OTP_RE.test(ctxText) || EXCLUDE_CAPTCHA_RE.test(ctxText) || EXCLUDE_REGISTER_RE.test(ctxText)) {
    return null;
  }

  const passwordInput = passwords[0] ?? null;

  // Case 1: 2-field login (identifier + password)
  if (passwordInput && textInputs.length === 1) {
    const candidate = textInputs[0]!;
    const text = labelTextOf(candidate, lookup);
    if (SEARCH_RE.test(text) && (candidate.getAttribute("type") ?? "").toLowerCase() !== "email") return null;
    return { emailInput: candidate, passwordInput, fieldCount: 2 };
  }

  // Case 2: 1-field password-only login step
  if (passwordInput && textInputs.length === 0) {
    return { emailInput: null, passwordInput, fieldCount: 1 };
  }

  // Case 3: 1-field email/username-only login step (requires explicit sign-in context)
  if (!passwordInput && textInputs.length === 1) {
    const candidate = textInputs[0]!;
    const text = labelTextOf(candidate, lookup);
    if (!isEmailOrUserCandidate(candidate, text)) return null;
    const hasSignInContext = SIGNIN_CONTEXT_RE.test(ctxText) || /\/(login|signin|sign-in|log-in)(\/|$)/i.test(hrefPath);
    if (!hasSignInContext) return null;
    return { emailInput: candidate, passwordInput: null, fieldCount: 1 };
  }

  return null;
}

const KIND_PRIORITY: Record<BoundaryKind, number> = { modal: 0, form: 1, container: 2 };

/**
 * Detect a visible 1-field or 2-field sign-in form across the document, open/closed shadow roots,
 * and verified same-origin iframes using input-anchored semantic cluster grouping.
 * Accepts an optional shared `LoginScanContext` to reuse pre-collected roots and challenge-gate status.
 */
export function detectLoginForm(
  doc: Document,
  href?: string,
  ctx?: LoginScanContext,
): LoginFormMatch | null {
  if (!doc) return null;
  const path = (() => {
    try { return new URL(href ?? doc.location?.href ?? "https://example.com").pathname; } catch { return ""; }
  })();

  const roots = ctx?.roots
    ? filterSameOriginRoots(doc, ctx.roots)
    : collectScanRoots(doc);

  const gate = ctx && "challengeGate" in ctx
    ? (ctx.challengeGate ?? null)
    : detectChallengeGate(doc, { roots });
  if (gate) return null;

  const visibleInputs: HTMLInputElement[] = [];
  const seenInputs = new Set<HTMLInputElement>();
  for (const root of roots) {
    let inputs: ArrayLike<Element>;
    try {
      inputs = root.querySelectorAll("input");
    } catch {
      continue;
    }
    for (let i = 0; i < inputs.length; i++) {
      const inp = inputs[i] as HTMLInputElement;
      if (!inp || seenInputs.has(inp)) continue;
      seenInputs.add(inp);
      if (!isVisibleInput(inp)) continue;
      const type = (inp.getAttribute("type") ?? "text").toLowerCase();
      if (SKIP_INPUT_TYPES.has(type)) continue;
      visibleInputs.push(inp);
    }
  }
  if (visibleInputs.length === 0) return null;

  const boundaryOf = createBoundaries(visibleInputs);
  const clusters = new Map<ParentNode, { kind: BoundaryKind; inputs: HTMLInputElement[] }>();
  for (const inp of visibleInputs) {
    const { scope, kind } = boundaryOf(inp);
    const entry = clusters.get(scope);
    if (entry) entry.inputs.push(inp);
    else clusters.set(scope, { kind, inputs: [inp] });
  }

  // A sign-in has at most two fields: larger groups go before any label is read.
  const lookup = createLabelLookup(roots);
  const ordered = Array.from(clusters.entries())
    .filter(([, entry]) => entry.inputs.filter(isFieldInput).length <= 2)
    .filter(([, entry]) => entry.inputs.some(inp => isPasswordInput(inp) || isEmailOrUserCandidate(inp, labelTextOf(inp, lookup))))
    .sort((a, b) => KIND_PRIORITY[a[1].kind] - KIND_PRIORITY[b[1].kind]);

  for (const [scope, entry] of ordered) {
    const match = analyzeCluster(scope, entry.inputs, path, entry.kind !== "form", lookup);
    if (match) return match;
  }

  return null;
}

function writeLoginField(el: HTMLInputElement, value: string): boolean {
  if (!el.isConnected || el.disabled || el.readOnly) return false;
  setText(el, value);
  if (el.value !== value) {
    setTextAsTyped(el, value);
  }
  return el.value === value;
}

export interface LoginFillResult {
  filledEmail: boolean;
  filledPassword: boolean;
  filledCount: number;
}

/**
 * Fill matched login email and password fields using fill.ts's React/Vue-compatible writers.
 * Never clicks submit or sign-in buttons, and never logs or returns credential values.
 */
export function fillLoginForm(
  match: LoginFormMatch,
  creds: { username: string; password: string },
): LoginFillResult {
  const filledEmail = match.emailInput ? writeLoginField(match.emailInput, creds.username) : false;
  const filledPassword = match.passwordInput ? writeLoginField(match.passwordInput, creds.password) : false;
  const filledCount = (filledEmail ? 1 : 0) + (filledPassword ? 1 : 0);
  return { filledEmail, filledPassword, filledCount };
}
