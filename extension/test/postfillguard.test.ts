import { describe, expect, test } from "bun:test";
import { type FieldRef, recordFill, recordedFill, writeStatus } from "../src/extract";
import { beginFill, clearMarks, fillAll, fillRef, onFillTeardown, recentGuardedWrites, undoFill, unmarkField } from "../src/fill";
import { buildFillReport, personalValues, reconcileFillReport, rowOf } from "../src/fillreport";
import type { FillReport, FillReportRow } from "../src/fillreportwire";
import { DEFAULT_MAX_FOLLOW_UP_WAVES, createPostFillGuard, type PostFillGuardEntry } from "../src/postfillguard";
import { evaluateWrites } from "../src/readback";
import { emptyBank, type Bank, type Match } from "../src/types";
import { FakeDoc, FakeInput } from "./fakedom";

function inputRef(el: FakeInput, label: string, name = label.toLowerCase()): FieldRef {
  return {
    els: [el as unknown as HTMLElement],
    widget: "native",
    manual: "",
    info: {
      kind: "text",
      label,
      name,
      autocomplete: "",
      automationId: "",
      options: [],
      required: false,
      value: [el.value],
    },
  };
}

function makeBank(entries: Array<{ key: string; label: string; value: string }>): Bank {
  const b = emptyBank();
  for (const e of entries) {
    b.answers[e.key] = {
      key: e.key,
      labels: [e.label],
      kind: "text",
      value: [e.value],
      sensitivity: "standard",
      signatures: [],
      uses: 2,
      fills: 1,
      updatedAt: "2026-12-12T12:00:00.000Z",
      review: false,
    };
  }
  return b;
}

function makeMatch(key: string, label: string, value: string): Match {
  return {
    answer: {
      key,
      labels: [label],
      kind: "text",
      value: [value],
      sensitivity: "standard",
      signatures: [],
      uses: 1,
      fills: 0,
      updatedAt: "2026-12-12T12:00:00.000Z",
      review: false,
    },
    value: [value],
    via: "label",
    score: 1,
    review: false,
  };
}

/** Minimal event-dispatching document/window shim for testing guard listeners and observers. */
class EventTargetStub {
  listeners = new Map<string, Set<(ev: Event) => void>>();
  addEventListener(type: string, fn: (ev: Event) => void): void {
    let set = this.listeners.get(type);
    if (!set) { set = new Set(); this.listeners.set(type, set); }
    set.add(fn);
  }
  removeEventListener(type: string, fn: (ev: Event) => void): void {
    this.listeners.get(type)?.delete(fn);
  }
  dispatch(type: string, ev: Partial<Event> = {}): void {
    for (const fn of [...(this.listeners.get(type) ?? [])]) fn({ type, ...ev } as Event);
  }
  listenerCount(): number {
    let n = 0;
    for (const set of this.listeners.values()) n += set.size;
    return n;
  }
}

class GuardFakeDoc extends FakeDoc {
  events = new EventTargetStub();
  win = new EventTargetStub();
  constructor() {
    super();
    Object.assign(this.defaultView, {
      addEventListener: (t: string, fn: (ev: Event) => void) => this.win.addEventListener(t, fn),
      removeEventListener: (t: string, fn: (ev: Event) => void) => this.win.removeEventListener(t, fn),
    });
  }
  addEventListener(type: string, fn: (ev: Event) => void): void { this.events.addEventListener(type, fn); }
  removeEventListener(type: string, fn: (ev: Event) => void): void { this.events.removeEventListener(type, fn); }
}

const wait = (ms: number): Promise<void> => new Promise(r => setTimeout(r, ms));

describe("immutable expected fill record (extract.ts + fill.ts)", () => {
  test("in-pass portal wipe without a user event preserves non-blank expected fill record and evaluateWrites reports held: false", async () => {
    const doc = new GuardFakeDoc();
    const first = new FakeInput(doc, () => {});
    // When the second field is written during the same fillAll pass, a portal script wipes the first field in-place.
    const second = new FakeInput(doc, () => { first.value = ""; });

    const r1 = inputRef(first, "First Name", "first_name");
    const r2 = inputRef(second, "Last Name", "last_name");
    const bank = makeBank([
      { key: "first name", label: "First Name", value: "Alex" },
      { key: "last name", label: "Last Name", value: "Sample" },
    ]);

    beginFill();
    const outcomes = await fillAll([r1, r2], bank, "example.invalid");
    expect(outcomes.map(o => o.filled)).toEqual([true, true]);
    expect(first.value).toBe("");
    expect(second.value).toBe("Sample");

    // Immutable expected value stays ["Alex"], NOT overwritten with [""].
    expect(recordedFill(r1.els[0])).toEqual(["Alex"]);
    expect(writeStatus(r1.els[0], [""])).toBe("changed");
    expect(writeStatus(r2.els[0], ["Sample"])).toBe("held");

    // evaluateWrites accurately reports held: false for the portal-wiped field.
    expect(evaluateWrites([r1, r2])).toEqual([
      { label: "First Name", held: false },
      { label: "Last Name", held: true },
    ]);

    // Mutating the array returned by recordFill cannot mutate the stored immutable record.
    const ret = recordFill(r2, "last name", false, false, ["Sample"]);
    ret[0] = "Tampered";
    expect(recordedFill(r2.els[0])).toEqual(["Sample"]);
  });
});

describe("post-fill reconciliation guard (postfillguard.ts)", () => {
  test("restores a portal-wiped field at most once and keeps immutable fill record intact", async () => {
    const doc = new GuardFakeDoc();
    const inp = new FakeInput(doc, () => {});
    const ref = inputRef(inp, "Phone", "phone");
    const match = makeMatch("phone", "Phone", "+1 555-0199");

    beginFill();
    await fillRef(ref, match);
    expect(inp.value).toBe("+1 555-0199");

    let liveObservers = 0;
    let reapplied = 0;
    const lostEntries: PostFillGuardEntry[] = [];
    const attempted = new WeakSet<Element>([ref.els[0]!]);

    const guard = createPostFillGuard({
      entries: recentGuardedWrites(),
      roots: [doc as unknown as Node],
      attempted,
      observe: (_roots, _cb) => {
        liveObservers++;
        return () => { liveObservers--; };
      },
      reapply: async entry => {
        reapplied++;
        const o = await fillRef(entry.ref, entry.match!, { overwrite: true });
        return o.filled;
      },
      onLost: entry => {
        lostEntries.push(entry);
        unmarkField(entry.ref);
      },
      scan: () => ({ refs: [ref], roots: [doc as unknown as Node] }),
      fillFollowUp: async () => ({ outcomes: [] }),
      windowMs: 1500,
      debounceMs: 20,
      pollMs: 30,
      settleMs: 20,
    });

    // Simulate delayed portal wipe after fill finished.
    await wait(50);
    inp.value = "";
    await wait(120);

    // Restored once and holds expected value.
    expect(reapplied).toBe(1);
    expect(inp.value).toBe("+1 555-0199");
    expect(lostEntries.length).toBe(0);
    expect(recordedFill(ref.els[0])).toEqual(["+1 555-0199"]);
    expect(evaluateWrites([ref])).toEqual([{ label: "Phone", held: true }]);
    expect(inp.getAttribute("data-vani-fill")).toBe("ok");

    // Simulate a SECOND portal wipe after reconciliation: must NOT re-apply again, removes outline, evaluateWrites -> held: false.
    inp.value = "";
    await wait(100);

    expect(reapplied).toBe(1);
    expect(inp.value).toBe("");
    expect(lostEntries.length).toBe(1);
    expect(inp.getAttribute("data-vani-fill")).toBeNull();
    expect(recordedFill(ref.els[0])).toEqual(["+1 555-0199"]);
    expect(evaluateWrites([ref])).toEqual([{ label: "Phone", held: false }]);

    guard.stop();
    expect(guard.active()).toBe(false);
    expect(liveObservers).toBe(0);
    expect(doc.events.listenerCount()).toBe(0);
    expect(doc.win.listenerCount()).toBe(0);
  });

  test("detects newly visible untried fields across up to 3 bounded follow-up waves and ignores wave 4", async () => {
    const doc = new GuardFakeDoc();
    const first = new FakeInput(doc, () => {});
    const revealed1 = new FakeInput(doc, () => {});
    const revealed2 = new FakeInput(doc, () => {});
    const revealed3 = new FakeInput(doc, () => {});
    const revealed4 = new FakeInput(doc, () => {});
    const userTouched = new FakeInput(doc, () => {});
    const rFirst = inputRef(first, "First Name", "first_name");
    const rRev1 = inputRef(revealed1, "LinkedIn Profile", "linkedin");
    const rRev2 = inputRef(revealed2, "Website", "website");
    const rRev3 = inputRef(revealed3, "GitHub", "github");
    const rRev4 = inputRef(revealed4, "Portfolio", "portfolio");
    const rUser = inputRef(userTouched, "City", "city");

    let triggerMutation: () => void = () => {};
    let visibleRefs: FieldRef[] = [rFirst];
    const followUpCalls: string[][] = [];
    const attempted = new WeakSet<Element>([rFirst.els[0]!]);

    const guard = createPostFillGuard({
      entries: [],
      roots: [doc as unknown as Node],
      attempted,
      observe: (_roots, cb) => {
        triggerMutation = cb;
        return () => {};
      },
      reapply: async () => true,
      onLost: () => {},
      scan: () => ({ refs: visibleRefs, roots: [doc as unknown as Node] }),
      fillFollowUp: async refs => {
        followUpCalls.push(refs.map(r => r.info.label));
        return { outcomes: refs.map(() => ({ filled: true })) };
      },
      windowMs: 1500,
      debounceMs: 15,
      pollMs: 50,
      settleMs: 10,
    });

    // User edits City before it is scanned: guard must never touch it across any wave.
    doc.events.dispatch("input", { isTrusted: true, target: userTouched as unknown as EventTarget });

    // Wave 1: Portal unhides LinkedIn Profile + City via attribute toggle.
    visibleRefs = [rFirst, rRev1, rUser];
    triggerMutation();
    await wait(50);
    expect(followUpCalls).toEqual([["LinkedIn Profile"]]);

    // Wave 2: Portal reveals Website.
    visibleRefs = [rFirst, rRev1, rRev2, rUser];
    triggerMutation();
    await wait(50);
    expect(followUpCalls).toEqual([["LinkedIn Profile"], ["Website"]]);

    // Wave 3: Portal reveals GitHub (reaches DEFAULT_MAX_FOLLOW_UP_WAVES = 3).
    visibleRefs = [rFirst, rRev1, rRev2, rRev3, rUser];
    triggerMutation();
    await wait(50);
    expect(followUpCalls).toEqual([["LinkedIn Profile"], ["Website"], ["GitHub"]]);
    expect(followUpCalls.length).toBe(DEFAULT_MAX_FOLLOW_UP_WAVES);

    // Wave 4: Must be ignored once the bounded wave budget is exhausted.
    visibleRefs = [rFirst, rRev1, rRev2, rRev3, rRev4, rUser];
    triggerMutation();
    await wait(50);
    expect(followUpCalls.length).toBe(DEFAULT_MAX_FOLLOW_UP_WAVES);

    guard.stop();
  });

  test("detects disconnected tracked elements and reconciles remounted inputs at most once by field identity", async () => {
    const doc = new GuardFakeDoc();
    const orig = new FakeInput(doc, () => {});
    const origRef = inputRef(orig, "City", "city");
    const match = makeMatch("city", "City", "Sampleville");

    beginFill();
    await fillRef(origRef, match);
    expect(orig.value).toBe("Sampleville");

    let currentRefs: FieldRef[] = [origRef];
    let reapplied = 0;
    const recovered: PostFillGuardEntry[] = [];
    const lost: PostFillGuardEntry[] = [];
    const followUpCalls: string[][] = [];

    const guard = createPostFillGuard({
      entries: recentGuardedWrites(),
      roots: [doc as unknown as Node],
      attempted: new WeakSet<Element>([origRef.els[0]!]),
      observe: () => () => {},
      reapply: async entry => {
        reapplied++;
        const o = await fillRef(entry.ref, entry.match!, { overwrite: true });
        return o.filled;
      },
      onRecovered: entry => { recovered.push(entry); },
      onLost: entry => { lost.push(entry); unmarkField(entry.ref); },
      scan: () => ({ refs: currentRefs, roots: [doc as unknown as Node] }),
      fillFollowUp: async refs => {
        followUpCalls.push(refs.map(r => r.info.label));
        return { outcomes: refs.map(() => ({ filled: true })) };
      },
      windowMs: 1500,
      debounceMs: 15,
      pollMs: 25,
      settleMs: 15,
    });

    // Portal detaches original City input and mounts a fresh blank City input.
    orig.isConnected = false;
    const remount1 = new FakeInput(doc, () => {});
    const remountRef1 = inputRef(remount1, "City", "city");
    currentRefs = [remountRef1];

    await wait(120);
    expect(reapplied).toBe(1);
    expect(remount1.value).toBe("Sampleville");
    expect(recovered.length).toBe(1);
    expect(lost.length).toBe(0);
    // Remounted tracked field is handled by remount reconciliation, not double-filled by fillFollowUp.
    expect(followUpCalls.length).toBe(0);

    // Portal remounts City a SECOND time: must NOT reapply again, marks lost, fires onLost.
    remount1.isConnected = false;
    const remount2 = new FakeInput(doc, () => {});
    const remountRef2 = inputRef(remount2, "City", "city");
    currentRefs = [remountRef2];

    await wait(120);
    expect(reapplied).toBe(1);
    expect(remount2.value).toBe("");
    expect(lost.length).toBe(1);
    expect(followUpCalls.length).toBe(0);

    guard.stop();
  });

  test("never overwrites a remounted input after a trusted user edit on that field", async () => {
    const doc = new GuardFakeDoc();
    const orig = new FakeInput(doc, () => {});
    const origRef = inputRef(orig, "City", "city");
    const match = makeMatch("city", "City", "Sampleville");

    beginFill();
    await fillRef(origRef, match);

    let currentRefs: FieldRef[] = [origRef];
    let reapplied = 0;
    const followUpCalls: string[][] = [];

    const guard = createPostFillGuard({
      entries: recentGuardedWrites(),
      roots: [doc as unknown as Node],
      attempted: new WeakSet<Element>([origRef.els[0]!]),
      observe: () => () => {},
      reapply: async () => { reapplied++; return true; },
      onLost: () => {},
      scan: () => ({ refs: currentRefs, roots: [doc as unknown as Node] }),
      fillFollowUp: async refs => {
        followUpCalls.push(refs.map(r => r.info.label));
        return { outcomes: refs.map(() => ({ filled: true })) };
      },
      windowMs: 1000,
      debounceMs: 15,
      pollMs: 25,
      settleMs: 10,
    });

    // User clears City via trusted event, then framework remounts City.
    doc.events.dispatch("input", { isTrusted: true, target: orig as unknown as EventTarget });
    orig.isConnected = false;
    const remount = new FakeInput(doc, () => {});
    currentRefs = [inputRef(remount, "City", "city")];

    await wait(100);
    expect(reapplied).toBe(0);
    expect(followUpCalls.length).toBe(0);
    expect(remount.value).toBe("");

    guard.stop();
  });

  test("reconcileFillReport updates cached FillReport live, emits one correlated reconcile report on teardown, and scrubs PII", async () => {
    const doc = new GuardFakeDoc();
    const phone = new FakeInput(doc, () => {});
    const company = new FakeInput(doc, () => {});
    const website = new FakeInput(doc, () => {});
    const gender = new FakeInput(doc, () => {});
    const rPhone = inputRef(phone, "Phone for Alex Sample", "phone");
    const rCompany = inputRef(company, "Company", "company");
    const rWebsite = inputRef(website, "Website", "website");
    const rGender: FieldRef = {
      els: [gender as unknown as HTMLElement],
      widget: "native",
      manual: "",
      info: {
        kind: "select",
        label: "Gender",
        name: "eeo_gender",
        autocomplete: "",
        automationId: "",
        options: ["Female", "Male"],
        required: false,
        value: [""],
      },
    };

    const bank = makeBank([
      { key: "first name", label: "First Name", value: "Alex" },
      { key: "last name", label: "Last Name", value: "Sample" },
      { key: "phone", label: "Phone", value: "+1 555-0199" },
      { key: "company", label: "Company", value: "Example Systems" },
      { key: "website", label: "Website", value: "https://example.invalid" },
    ]);
    const personal = personalValues({ bank, contacts: ["Alex Sample"] });

    const initial = buildFillReport({
      trigger: "fill",
      exit: "done",
      portal: "ashby",
      scan: { fields: 4, capped: false, nodesCapped: false, unread: 0 },
      filled: 3,
      attemptId: "att_guard_1",
      rows: [
        rowOf(rPhone, "filled", { via: "label", score: 1, fieldIndex: 0 }, personal),
        rowOf(rCompany, "filled", { via: "label", score: 1, fieldIndex: 1 }, personal),
        rowOf(rGender, "filled", { via: "label", score: 1, fieldIndex: 2 }, personal),
      ],
    })!;
    expect(initial.filled).toBe(3);

    // 1. Phone wiped and recovered -> replaces stale "filled" with "wiped_recovered", filled count unchanged.
    let cached: FillReport = initial;
    const recPhone = rowOf(rPhone, "wiped_recovered", { via: "label", score: 1 }, personal);
    cached = reconcileFillReport(cached, [recPhone])!;
    expect(cached.filled).toBe(3);
    expect(cached.rows.find(r => r.reason === "wiped_recovered")?.kind).toBe("text");
    // Personal name in label is withheld/scrubbed.
    expect(JSON.stringify(cached)).not.toContain("Alex");
    expect(JSON.stringify(cached)).not.toContain("Sample");

    // 2. Company wiped twice and lost -> replaces stale "filled" with "wiped_lost", filled count decrements to 2.
    const lostCompany = rowOf(rCompany, "wiped_lost", { via: "label", score: 1 }, personal);
    cached = reconcileFillReport(cached, [lostCompany])!;
    expect(cached.filled).toBe(2);
    expect(cached.rows.find(r => r.name === "company")?.reason).toBe("wiped_lost");
    expect(cached.rows.some(r => r.name === "company" && r.reason === "filled")).toBe(false);

    // 3. Self-ID field lost -> replaces withheld "filled" row with "wiped_lost" and keeps label/name withheld.
    const lostGender = rowOf(rGender, "wiped_lost", {}, personal);
    expect(lostGender.cls).toBe("self_id");
    expect(lostGender.label).toBe("");
    expect(lostGender.name).toBe("");
    cached = reconcileFillReport(cached, [lostGender])!;
    expect(cached.filled).toBe(1);
    expect(cached.rows.find(r => r.cls === "self_id")?.reason).toBe("wiped_lost");
    expect(JSON.stringify(cached)).not.toContain("Gender");

    // 4. Website filled in a late wave -> appends "late_filled" row and increments filled count to 2.
    const lateWeb = rowOf(rWebsite, "late_filled", { via: "label", score: 1, ms: 18 }, personal);
    cached = reconcileFillReport(cached, [lateWeb])!;
    expect(cached.filled).toBe(2);
    expect(cached.rows.some(r => r.reason === "late_filled")).toBe(true);

    // 5. Teardown emits at most one correlated reconcile report with all reconciliation rows.
    const emitted: FillReport[] = [];
    const reconcileRows: FillReportRow[] = [];
    let emitCount = 0;
    const guard = createPostFillGuard({
      entries: [],
      roots: [doc as unknown as Node],
      attempted: new WeakSet<Element>(),
      observe: () => () => {},
      reapply: async () => true,
      onLost: () => {},
      scan: () => ({ refs: [], roots: [doc as unknown as Node] }),
      fillFollowUp: async () => ({ outcomes: [] }),
      windowMs: 500,
      onStop: () => {
        if (reconcileRows.length === 0) return;
        emitCount++;
        const rep = buildFillReport({
          trigger: "reconcile",
          exit: "done",
          portal: "ashby",
          scan: initial.scan,
          filled: 2,
          attemptId: initial.attemptId,
          rows: reconcileRows,
        });
        if (rep) emitted.push(rep);
      },
    });
    reconcileRows.push(recPhone, lostCompany, lostGender, lateWeb);
    guard.stop();
    guard.stop(); // idempotent teardown: emits at most once
    expect(emitCount).toBe(1);
    expect(emitted.length).toBe(1);
    expect(emitted[0]!.trigger).toBe("reconcile");
    expect(emitted[0]!.attemptId).toBe("att_guard_1");
    expect(emitted[0]!.rows.map(r => r.reason)).toEqual(["wiped_recovered", "wiped_lost", "wiped_lost", "late_filled"]);
  });

  test("trusted user events immediately cancel reconciliation for edited fields with zero race conditions", async () => {
    const doc = new GuardFakeDoc();
    const inp = new FakeInput(doc, () => {});
    const ref = inputRef(inp, "First Name", "first_name");
    const match = makeMatch("first name", "First Name", "Alex");

    beginFill();
    await fillRef(ref, match);
    let reapplied = 0;

    const guard = createPostFillGuard({
      entries: recentGuardedWrites(),
      roots: [doc as unknown as Node],
      attempted: new WeakSet<Element>([ref.els[0]!]),
      observe: () => () => {},
      reapply: async () => { reapplied++; return true; },
      onLost: () => {},
      scan: () => ({ refs: [ref], roots: [doc as unknown as Node] }),
      fillFollowUp: async () => ({ outcomes: [] }),
      windowMs: 1000,
      debounceMs: 10,
      pollMs: 25,
      settleMs: 10,
    });

    // User clears the field via trusted keydown + input.
    doc.events.dispatch("keydown", { isTrusted: true, target: inp as unknown as EventTarget });
    inp.value = "";
    doc.events.dispatch("input", { isTrusted: true, target: inp as unknown as EventTarget });

    await wait(80);
    expect(reapplied).toBe(0);
    expect(inp.value).toBe("");

    guard.stop();
  });

  test("tears down cleanly with zero leaked observers on timeout, submit, navigation, undoFill, and clearMarks", async () => {
    const makeDocGuard = (windowMs = 1500) => {
      const doc = new GuardFakeDoc();
      let liveObservers = 0;
      const guard = createPostFillGuard({
        entries: [],
        roots: [doc as unknown as Node],
        attempted: new WeakSet<Element>(),
        observe: () => {
          liveObservers++;
          return () => { liveObservers--; };
        },
        reapply: async () => true,
        onLost: () => {},
        scan: () => ({ refs: [], roots: [doc as unknown as Node] }),
        fillFollowUp: async () => ({ outcomes: [] }),
        windowMs,
        debounceMs: 20,
        pollMs: 40,
      });
      return { doc, guard, live: () => liveObservers };
    };

    // 1. Window timeout
    const t1 = makeDocGuard(40);
    expect(t1.guard.active()).toBe(true);
    expect(t1.live()).toBe(1);
    await wait(80);
    expect(t1.guard.active()).toBe(false);
    expect(t1.live()).toBe(0);
    expect(t1.doc.events.listenerCount()).toBe(0);
    expect(t1.doc.win.listenerCount()).toBe(0);

    // 2. Form submit
    const t2 = makeDocGuard();
    t2.doc.events.dispatch("submit", { isTrusted: true });
    expect(t2.guard.active()).toBe(false);
    expect(t2.live()).toBe(0);

    // 3. Navigation (popstate)
    const t3 = makeDocGuard();
    t3.doc.win.dispatch("popstate");
    expect(t3.guard.active()).toBe(false);
    expect(t3.live()).toBe(0);

    // 4. undoFill + clearMarks via onFillTeardown
    const t4 = makeDocGuard();
    const unsub4 = onFillTeardown(() => t4.guard.stop());
    await undoFill();
    expect(t4.guard.active()).toBe(false);
    expect(t4.live()).toBe(0);
    unsub4();

    const t5 = makeDocGuard();
    const unsub5 = onFillTeardown(() => t5.guard.stop());
    clearMarks(t5.doc as unknown as ParentNode);
    expect(t5.guard.active()).toBe(false);
    expect(t5.live()).toBe(0);
    unsub5();
  });
});
