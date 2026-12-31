// Unified composed-DOM query, traversal, and observer runtime across open and closed
// Shadow DOM boundaries (Chrome, Safari, and test DOMs). Respects scan depth, node,
// and time budgets and stays realm-safe (nodeType/localName checks, never instanceof).
import { parentOf } from "./domwidget";
import { getRecordedShadowRoot } from "./shadow-hook";

export const COMPOSED_MAX_DEPTH = 4;
export const COMPOSED_MAX_NODES = 15_000;
export const COMPOSED_MAX_MS = 200;
export const SCAN_MAX_ROOTS = 64;

export interface ComposedBudget {
  maxDepth?: number;
  maxNodes?: number;
  maxMs?: number;
}

export interface ScanRootOptions extends ComposedBudget {
  /** Pre-discovered or extra roots to include alongside `root`. */
  extraRoots?: readonly ParentNode[];
  /** Maximum number of roots returned (default: SCAN_MAX_ROOTS = 64). */
  maxRoots?: number;
  /** Whether to descend into accessible same-origin `iframe.contentDocument` trees (default: true). */
  includeIframes?: boolean;
}

/**
 * Resolve an element's open or closed ShadowRoot without exposing privileged data:
 *  1. Open `el.shadowRoot`
 *  2. Main-world hook registry (`getRecordedShadowRoot`, same-realm / Safari-equivalent DOMs)
 *  3. `chrome.dom.openOrClosedShadowRoot(el)` (Chrome isolated-world API)
 *  4. `browser.dom.openOrClosedShadowRoot(el)` (Safari/Firefox WebExtension API)
 *  5. `el.openOrClosedShadowRoot` (Firefox/WebKit fallback)
 */
export function shadowRootOf(el: Element | null | undefined): ShadowRoot | null {
  if (!el || typeof el !== "object") return null;
  try {
    const open = (el as { shadowRoot?: ShadowRoot | null }).shadowRoot;
    if (open) return open;
  } catch { /* ignore */ }
  const recorded = getRecordedShadowRoot(el);
  if (recorded) return recorded;
  try {
    if (typeof chrome !== "undefined" && typeof chrome.dom?.openOrClosedShadowRoot === "function") {
      const r = chrome.dom.openOrClosedShadowRoot(el);
      if (r) return r;
    }
  } catch { /* ignore */ }
  try {
    if (typeof browser !== "undefined" && typeof browser?.dom?.openOrClosedShadowRoot === "function") {
      const r = browser.dom.openOrClosedShadowRoot(el);
      if (r) return r;
    }
  } catch { /* ignore */ }
  try {
    const legacy = (el as { openOrClosedShadowRoot?: ShadowRoot | null }).openOrClosedShadowRoot;
    if (legacy) return legacy;
  } catch { /* ignore */ }
  return null;
}

/** Parent element in the composed tree, stepping out of open or closed shadow roots to their host. */
export function composedParent(el: Element): HTMLElement | null {
  return parentOf(el);
}

/** Nearest composed-tree ancestor (self included) matching `selector`, crossing shadow boundaries. */
export function composedClosest<T extends Element = HTMLElement>(el: Element, selector: string, maxDepth = 64): T | null {
  let cur: Element | null = el;
  for (let d = 0; cur && d <= maxDepth; d++, cur = parentOf(cur)) {
    try {
      if (typeof cur.matches === "function" && cur.matches(selector)) return cur as T;
    } catch {
      return null;
    }
  }
  return null;
}

function nowMs(): number {
  return typeof performance !== "undefined" && typeof performance.now === "function" ? performance.now() : Date.now();
}

function queryLocal<T extends Element>(root: ParentNode, selector: string): T[] {
  if (typeof (root as { querySelectorAll?: unknown }).querySelectorAll !== "function") return [];
  try {
    return Array.from(root.querySelectorAll<T>(selector));
  } catch (e) {
    if (e instanceof SyntaxError) return [];
    throw e;
  }
}

/**
 * Collect `root` and all open/closed descendant shadow roots within `maxDepth`,
 * `maxNodes`, and `maxMs` budgets. Cycle-safe.
 */
export function composedRoots(root: ParentNode | null | undefined, opts: ComposedBudget = {}): ParentNode[] {
  return walkComposedRoots(root, opts, false).roots;
}

/**
 * composedRoots, also saying whether the walk was incomplete: the node or time budget ran out, a root could not be read,
 * or a shadow root sits below `maxDepth`. Finding the last one means reading the elements at `maxDepth`, which count
 * against the same node budget.
 */
export function composedRootsScan(root: ParentNode | null | undefined, opts: ComposedBudget = {}): { roots: ParentNode[]; truncated: boolean } {
  return walkComposedRoots(root, opts, true);
}

function walkComposedRoots(
  root: ParentNode | null | undefined,
  opts: ComposedBudget,
  probeBelow: boolean,
): { roots: ParentNode[]; truncated: boolean } {
  if (!root) return { roots: [], truncated: false };
  const maxDepth = opts.maxDepth ?? COMPOSED_MAX_DEPTH;
  const maxNodes = opts.maxNodes ?? COMPOSED_MAX_NODES;
  const maxMs = opts.maxMs ?? COMPOSED_MAX_MS;
  const t0 = nowMs();
  const seen = new Set<ParentNode>();
  const out: ParentNode[] = [];
  let scanned = 0;
  let capped = false;
  let missed = false;

  const visit = (node: ParentNode, depth: number): void => {
    if (capped || seen.has(node)) return;
    seen.add(node);
    out.push(node);

    const own = shadowRootOf(node as Element);
    if (own && depth < maxDepth) visit(own, depth + 1);
    else if (own) missed = true;

    if (depth >= maxDepth && !probeBelow) return;
    if (typeof (node as { querySelectorAll?: unknown }).querySelectorAll !== "function") return;
    let all: Element[];
    try {
      all = Array.from(node.querySelectorAll("*"));
    } catch {
      missed = true;
      return;
    }
    for (const el of all) {
      if (capped) return;
      if (++scanned > maxNodes || ((scanned & 255) === 0 && nowMs() - t0 > maxMs)) {
        capped = true;
        return;
      }
      const sr = shadowRootOf(el);
      if (!sr) continue;
      if (depth < maxDepth) visit(sr, depth + 1);
      else if (!seen.has(sr)) { missed = true; return; }
    }
  };

  visit(root, 0);
  return { roots: out, truncated: capped || missed };
}

function localNameOf(el: Element): string {
  const ln = (el as { localName?: string }).localName;
  if (typeof ln === "string" && ln) return ln.toLowerCase();
  const tn = (el as { tagName?: string }).tagName;
  return typeof tn === "string" ? tn.toLowerCase() : "";
}

function normalizeHttpOrigin(raw: string | null | undefined): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed === "null") return null;
  try {
    const parsed = new URL(trimmed);
    if (!parsed.origin || parsed.origin === "null") return null;
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
    return parsed.origin;
  } catch {
    return null;
  }
}

/**
 * Resolve a Document's exact http(s) origin (`protocol + host + port`).
 * Returns `null` for opaque (`"null"`), sandboxed, non-http(s), or unverifiable origins.
 */
export function documentOrigin(doc: Document | null | undefined): string | null {
  if (!doc || typeof doc !== "object") return null;
  try {
    const winOrigin = (doc.defaultView as { origin?: unknown } | null | undefined)?.origin;
    if (typeof winOrigin === "string") {
      if (winOrigin === "null") return null;
      const norm = normalizeHttpOrigin(winOrigin);
      if (norm) return norm;
    }
  } catch {
    return null;
  }
  try {
    const loc = (doc as { location?: { origin?: unknown; href?: unknown } | null }).location;
    if (loc) {
      if (typeof loc.origin === "string") {
        if (loc.origin === "null") return null;
        const norm = normalizeHttpOrigin(loc.origin);
        if (norm) return norm;
      }
      if (typeof loc.href === "string") {
        const norm = normalizeHttpOrigin(loc.href);
        if (norm) return norm;
      }
    }
  } catch {
    return null;
  }
  return null;
}

function isSandboxedOpaqueIframe(el: Element): boolean {
  try {
    const raw = typeof el.getAttribute === "function" ? el.getAttribute("sandbox") : null;
    if (raw === null) return false;
    const tokens = raw.toLowerCase().trim().split(/\s+/).filter(Boolean);
    return !tokens.includes("allow-same-origin");
  } catch {
    return true;
  }
}

/**
 * Verify that `childDoc` (and its enclosing `iframe`, when provided) shares the exact non-opaque
 * origin of `topDoc`. Rejects opaque `"null"`, sandboxed, cross-origin, and unverifiable frames.
 */
export function isSameOriginIframe(
  topDoc: Document | null | undefined,
  childDoc: Document | null | undefined,
  iframeEl?: Element | null,
): boolean {
  if (!topDoc || !childDoc) return false;
  if (childDoc === topDoc) return true;
  if (iframeEl && isSandboxedOpaqueIframe(iframeEl)) return false;
  const topOrigin = documentOrigin(topDoc);
  if (!topOrigin) return false;
  const childOrigin = documentOrigin(childDoc);
  if (!childOrigin) return false;
  return childOrigin === topOrigin;
}

/**
 * Filter a pre-collected root list so any secondary `Document` (e.g., iframe `contentDocument`)
 * is retained only when it satisfies exact top-document origin equality.
 */
export function filterSameOriginRoots(
  topDoc: Document | null | undefined,
  roots: readonly ParentNode[],
): ParentNode[] {
  if (!topDoc) return [];
  const out: ParentNode[] = [];
  const seen = new Set<ParentNode>();
  for (const r of roots) {
    if (!r || seen.has(r)) continue;
    if (typeof (r as { querySelectorAll?: unknown }).querySelectorAll !== "function") continue;
    const nt = (r as { nodeType?: number }).nodeType;
    if (nt === 9 && r !== topDoc) {
      let frameEl: Element | null = null;
      try {
        frameEl = ((r as Document).defaultView as { frameElement?: Element | null } | null | undefined)?.frameElement ?? null;
      } catch {
        continue;
      }
      if (!isSameOriginIframe(topDoc, r as Document, frameEl)) continue;
    }
    seen.add(r);
    out.push(r);
  }
  return out;
}

/**
 * Shared budgeted root collector across open shadow roots, closed shadow roots (via `shadowRootOf`),
 * and verified same-origin `iframe.contentDocument` trees.
 * Enforces `COMPOSED_MAX_DEPTH`, `COMPOSED_MAX_NODES`, `COMPOSED_MAX_MS`, and `SCAN_MAX_ROOTS`
 * and requires exact top-document origin equality on every traversed iframe.
 */
export function collectScanRoots(
  root: ParentNode | null | undefined,
  opts: ScanRootOptions = {},
): ParentNode[] {
  if (!root || typeof (root as { querySelectorAll?: unknown }).querySelectorAll !== "function") return [];
  const maxDepth = opts.maxDepth ?? COMPOSED_MAX_DEPTH;
  const maxNodes = opts.maxNodes ?? COMPOSED_MAX_NODES;
  const maxMs = opts.maxMs ?? COMPOSED_MAX_MS;
  const maxRoots = opts.maxRoots ?? SCAN_MAX_ROOTS;
  const includeIframes = opts.includeIframes ?? true;
  const t0 = nowMs();

  const topDoc: Document | null =
    (root as { nodeType?: number }).nodeType === 9
      ? (root as Document)
      : ((root as { ownerDocument?: Document | null }).ownerDocument ?? null);

  const seen = new Set<ParentNode>();
  const out: ParentNode[] = [];
  const queue: Array<{ node: ParentNode; depth: number }> = [];

  const enqueue = (node: ParentNode | null | undefined, depth: number): void => {
    if (!node || seen.has(node) || out.length >= maxRoots) return;
    if (typeof (node as { querySelectorAll?: unknown }).querySelectorAll !== "function") return;
    const nt = (node as { nodeType?: number }).nodeType;
    if (nt === 9 && topDoc && node !== topDoc) {
      let frameEl: Element | null = null;
      try {
        frameEl = ((node as Document).defaultView as { frameElement?: Element | null } | null | undefined)?.frameElement ?? null;
      } catch {
        return;
      }
      if (!isSameOriginIframe(topDoc, node as Document, frameEl)) return;
    }
    seen.add(node);
    out.push(node);
    queue.push({ node, depth });
  };

  enqueue(root, 0);
  if (opts.extraRoots) {
    for (const r of opts.extraRoots) enqueue(r, 0);
  }

  let scanned = 0;
  let capped = false;
  for (let qi = 0; qi < queue.length && !capped && out.length < maxRoots; qi++) {
    const { node, depth } = queue[qi]!;
    const own = shadowRootOf(node as Element);
    if (own && depth < maxDepth) enqueue(own, depth + 1);
    if (depth >= maxDepth) continue;

    let all: Element[];
    try {
      all = Array.from(node.querySelectorAll("*"));
    } catch {
      continue;
    }
    for (const el of all) {
      if (capped || out.length >= maxRoots) break;
      if (++scanned > maxNodes || ((scanned & 255) === 0 && nowMs() - t0 > maxMs)) {
        capped = true;
        break;
      }
      const sr = shadowRootOf(el);
      if (sr) enqueue(sr, depth + 1);
      if (includeIframes && localNameOf(el) === "iframe") {
        if (isSandboxedOpaqueIframe(el)) continue;
        try {
          const childDoc = (el as HTMLIFrameElement).contentDocument;
          if (childDoc && topDoc && isSameOriginIframe(topDoc, childDoc, el)) {
            enqueue(childDoc, depth + 1);
          }
        } catch {
          // Cross-origin iframe: cannot access contentDocument; iframe element itself is still inspected in its parent root.
        }
      }
    }
  }

  return out;
}

/**
 * All roots relevant to a widget element `el`: its own shadow root (if any), enclosing
 * ancestor shadow roots, its `ownerDocument`, and any open/closed shadow roots reachable
 * from its document (bounded by budget).
 */
export function composedRootsFor(el: Element, opts: ComposedBudget = {}): Node[] {
  const out: Node[] = [];
  const seen = new Set<Node>();
  const add = (n: Node | null | undefined): void => {
    if (!n || seen.has(n)) return;
    seen.add(n);
    out.push(n);
  };

  const doc = el.ownerDocument;
  if (doc) add(doc);

  let cur: Element | null = el;
  for (let d = 0; cur && d < 16; d++) {
    const r: Node | null = typeof cur.getRootNode === "function" ? cur.getRootNode() : null;
    if (r && r !== cur && r.nodeType === 11) {
      add(r);
      const host: Element | undefined = (r as { host?: Element }).host;
      if (host && host !== cur) { cur = host; continue; }
    }
    break;
  }

  if (doc) {
    for (const r of composedRoots(doc, opts)) add(r);
  }
  return out;
}

/** Query all elements matching `selector` across `root` and its open/closed shadow roots within budgets. */
export function composedQueryAll<T extends Element = HTMLElement>(
  root: ParentNode | null | undefined,
  selector: string,
  opts: ComposedBudget = {},
): T[] {
  if (!root) return [];
  const out: T[] = [];
  const seen = new Set<Element>();
  for (const r of composedRoots(root, opts)) {
    for (const el of queryLocal<T>(r, selector)) {
      if (!seen.has(el)) {
        seen.add(el);
        out.push(el);
      }
    }
  }
  return out;
}

/** Query the first element matching `selector` across `root` and its open/closed shadow roots. */
export function composedQueryFirst<T extends Element = HTMLElement>(
  root: ParentNode | null | undefined,
  selector: string,
  opts: ComposedBudget = {},
): T | null {
  if (!root) return null;
  for (const r of composedRoots(root, opts)) {
    if (typeof (r as { querySelector?: unknown }).querySelector === "function") {
      try {
        const hit = r.querySelector<T>(selector);
        if (hit) return hit;
      } catch { /* ignore */ }
    } else {
      const hits = queryLocal<T>(r, selector);
      if (hits[0]) return hits[0];
    }
  }
  return null;
}

/**
 * Find an element by exact `id` equality across `root` and its open/closed shadow roots
 * without constructing an untrusted CSS selector from `id`.
 */
export function composedGetById<T extends Element = HTMLElement>(
  root: ParentNode | null | undefined,
  id: string,
  opts: ComposedBudget = {},
): T | null {
  if (!root || !id) return null;
  const docLike = root as { getElementById?: (i: string) => Element | null };
  if (typeof docLike.getElementById === "function") {
    try {
      const direct = docLike.getElementById(id);
      if (direct) return direct as T;
    } catch { /* ignore */ }
  }
  for (const r of composedRoots(root, opts)) {
    const subDoc = r as { getElementById?: (i: string) => Element | null };
    if (r !== root && typeof subDoc.getElementById === "function") {
      try {
        const hit = subDoc.getElementById(id);
        if (hit) return hit as T;
      } catch { /* ignore */ }
    }
    for (const el of queryLocal<Element>(r, "[id]")) {
      if (el.getAttribute("id") === id) return el as T;
    }
  }
  return null;
}

/**
 * Observe DOM mutations across all composed roots for `target` (an Element, a Node, or a list of Nodes).
 * Returns an idempotent disconnect callback.
 */
export function observeComposedRoots(
  target: Element | Node | readonly Node[],
  onMutation: () => void,
  options: MutationObserverInit = { childList: true, attributes: true, characterData: true, subtree: true },
): () => void {
  const roots: Node[] = Array.isArray(target)
    ? [...target]
    : (target as Node).nodeType === 1
      ? composedRootsFor(target as Element)
      : [target as Node];
  const MO = (globalThis as { MutationObserver?: typeof MutationObserver }).MutationObserver;
  if (typeof MO !== "function" || roots.length === 0) return () => {};
  const observer = new MO(() => { onMutation(); });
  let attached = 0;
  for (const r of roots) {
    try {
      observer.observe(r, options);
      attached++;
    } catch { /* disconnected or non-Node mock */ }
  }
  if (attached === 0) return () => {};
  let active = true;
  return () => {
    if (!active) return;
    active = false;
    try { observer.disconnect(); } catch { /* ignore */ }
  };
}
