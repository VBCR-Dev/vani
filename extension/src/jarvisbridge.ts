// Interactive browser bridge connecting Jarvis's transport-agnostic DOM adapter contract
// to Vani's composed-DOM traversal, controlled-input readback, multi-step flow gating,
// and native messaging transport modules without duplicating business logic.

import { fieldExcluded, pageUrl, personalField } from "./autofilljob";
import {
  COMPOSED_MAX_DEPTH,
  COMPOSED_MAX_MS,
  COMPOSED_MAX_NODES,
  type ComposedBudget,
  composedRootsScan,
  shadowRootOf,
} from "./composeddom";
import { type FieldRef, filledBy, labelOf, scanForm } from "./extract";
import {
  type AggregatedStepDecision,
  type FailedFrameEvaluation,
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
  clearDraftUserEdit,
  evaluateWrites,
} from "./readback";
import type { FieldInfo, FieldKind } from "./types";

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
  /** Absent when the control holds none, or when it is withheld (value_withheld). */
  value?: string;
  /** The control is a password, hidden or file input, or a secret, personal or unnamed field: its value is never sent. */
  value_withheld?: true;
  /** For a withheld value: whether the control holds anything. Left out for a choice, where it would name the answer. */
  has_value?: boolean;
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
  user_edited?: boolean;
}

export interface JarvisDOMWriteResult {
  origin: string;
  url: string;
  written: boolean;
  /** Absent when the caller asked for no readback: the write is then unverified, not held. */
  readback_held?: boolean;
  unverified?: true;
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
  /** Nothing was there to check, or the form scan was incomplete: all_held is false, though no check may have failed. */
  unverified?: true;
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
  /** Frames that did not answer. flow_state needs it: pass [] when every frame answered; left out, the step halts. */
  failedFrames?: readonly FailedFrameEvaluation[];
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

/** Input types whose value is what the person typed. Choices, files, buttons, password and hidden inputs are never written. */
const WRITABLE_TYPES: ReadonlySet<string> = new Set([
  "text", "search", "email", "tel", "url", "number", "date", "month", "week", "time", "datetime-local",
]);
/** Input types whose value is the page's own button text, not an answer. */
const BUTTON_TYPES: ReadonlySet<string> = new Set(["submit", "button", "reset", "image"]);

function tagOf(el: Element): string {
  return (el.localName || el.tagName || "").toLowerCase();
}

function inputType(el: Element): string {
  const t = (el as { type?: unknown }).type;
  return (typeof t === "string" && t ? t : "text").toLowerCase();
}

function isEditableElement(el: Element): boolean {
  const tag = tagOf(el);
  if (tag === "input" || tag === "textarea" || tag === "select") {
    if (tag === "input" && !WRITABLE_TYPES.has(inputType(el))) return false;
    return !(el as { disabled?: boolean; readOnly?: boolean }).disabled
      && !(el as { readOnly?: boolean }).readOnly;
  }
  return Boolean((el as { isContentEditable?: boolean }).isContentEditable);
}

/** Whether an element's text is, or holds, what the person typed: a rich-text editor, part of one, or a textarea. */
function holdsTypedText(el: Element): boolean {
  if (tagOf(el) === "textarea" || (el as { isContentEditable?: boolean }).isContentEditable) return true;
  try {
    return el.querySelector("textarea, [contenteditable]") !== null;
  } catch {
    return true;
  }
}

function elementName(el: Element): string {
  return (
    el.getAttribute("aria-label")
    || el.getAttribute("name")
    || el.getAttribute("placeholder")
    || el.getAttribute("id")
    || (holdsTypedText(el) ? "" : (el.textContent ?? "").trim().slice(0, 80))
  );
}

/** The control a value belongs to: an option's select, the outermost editable element of a rich-text editor, else the element. */
function valueOwner(el: Element): Element {
  if (tagOf(el) === "option") return el.closest("select") ?? el;
  let owner = el;
  if ((el as { isContentEditable?: boolean }).isContentEditable) {
    for (let p = el.parentElement; p && p.isContentEditable; p = p.parentElement) owner = p;
  }
  return owner;
}

function valueKind(el: Element): FieldKind {
  const tag = tagOf(el);
  if (tag === "select" || tag === "textarea") return tag;
  if (tag !== "input") return "text";
  const t = inputType(el);
  switch (t) {
    case "password": case "hidden": case "file": case "email": case "tel": case "url": case "number": case "date": case "radio": case "checkbox":
      return t;
    default: return "text";
  }
}

/** A node's value as sent: withheld by the form review's rules (never-sent kinds, secret and personal fields), and for a field nothing names. */
function wireValue(el: Element, infoOf: ReadonlyMap<Element, FieldInfo>): Pick<JarvisDOMNode, "value" | "value_withheld" | "has_value"> {
  const value = readElementValue(el);
  if (value === undefined) return {};
  const tag = tagOf(el);
  if (tag === "button" || (tag === "input" && BUTTON_TYPES.has(inputType(el)))) return { value };
  const owner = valueOwner(el) as HTMLElement;
  const kind = valueKind(owner);
  const own: Pick<FieldInfo, "kind" | "label" | "name" | "autocomplete"> = {
    kind,
    label: labelOf(owner),
    name: owner.getAttribute("name") || owner.getAttribute("id") || "",
    autocomplete: (owner.getAttribute("autocomplete") ?? "").toLowerCase(),
  };
  // The scan's reading is checked as well when there is one: it knows a choice group's question.
  const scanned = infoOf.get(owner);
  const infos = scanned ? [own, scanned] : [own];
  const fillKey = filledBy(owner, [value])?.key;
  const none: ReadonlySet<string> = new Set();
  const withheld = infos.every(i => i.label === "" && i.name === "" && i.autocomplete === "")
    || infos.some(i => fieldExcluded(i, false) || personalField(i, [value], fillKey, none, none));
  if (!withheld) return { value };
  const choice = kind === "radio" || kind === "checkbox" || owner !== el;
  return { value_withheld: true, ...(choice ? {} : { has_value: value !== "" }) };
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
 * Bounded composed-DOM query reusing Vani's `shadowRootOf` and `composedRootsScan`.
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

  // Full composed-tree walk with identical budgets. A walk that stopped early may have missed the element.
  const { roots, truncated: rootsTruncated } = composedRootsScan(root, budget);
  if (rootsTruncated) truncated = true;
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

/** Why a selector aimed at a frame may not run in this one, or null when it may. A frame this context cannot name never matches. */
function frameRefusal(sel: JarvisDOMSelector, ctx: JarvisBridgeContext, origin: string): FlowHaltReason | null {
  if (sel.frame_id !== undefined && sel.frame_id !== null && sel.frame_id !== ctx.frameId) return "frame_blocked";
  if (sel.frame_origin && sel.frame_origin !== origin) return "origin_changed";
  return null;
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
  // Another site's address is not the caller's to read, and a query or fragment can carry tokens.
  const url = mismatch ? "" : pageUrl(ctx.url);

  if (req.op === "dom_query") {
    const refusal = mismatch ? "origin_changed" : frameRefusal(req.selector, ctx, origin);
    if (refusal) {
      return {
        origin,
        url,
        nodes: [],
        scanned_nodes: 0,
        truncated: false,
        halt_reason: refusal,
      };
    }
    const budget = clampBudget(req.budget);
    const { found, scanned, truncated } = findElements(ctx.doc, req.selector, budget);
    const infoOf = new Map<Element, FieldInfo>();
    for (const ref of ctx.fieldRefs ?? []) for (const el of ref.els) infoOf.set(el, ref.info);
    const t0 = nowMs();
    let cut = false;
    const nodes: JarvisDOMNode[] = [];
    for (const [idx, item] of found.entries()) {
      // Reading each value's question takes time too: the same budget bounds it.
      if (nowMs() - t0 > budget.maxMs) { cut = true; break; }
      const role = item.el.getAttribute("role") || (item.el.localName || item.el.tagName || "").toLowerCase();
      nodes.push({
        id: item.el.getAttribute("id") || `node-${frameId}-${idx}`,
        tag: (item.el.localName || item.el.tagName || "").toLowerCase(),
        role,
        name: elementName(item.el),
        ...wireValue(item.el, infoOf),
        shadow_depth: item.shadowDepth,
        ...(item.inClosedShadow ? { in_closed_shadow: true } : {}),
        frame_id: frameId,
        frame_origin: origin,
        editable: isEditableElement(item.el),
        disabled: Boolean((item.el as { disabled?: boolean }).disabled),
      });
    }
    return {
      origin,
      url,
      nodes,
      scanned_nodes: scanned,
      truncated: truncated || cut,
    };
  }

  if (req.op === "dom_write") {
    const refusal = mismatch ? "origin_changed" : frameRefusal(req.selector, ctx, origin);
    if (refusal) {
      return {
        origin,
        url,
        written: false,
        readback_held: false,
        halt_reason: refusal,
      };
    }
    const budget = clampBudget(req.budget);
    const { found, truncated } = findElements(ctx.doc, req.selector, budget);
    // A scan cut short does not prove the match is the only one.
    if (found.length !== 1 || truncated) {
      return {
        origin,
        url,
        written: false,
        readback_held: false,
        halt_reason: "fill_error",
      };
    }
    const target = found[0]!.el;
    if (!isEditableElement(target)) {
      return {
        origin,
        url,
        written: false,
        readback_held: false,
        halt_reason: "fill_error",
      };
    }
    const writer = ctx.writeElement ?? defaultWriteElement;
    try {
      writer(target, req.value);
    } catch {
      return {
        origin,
        url,
        written: false,
        readback_held: false,
        halt_reason: "fill_error",
      };
    }

    // The field must read what was just written, whatever draft it carried before.
    const held = readElementValue(target) === req.value;
    if (held && target.getAttribute("data-vani-draft") === "1") {
      // The write replaced the draft: the field stays marked for review, and later readbacks expect the new value.
      target.setAttribute("data-vani-draft-text", req.value);
      target.removeAttribute(DRAFT_VALUE_ATTR);
      clearDraftUserEdit(target);
    }
    if (req.verify_readback === false) return { origin, url, written: true, unverified: true };
    return {
      origin,
      url,
      written: true,
      readback_held: held,
      checks: [{ label: elementName(target), held }],
      ...(!held ? { halt_reason: "fill_error" as FlowHaltReason } : {}),
    };
  }

  if (req.op === "dom_readback") {
    if (mismatch) {
      return {
        origin,
        url,
        all_held: false,
        checks: [],
        halt_reason: "origin_changed",
      };
    }
    const scan = ctx.fieldRefs ? null : scanForm(ctx.doc);
    const refs = ctx.fieldRefs ?? scan?.refs ?? [];
    const rawChecks: WriteCheck[] = evaluateWrites(refs, ctx.userEdited);
    const checks: JarvisReadbackCheck[] = rawChecks.map(c => ({
      label: c.label,
      held: c.held,
    }));
    const failed = checks.some(c => !c.held);
    const unverified = checks.length === 0 || scan?.capped === true;
    return {
      origin,
      url,
      all_held: !failed && !unverified,
      ...(unverified ? { unverified: true as const } : {}),
      checks,
      ...(failed ? { halt_reason: "fill_error" as FlowHaltReason } : {}),
    };
  }

  // op === "flow_state"
  const flow = ctx.flow;
  const stepCount = flow?.stepCount ?? 0;
  const maxSteps = flow?.maxSteps ?? 12;
  const frameEvals = ctx.frameEvaluations ?? [];

  if (mismatch || (flow && flow.origin !== origin)) {
    return {
      transport: "extension",
      origin,
      url: "",
      step_count: stepCount,
      max_steps: maxSteps,
      frames: [],
      halt_reason: "origin_changed",
      halt_detail: flowHaltMessage("origin_changed"),
    };
  }

  const wireFrames = frameEvals.map(ev => toWireFrameEval(ev, origin));
  if (!ctx.failedFrames) {
    // Without the list, a frame that never answered would look like a clear step.
    return {
      transport: "extension",
      origin,
      url,
      step_count: stepCount,
      max_steps: maxSteps,
      frames: wireFrames,
      halt_reason: "frame_blocked",
      halt_detail: "Stopped: it is not known whether every frame responded. Review and continue manually.",
    };
  }

  const decision: AggregatedStepDecision = aggregateStepEvaluations(frameEvals, {
    stepCount,
    maxSteps,
    failedFrames: ctx.failedFrames,
  });
  if (decision.action === "halt") {
    return {
      transport: "extension",
      origin,
      url,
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
    url,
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
