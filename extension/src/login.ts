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
  composedGetById,
  composedParent,
  composedQueryAll,
  composedQueryFirst,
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

function labelTextOf(el: HTMLInputElement): string {
  const parts: string[] = [];
  const doc = el.ownerDocument;
  const rootNode: ParentNode | null =
    typeof el.getRootNode === "function" ? (el.getRootNode() as ParentNode) : doc;
  const aria = el.getAttribute("aria-label");
  if (aria) parts.push(aria);
  const labelledBy = el.getAttribute("aria-labelledby");
  if (labelledBy) {
    for (const id of labelledBy.trim().split(/\s+/)) {
      if (!id) continue;
      const ref =
        composedGetById(rootNode, id)
        ?? (rootNode !== doc ? composedGetById(doc, id) : null);
      if (ref?.textContent) parts.push(ref.textContent);
    }
  }
  const idAttr = el.getAttribute("id") || el.id;
  if (idAttr) {
    const escaped = typeof CSS !== "undefined" && typeof CSS.escape === "function"
      ? CSS.escape(idAttr)
      : idAttr.replace(/"/g, '\\"');
    const selector = `label[for="${escaped}"]`;
    let lbl: Element | null = null;
    if (rootNode && typeof (rootNode as { querySelector?: unknown }).querySelector === "function") {
      try { lbl = rootNode.querySelector(selector); } catch { lbl = null; }
    }
    if (!lbl && rootNode !== doc) {
      lbl = composedQueryFirst(doc, selector);
    }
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

function hasSemanticContext(node: ParentNode): boolean {
  if (typeof (node as { querySelector?: unknown }).querySelector !== "function") return false;
  try {
    return node.querySelector(CONTEXT_SELECTOR) !== null;
  } catch {
    return false;
  }
}

type BoundaryKind = "modal" | "form" | "container";

function semanticBoundaryOf(el: HTMLInputElement): { scope: ParentNode; kind: BoundaryKind } {
  const form = composedClosest(el, "form");
  if (form) return { scope: form, kind: "form" };

  const modal = composedClosest(el, MODAL_SELECTOR);
  if (modal) return { scope: modal, kind: "modal" };

  const rootNode: ParentNode =
    typeof el.getRootNode === "function" ? (el.getRootNode() as ParentNode) : el.ownerDocument;

  // Walk up within the current tree to find the lowest non-form container with heading/action context.
  let cur: Element | null = el.parentElement;
  for (let d = 0; cur && d < 32; d++, cur = cur.parentElement) {
    const tag = localNameOf(cur);
    if (tag === "body" || tag === "html") break;
    if (tag !== "form" && hasSemanticContext(cur)) {
      return { scope: cur, kind: "container" };
    }
  }

  // If inside a ShadowRoot, keep the shadow root when it owns the widget (context or 2+ inputs);
  // otherwise step out across the shadow host to group single-input web components together.
  if (rootNode && (rootNode as { nodeType?: number }).nodeType === 11) {
    if (hasSemanticContext(rootNode)) return { scope: rootNode, kind: "container" };
    let shadowInputCount = 0;
    try { shadowInputCount = rootNode.querySelectorAll("input").length; } catch { shadowInputCount = 0; }
    if (shadowInputCount >= 2) return { scope: rootNode, kind: "container" };
    let host: Element | null = composedParent(el);
    for (let d = 0; host && d < 32; d++, host = composedParent(host)) {
      const tag = localNameOf(host);
      if (tag === "body" || tag === "html") break;
      if (tag !== "form" && hasSemanticContext(host)) {
        return { scope: host, kind: "container" };
      }
    }
    return { scope: rootNode, kind: "container" };
  }

  return { scope: rootNode || el.ownerDocument, kind: "container" };
}

function analyzeCluster(
  scope: ParentNode,
  visibleInputs: readonly HTMLInputElement[],
  hrefPath: string,
  excludeNestedForms: boolean,
): LoginFormMatch | null {
  if (visibleInputs.length === 0) return null;

  const passwords: HTMLInputElement[] = [];
  const textInputs: HTMLInputElement[] = [];

  for (const input of visibleInputs) {
    const type = (input.getAttribute("type") ?? "text").toLowerCase();
    if (SKIP_INPUT_TYPES.has(type)) continue;
    const text = labelTextOf(input);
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
    const text = labelTextOf(candidate);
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
    const text = labelTextOf(candidate);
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

  const clusters = new Map<ParentNode, { kind: BoundaryKind; inputs: HTMLInputElement[]; hasAnchor: boolean }>();
  for (const inp of visibleInputs) {
    const { scope, kind } = semanticBoundaryOf(inp);
    let entry = clusters.get(scope);
    if (!entry) {
      entry = { kind, inputs: [], hasAnchor: false };
      clusters.set(scope, entry);
    }
    entry.inputs.push(inp);
    if (!entry.hasAnchor) {
      const type = (inp.getAttribute("type") ?? "text").toLowerCase();
      if (type === "password" || isEmailOrUserCandidate(inp, labelTextOf(inp))) {
        entry.hasAnchor = true;
      }
    }
  }

  const ordered = Array.from(clusters.entries())
    .filter(([, entry]) => entry.hasAnchor)
    .sort((a, b) => KIND_PRIORITY[a[1].kind] - KIND_PRIORITY[b[1].kind]);

  for (const [scope, entry] of ordered) {
    const match = analyzeCluster(scope, entry.inputs, path, entry.kind !== "form");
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
