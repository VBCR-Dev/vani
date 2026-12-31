// Interactive browser bridge connecting Jarvis's transport-agnostic DOM adapter contract
// to Vani's composed-DOM traversal, controlled-input readback, multi-step flow gating,
// and native messaging transport modules without duplicating business logic.

import {
  COMPOSED_MAX_DEPTH,
  COMPOSED_MAX_MS,
  COMPOSED_MAX_NODES,
  type ComposedBudget,
  composedRoots,
  shadowRootOf,
} from "./composeddom";
import { type FieldRef, scanForm } from "./extract";
import {
  type AggregatedStepDecision,
  type FlowHaltReason,
  type FrameStepEvaluation,
  type MultiStepFlowRecord,
  aggregateStepEvaluations,
  flowHaltMessage,
  isHttpOrigin,
  originOfUrl,
} from "./multistep";
import {
  JARVIS_NATIVE_HOST,
  type Transport,
  runAbortableTransport,
} from "./nativehost";
import {
  DRAFT_VALUE_ATTR,
  type ElementSetLike,
  type WriteCheck,
  draftHeld,
  evaluateWrites,
  fileAttached,
  parseFileMark,
} from "./readback";

export interface JarvisDOMBudget {
  max_depth?: number;
  max_nodes?: number;
  max_ms?: number;
}

export interface JarvisDOMSelector {
  css_selector?: string;
  shadow_path?: string[];
  frame_id?: number;
  frame_origin?: string;
  role?: string;
  name?: string;
  identifier?: string;
}

export interface JarvisDOMNode {
  id: string;
  tag: string;
  role?: string;
  name?: string;
  value?: string;
  shadow_depth: number;
  in_closed_shadow?: boolean;
  frame_id: number;
  frame_origin?: string;
  editable: boolean;
  disabled: boolean;
}

export interface JarvisDOMQueryRequest {
  op: "dom_query";
  expected_origin: string;
  selector: JarvisDOMSelector;
  budget?: JarvisDOMBudget;
}

export interface JarvisDOMQueryResult {
  origin: string;
  url: string;
  nodes: JarvisDOMNode[];
  scanned_nodes: number;
  truncated: boolean;
  halt_reason?: FlowHaltReason;
}

export interface JarvisDOMWriteRequest {
  op: "dom_write";
  expected_origin: string;
  selector: JarvisDOMSelector;
  value: string;
  verify_readback?: boolean;
  budget?: JarvisDOMBudget;
}

export interface JarvisReadbackCheck {
  label: string;
  held: boolean;
  expected_value?: string;
  actual_value?: string;
  user_edited?: boolean;
}

export interface JarvisDOMWriteResult {
  origin: string;
  url: string;
  written: boolean;
  readback_held: boolean;
  checks?: JarvisReadbackCheck[];
  halt_reason?: FlowHaltReason;
}

export interface JarvisReadbackRequest {
  op: "dom_readback";
  expected_origin: string;
}

export interface JarvisReadbackResult {
  origin: string;
  url: string;
  all_held: boolean;
  checks: JarvisReadbackCheck[];
  halt_reason?: FlowHaltReason;
}

export interface JarvisFlowStateRequest {
  op: "flow_state";
  expected_origin: string;
}

export interface JarvisFrameStepEvaluationWire {
  frame_id: number;
  origin?: string;
  missed_count: number;
  file_missing: boolean;
  validation_error?: string;
  auth_gate?: string;
  has_final_submit: boolean;
  advance_count: number;
  advance_label?: string;
  step_signature: string;
  has_fields: boolean;
}

export interface JarvisFlowStateSnapshot {
  transport: "extension";
  origin: string;
  url: string;
  step_count: number;
  max_steps: number;
  frames: JarvisFrameStepEvaluationWire[];
  halt_reason?: FlowHaltReason;
  halt_detail?: string;
}

export type JarvisBridgeRequest =
  | JarvisDOMQueryRequest
  | JarvisDOMWriteRequest
  | JarvisReadbackRequest
  | JarvisFlowStateRequest;

export interface JarvisBridgeContext {
  doc: ParentNode;
  url: string;
  frameId?: number;
  flow?: MultiStepFlowRecord | null;
  frameEvaluations?: readonly FrameStepEvaluation[];
  fieldRefs?: readonly FieldRef[];
  userEdited?: ElementSetLike;
  /** Optional custom write callback (e.g. React/Angular controlled input driver). */
  writeElement?: (el: Element, value: string) => void;
}

/** Clamp caller-provided budgets to Vani's hard composed-DOM limits. */
export function clampBudget(b?: JarvisDOMBudget): Required<ComposedBudget> {
  const clamp = (v: number | undefined, max: number): number => {
    if (typeof v !== "number" || !Number.isFinite(v) || v <= 0) return max;
    return Math.min(max, Math.floor(v));
  };
  return {
    maxDepth: clamp(b?.max_depth, COMPOSED_MAX_DEPTH),
    maxNodes: clamp(b?.max_nodes, COMPOSED_MAX_NODES),
    maxMs: clamp(b?.max_ms, COMPOSED_MAX_MS),
  };
}

function nowMs(): number {
  return typeof performance !== "undefined" && typeof performance.now === "function"
    ? performance.now()
    : Date.now();
}

function readElementValue(el: Element): string | undefined {
  const input = el as { value?: unknown; textContent?: string | null; isContentEditable?: boolean };
  if (typeof input.value === "string") return input.value;
  if (input.isContentEditable) return input.textContent ?? "";
  return undefined;
}

function isEditableElement(el: Element): boolean {
  const tag = (el.localName || el.tagName || "").toLowerCase();
  if (tag === "input" || tag === "textarea" || tag === "select") {
    return !(el as { disabled?: boolean; readOnly?: boolean }).disabled
      && !(el as { readOnly?: boolean }).readOnly;
  }
  return Boolean((el as { isContentEditable?: boolean }).isContentEditable);
}

function elementName(el: Element): string {
  return (
    el.getAttribute("aria-label")
    || el.getAttribute("name")
    || el.getAttribute("placeholder")
    || el.getAttribute("id")
    || (el.textContent ?? "").trim().slice(0, 80)
  );
}

function matchesSelectorFilters(el: Element, sel: JarvisDOMSelector): boolean {
  if (sel.role) {
    const role = el.getAttribute("role") || (el.localName || el.tagName || "").toLowerCase();
    if (role !== sel.role) return false;
  }
  if (sel.identifier) {
    const id = el.getAttribute("id") || el.getAttribute("data-automation-id") || "";
    if (id !== sel.identifier) return false;
  }
  if (sel.name) {
    if (elementName(el) !== sel.name) return false;
  }
  return true;
}

interface FoundElement {
  el: Element;
  shadowDepth: number;
  inClosedShadow: boolean;
}

/**
 * Bounded composed-DOM query reusing Vani's `shadowRootOf` and `composedRoots`.
 * Supports explicit `shadow_path` host chains or full composed-tree scanning.
 */
function findElements(
  root: ParentNode,
  sel: JarvisDOMSelector,
  budget: Required<ComposedBudget>,
): { found: FoundElement[]; scanned: number; truncated: boolean } {
  const t0 = nowMs();
  let scanned = 0;
  let truncated = false;
  const found: FoundElement[] = [];

  if (sel.shadow_path && sel.shadow_path.length > 0) {
    if (sel.shadow_path.length > budget.maxDepth) {
      return { found: [], scanned: 0, truncated: true };
    }
    let currentRoots: Array<{ node: ParentNode; depth: number; closed: boolean }> = [
      { node: root, depth: 0, closed: false },
    ];
    for (const hostSelector of sel.shadow_path) {
      const nextRoots: Array<{ node: ParentNode; depth: number; closed: boolean }> = [];
      for (const cur of currentRoots) {
        if (scanned > budget.maxNodes || nowMs() - t0 > budget.maxMs) {
          truncated = true;
          break;
        }
        const qsa = (cur.node as { querySelectorAll?: (s: string) => ArrayLike<Element> }).querySelectorAll;
        if (typeof qsa !== "function") continue;
        let hosts: Element[] = [];
        try {
          hosts = Array.from(qsa.call(cur.node, hostSelector));
        } catch {
          hosts = [];
        }
        for (const host of hosts) {
          if (++scanned > budget.maxNodes) {
            truncated = true;
            break;
          }
          const open = (host as { shadowRoot?: ShadowRoot | null }).shadowRoot;
          const sr = shadowRootOf(host);
          if (sr) {
            nextRoots.push({
              node: sr,
              depth: cur.depth + 1,
              closed: cur.closed || !open,
            });
          }
        }
      }
      currentRoots = nextRoots;
    }
    const css = sel.css_selector || "*";
    for (const cur of currentRoots) {
      const qsa = (cur.node as { querySelectorAll?: (s: string) => ArrayLike<Element> }).querySelectorAll;
      if (typeof qsa !== "function") continue;
      let matches: Element[] = [];
      try {
        matches = Array.from(qsa.call(cur.node, css));
      } catch {
        matches = [];
      }
      for (const el of matches) {
        if (++scanned > budget.maxNodes || nowMs() - t0 > budget.maxMs) {
          truncated = true;
          break;
        }
        if (matchesSelectorFilters(el, sel)) {
          found.push({ el, shadowDepth: cur.depth, inClosedShadow: cur.closed });
        }
      }
    }
    return { found, scanned, truncated };
  }

  // Full composed-tree walk using Vani's composedRoots with identical budgets.
  const roots = composedRoots(root, budget);
  const depthOfRoot = new Map<ParentNode, { depth: number; closed: boolean }>();
  depthOfRoot.set(root, { depth: 0, closed: false });
  for (const r of roots) {
    if (r === root) continue;
    const host = (r as { host?: Element }).host;
    let d = 1;
    let closed = false;
    if (host) {
      const open = (host as { shadowRoot?: ShadowRoot | null }).shadowRoot;
      closed = !open;
      const parentRoot = typeof host.getRootNode === "function" ? (host.getRootNode() as ParentNode) : root;
      const info = depthOfRoot.get(parentRoot);
      if (info) {
        d = info.depth + 1;
        closed = closed || info.closed;
      }
    }
    depthOfRoot.set(r, { depth: d, closed });
  }

  const css = sel.css_selector || "*";
  for (const r of roots) {
    if (scanned > budget.maxNodes || nowMs() - t0 > budget.maxMs) {
      truncated = true;
      break;
    }
    const meta = depthOfRoot.get(r) ?? { depth: 0, closed: false };
    if (meta.depth > budget.maxDepth) {
      truncated = true;
      continue;
    }
    const qsa = (r as { querySelectorAll?: (s: string) => ArrayLike<Element> }).querySelectorAll;
    if (typeof qsa !== "function") continue;
    let matches: Element[] = [];
    try {
      matches = Array.from(qsa.call(r, css));
    } catch {
      matches = [];
    }
    for (const el of matches) {
      if (++scanned > budget.maxNodes || nowMs() - t0 > budget.maxMs) {
        truncated = true;
        break;
      }
      if (matchesSelectorFilters(el, sel)) {
        found.push({ el, shadowDepth: meta.depth, inClosedShadow: meta.closed });
      }
    }
  }
  return { found, scanned, truncated };
}

function defaultWriteElement(el: Element, value: string): void {
  const input = el as { value?: string; textContent?: string | null; isContentEditable?: boolean; dispatchEvent?: (e: Event) => boolean };
  if ("value" in input && !input.isContentEditable) {
    input.value = value;
  } else if (input.isContentEditable) {
    input.textContent = value;
  }
  if (typeof input.dispatchEvent === "function" && typeof Event === "function") {
    try {
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.dispatchEvent(new Event("change", { bubbles: true }));
    } catch {
      // Test DOMs without full Event constructors still complete the value write.
    }
  }
}

function checkOrigin(expectedOrigin: string, currentUrl: string): { origin: string; mismatch: boolean } {
  const origin = originOfUrl(currentUrl) ?? "";
  if (!isHttpOrigin(expectedOrigin) || !isHttpOrigin(origin)) {
    return { origin, mismatch: true };
  }
  return { origin, mismatch: origin !== expectedOrigin };
}

function toWireFrameEval(ev: FrameStepEvaluation, origin: string): JarvisFrameStepEvaluationWire {
  return {
    frame_id: ev.frameId,
    origin,
    missed_count: ev.missedCount,
    file_missing: ev.fileMissing,
    ...(ev.validationError ? { validation_error: ev.validationError } : {}),
    ...(ev.authGate ? { auth_gate: ev.authGate } : {}),
    has_final_submit: ev.hasFinalSubmit,
    advance_count: ev.advanceCount,
    ...(ev.advanceLabel ? { advance_label: ev.advanceLabel } : {}),
    step_signature: ev.stepSignature,
    has_fields: ev.hasFields,
  };
}

/**
 * Execute one Jarvis bridge command against the active browser document using
 * Vani's composed-DOM, readback, and multi-step flow modules.
 */
export function handleJarvisBridgeRequest(
  req: JarvisBridgeRequest,
  ctx: JarvisBridgeContext,
): JarvisDOMQueryResult | JarvisDOMWriteResult | JarvisReadbackResult | JarvisFlowStateSnapshot {
  const frameId = ctx.frameId ?? 0;
  const { origin, mismatch } = checkOrigin(req.expected_origin, ctx.url);

  if (req.op === "dom_query") {
    if (mismatch) {
      return {
        origin,
        url: ctx.url,
        nodes: [],
        scanned_nodes: 0,
        truncated: false,
        halt_reason: "origin_changed",
      };
    }
    const budget = clampBudget(req.budget);
    const { found, scanned, truncated } = findElements(ctx.doc, req.selector, budget);
    const nodes: JarvisDOMNode[] = found.map((item, idx) => {
      const val = readElementValue(item.el);
      const role = item.el.getAttribute("role") || (item.el.localName || item.el.tagName || "").toLowerCase();
      return {
        id: item.el.getAttribute("id") || `node-${frameId}-${idx}`,
        tag: (item.el.localName || item.el.tagName || "").toLowerCase(),
        role,
        name: elementName(item.el),
        ...(val !== undefined ? { value: val } : {}),
        shadow_depth: item.shadowDepth,
        ...(item.inClosedShadow ? { in_closed_shadow: true } : {}),
        frame_id: frameId,
        frame_origin: origin,
        editable: isEditableElement(item.el),
        disabled: Boolean((item.el as { disabled?: boolean }).disabled),
      };
    });
    return {
      origin,
      url: ctx.url,
      nodes,
      scanned_nodes: scanned,
      truncated,
    };
  }

  if (req.op === "dom_write") {
    if (mismatch) {
      return {
        origin,
        url: ctx.url,
        written: false,
        readback_held: false,
        halt_reason: "origin_changed",
      };
    }
    const budget = clampBudget(req.budget);
    const { found } = findElements(ctx.doc, req.selector, budget);
    if (found.length !== 1) {
      return {
        origin,
        url: ctx.url,
        written: false,
        readback_held: false,
        halt_reason: "fill_error",
      };
    }
    const target = found[0]!.el;
    if (!isEditableElement(target)) {
      return {
        origin,
        url: ctx.url,
        written: false,
        readback_held: false,
        halt_reason: "fill_error",
      };
    }
    const writer = ctx.writeElement ?? defaultWriteElement;
    writer(target, req.value);

    // Verify readback using Vani's draftHeld / fileAttached / value readback semantics.
    const verify = req.verify_readback !== false;
    let held = true;
    const checks: JarvisReadbackCheck[] = [];
    if (verify) {
      const fileMark = target.getAttribute("data-vani-file");
      if (fileMark !== null) {
        const expected = parseFileMark(fileMark);
        held = expected !== null && fileAttached(target, expected);
        checks.push({
          label: elementName(target),
          held,
          expected_value: fileMark,
        });
      } else {
        const actual = readElementValue(target) ?? "";
        const drafted = target.getAttribute("data-vani-draft") === "1";
        if (drafted && ctx.fieldRefs) {
          const matchingRef = ctx.fieldRefs.find(r => r.els.includes(target as HTMLElement));
          if (matchingRef) {
            const dh = draftHeld(matchingRef, ctx.userEdited);
            held = dh !== false;
          } else {
            held = actual === req.value;
          }
        } else {
          held = actual === req.value;
        }
        checks.push({
          label: elementName(target),
          held,
          expected_value: req.value,
          actual_value: actual,
        });
      }
    }
    return {
      origin,
      url: ctx.url,
      written: true,
      readback_held: held,
      checks,
      ...(!held ? { halt_reason: "fill_error" as FlowHaltReason } : {}),
    };
  }

  if (req.op === "dom_readback") {
    if (mismatch) {
      return {
        origin,
        url: ctx.url,
        all_held: false,
        checks: [],
        halt_reason: "origin_changed",
      };
    }
    const refs = ctx.fieldRefs ?? scanForm(ctx.doc).refs;
    const rawChecks: WriteCheck[] = evaluateWrites(refs, ctx.userEdited);
    const checks: JarvisReadbackCheck[] = rawChecks.map(c => ({
      label: c.label,
      held: c.held,
    }));
    const allHeld = checks.every(c => c.held);
    return {
      origin,
      url: ctx.url,
      all_held: allHeld,
      checks,
      ...(!allHeld ? { halt_reason: "fill_error" as FlowHaltReason } : {}),
    };
  }

  // op === "flow_state"
  const flow = ctx.flow;
  const stepCount = flow?.stepCount ?? 0;
  const maxSteps = flow?.maxSteps ?? 12;
  const frameEvals = ctx.frameEvaluations ?? [];
  const wireFrames = frameEvals.map(ev => toWireFrameEval(ev, origin));

  if (mismatch || (flow && flow.origin !== origin)) {
    return {
      transport: "extension",
      origin,
      url: ctx.url,
      step_count: stepCount,
      max_steps: maxSteps,
      frames: wireFrames,
      halt_reason: "origin_changed",
      halt_detail: flowHaltMessage("origin_changed"),
    };
  }

  const decision: AggregatedStepDecision = aggregateStepEvaluations(frameEvals, {
    stepCount,
    maxSteps,
  });
  if (decision.action === "halt") {
    return {
      transport: "extension",
      origin,
      url: ctx.url,
      step_count: stepCount,
      max_steps: maxSteps,
      frames: wireFrames,
      halt_reason: decision.reason,
      halt_detail: decision.detail,
    };
  }
  return {
    transport: "extension",
    origin,
    url: ctx.url,
    step_count: stepCount,
    max_steps: maxSteps,
    frames: wireFrames,
  };
}

/**
 * Create an abortable native-messaging transport bound to `JARVIS_NATIVE_HOST`
 * ("dev.vbcr.jarvis_bridge") for Chrome and Safari extension runtimes.
 */
export function createJarvisBridgeTransport(): Transport {
  return (msg, timeoutMs) =>
    runAbortableTransport(timeoutMs, ctl => {
      const b = (globalThis as { browser?: { runtime?: { sendNativeMessage?: (host: string, m: object) => Promise<unknown> } } }).browser;
      if (b?.runtime?.sendNativeMessage) {
        b.runtime.sendNativeMessage(JARVIS_NATIVE_HOST, msg).then(
          res => ctl.resolve(res),
          err => ctl.reject(err instanceof Error ? err : new Error(String(err))),
        );
        return;
      }
      if (typeof chrome !== "undefined" && chrome.runtime?.sendNativeMessage) {
        chrome.runtime.sendNativeMessage(JARVIS_NATIVE_HOST, msg, res => {
          const errMsg = chrome.runtime.lastError?.message;
          if (errMsg) {
            ctl.reject(new Error(errMsg));
            return;
          }
          ctl.resolve(res);
        });
        return;
      }
      ctl.reject(new Error(`native messaging unavailable for ${JARVIS_NATIVE_HOST}`));
    });
}
