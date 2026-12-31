// Post-fill reconciliation guard. Activates after performFill for a bounded window (4 s by default)
// to recover non-user portal wipes and DOM remounts (at most once per filled field) and fill late
// attribute-toggled or newly enabled conditional fields (up to 3 bounded follow-up waves). Never
// submits forms, never overwrites user edits, and disconnects cleanly on navigation, submit, undo,
// clearMarks, a new fill pass, or window timeout.
import { type FieldRef, WD_DATE_WRAPPER, fillActing, readRefValue, sameValues } from "./extract";
import type { Match } from "./types";
import { DEFAULT_OBSERVE_INIT, type RoundOutcome, observeRoots, recordAttempts, untriedRefs } from "./rounds";

export const DEFAULT_GUARD_WINDOW_MS = 4000;
export const DEFAULT_DEBOUNCE_MS = 120;
export const DEFAULT_POLL_MS = 200;
export const RECONCILE_SETTLE_MS = 80;
export const DEFAULT_MAX_FOLLOW_UP_WAVES = 3;

const USER_EVENTS = ["keydown", "input", "paste", "drop", "change", "pointerdown"] as const;
const NAV_EVENTS = ["pagehide", "beforeunload", "popstate", "hashchange"] as const;
const WIDGET_WRAPPER = "[role=combobox], [contenteditable=true], [contenteditable='']";

export interface PostFillGuardEntry {
  ref: FieldRef;
  key: string;
  expected: readonly string[];
  review: boolean;
  meaning?: true;
  match?: Match;
  /** The ref Fill wrote, when the page has since remounted the field and `ref` is its replacement. */
  origin?: FieldRef;
}

/** What a follow-up fill needs to stop with the guard: nothing may be written once `signal` is aborted. */
export interface FollowUpControl {
  signal: AbortSignal;
  /** Milliseconds left of the guard's window. */
  remainingMs(): number;
}

export interface PostFillGuardDeps {
  entries: readonly PostFillGuardEntry[];
  roots: readonly Node[];
  attempted: WeakSet<Element>;
  readValue?: (ref: FieldRef) => string[];
  reapply: (entry: PostFillGuardEntry) => Promise<boolean>;
  onRecovered?: (entry: PostFillGuardEntry) => void;
  onLost: (entry: PostFillGuardEntry) => void;
  scan: () => { refs: FieldRef[]; roots: readonly Node[] };
  fillFollowUp: (refs: FieldRef[], control: FollowUpControl) => Promise<{ outcomes: RoundOutcome[]; added?: PostFillGuardEntry[] }>;
  isFillActing?: () => boolean;
  observe?: (roots: readonly Node[], onChange: () => void) => () => void;
  windowMs?: number;
  debounceMs?: number;
  pollMs?: number;
  settleMs?: number;
  maxFollowUpWaves?: number;
  win?: Pick<Window, "addEventListener" | "removeEventListener"> | null;
  /** Called once after the guard has stopped and any follow-up fill in flight has settled, or at once when the page unloads. */
  onStop?: () => void;
}

export interface PostFillGuard {
  stop(): void;
  active(): boolean;
  cancelElement(el: Element): void;
  checkNow(): Promise<void>;
  /** Resolves when no check or follow-up fill is running. */
  idle(): Promise<void>;
}

interface TrackedEntry {
  entry: PostFillGuardEntry;
  reconciled: boolean;
  cancelled: boolean;
  lost: boolean;
  detached: boolean;
}

/** Stable field identity used to match a disconnected tracked node with its remounted replacement. */
export function fieldIdentityOf(ref: FieldRef): string {
  const section = ref.entry
    ? `${ref.entry.section}#${ref.entry.n}`
    : (ref.info.sectionPrefix ?? "").trim();
  const aid = (ref.info.automationId ?? "").trim();
  const name = (ref.info.name ?? "").trim();
  const label = (ref.info.label ?? "").trim().toLowerCase();
  if (aid !== "" || name !== "" || label !== "") {
    return [ref.widget, ref.info.kind, section, aid, name, label].join("\0");
  }
  const el = ref.els[0];
  const elId = el && typeof el.getAttribute === "function" ? (el.getAttribute("id") ?? "").trim() : "";
  if (elId !== "") return [ref.widget, ref.info.kind, section, "#id", elId].join("\0");
  return "";
}

function hasNonBlank(vals: readonly string[]): boolean {
  return vals.some(v => v.trim() !== "");
}

/** True when a field's live value is blank (or an unchecked single checkbox when expected was checked). */
function isBlankFor(entry: PostFillGuardEntry, val: readonly string[]): boolean {
  if (!hasNonBlank(val)) {
    // A masked or dialog date reads as nothing when the page shows it in another format: only an empty box or a bare mask is blank.
    const spec = entry.ref.dateSpec?.widget;
    if (spec !== "masked-text" && spec !== "editable-dialog") return true;
    return !/\d/.test((entry.ref.els[0] as HTMLInputElement | undefined)?.value ?? "");
  }
  const { kind, options, multi } = entry.ref.info;
  if (
    kind === "checkbox" &&
    multi !== true &&
    (options?.length ?? 0) <= 1 &&
    entry.ref.els.length === 1 &&
    val.length === 1 &&
    val[0] === "no" &&
    entry.expected[0] !== "no"
  ) {
    return true;
  }
  return false;
}

function closestSafe(el: Element, sel: string): Element | null {
  return typeof el.closest === "function" ? el.closest(sel) : null;
}

function matchesElement(a: Element, b: Element): boolean {
  if (a === b) return true;
  if (typeof a.contains === "function" && a.contains(b)) return true;
  if (typeof b.contains === "function" && b.contains(a)) return true;
  const wa = closestSafe(a, WD_DATE_WRAPPER) ?? closestSafe(a, WIDGET_WRAPPER);
  const wb = closestSafe(b, WD_DATE_WRAPPER) ?? closestSafe(b, WIDGET_WRAPPER);
  return wa !== null && wa === wb;
}

function docOf(node: Node): Document | null {
  return node.nodeType === 9 ? (node as Document) : (node.ownerDocument ?? null);
}

/**
 * Start a bounded post-fill reconciliation guard over `deps.entries` and `deps.roots`.
 * Returns a handle whose `stop()` disconnects all observers, listeners, and timers synchronously.
 */
export function createPostFillGuard(deps: PostFillGuardDeps): PostFillGuard {
  const readValue = deps.readValue ?? readRefValue;
  const isFillActing = deps.isFillActing ?? fillActing;
  const observe = deps.observe ?? ((roots, onChange) => observeRoots(roots, onChange, DEFAULT_OBSERVE_INIT));
  const windowMs = Math.max(0, deps.windowMs ?? DEFAULT_GUARD_WINDOW_MS);
  const debounceMs = Math.max(0, deps.debounceMs ?? DEFAULT_DEBOUNCE_MS);
  const pollMs = Math.max(0, deps.pollMs ?? DEFAULT_POLL_MS);
  const settleMs = Math.max(0, deps.settleMs ?? RECONCILE_SETTLE_MS);
  const maxFollowUpWaves = Math.max(0, deps.maxFollowUpWaves ?? DEFAULT_MAX_FOLLOW_UP_WAVES);

  const tracked: TrackedEntry[] = [];
  const trackedEls = new WeakSet<Element>();
  const addTracked = (e: PostFillGuardEntry): void => {
    const first = e.ref.els[0];
    if (!first || trackedEls.has(first) || !hasNonBlank(e.expected)) return;
    trackedEls.add(first);
    tracked.push({ entry: e, reconciled: false, cancelled: false, lost: false, detached: false });
  };
  for (const e of deps.entries) addTracked(e);

  const userEdited = new WeakSet<Element>();
  const cancelledIdentities = new Set<string>();
  const reconciledEls = new WeakSet<Element>();

  let stopped = false;
  let running = false;
  let domDirty = false;
  let followUpWaves = 0;
  let checkQueued = false;
  let followUpRunning = false;
  let finished = false;
  let currentCheck: Promise<void> = Promise.resolve();
  const abort = new AbortController();
  const endsAt = Date.now() + windowMs;

  let windowTimer: ReturnType<typeof setTimeout> | undefined;
  let debounceTimer: ReturnType<typeof setTimeout> | undefined;
  let pollTimer: ReturnType<typeof setTimeout> | undefined;
  let settleTimer: ReturnType<typeof setTimeout> | undefined;
  let settleResolve: (() => void) | undefined;
  let stopObserving: (() => void) | undefined;

  const docs = new Set<Document>();
  for (const r of deps.roots) {
    const d = docOf(r);
    if (d && typeof d.addEventListener === "function") docs.add(d);
  }
  for (const t of tracked) {
    for (const el of t.entry.ref.els) {
      const d = docOf(el);
      if (d && typeof d.addEventListener === "function") docs.add(d);
    }
  }

  const wins = new Set<Pick<Window, "addEventListener" | "removeEventListener">>();
  if (deps.win && typeof deps.win.addEventListener === "function") wins.add(deps.win);
  for (const d of docs) {
    const w = d.defaultView;
    if (w && typeof w.addEventListener === "function") wins.add(w);
  }

  const cancelElement = (el: Element): void => {
    userEdited.add(el);
    deps.attempted.add(el);
    const wd = closestSafe(el, WD_DATE_WRAPPER);
    if (wd) { userEdited.add(wd); deps.attempted.add(wd); }
    const ww = closestSafe(el, WIDGET_WRAPPER);
    if (ww) { userEdited.add(ww); deps.attempted.add(ww); }
    for (const t of tracked) {
      if (t.cancelled) continue;
      if (t.entry.ref.els.some(e => matchesElement(e, el))) {
        t.cancelled = true;
        const id = fieldIdentityOf(t.entry.ref);
        if (id !== "") cancelledIdentities.add(id);
        for (const e of t.entry.ref.els) {
          userEdited.add(e);
          deps.attempted.add(e);
        }
      }
    }
  };

  const onUserEvent = (ev: Event): void => {
    if (stopped || !ev.isTrusted || isFillActing()) return;
    const raw = (typeof ev.composedPath === "function" ? ev.composedPath()[0] : ev.target) as Node | null | undefined;
    if (!raw) return;
    const el = raw.nodeType === 1 ? (raw as Element) : raw.parentElement;
    if (!el) return;
    cancelElement(el);
  };

  const onSubmit = (): void => { stop(); };
  const onNav = (ev: Event): void => { stop(ev.type === "pagehide" || ev.type === "beforeunload"); };

  const waitSettle = (ms: number): Promise<void> => {
    if (ms <= 0 || stopped) return Promise.resolve();
    return new Promise<void>(resolve => {
      settleResolve = resolve;
      settleTimer = setTimeout(() => {
        settleTimer = undefined;
        settleResolve = undefined;
        resolve();
      }, ms);
    });
  };

  const finish = (): void => {
    if (finished) return;
    finished = true;
    for (const w of wins) {
      try { w.removeEventListener("pagehide", finish); } catch { /* ignore */ }
    }
    try { deps.onStop?.(); } catch { /* ignore */ }
  };

  const stop = (unloading = false): void => {
    if (stopped) return;
    stopped = true;
    abort.abort();
    clearTimeout(windowTimer);
    clearTimeout(debounceTimer);
    clearTimeout(pollTimer);
    clearTimeout(settleTimer);
    windowTimer = undefined;
    debounceTimer = undefined;
    pollTimer = undefined;
    settleTimer = undefined;
    if (settleResolve) {
      const r = settleResolve;
      settleResolve = undefined;
      r();
    }
    try { stopObserving?.(); } catch { /* ignore observer disconnect errors */ }
    stopObserving = undefined;
    for (const d of docs) {
      for (const type of USER_EVENTS) {
        try { d.removeEventListener(type, onUserEvent, true); } catch { /* ignore */ }
      }
      try { d.removeEventListener("submit", onSubmit, true); } catch { /* ignore */ }
    }
    for (const w of wins) {
      for (const type of NAV_EVENTS) {
        try { w.removeEventListener(type, onNav); } catch { /* ignore */ }
      }
    }
    // A follow-up in flight still has rows to hand over: wait for it, unless the page goes first.
    if (!followUpRunning || unloading) finish();
    else for (const w of wins) w.addEventListener("pagehide", finish);
  };

  const reconcileTrackedEntry = async (t: TrackedEntry): Promise<void> => {
    let now: string[];
    try { now = readValue(t.entry.ref); } catch { return; }
    if (sameValues(now, t.entry.expected)) return;
    if (!isBlankFor(t.entry, now)) return;

    if (t.reconciled) {
      t.lost = true;
      try { deps.onLost(t.entry); } catch { /* ignore */ }
      return;
    }

    // First non-user wipe (or remount): reconcile at most once.
    t.reconciled = true;
    for (const el of t.entry.ref.els) {
      reconciledEls.add(el);
      deps.attempted.add(el);
    }

    let ok = false;
    try { ok = await deps.reapply(t.entry); } catch { ok = false; }
    if (stopped || t.cancelled) return;

    if (!ok) {
      t.lost = true;
      try { deps.onLost(t.entry); } catch { /* ignore */ }
      return;
    }

    await waitSettle(settleMs);
    if (stopped || t.cancelled) return;

    let after: string[];
    try { after = readValue(t.entry.ref); } catch { return; }
    if (isBlankFor(t.entry, after)) {
      t.lost = true;
      try { deps.onLost(t.entry); } catch { /* ignore */ }
    } else {
      try { deps.onRecovered?.(t.entry); } catch { /* ignore */ }
    }
  };

  const checkWipes = async (): Promise<void> => {
    for (const t of tracked) {
      if (stopped) return;
      if (t.cancelled || t.lost) continue;
      if (t.entry.ref.els.some(e => !e.isConnected)) {
        if (!t.detached) {
          t.detached = true;
          domDirty = true;
        }
        continue;
      }
      t.detached = false;
      await reconcileTrackedEntry(t);
    }
  };

  const reconcileRemounts = async (): Promise<{ scanned: { refs: FieldRef[]; roots: readonly Node[] }; mutated: boolean } | undefined> => {
    // A remount is a mutation, so an unchanged page is not scanned again.
    if (stopped || !domDirty) return undefined;
    const detachedEntries = tracked.filter(t => t.detached && !t.cancelled && !t.lost);
    if (detachedEntries.length === 0) return undefined;
    let scanned: { refs: FieldRef[]; roots: readonly Node[] };
    try { scanned = deps.scan(); } catch { return undefined; }
    if (stopped) return undefined;

    let mutated = false;
    for (const t of detachedEntries) {
      if (stopped || t.cancelled || t.lost || !t.detached) continue;
      const id = fieldIdentityOf(t.entry.ref);
      if (id === "" || cancelledIdentities.has(id)) continue;
      const remounted = scanned.refs.find(
        r =>
          r.els.length > 0 &&
          r.els.every(e => e.isConnected) &&
          !r.els.some(e => trackedEls.has(e) || userEdited.has(e)) &&
          fieldIdentityOf(r) === id,
      );
      if (!remounted) continue;

      t.entry = { ...t.entry, ref: remounted, origin: t.entry.origin ?? t.entry.ref };
      t.detached = false;
      const first = remounted.els[0];
      if (first) trackedEls.add(first);
      for (const el of remounted.els) deps.attempted.add(el);
      mutated = true;
      await reconcileTrackedEntry(t);
    }
    return { scanned, mutated };
  };

  const checkReveals = async (preScanned?: { refs: FieldRef[]; roots: readonly Node[] }): Promise<void> => {
    if (stopped || !domDirty) return;
    domDirty = false;
    if (followUpWaves >= maxFollowUpWaves) return;
    let scanned: { refs: FieldRef[]; roots: readonly Node[] };
    if (preScanned) {
      scanned = preScanned;
    } else {
      try { scanned = deps.scan(); } catch { return; }
    }
    if (stopped) return;
    const fresh = untriedRefs(deps.attempted, scanned.refs).filter(r => {
      if (r.els.some(e => userEdited.has(e) || reconciledEls.has(e))) return false;
      const id = fieldIdentityOf(r);
      return id === "" || !cancelledIdentities.has(id);
    });
    if (fresh.length === 0) return;

    followUpWaves++;
    followUpRunning = true;
    try {
      const res = await deps.fillFollowUp(fresh, { signal: abort.signal, remainingMs: () => Math.max(0, endsAt - Date.now()) });
      recordAttempts(deps.attempted, fresh, res.outcomes);
      if (!stopped && res.added) {
        for (const e of res.added) {
          const id = fieldIdentityOf(e.ref);
          if (!e.ref.els.some(el => userEdited.has(el)) && (id === "" || !cancelledIdentities.has(id))) {
            addTracked(e);
          }
        }
      }
    } catch {
      // A failed follow-up round must not leave the guard stuck or throw unhandled rejections.
    } finally {
      followUpRunning = false;
      if (stopped) finish();
    }
  };

  const runCheck = (): Promise<void> => {
    if (stopped) return Promise.resolve();
    if (running) { checkQueued = true; return Promise.resolve(); }
    running = true;
    return (currentCheck = runChecks());
  };

  const runChecks = async (): Promise<void> => {
    try {
      do {
        checkQueued = false;
        await checkWipes();
        const remount = await reconcileRemounts();
        await checkReveals(remount && !remount.mutated ? remount.scanned : undefined);
      } while (checkQueued && !stopped);
    } finally {
      running = false;
    }
  };

  const scheduleDebounced = (): void => {
    if (stopped) return;
    if (debounceTimer !== undefined) return;
    debounceTimer = setTimeout(() => {
      debounceTimer = undefined;
      void runCheck();
    }, debounceMs);
  };

  const onMutation = (): void => {
    if (stopped) return;
    domDirty = true;
    scheduleDebounced();
  };

  const armPoll = (): void => {
    if (stopped || pollMs <= 0) return;
    pollTimer = setTimeout(() => {
      pollTimer = undefined;
      if (stopped) return;
      void runCheck().finally(() => { if (!stopped) armPoll(); });
    }, pollMs);
  };

  // Attach capture-phase user & submit listeners and window navigation listeners.
  for (const d of docs) {
    for (const type of USER_EVENTS) d.addEventListener(type, onUserEvent, true);
    d.addEventListener("submit", onSubmit, true);
  }
  for (const w of wins) {
    for (const type of NAV_EVENTS) w.addEventListener(type, onNav);
  }

  // Start lightweight MutationObserver over form roots (childList + filtered visibility/enablement attributes).
  if (deps.roots.length > 0) {
    try { stopObserving = observe(deps.roots, onMutation); } catch { /* poll still covers value wipes */ }
  }

  // Bounded lifetime window.
  if (windowMs === 0) {
    stop();
  } else {
    windowTimer = setTimeout(() => { stop(); }, windowMs);
    // Run an immediate check (microtask) to catch any in-pass wipe that occurred before the guard activated.
    queueMicrotask(() => { if (!stopped) void runCheck(); });
    armPoll();
  }

  return {
    stop: () => { stop(); },
    active: () => !stopped,
    cancelElement,
    checkNow: runCheck,
    idle: () => currentCheck,
  };
}
