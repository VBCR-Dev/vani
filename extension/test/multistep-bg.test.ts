// Background worker integration tests for the multi-step flow state machine:
// SPA progression, full-page reload resumption via frameReady, halt conditions,
// stagnation timeout, user Stop, origin changes, and fillLeases coordination.
import { afterAll, beforeAll, beforeEach, describe, expect, test } from "bun:test";
import { FLOW_STORE_KEY } from "../src/multistep";

type MsgListener = (msg: unknown, sender: object, sendResponse: (r?: unknown) => void) => boolean;
type UpdatedListener = (tabId: number, info: { status?: string; url?: string }) => void;
type RemovedListener = (tabId: number) => void;

const g = globalThis as Record<string, unknown>;
const saved = { chrome: g.chrome, browser: g.browser };
let listener: MsgListener | undefined;
let updatedListeners: UpdatedListener[] = [];
let removedListeners: RemovedListener[] = [];
let sessionData: Record<string, unknown> = {};
let sentToTab: Array<{ tabId: number; frameId: number | undefined; msg: Record<string, unknown> }> = [];
let tabResponder: (tabId: number, msg: Record<string, unknown>, frameId?: number) => Promise<unknown> | unknown = () => ({ ok: true });
let bgModule: typeof import("../src/background");

beforeAll(async () => {
  g.browser = undefined;
  g.chrome = {
    runtime: {
      onMessage: { addListener(cb: MsgListener) { listener = cb; } },
      sendNativeMessage(_app: string, _m: Record<string, unknown>, cb: (r: unknown) => void) { cb({ ok: true }); },
      connectNative() { throw new Error("no host"); },
      getURL: (p: string) => `chrome-extension://testmultistepidxxxxxxxxxxxxxxxxxx/${p}`,
      lastError: undefined,
    },
    storage: {
      local: {
        get: async () => ({}),
        set: async () => {},
        remove: async () => {},
      },
      session: {
        get: async (k: string | string[]) => {
          const keys = Array.isArray(k) ? k : [k];
          return Object.fromEntries(keys.filter(x => x in sessionData).map(x => [x, structuredClone(sessionData[x])]));
        },
        set: async (items: Record<string, unknown>) => {
          for (const [k, v] of Object.entries(items)) sessionData[k] = structuredClone(v);
        },
        remove: async (k: string | string[]) => {
          for (const x of Array.isArray(k) ? k : [k]) delete sessionData[x];
        },
      },
    },
    tabs: {
      onUpdated: { addListener(cb: UpdatedListener) { updatedListeners.push(cb); } },
      onRemoved: { addListener(cb: RemovedListener) { removedListeners.push(cb); } },
      query: async () => [{ id: 10, url: "https://acme.wd5.myworkdayjobs.com/apply" }],
      get: async (id: number) => ({ id, url: "https://acme.wd5.myworkdayjobs.com/apply" }),
      sendMessage: async (tabId: number, msg: Record<string, unknown>, opts?: { frameId?: number }) => {
        sentToTab.push({ tabId, frameId: opts?.frameId, msg });
        return await tabResponder(tabId, msg, opts?.frameId);
      },
    },
    action: undefined,
    scripting: { executeScript: async () => [] },
    commands: { onCommand: { addListener() {} } },
  };
  bgModule = await import("../src/background.ts?multistep-bg");
  bgModule.multiStepConfig.stepWaitMs = 120;
  bgModule.multiStepConfig.resumeDelayMs = 20;
  bgModule.multiStepConfig.probeDebounceMs = 15;
  bgModule.multiStepConfig.evaluateTimeoutMs = 5_000;
});

afterAll(() => {
  g.chrome = saved.chrome;
  g.browser = saved.browser;
});

beforeEach(async () => {
  sessionData = {};
  sentToTab = [];
  bgModule.multiStepConfig.stepWaitMs = 120;
  bgModule.multiStepConfig.resumeDelayMs = 20;
  bgModule.multiStepConfig.probeDebounceMs = 15;
  bgModule.multiStepConfig.evaluateTimeoutMs = 5_000;
  bgModule.multiStepConfig.gateHoldMs = 2_000;
  await bgModule.flowStore.clearAll();
});

async function sendBg(msg: unknown, sender: object): Promise<unknown> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve({ error: "timeout" }), 2000);
    listener!(msg, sender, r => {
      clearTimeout(timer);
      resolve(r);
    });
  });
}

async function waitFor(pred: () => boolean, timeoutMs = 1500): Promise<void> {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (pred()) return;
    await new Promise(r => setTimeout(r, 15));
  }
  throw new Error("waitFor timed out");
}

const workdaySender = (tabId = 10, url = "https://acme.wd5.myworkdayjobs.com/apply", frameId = 0) => ({
  tab: { id: tabId, url },
  frameId,
  url,
  origin: new URL(url).origin,
});

describe("background multi-step flow orchestration", () => {
  test("SPA multi-step wizard: fills step 1, clicks Save and Continue, detects step 2, halts on final Submit", async () => {
    const sender = workdaySender(10);
    await sendBg({ type: "frameReady" }, sender);

    let step = 1;
    let fillCount = 0;
    let advanceClicks = 0;

    tabResponder = async (_tabId, msg) => {
      if (msg.type === "fill") {
        fillCount++;
        return { outcomes: [{ filled: true, label: `Field ${step}` }], exit: "done", fields: 2 };
      }
      if (msg.type === "flowEvaluate") {
        if (step === 1) {
          return {
            missedCount: 0,
            fileMissing: false,
            validationError: null,
            authGate: null,
            hasFinalSubmit: false,
            advanceCount: 1,
            advanceLabel: "Save and Continue",
            stepSignature: "https://acme.wd5.myworkdayjobs.com/apply|1/2|2;text:first",
            hasFields: true,
          };
        }
        return {
          missedCount: 0,
          fileMissing: false,
          validationError: null,
          authGate: null,
          hasFinalSubmit: true,
          advanceCount: 0,
          stepSignature: "https://acme.wd5.myworkdayjobs.com/apply|2/2|1;text:confirm",
          hasFields: true,
        };
      }
      if (msg.type === "flowAdvance") {
        advanceClicks++;
        const flowId = String(msg.flowId);
        // Simulate SPA step change right after clicking Save and Continue.
        step = 2;
        setTimeout(() => {
          void sendBg({
            type: "flowStepChanged",
            flowId,
            stepSignature: "https://acme.wd5.myworkdayjobs.com/apply|2/2|1;text:confirm",
          }, sender);
        }, 15);
        return { clicked: true, label: "Save and Continue" };
      }
      return { ok: true };
    };

    const started = await sendBg({ type: "flowStart", portalId: "workday" }, sender) as { ok: boolean };
    expect(started.ok).toBe(true);

    await waitFor(() => sentToTab.some(s => s.msg.type === "flowSync" && s.msg.active === false && s.msg.reason === "final_submit"));

    expect(fillCount).toBe(2);
    expect(advanceClicks).toBe(1);
    expect(await bgModule.flowStore.get(10)).toBeNull();
  });

  test("full-page reload: persists in chrome.storage.session and resumes on frameReady", async () => {
    const sender1 = workdaySender(11, "https://acme.wd5.myworkdayjobs.com/apply/step1");
    await sendBg({ type: "frameReady" }, sender1);

    let step = 1;
    let fillCount = 0;

    tabResponder = async (_tabId, msg) => {
      if (msg.type === "fill") {
        fillCount++;
        return { outcomes: [{ filled: true, label: `Step ${step}` }], exit: "done", fields: 1 };
      }
      if (msg.type === "flowEvaluate") {
        return step === 1
          ? {
            missedCount: 0, fileMissing: false, validationError: null, authGate: null,
            hasFinalSubmit: false, advanceCount: 1, advanceLabel: "Next",
            stepSignature: "step1-sig", hasFields: true,
          }
          : {
            missedCount: 0, fileMissing: false, validationError: null, authGate: null,
            hasFinalSubmit: true, advanceCount: 0,
            stepSignature: "step2-sig", hasFields: true,
          };
      }
      if (msg.type === "flowAdvance") {
        // Simulate full-page navigation closing the message channel, then loading & frameReady on step 2.
        step = 2;
        setTimeout(() => {
          for (const cb of updatedListeners) cb(11, { status: "loading", url: "https://acme.wd5.myworkdayjobs.com/apply/step2" });
          setTimeout(() => {
            void sendBg({ type: "frameReady" }, workdaySender(11, "https://acme.wd5.myworkdayjobs.com/apply/step2"));
          }, 15);
        }, 10);
        throw new Error("The message port closed before a response was received.");
      }
      return { ok: true };
    };

    const started = await sendBg({ type: "flowStart", portalId: "taleo" }, sender1) as { ok: boolean };
    expect(started.ok).toBe(true);

    // Wait until step 1 persisted waiting_transition in chrome.storage.session and step 2 completes.
    await waitFor(() => sentToTab.some(s => s.msg.type === "flowSync" && s.msg.active === false && s.msg.reason === "final_submit"));
    expect(fillCount).toBe(2);
    expect(await bgModule.flowStore.get(11)).toBeNull();
  });

  test("halts without clicking Next on missed required fields", async () => {
    const sender = workdaySender(12);
    await sendBg({ type: "frameReady" }, sender);

    let advanceCalled = false;
    tabResponder = async (_tabId, msg) => {
      if (msg.type === "fill") return { outcomes: [], exit: "done", fields: 2 };
      if (msg.type === "flowEvaluate") {
        return {
          missedCount: 1, fileMissing: false, validationError: null, authGate: null,
          hasFinalSubmit: false, advanceCount: 1, advanceLabel: "Next",
          stepSignature: "sig-missed", hasFields: true,
        };
      }
      if (msg.type === "flowAdvance") { advanceCalled = true; return { clicked: true }; }
      return { ok: true };
    };

    await sendBg({ type: "flowStart", portalId: "workday" }, sender);
    await waitFor(() => sentToTab.some(s => s.msg.type === "flowSync" && s.msg.active === false && s.msg.reason === "missed_fields"));
    expect(advanceCalled).toBe(false);
    expect(await bgModule.flowStore.get(12)).toBeNull();
  });

  test("halts with stagnation notice when signature does not change within timeout", async () => {
    const sender = workdaySender(13);
    await sendBg({ type: "frameReady" }, sender);

    tabResponder = async (_tabId, msg) => {
      if (msg.type === "fill") return { outcomes: [], exit: "done", fields: 1 };
      if (msg.type === "flowEvaluate") {
        return {
          missedCount: 0, fileMissing: false, validationError: null, authGate: null,
          hasFinalSubmit: false, advanceCount: 1, advanceLabel: "Next",
          stepSignature: "unchanged-sig", hasFields: true,
        };
      }
      if (msg.type === "flowAdvance") return { clicked: true, label: "Next" };
      return { ok: true };
    };

    await sendBg({ type: "flowStart", portalId: "workday" }, sender);
    await waitFor(() => sentToTab.some(s => s.msg.type === "flowSync" && s.msg.active === false && s.msg.reason === "stagnation"));
    expect(await bgModule.flowStore.get(13)).toBeNull();
  });

  test("user Stop cancels flow immediately and deletes session store entry", async () => {
    const sender = workdaySender(14);
    await sendBg({ type: "frameReady" }, sender);
    bgModule.multiStepConfig.stepWaitMs = 5_000;

    tabResponder = async (_tabId, msg) => {
      if (msg.type === "fill") return { outcomes: [], exit: "done", fields: 1 };
      if (msg.type === "flowEvaluate") {
        return {
          missedCount: 0, fileMissing: false, validationError: null, authGate: null,
          hasFinalSubmit: false, advanceCount: 1, advanceLabel: "Next",
          stepSignature: "sig-stop", hasFields: true,
        };
      }
      if (msg.type === "flowAdvance") return { clicked: true, label: "Next" };
      return { ok: true };
    };

    await sendBg({ type: "flowStart", portalId: "workday" }, sender);
    await waitFor(() => Boolean((sessionData[FLOW_STORE_KEY] as Record<string, unknown> | undefined)?.["14"]));

    const stopped = await sendBg({ type: "flowStop" }, sender) as { ok: boolean };
    expect(stopped.ok).toBe(true);
    expect(await bgModule.flowStore.get(14)).toBeNull();
    expect((sessionData[FLOW_STORE_KEY] as Record<string, unknown> | undefined)?.["14"]).toBeUndefined();
  });

  test("origin change halts flow and clears session store", async () => {
    const sender = workdaySender(15);
    await sendBg({ type: "frameReady" }, sender);
    bgModule.multiStepConfig.stepWaitMs = 5_000;

    tabResponder = async (_tabId, msg) => {
      if (msg.type === "fill") return { outcomes: [], exit: "done", fields: 1 };
      if (msg.type === "flowEvaluate") {
        return {
          missedCount: 0, fileMissing: false, validationError: null, authGate: null,
          hasFinalSubmit: false, advanceCount: 1, advanceLabel: "Next",
          stepSignature: "sig-origin", hasFields: true,
        };
      }
      if (msg.type === "flowAdvance") return { clicked: true, label: "Next" };
      return { ok: true };
    };

    await sendBg({ type: "flowStart", portalId: "workday" }, sender);
    await waitFor(() => Boolean((sessionData[FLOW_STORE_KEY] as Record<string, unknown> | undefined)?.["15"]));

    for (const cb of updatedListeners) cb(15, { url: "https://other-host.example.com/home" });
    await waitFor(() => sentToTab.some(s => s.msg.type === "flowSync" && s.msg.active === false && s.msg.reason === "origin_changed"));
    expect(await bgModule.flowStore.get(15)).toBeNull();
  });

  test("unchanged SPA step: triggers 1 flowAdvance click, ignores repeated DOM hints, and halts with stagnation", async () => {
    const sender = workdaySender(16);
    await sendBg({ type: "frameReady" }, sender);
    bgModule.multiStepConfig.stepWaitMs = 160;
    bgModule.multiStepConfig.probeDebounceMs = 15;

    let fillCount = 0;
    let advanceClicks = 0;
    let evalCount = 0;
    const unchangedSig = "https://acme.wd5.myworkdayjobs.com/apply|1/3|2;text:first";

    tabResponder = async (_tabId, msg) => {
      if (msg.type === "fill") {
        fillCount++;
        return { outcomes: [{ filled: true, label: "First Name" }], exit: "done", fields: 2 };
      }
      if (msg.type === "flowEvaluate") {
        evalCount++;
        return {
          missedCount: 0,
          fileMissing: false,
          validationError: null,
          authGate: null,
          hasFinalSubmit: false,
          advanceCount: 1,
          advanceLabel: "Next",
          stepSignature: unchangedSig,
          hasFields: true,
        };
      }
      if (msg.type === "flowAdvance") {
        advanceClicks++;
        expect(msg.lastSignature).toBeUndefined();
        const flowId = String(msg.flowId);
        // Simulate noisy DOM mutations sending repeated hints (with and without an unprefixed stepSignature).
        setTimeout(() => { void sendBg({ type: "flowStepChanged", flowId }, sender); }, 10);
        setTimeout(() => { void sendBg({ type: "flowStepChanged", flowId, stepSignature: unchangedSig }, sender); }, 45);
        setTimeout(() => { void sendBg({ type: "flowStepChanged", flowId }, sender); }, 80);
        return { clicked: true, label: "Next" };
      }
      return { ok: true };
    };

    const started = await sendBg({ type: "flowStart", portalId: "workday" }, sender) as { ok: boolean };
    expect(started.ok).toBe(true);

    await waitFor(() => sentToTab.some(s => s.msg.type === "flowSync" && s.msg.active === false && s.msg.reason === "stagnation"));

    expect(advanceClicks).toBe(1);
    expect(fillCount).toBe(1);
    expect(evalCount).toBeGreaterThanOrEqual(2);
    expect(await bgModule.flowStore.get(16)).toBeNull();
  });

  test("two-frame cross-frame transition: frame 0 clicks Next, only frame 1 changes fields, resumes cleanly to final_submit", async () => {
    const topSender = workdaySender(17, "https://acme.wd5.myworkdayjobs.com/apply", 0);
    const childSender = {
      tab: { id: 17, url: "https://acme.wd5.myworkdayjobs.com/apply" },
      frameId: 1,
      url: "https://embed.ats.example.test/form",
      origin: "https://embed.ats.example.test",
    };
    await sendBg({ type: "frameReady" }, topSender);
    await sendBg({ type: "frameReady" }, childSender);

    let childStep = 1;
    let advanceClicks = 0;
    let advanceFrameId: number | undefined;
    let step2FillSeen = false;

    tabResponder = async (_tabId, msg, frameId) => {
      if (msg.type === "fill") {
        if (childStep === 2) step2FillSeen = true;
        return { outcomes: [{ filled: true, label: `F${frameId}-S${childStep}` }], exit: "done", fields: 1 };
      }
      if (msg.type === "flowEvaluate") {
        if (frameId === 0) {
          return {
            missedCount: 0,
            fileMissing: false,
            validationError: null,
            authGate: null,
            hasFinalSubmit: false,
            advanceCount: childStep === 1 ? 1 : 0,
            ...(childStep === 1 ? { advanceLabel: "Next" } : {}),
            stepSignature: "https://acme.wd5.myworkdayjobs.com/apply||0",
            hasFields: false,
          };
        }
        if (frameId === 1) {
          return childStep === 1
            ? {
              missedCount: 0,
              fileMissing: false,
              validationError: null,
              authGate: null,
              hasFinalSubmit: false,
              advanceCount: 0,
              stepSignature: "https://embed.ats.example.test/form|1/2|2;text:first;text:last",
              hasFields: true,
            }
            : {
              missedCount: 0,
              fileMissing: false,
              validationError: null,
              authGate: null,
              hasFinalSubmit: true,
              advanceCount: 0,
              stepSignature: "https://embed.ats.example.test/form|2/2|1;text:confirm",
              hasFields: true,
            };
        }
      }
      if (msg.type === "flowAdvance") {
        advanceClicks++;
        advanceFrameId = frameId;
        const flowId = String(msg.flowId);
        // Only frame 1 updates its DOM and emits a lightweight DOM-change hint.
        setTimeout(() => {
          childStep = 2;
          void sendBg({ type: "flowStepChanged", flowId }, childSender);
        }, 15);
        return { clicked: true, label: "Next" };
      }
      return { ok: true };
    };

    const started = await sendBg({ type: "flowStart", portalId: "workday" }, topSender) as { ok: boolean };
    expect(started.ok).toBe(true);

    await waitFor(() => sentToTab.some(s => s.msg.type === "flowSync" && s.msg.active === false && s.msg.reason === "final_submit"));

    expect(advanceClicks).toBe(1);
    expect(advanceFrameId).toBe(0);
    expect(step2FillSeen).toBe(true);
    expect(await bgModule.flowStore.get(17)).toBeNull();
  });

  test("two-frame iframe error on flowEvaluate: halts fail-closed with frame_blocked and sends 0 flowAdvance clicks", async () => {
    const topSender = workdaySender(18, "https://acme.wd5.myworkdayjobs.com/apply", 0);
    const childSender = {
      tab: { id: 18, url: "https://acme.wd5.myworkdayjobs.com/apply" },
      frameId: 1,
      url: "https://embed.ats.example.test/form",
      origin: "https://embed.ats.example.test",
    };
    await sendBg({ type: "frameReady" }, topSender);
    await sendBg({ type: "frameReady" }, childSender);

    let advanceClicks = 0;
    tabResponder = async (_tabId, msg, frameId) => {
      if (msg.type === "fill") return { outcomes: [], exit: "done", fields: 1 };
      if (msg.type === "flowEvaluate") {
        if (frameId === 0) {
          return {
            missedCount: 0,
            fileMissing: false,
            validationError: null,
            authGate: null,
            hasFinalSubmit: false,
            advanceCount: 1,
            advanceLabel: "Next",
            stepSignature: "top-ok",
            hasFields: true,
          };
        }
        return { error: "cross-origin frame evaluation failed" };
      }
      if (msg.type === "flowAdvance") {
        advanceClicks++;
        return { clicked: true, label: "Next" };
      }
      return { ok: true };
    };

    const started = await sendBg({ type: "flowStart", portalId: "workday" }, topSender) as { ok: boolean };
    expect(started.ok).toBe(true);

    await waitFor(() => sentToTab.some(s => s.msg.type === "flowSync" && s.msg.active === false && s.msg.reason === "frame_blocked"));

    expect(advanceClicks).toBe(0);
    expect(await bgModule.flowStore.get(18)).toBeNull();
  });

  test("two-frame iframe timeout on flowEvaluate: halts fail-closed with frame_blocked and sends 0 flowAdvance clicks", async () => {
    const topSender = workdaySender(19, "https://acme.wd5.myworkdayjobs.com/apply", 0);
    const childSender = {
      tab: { id: 19, url: "https://acme.wd5.myworkdayjobs.com/apply" },
      frameId: 1,
      url: "https://embed.ats.example.test/form",
      origin: "https://embed.ats.example.test",
    };
    await sendBg({ type: "frameReady" }, topSender);
    await sendBg({ type: "frameReady" }, childSender);
    bgModule.multiStepConfig.evaluateTimeoutMs = 40;

    let advanceClicks = 0;
    tabResponder = async (_tabId, msg, frameId) => {
      if (msg.type === "fill") return { outcomes: [], exit: "done", fields: 1 };
      if (msg.type === "flowEvaluate") {
        if (frameId === 0) {
          return {
            missedCount: 0,
            fileMissing: false,
            validationError: null,
            authGate: null,
            hasFinalSubmit: false,
            advanceCount: 1,
            advanceLabel: "Next",
            stepSignature: "top-ok",
            hasFields: true,
          };
        }
        // Frame 1 never responds -> triggers fanOut timedOut / failed.
        return new Promise(() => {});
      }
      if (msg.type === "flowAdvance") {
        advanceClicks++;
        return { clicked: true, label: "Next" };
      }
      return { ok: true };
    };

    const started = await sendBg({ type: "flowStart", portalId: "workday" }, topSender) as { ok: boolean };
    expect(started.ok).toBe(true);

    await waitFor(() => sentToTab.some(s => s.msg.type === "flowSync" && s.msg.active === false && s.msg.reason === "frame_blocked"));

    expect(advanceClicks).toBe(0);
    expect(await bgModule.flowStore.get(19)).toBeNull();
  });

  test("gone iframe (no listener) is treated as navigated rather than frame_blocked", async () => {
    const topSender = workdaySender(20, "https://acme.wd5.myworkdayjobs.com/apply", 0);
    const goneChild = {
      tab: { id: 20, url: "https://acme.wd5.myworkdayjobs.com/apply" },
      frameId: 1,
      url: "https://embed.ats.example.test/old",
      origin: "https://embed.ats.example.test",
    };
    await sendBg({ type: "frameReady" }, topSender);
    await sendBg({ type: "frameReady" }, goneChild);

    let step = 1;
    let advanceClicks = 0;
    tabResponder = async (_tabId, msg, frameId) => {
      if (frameId === 1) {
        throw new Error("Could not establish connection. Receiving end does not exist.");
      }
      if (msg.type === "fill") return { outcomes: [], exit: "done", fields: 1 };
      if (msg.type === "flowEvaluate") {
        return step === 1
          ? {
            missedCount: 0, fileMissing: false, validationError: null, authGate: null,
            hasFinalSubmit: false, advanceCount: 1, advanceLabel: "Next",
            stepSignature: "step-1-top", hasFields: true,
          }
          : {
            missedCount: 0, fileMissing: false, validationError: null, authGate: null,
            hasFinalSubmit: true, advanceCount: 0,
            stepSignature: "step-2-top", hasFields: true,
          };
      }
      if (msg.type === "flowAdvance") {
        advanceClicks++;
        const flowId = String(msg.flowId);
        step = 2;
        setTimeout(() => { void sendBg({ type: "flowStepChanged", flowId }, topSender); }, 15);
        return { clicked: true, label: "Next" };
      }
      return { ok: true };
    };

    const started = await sendBg({ type: "flowStart", portalId: "workday" }, topSender) as { ok: boolean };
    expect(started.ok).toBe(true);

    await waitFor(() => sentToTab.some(s => s.msg.type === "flowSync" && s.msg.active === false && s.msg.reason === "final_submit"));

    expect(advanceClicks).toBe(1);
    expect(await bgModule.flowStore.get(20)).toBeNull();
  });

  const stepReply = (sig: string, over: Record<string, unknown> = {}) => ({
    missedCount: 0, fileMissing: false, validationError: null, authGate: null,
    hasFinalSubmit: false, advanceCount: 1, advanceLabel: "Next",
    stepSignature: sig, hasFields: true, ...over,
  });
  const finalReply = (sig: string) => stepReply(sig, { hasFinalSubmit: true, advanceCount: 0 });
  const FILLED = { outcomes: [], exit: "done", fields: 1 };
  const PORT_CLOSED_MSG = "The message port closed before a response was received.";
  const haltReasons = () => sentToTab
    .filter(s => s.msg.type === "flowSync" && s.msg.active === false)
    .map(s => s.msg.reason);
  const settle = (ms: number) => new Promise(r => setTimeout(r, ms));

  test("a probe that hits a navigating frame is inconclusive, and frameReady resumes the flow", async () => {
    const sender = workdaySender(21);
    await sendBg({ type: "frameReady" }, sender);
    bgModule.multiStepConfig.stepWaitMs = 2_000;

    let page: "one" | "leaving" | "two" = "one";
    let closedProbes = 0;
    let clicks = 0;
    let flowId = "";
    tabResponder = async (_tabId, msg) => {
      if (msg.type === "fill") return FILLED;
      if (msg.type === "flowEvaluate") {
        if (page === "leaving") { closedProbes++; throw new Error(PORT_CLOSED_MSG); }
        return page === "one" ? stepReply("reload-1") : finalReply("reload-2");
      }
      if (msg.type === "flowAdvance") {
        clicks++;
        flowId = String(msg.flowId);
        page = "leaving";
        setTimeout(() => { void sendBg({ type: "flowStepChanged", flowId }, sender); }, 5);
        return { clicked: true, label: "Next" };
      }
      return { ok: true };
    };

    await sendBg({ type: "flowStart", portalId: "taleo" }, sender);
    await waitFor(() => closedProbes > 0);
    await settle(30);
    expect(haltReasons()).toEqual([]);
    expect((await bgModule.flowStore.get(21))?.state).toBe("waiting_transition");

    page = "two";
    await sendBg({ type: "frameReady" }, sender);
    await waitFor(() => haltReasons().length > 0);
    expect(haltReasons()).toEqual(["final_submit"]);
    expect(clicks).toBe(1);
  });

  test("a stale timeout evaluation does not halt a flow that frameReady already moved on", async () => {
    const sender = workdaySender(22);
    await sendBg({ type: "frameReady" }, sender);
    bgModule.multiStepConfig.stepWaitMs = 40;

    let clicks = 0;
    let evals = 0;
    let rejectStale: ((e: Error) => void) | undefined;
    let releaseFill: ((r: unknown) => void) | undefined;
    tabResponder = async (_tabId, msg) => {
      if (msg.type === "fill") return clicks === 0 ? FILLED : new Promise(r => { releaseFill = r; });
      if (msg.type === "flowEvaluate") {
        evals++;
        if (evals === 1) return stepReply("stale-1");
        if (evals === 2) return new Promise((_r, rej) => { rejectStale = rej; });
        return finalReply("stale-2");
      }
      if (msg.type === "flowAdvance") { clicks++; return { clicked: true, label: "Next" }; }
      return { ok: true };
    };

    await sendBg({ type: "flowStart", portalId: "taleo" }, sender);
    await waitFor(() => rejectStale !== undefined);
    await sendBg({ type: "frameReady" }, sender);
    await waitFor(() => releaseFill !== undefined);
    rejectStale!(new Error(PORT_CLOSED_MSG));
    await settle(40);
    expect(haltReasons()).toEqual([]);

    releaseFill!(FILLED);
    await waitFor(() => haltReasons().length > 0);
    expect(haltReasons()).toEqual(["final_submit"]);
  });

  const gates: Array<[string, Record<string, unknown>, string]> = [
    ["validation_error", { validationError: "Enter a valid phone number" }, "Enter a valid phone number"],
    ["mfa_or_captcha", { authGate: "captcha" }, "CAPTCHA"],
    ["file_missing", { fileMissing: true }, "file upload"],
    ["missed_fields", { missedCount: 2 }, "2 required fields"],
  ];
  for (const [i, [reason, over, detail]] of gates.entries()) {
    test(`transition timeout reports ${reason} that appeared after the click, not stagnation`, async () => {
      const tab = 23 + i;
      const sender = workdaySender(tab);
      await sendBg({ type: "frameReady" }, sender);
      let clicks = 0;
      tabResponder = async (_tabId, msg) => {
        if (msg.type === "fill") return FILLED;
        if (msg.type === "flowEvaluate") return clicks === 0 ? stepReply("held") : stepReply("held", over);
        if (msg.type === "flowAdvance") { clicks++; return { clicked: true, label: "Next" }; }
        return { ok: true };
      };
      await sendBg({ type: "flowStart", portalId: "workday" }, sender);
      await waitFor(() => haltReasons().length > 0);
      expect(haltReasons()).toEqual([reason]);
      expect(String(sentToTab.find(s => s.msg.active === false)!.msg.detail)).toContain(detail);
      expect(clicks).toBe(1);
    });
  }

  test("a probe halts on a gate that holds, but not on one that passes", async () => {
    const sender = workdaySender(27);
    await sendBg({ type: "frameReady" }, sender);
    bgModule.multiStepConfig.stepWaitMs = 5_000;
    bgModule.multiStepConfig.gateHoldMs = 100;

    let clicks = 0;
    let evals = 0;
    let alert: string | null = null;
    let flowId = "";
    tabResponder = async (_tabId, msg) => {
      if (msg.type === "fill") return FILLED;
      if (msg.type === "flowEvaluate") { evals++; return stepReply("hold", { validationError: alert }); }
      if (msg.type === "flowAdvance") { clicks++; flowId = String(msg.flowId); return { clicked: true, label: "Next" }; }
      return { ok: true };
    };
    const probe = async () => {
      const before = evals;
      await sendBg({ type: "flowStepChanged", flowId }, sender);
      await waitFor(() => evals > before);
      await settle(20);
    };

    await sendBg({ type: "flowStart", portalId: "workday" }, sender);
    await waitFor(() => clicks === 1);
    alert = "Saving...";
    await probe();
    alert = null;
    await settle(110);
    await probe();
    alert = "Enter a valid phone number";
    await probe();
    expect(haltReasons()).toEqual([]);
    await settle(110);
    await probe();
    expect(haltReasons()).toEqual(["validation_error"]);
    expect(clicks).toBe(1);
  });

  test("a hint that arrives while a probe is in flight is probed again", async () => {
    const top = workdaySender(28);
    const child = { ...workdaySender(28), frameId: 1 };
    await sendBg({ type: "frameReady" }, top);
    await sendBg({ type: "frameReady" }, child);
    bgModule.multiStepConfig.stepWaitMs = 5_000;

    let step = 1;
    let clicks = 0;
    let flowId = "";
    let releaseChild: ((r: unknown) => void) | undefined;
    const childReply = stepReply("child", { advanceCount: 0 });
    tabResponder = async (_tabId, msg, frameId) => {
      if (msg.type === "fill") return FILLED;
      if (msg.type === "flowEvaluate") {
        if (frameId === 1) {
          return clicks === 1 && !releaseChild ? new Promise(r => { releaseChild = r; }) : childReply;
        }
        return step === 1 ? stepReply("top-1") : finalReply("top-2");
      }
      if (msg.type === "flowAdvance") { clicks++; flowId = String(msg.flowId); return { clicked: true, label: "Next" }; }
      return { ok: true };
    };

    await sendBg({ type: "flowStart", portalId: "workday" }, top);
    await waitFor(() => clicks === 1);
    await sendBg({ type: "flowStepChanged", flowId }, top);
    await waitFor(() => releaseChild !== undefined);
    // Frame 0 has answered with step 1; it now renders step 2 and sends its last hint.
    step = 2;
    await sendBg({ type: "flowStepChanged", flowId }, top);
    await settle(40);
    releaseChild!(childReply);

    await waitFor(() => haltReasons().length > 1);
    // Each of the two frames is told once.
    expect(haltReasons()).toEqual(["final_submit", "final_submit"]);
    expect(clicks).toBe(1);
  });
});
