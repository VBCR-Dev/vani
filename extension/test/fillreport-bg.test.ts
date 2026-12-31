// The fill report's background and transport side: what the background takes from a page, who it believes about the
// sender, what it sends the Mac app and how it counts what it could not deliver. Its own harness: the background
// registers its listener once per load.
import { afterAll, beforeAll, beforeEach, describe, expect, test } from "bun:test";
import { DISABLED_HOSTS_CACHE_KEY, FILL_REPORT_QUEUE_KEY, VaultLockedError, createStore, type SessionArea } from "../src/store";
import { type FillReport, validateFillReport } from "../src/fillreportwire";
import { credentialSecrets, redactSecrets } from "../src/privacy";
import { createPortTransport, type NativePort } from "../src/nativeport";

type Listener = (msg: unknown, sender: object, sendResponse: (r?: unknown) => void) => boolean;
type TabUpdatedListener = (tabId: number, info: { url?: string; status?: string }) => void;
type TabRemovedListener = (tabId: number) => void;
const g = globalThis as Record<string, unknown>;
const saved = { chrome: g.chrome, browser: g.browser };
let listener: Listener | undefined;
let onUpdatedListeners: TabUpdatedListener[] = [];
let onRemovedListeners: TabRemovedListener[] = [];
const EXT = "chrome-extension://testextensionidxxxxxxxxxxxxxxxx/";
let local: Record<string, unknown> = {};
let nativeSent: Array<Record<string, unknown>> = [];
let tabsById: Array<{ id: number; url?: string }> = [];
let disabledHosts: string[] = [];
let reportReply: () => unknown = () => ({ ok: true });
let tabReply: (tabId: number, frameId: number) => unknown = () => undefined;
const SIM_OK = { available: true, split: 1, private: false, pairs: [] };
let similarReply: () => unknown = () => ({ ...SIM_OK, timing: { ms: 420, via: "oneshot" } });
let credReply: (m: Record<string, unknown>) => unknown = () => ({ found: false });
// chrome.storage.session seeded with a stale vani.similarCache entry so startup cleanup can be verified.
let session: Record<string, unknown> = { "vani.similarCache": [["stale", { reply: SIM_OK, at: Date.now() }]] };

function host(m: Record<string, unknown>): unknown {
  switch (m.op) {
    case "ping": return { ok: true, protocol: 1, rev: 1 };
    case "get": return { rev: 1, bank: { version: 1, answers: {}, settings: { captureSelfId: false, disabledHosts } } };
    case "fillReport": return reportReply();
    case "similar": return similarReply();
    case "credGet": return credReply(m);
    default: return { error: "unknown op" };
  }
}

beforeAll(async () => {
  const on = { addListener() {} };
  g.browser = undefined;
  g.chrome = {
    runtime: {
      onMessage: { addListener(cb: Listener) { listener = cb; } },
      sendNativeMessage(_app: string, m: Record<string, unknown>, cb: (r: unknown) => void) {
        nativeSent.push(m);
        const runtime = (g.chrome as { runtime: { lastError?: { message: string } } }).runtime;
        if (hostGone) {
          runtime.lastError = { message: "host not found" };
          cb(undefined);
          runtime.lastError = undefined;
          return;
        }
        queueMicrotask(() => cb(JSON.parse(JSON.stringify(host(m)))));
      },
      connectNative() { throw new Error("no host"); },
      getURL: (p: string) => EXT + p,
      getManifest: () => ({ version: "9.8.7" }),
      lastError: undefined,
    },
    storage: {
      local: {
        get: async (k: string | string[]) => Object.fromEntries((Array.isArray(k) ? k : [k]).filter(x => x in local).map(x => [x, local[x]])),
        set: async (items: Record<string, unknown>) => { local = { ...local, ...items }; },
        remove: async (k: string | string[]) => { for (const x of Array.isArray(k) ? k : [k]) delete local[x]; },
      },
      session: {
        get: async (k: string | string[]) => Object.fromEntries((Array.isArray(k) ? k : [k]).filter(x => x in session).map(x => [x, session[x]])),
        set: async (items: Record<string, unknown>) => {
          session = { ...session, ...items };
        },
        remove: async (k: string | string[]) => { for (const x of Array.isArray(k) ? k : [k]) delete session[x]; },
      },
    },
    tabs: {
      onUpdated: { addListener(cb: TabUpdatedListener) { onUpdatedListeners.push(cb); } },
      onRemoved: { addListener(cb: TabRemovedListener) { onRemovedListeners.push(cb); } },
      query: async () => [],
      get: async (id: number) => { const t = tabsById.find(x => x.id === id); if (!t) throw new Error("No tab"); return t; },
      sendMessage: async (tabId: number, _msg: unknown, opts?: { frameId?: number }) => tabReply(tabId, opts?.frameId ?? 0),
    },
    action: undefined,
    scripting: { executeScript: async () => [] },
    commands: { onCommand: on },
  };
  await import("../src/background.ts?fillreport-bg");
});
let hostGone = false;
afterAll(async () => {
  // The store module is shared by every test file in this process: leave it believing the Mac app is gone.
  hostGone = true;
  await ask({ type: "getBank", fresh: true }, {});
  g.chrome = saved.chrome;
  g.browser = saved.browser;
});
beforeEach(async () => {
  hostGone = false;
  nativeSent = []; tabsById = []; disabledHosts = []; reportReply = () => ({ ok: true }); tabReply = () => undefined;
  delete local[FILL_REPORT_QUEUE_KEY];
  delete session["vaniFillReportsDropped"];
  delete session["vani.tabAttemptIds"];
  similarReply = () => ({ ...SIM_OK, timing: { ms: 420, via: "oneshot" } });
  credReply = () => ({ found: false });
  await (await import("../src/background.ts?fillreport-bg")).similarCache.clear();
});

async function ask(msg: unknown, sender: object): Promise<unknown> {
  let reply: unknown;
  let done: () => void = () => undefined;
  const answered = new Promise<void>(r => { done = r; });
  listener!(msg, sender, r => { reply = r; done(); });
  await Promise.race([answered, new Promise(r => setTimeout(r, 2000))]);
  return reply;
}
const until = async (cond: () => boolean, ms = 1000): Promise<void> => {
  const end = Date.now() + ms;
  while (!cond() && Date.now() < end) await new Promise(r => setTimeout(r, 5));
};
const reports = (): Array<Record<string, any>> => nativeSent.filter(m => m.op === "fillReport");
const settle = (): Promise<void> => new Promise(r => setTimeout(r, 60));

const report: FillReport = {
  v: 1, trigger: "fill", exit: "done", portal: "other",
  scan: { fields: 3, capped: false, nodesCapped: false, unread: 0 }, filled: 2, rowsDropped: 0,
  rows: [{ reason: "no_match", kind: "text", widget: "native", cls: "standard", label: "Pronouns", name: "pn", automationId: "", autocomplete: "", required: false, options: 0 }],
};
const top = { tab: { id: 3, url: "https://jobs.example/apply" }, frameId: 0, url: "https://jobs.example/apply" };
const sub = { tab: { id: 3, url: "https://top.example/page" }, frameId: 2, url: "https://ats.example/form" };

describe("fillReport message", () => {
  test("the report is stamped from the browser's sender and the manifest, never from the page", async () => {
    const forged = { type: "fillReport", report, host: "evil.example", topHost: "evil.example", version: "6.6.6", build: "forged", meta: { host: "evil.example" } };
    expect(await ask(forged, sub)).toEqual({ ok: true });
    await until(() => reports().length === 1);
    expect(reports()).toHaveLength(1);
    expect(reports()[0]!.meta).toEqual({ host: "ats.example", topHost: "top.example", version: "9.8.7", build: "", dropped: 0 });
    expect(reports()[0]!.report).toEqual(report);
  });

  test("a top frame names itself as both hosts", async () => {
    await ask({ type: "fillReport", report }, top);
    await until(() => reports().length === 1);
    expect(reports()[0]!.meta).toMatchObject({ host: "jobs.example", topHost: "jobs.example" });
  });

  test("the popup is refused by sender policy and nothing is sent", async () => {
    const r = await ask({ type: "fillReport", report }, {});
    expect(r).toMatchObject({ code: "bad_request" });
    await settle();
    expect(reports()).toHaveLength(0);
  });

  test("an invalid report is refused before anything is asked of the Mac app", async () => {
    for (const bad of [{ ...report, v: 3 }, { ...report, trigger: "nope" }, { ...report, rows: "x" }, { ...report, extra: 1 }, null, 7]) {
      const r = await ask({ type: "fillReport", report: bad }, top);
      expect(r).toHaveProperty("error");
    }
    await settle();
    expect(reports()).toHaveLength(0);
  });

  test("a sender whose host cannot be read is refused", async () => {
    const r = await ask({ type: "fillReport", report }, { tab: { id: 3 }, frameId: 0 });
    expect(r).toMatchObject({ code: "bad_request" });
    await settle();
    expect(reports()).toHaveLength(0);
  });

  test("a report from a disabled site is dropped silently: ok reply, nothing sent", async () => {
    disabledHosts = ["JOBS.example"];
    await ask({ type: "getBank", fresh: true }, {});
    expect(await ask({ type: "fillReport", report }, top)).toEqual({ ok: true });
    disabledHosts = ["top.example"]; // the tab's host governs a subframe too
    await ask({ type: "getBank", fresh: true }, {});
    expect(await ask({ type: "fillReport", report }, sub)).toEqual({ ok: true });
    await settle();
    expect(reports()).toHaveLength(0);
    expect(session["vaniFillReportsDropped"]).toBeUndefined();
  });

  test("a site just turned off in the Mac app is not reported from the memoised bank, and a burst shares one read", async () => {
    disabledHosts = [];
    await ask({ type: "getBank", fresh: true }, {});
    nativeSent = [];
    expect(await Promise.all([1, 2, 3, 4, 5].map(() => ask({ type: "fillReport", report }, top)))).toHaveLength(5);
    await until(() => reports().length === 5);
    expect(reports()).toHaveLength(5);
    expect(nativeSent.filter(m => m.op === "get").length).toBeLessThan(5);
    disabledHosts = ["jobs.example"];
    nativeSent = [];
    expect(await ask({ type: "fillReport", report }, top)).toEqual({ ok: true });
    await settle();
    expect(reports()).toHaveLength(0);
  });

  test("a login saved for an embedded frame's own origin is redacted from that frame's report", async () => {
    const login = ["plum", "portal", "handle"].join("_");
    credReply = m => m.origin === "https://ats-login.example" ? { found: true, username: login, password: "plum-plum" } : { found: false };
    const frame = { tab: { id: 31, url: "https://careers-page.example/jobs" }, frameId: 4, url: "https://ats-login.example/form" };
    const leaky = { ...report, rows: [{ ...report.rows[0]!, label: `Signed in as ${login}` }] };
    expect(await ask({ type: "fillReport", report: leaky }, frame)).toEqual({ ok: true });
    await until(() => reports().length === 1);
    expect(reports()[0]!.report.rows[0].label).toBe("Signed in as [redacted]");
  });

  test("sendFillReport buffers allowed reports while hostGone is true and replays them in FIFO order on reconnect", async () => {
    // Establish Mac-app home and populate the local disabledHosts mirror.
    await ask({ type: "getBank", fresh: true }, {});
    expect(local[DISABLED_HOSTS_CACHE_KEY]).toEqual([]);

    // Trigger an outage: bank reads fail, so sendFillReport falls back to the local disabledHosts mirror.
    hostGone = true;
    await ask({ type: "getBank", fresh: true }, {});
    nativeSent = [];

    const noBankReport: FillReport = {
      ...report,
      v: 2,
      exit: "no_bank",
      filled: 0,
      rows: [],
    };
    const secondOffline: FillReport = {
      ...report,
      v: 2,
      trigger: "step",
      exit: "done",
    };

    expect(await ask({ type: "fillReport", report: noBankReport }, top)).toEqual({ ok: true });
    expect(await ask({ type: "fillReport", report: secondOffline }, top)).toEqual({ ok: true });
    await settle();
    expect(reports()).toHaveLength(0);
    expect(session["vaniFillReportsDropped"]).toBeUndefined();
    expect(Array.isArray(local[FILL_REPORT_QUEUE_KEY])).toBe(true);
    expect((local[FILL_REPORT_QUEUE_KEY] as unknown[])).toHaveLength(2);

    // Once the Mac app recovers, reconnect drains the buffered reports in FIFO order before a new report.
    hostGone = false;
    const onlineReport: FillReport = { ...report, v: 2, trigger: "submit", rows: [] };
    expect(await ask({ type: "fillReport", report: onlineReport }, top)).toEqual({ ok: true });
    await until(() => reports().length === 3);
    await settle();
    expect(reports()).toHaveLength(3);
    expect(reports().map(r => (r.report as FillReport).exit)).toEqual(["no_bank", "done", "done"]);
    expect(reports().map(r => (r.report as FillReport).trigger)).toEqual(["fill", "step", "submit"]);
    expect(reports()[0]!.meta).toMatchObject({ dropped: 0 });
  });

  test("sendFillReport fails closed offline when no disabledHosts mirror has ever been written", async () => {
    await ask({ type: "getBank", fresh: true }, {});
    hostGone = true;
    await ask({ type: "getBank", fresh: true }, {});
    delete local[DISABLED_HOSTS_CACHE_KEY];
    nativeSent = [];

    expect(await ask({ type: "fillReport", report }, top)).toEqual({ ok: true });
    await settle();
    expect(reports()).toHaveLength(0);
    expect(local[FILL_REPORT_QUEUE_KEY]).toBeUndefined();
    expect(session["vaniFillReportsDropped"]).toBeUndefined();
  });

  test("offline report for a host in the cached disabledHosts list drops silently", async () => {
    disabledHosts = ["JOBS.example."];
    await ask({ type: "getBank", fresh: true }, {});
    expect(local[DISABLED_HOSTS_CACHE_KEY]).toEqual(["jobs.example"]);

    hostGone = true;
    await ask({ type: "getBank", fresh: true }, {});
    nativeSent = [];

    expect(await ask({ type: "fillReport", report }, top)).toEqual({ ok: true });
    await settle();
    expect(reports()).toHaveLength(0);
    expect(local[FILL_REPORT_QUEUE_KEY]).toBeUndefined();
    expect(session["vaniFillReportsDropped"]).toBeUndefined();
  });

  test("report buffered during outage for a host disabled in the Mac app meanwhile is discarded at drain time", async () => {
    disabledHosts = [];
    await ask({ type: "getBank", fresh: true }, {});

    hostGone = true;
    await ask({ type: "getBank", fresh: true }, {});
    nativeSent = [];

    const allowedSite = { tab: { id: 9, url: "https://allowed.example/apply" }, frameId: 0, url: "https://allowed.example/apply" };
    expect(await ask({ type: "fillReport", report }, top)).toEqual({ ok: true });
    expect(await ask({ type: "fillReport", report }, sub)).toEqual({ ok: true });
    expect(await ask({ type: "fillReport", report }, allowedSite)).toEqual({ ok: true });
    await settle();
    expect((local[FILL_REPORT_QUEUE_KEY] as unknown[])).toHaveLength(3);

    // During the outage, the owner disabled jobs.example and top.example in the Mac app.
    disabledHosts = ["jobs.example", "top.example"];
    hostGone = false;
    await ask({ type: "getBank", fresh: true }, {});
    await until(() => reports().length === 1);
    await settle();

    // Only allowed.example was transmitted; disabled hosts were discarded without bumping dropped.
    expect(reports()).toHaveLength(1);
    expect(reports()[0]!.meta).toMatchObject({ host: "allowed.example", topHost: "allowed.example", dropped: 0 });
    expect(local[FILL_REPORT_QUEUE_KEY]).toBeUndefined();
    expect(local[DISABLED_HOSTS_CACHE_KEY]).toEqual(["jobs.example", "top.example"]);
  });

  test("browser-only locked encrypted vault buffers allowed fill reports via mirror and exports JSONL", async () => {
    // Switch to browser-only mode for this test, enable encrypted vault, then lock it.
    await ask({ type: "resetHome" }, {});
    hostGone = true;
    try {
      await ask({ type: "setSettings", settings: { disabledHosts: ["blocked.example"] } }, {});
      expect(local[DISABLED_HOSTS_CACHE_KEY]).toEqual(["blocked.example"]);
      expect(await ask({ type: "vaultEnable", passphrase: "correct horse battery staple" }, {})).toMatchObject({ ok: true });
      expect(await ask({ type: "vaultLock" }, {})).toMatchObject({ ok: true });

      const blocked = { tab: { id: 12, url: "https://blocked.example/apply" }, frameId: 0, url: "https://blocked.example/apply" };
      expect(await ask({ type: "fillReport", report }, blocked)).toEqual({ ok: true });
      expect(await ask({ type: "fillReport", report }, top)).toEqual({ ok: true });
      await settle();

      const exported = (await ask({ type: "exportFillReports" }, {})) as { jsonl: string; count: number };
      expect(exported.count).toBe(1);
      const parsed = JSON.parse(exported.jsonl.trim()) as { host: string; topHost: string; source: string; report: FillReport };
      expect(parsed.source).toBe("browser");
      expect(parsed.host).toBe("jobs.example");
      expect(parsed.topHost).toBe("jobs.example");
      expect(parsed.report).toEqual(report);
    } finally {
      delete local[FILL_REPORT_QUEUE_KEY];
      await ask({ type: "clearLocal", includeVault: true }, {});
      expect(local[DISABLED_HOSTS_CACHE_KEY]).toBeUndefined();
      hostGone = false;
      await ask({ type: "getBank", fresh: true }, {});
    }
  });

  test("sendFillReport counts an allowed report the Mac app refused and reports the count once recovered", async () => {
    // The store module is one instance per test process (store.ts's module-level createStore), created by the first
    // file that imports it, before this harness mocks chrome, so the background's store has no session area here.
    // Keeping the count in chrome.storage.session across a worker restart is tested on createStore with an injected
    // session in "fillReportsDropped survives a simulated MV3 service worker restart" below.
    await ask({ type: "getBank", fresh: true }, {});
    reportReply = () => ({ error: "disk full" });
    nativeSent = [];

    expect(await ask({ type: "fillReport", report }, top)).toEqual({ ok: true });
    await until(() => reports().length === 1);
    await settle();
    expect(reports()[0]!.meta).toMatchObject({ dropped: 0 });

    // Once the Mac app accepts fillReport again, the next report carries dropped: 1, and the one after it 0.
    reportReply = () => ({ ok: true });
    nativeSent = [];
    expect(await ask({ type: "fillReport", report }, top)).toEqual({ ok: true });
    await until(() => reports().length === 1);
    await settle();
    expect(reports()[0]!.meta).toMatchObject({ dropped: 1 });
    nativeSent = [];
    expect(await ask({ type: "fillReport", report }, top)).toEqual({ ok: true });
    await until(() => reports().length === 1);
    await settle();
    expect(reports()[0]!.meta).toMatchObject({ dropped: 0 });
  });
});

describe("fill fan-out frames that did not answer", () => {
  test("each failed frame yields one frame_no_answer report with the frame's own host", async () => {
    const A = { tab: { id: 40 }, url: "https://top.example/page" };
    await ask({ type: "frameReady" }, { ...A, frameId: 0 });
    await ask({ type: "frameReady" }, { ...A, frameId: 2, url: "https://ats.example/form" });
    tabsById = [{ id: 40, url: "https://top.example/page" }];
    tabReply = (_t, frameId) => (frameId === 0 ? { outcomes: [] } : undefined);
    await ask({ type: "fillRun", tabId: 40 }, {});
    await until(() => reports().length >= 1);
    await settle();
    expect(reports()).toHaveLength(1);
    const sent = reports()[0]!;
    expect(sent.meta).toMatchObject({ host: "ats.example", topHost: "top.example" });
    expect(validateFillReport(sent.report)).toEqual(sent.report);
    expect(sent.report).toMatchObject({ trigger: "frames", exit: "done", portal: "other", filled: 0, rowsDropped: 0 });
    expect(sent.report.rows).toEqual([{ reason: "frame_no_answer", kind: "", widget: "", cls: "standard", label: "", name: "", automationId: "", autocomplete: "", required: false, options: 0 }]);
  });

  test("at most ten reports per fill", async () => {
    const A = { tab: { id: 41 }, url: "https://top.example/page" };
    for (let f = 0; f < 30; f++) await ask({ type: "frameReady" }, { ...A, frameId: f });
    tabsById = [{ id: 41, url: "https://top.example/page" }];
    await ask({ type: "fillRun", tabId: 41 }, {});
    await settle();
    await settle();
    expect(reports().length).toBeLessThanOrEqual(10);
    expect(reports().length).toBeGreaterThan(0);
  });

  test("a 10-frame reportSilentFrames burst reads the bank fresh exactly once", async () => {
    // A cold start: reportSilentFrames reads the disabled list fresh, once for the whole burst.
    hostGone = true;
    await ask({ type: "getBank", fresh: true }, {});
    hostGone = false;
    const A = { tab: { id: 42 }, url: "https://top.example/page" };
    for (let f = 0; f < 10; f++) await ask({ type: "frameReady" }, { ...A, frameId: f, url: `https://frame${f}.example/form` });
    tabsById = [{ id: 42, url: "https://top.example/page" }];
    nativeSent = [];
    await ask({ type: "fillRun", tabId: 42 }, {});
    await until(() => reports().length === 10);
    await settle();
    expect(reports()).toHaveLength(10);
    expect(nativeSent.filter(m => m.op === "get").length).toBe(1);
  });

  test("classifies portal from frame host first, then topHost, falling back to other", async () => {
    // 1. Frame host is Greenhouse inside a company careers tab -> greenhouse.
    await ask({ type: "frameReady" }, { tab: { id: 43 }, frameId: 0, url: "https://careers.acme.com/apply" });
    await ask({ type: "frameReady" }, { tab: { id: 43 }, frameId: 2, url: "https://boards.greenhouse.io/embed/job_app?for=acme&token=1" });
    tabsById = [{ id: 43, url: "https://careers.acme.com/apply" }];
    tabReply = (_t, frameId) => (frameId === 0 ? { outcomes: [] } : undefined);
    await ask({ type: "fillRun", tabId: 43 }, {});
    await until(() => reports().length === 1);
    await settle();
    expect(reports()[0]!.meta).toMatchObject({ host: "boards.greenhouse.io", topHost: "careers.acme.com" });
    expect(reports()[0]!.report).toMatchObject({ trigger: "frames", portal: "greenhouse" });
    expect(validateFillReport(reports()[0]!.report)).toEqual(reports()[0]!.report);

    // 2. Unknown frame host inside a Greenhouse tab -> falls back to topHost (greenhouse).
    nativeSent = [];
    await ask({ type: "frameReady" }, { tab: { id: 44 }, frameId: 0, url: "https://boards.greenhouse.io/acme/jobs/1" });
    await ask({ type: "frameReady" }, { tab: { id: 44 }, frameId: 3, url: "https://widget.example/subform" });
    tabsById = [{ id: 44, url: "https://boards.greenhouse.io/acme/jobs/1" }];
    tabReply = (_t, frameId) => (frameId === 0 ? { outcomes: [] } : undefined);
    await ask({ type: "fillRun", tabId: 44 }, {});
    await until(() => reports().length === 1);
    await settle();
    expect(reports()[0]!.meta).toMatchObject({ host: "widget.example", topHost: "boards.greenhouse.io" });
    expect(reports()[0]!.report).toMatchObject({ trigger: "frames", portal: "greenhouse" });

    // 3. Both frame host and tab host are known ATS -> frame host takes precedence.
    nativeSent = [];
    await ask({ type: "frameReady" }, { tab: { id: 45 }, frameId: 0, url: "https://boards.greenhouse.io/acme/jobs/1" });
    await ask({ type: "frameReady" }, { tab: { id: 45 }, frameId: 4, url: "https://jobs.lever.co/acme/123" });
    tabsById = [{ id: 45, url: "https://boards.greenhouse.io/acme/jobs/1" }];
    tabReply = (_t, frameId) => (frameId === 0 ? { outcomes: [] } : undefined);
    await ask({ type: "fillRun", tabId: 45 }, {});
    await until(() => reports().length === 1);
    await settle();
    expect(reports()[0]!.meta).toMatchObject({ host: "jobs.lever.co", topHost: "boards.greenhouse.io" });
    expect(reports()[0]!.report).toMatchObject({ trigger: "frames", portal: "lever" });
  });
});

describe("the meaning check's native timing", () => {
  const timedReport: FillReport = { ...report, ms: { total: 5000, firstWrite: 900, bank: 100, scan: 20, meaning: 2100, contacts: 0, choose: 0, rounds: [] }, calls: { contacts: 0, choose: 0, similar: 2 } };
  const sim = (texts = ["Notice period", "When can you start"]) => ({ type: "similar", texts, split: 1, private: false, minCos: 0.95 });

  test("each call's native time joins the fill report of its frame; a cached reply is reported as cached; the page never sees timing", async () => {
    const first = await ask(sim(), top);
    expect(first).toEqual(SIM_OK);
    const again = await ask(sim(), top); // the same request: answered by the background's cache
    expect(again).toEqual(SIM_OK);
    expect(nativeSent.filter(m => m.op === "similar")).toHaveLength(1);
    await ask({ type: "fillReport", report: timedReport }, top);
    await until(() => reports().length === 1);
    const calls = reports()[0]!.report.ms.similar as Array<Record<string, unknown>>;
    expect(calls.map(c => c.via)).toEqual(["oneshot", "cache"]);
    expect(calls[0]).toMatchObject({ native: 420 });
    expect(calls[1]!.native).toBeUndefined();
    expect(validateFillReport(reports()[0]!.report)).toEqual(reports()[0]!.report);
  });

  test("vani.similarCache is cleared from chrome.storage.session on startup and never persisted", async () => {
    expect("vani.similarCache" in session).toBe(false);
    await ask(sim(["Start date", "Available from"]), top);
    await ask({ ...sim(["Degree", "Degree type"]), private: true }, top);
    expect("vani.similarCache" in session).toBe(false);
    await ask({ type: "fillReport", report: timedReport }, top);
    await until(() => reports().length === 1);
  });

  test("a reply with no timing (an older Mac app, an error) is reported untimed, never as 0 ms", async () => {
    similarReply = () => SIM_OK;
    await ask(sim(["A", "B"]), top);
    similarReply = () => ({ error: "unknown op", code: "bad_request" });
    await ask(sim(["C", "D"]), top);
    await ask({ type: "fillReport", report: timedReport }, top);
    await until(() => reports().length === 1);
    const calls = reports()[0]!.report.ms.similar as Array<Record<string, unknown>>;
    expect(calls.map(c => c.via)).toEqual(["untimed", "untimed"]);
    for (const c of calls) expect(c.native).toBeUndefined();
  });

  test("the page cannot supply ms.similar, and another frame's calls are not this report's", async () => {
    await ask(sim(["E", "F"]), sub);
    const forged = { ...timedReport, ms: { ...timedReport.ms!, similar: [{ via: "resident", wall: 1, native: 1, warm: true }] } };
    await ask({ type: "fillReport", report: forged }, top);
    await until(() => reports().length === 1);
    expect(reports()[0]!.report.ms.similar).toBeUndefined();
    await ask({ type: "fillReport", report: timedReport }, sub);
    await until(() => reports().length === 2);
    expect((reports()[1]!.report.ms.similar as unknown[]).length).toBe(1);
  });

  test("a step report leaves the calls for the fill report that follows", async () => {
    await ask(sim(["G", "H"]), top);
    await ask({ type: "fillReport", report: { ...timedReport, trigger: "step" } }, top);
    await ask({ type: "fillReport", report: timedReport }, top);
    await until(() => reports().length === 2);
    expect(reports()[0]!.report.ms.similar).toBeUndefined();
    expect((reports()[1]!.report.ms.similar as unknown[]).length).toBe(1);
  });
});

describe("logFillReport", () => {
  const meta = { host: "a.example", topHost: "a.example", version: "1.0.0", build: "" };
  const wire = (store: ReturnType<typeof createStore>) => store.logFillReport(report, meta);

  function memorySession(initial: Record<string, unknown> = {}) {
    const data: Record<string, unknown> = { ...initial };
    const area: SessionArea = {
      get: async k => (k in data ? { [k]: data[k] } : {}),
      set: async items => { Object.assign(data, items); },
      remove: async k => { delete data[k]; },
    };
    return { data, area };
  }

  function mac(handle: (m: Record<string, unknown>) => unknown, sess?: SessionArea | null, sessionTimeoutMs?: number, clock?: { now: () => number; modeTtlMs: number }) {
    const seen: Array<Record<string, unknown>> = [];
    const localData: Record<string, unknown> = {};
    const store = createStore({
      transport: async m => { const msg = m as Record<string, unknown>; seen.push(msg); return handle(msg); },
      local: {
        get: async k => {
          const keys = Array.isArray(k) ? k : [k];
          return Object.fromEntries(keys.filter(x => x in localData).map(x => [x, localData[x]]));
        },
        set: async items => { Object.assign(localData, items); },
        remove: async k => { for (const x of Array.isArray(k) ? k : [k]) delete localData[x]; },
      },
      session: sess === undefined ? memorySession().area : sess,
      ...(sessionTimeoutMs === undefined ? {} : { sessionTimeoutMs }),
      ...(clock ?? {}),
      timeoutMs: 50,
    });
    return { seen, store, localData, up: () => store.storageMode() };
  }
  const ok = (m: Record<string, unknown>): unknown => (m.op === "ping" ? { ok: true, protocol: 1, rev: 1 } : m.op === "get" ? { rev: 1, bank: { version: 1, answers: {}, settings: { captureSelfId: false, disabledHosts: [] } } } : { ok: true });

  test("an old Mac app's unknown op: no throw, later reports are not sent, the drop count grows and rides on nothing", async () => {
    const m = mac(x => (x.op === "fillReport" ? { error: "unknown op fillReport" } : ok(x)));
    await m.up();
    await wire(m.store);
    await wire(m.store);
    await wire(m.store);
    expect(m.seen.filter(x => x.op === "fillReport")).toHaveLength(1);
  });

  test("a later delivery carries the drop count and resets it only once accepted", async () => {
    let refuse = true;
    const m = mac(x => (x.op === "fillReport" ? (refuse ? { error: "disk full" } : { ok: true }) : ok(x)));
    await m.up();
    await wire(m.store);
    await wire(m.store);
    refuse = false;
    await wire(m.store);
    await wire(m.store);
    const sent = m.seen.filter(x => x.op === "fillReport").map(x => (x.meta as { dropped: number }).dropped);
    expect(sent).toEqual([0, 1, 2, 0]);
  });

  test("a refused delivery keeps its count: the number is not reset before the report is accepted", async () => {
    let refuse = true;
    const m = mac(x => (x.op === "fillReport" ? (refuse ? { error: "no" } : { ok: true }) : ok(x)));
    await m.up();
    await wire(m.store);
    await wire(m.store);
    await wire(m.store);
    refuse = false;
    await wire(m.store);
    expect(m.seen.filter(x => x.op === "fillReport").map(x => (x.meta as { dropped: number }).dropped)).toEqual([0, 1, 2, 3]);
  });

  test("a Mac app that never answers: resolves, never rejects, queues locally and drains on reconnect", async () => {
    let hang = true;
    const m = mac(x => (x.op === "fillReport" && hang ? new Promise(() => undefined) : ok(x)));
    await m.up();
    await expect(wire(m.store)).resolves.toBeUndefined();
    hang = false;
    await m.up(); // reconnect triggers async FIFO drain of queued report
    await wire(m.store);
    const sent = m.seen.filter(x => x.op === "fillReport");
    expect(sent.length).toBeGreaterThanOrEqual(2);
    expect((sent.at(-1)!.meta as { dropped: number }).dropped).toBe(0);
  });

  test("without a reachable Mac app nothing is sent", async () => {
    const m = mac(() => { throw new Error("no host"); });
    await expect(wire(m.store)).resolves.toBeUndefined();
    expect(m.seen).toHaveLength(0);
  });

  test("fillReportsDropped survives a simulated MV3 service worker restart and resets only after { ok: true }", async () => {
    const sess = memorySession();
    // Worker 1: host refuses two fill reports; counter is persisted as an integer only.
    const w1 = mac(x => (x.op === "fillReport" ? { error: "disk full" } : ok(x)), sess.area);
    await w1.up();
    await wire(w1.store);
    await wire(w1.store);
    expect(sess.data).toEqual({ vaniBankHome: "mac-app", vaniFillReportsDropped: 2 });

    // Worker 2 (fresh createStore, same chrome.storage.session): non-ok reply keeps and increments the count.
    let accept = false;
    const w2 = mac(x => (x.op === "fillReport" ? (accept ? { ok: true } : { ok: false }) : ok(x)), sess.area);
    await w2.up();
    await wire(w2.store);
    expect(sess.data.vaniFillReportsDropped).toBe(3);

    // Worker 3 (another restart): host accepts with { ok: true }; sends dropped: 3 and resets to 0.
    accept = true;
    const w3 = mac(x => (x.op === "fillReport" ? { ok: true } : ok(x)), sess.area);
    await w3.up();
    await wire(w3.store);
    await wire(w3.store);
    const sentW2 = w2.seen.filter(x => x.op === "fillReport").map(x => (x.meta as { dropped: number }).dropped);
    const sentW3 = w3.seen.filter(x => x.op === "fillReport").map(x => (x.meta as { dropped: number }).dropped);
    expect(sentW2).toEqual([2]);
    expect(sentW3).toEqual([3, 0]);
    expect(sess.data.vaniFillReportsDropped).toBe(0);
  });

  test("overlapping reports after a worker restart carry the restored count once: [1, 0], not [1, 1]", async () => {
    const sess = memorySession({ vaniFillReportsDropped: 1 });
    const m = mac(ok, sess.area);
    await m.up();
    await Promise.all([wire(m.store), wire(m.store)]);
    const sent = m.seen.filter(x => x.op === "fillReport").map(x => (x.meta as { dropped: number }).dropped);
    expect(sent).toEqual([1, 0]);
    expect(sess.data.vaniFillReportsDropped).toBe(0);
  });

  test("a report queued behind an accepted one is sent even when the ping's window lapsed meanwhile; a transport failure still stops the next", async () => {
    let t = 0;
    let fail = false;
    const m = mac(x => {
      if (x.op !== "fillReport") return ok(x);
      if (fail) throw new Error("host gone");
      t += 100; // the delivery takes 100 ms: the first one ends past the ping's 30 s window
      return { ok: true };
    }, memorySession().area, undefined, { now: () => t, modeTtlMs: 30_000 });
    await m.up(); // nativeUntil = 30 000
    t = 29_950;
    await Promise.all([wire(m.store), wire(m.store)]);
    expect(m.seen.filter(x => x.op === "fillReport").map(x => (x.meta as { dropped: number }).dropped)).toEqual([0, 0]);
    fail = true;
    await wire(m.store); // transport failure: counted, and the window is closed
    await wire(m.store); // not sent: no ping has said the host is back
    expect(m.seen.filter(x => x.op === "fillReport")).toHaveLength(3);
  });

  test("corrupt or timed-out session storage never throws or hangs logFillReport", async () => {
    const corrupt = memorySession({ vaniFillReportsDropped: "not-a-number" });
    const m1 = mac(ok, corrupt.area);
    await m1.up();
    await wire(m1.store);
    expect((m1.seen.filter(x => x.op === "fillReport")[0]!.meta as { dropped: number }).dropped).toBe(0);

    const hungSession: SessionArea = {
      get: () => new Promise(() => undefined),
      set: () => new Promise(() => undefined),
    };
    const m2 = mac(ok, hungSession, 20);
    await m2.up();
    await expect(wire(m2.store)).resolves.toBeUndefined();
    expect(m2.seen.filter(x => x.op === "fillReport")).toHaveLength(1);
  });

  test("offline ring buffer retains up to 50 reports with FIFO eviction, drains without duplicates on reconnect, and exports JSONL", async () => {
    let online = false;
    const m = mac(x => {
      if (!online) throw new Error("Mac app offline");
      return ok(x);
    });
    const mkRep = (n: number): FillReport => ({
      ...report,
      v: 2,
      attemptId: `att_${n}`,
      rows: [{ ...report.rows[0]!, reason: "filled", label: `Field ${n}` }],
    });
    // Queue 55 reports while offline -> ring buffer keeps the newest 50 (att_5..att_54), evicting 5.
    for (let i = 0; i < 55; i++) {
      await m.store.logFillReport(mkRep(i), { host: "jobs.example", topHost: "jobs.example", version: "0.1.0", build: "b1" });
    }
    expect(m.seen.filter(x => x.op === "fillReport")).toHaveLength(0);

    const exported = await m.store.exportFillReportsJsonl();
    expect(exported.count).toBe(50);
    const lines = exported.jsonl.trim().split("\n").map(l => JSON.parse(l) as { source: string; report: FillReport });
    expect(lines).toHaveLength(50);
    expect(lines[0]!.source).toBe("browser");
    expect(lines[0]!.report.attemptId).toBe("att_5");
    expect(lines[49]!.report.attemptId).toBe("att_54");

    // Reconnect: async FIFO drain delivers all 50 in order, carrying the 5 evicted drops on the first delivered report, then empties queue.
    online = true;
    await m.up();
    await m.store.drainFillReports();
    const sent = m.seen.filter(x => x.op === "fillReport");
    expect(sent).toHaveLength(50);
    expect((sent[0]!.report as FillReport).attemptId).toBe("att_5");
    expect((sent[0]!.meta as { dropped: number }).dropped).toBe(5);
    expect((sent[49]!.report as FillReport).attemptId).toBe("att_54");
    expect((sent[49]!.meta as { dropped: number }).dropped).toBe(0);

    // Draining again produces zero duplicates and export is now empty.
    await m.store.drainFillReports();
    expect(m.seen.filter(x => x.op === "fillReport")).toHaveLength(50);
    expect((await m.store.exportFillReportsJsonl()).count).toBe(0);
  });

  test("fillReport strips forged page attemptId and attaches background-owned attemptId across follow-up events", async () => {
    const v2Fill: FillReport = { ...report, v: 2, trigger: "fill", attemptId: "forged-by-page" };
    const v2Step: FillReport = { ...report, v: 2, trigger: "step", attemptId: "forged-step" };
    const v2Submit: FillReport = { ...report, v: 2, trigger: "submit", rows: [] };
    // Without a fillRun on tab 7, forged attemptId is stripped.
    expect(await ask({ type: "fillReport", report: v2Fill }, top)).toEqual({ ok: true });
    await until(() => reports().length === 1);
    expect((reports()[0]!.report as FillReport).attemptId).toBeUndefined();

    // Start a fillRun on tab 3 -> issues an opaque attemptId attached to fill, step, and submit.
    tabsById = [{ id: 3, url: "https://jobs.example/apply" }];
    tabReply = () => ({ filled: 1, skipped: 0, total: 1 });
    await ask({ type: "fillRun", tabId: 3 }, {});
    expect(await ask({ type: "fillReport", report: v2Fill }, top)).toEqual({ ok: true });
    expect(await ask({ type: "fillReport", report: v2Step }, top)).toEqual({ ok: true });
    expect(await ask({ type: "fillReport", report: v2Submit }, top)).toEqual({ ok: true });
    await until(() => reports().length === 4);
    const ids = reports().slice(1).map(r => (r.report as FillReport).attemptId);
    expect(ids[0]).toBeTruthy();
    expect(ids[0]).not.toBe("forged-by-page");
    expect(ids[1]).toBe(ids[0]);
    expect(ids[2]).toBe(ids[0]);

    // Post-fill reconcile report correlates to the same background-owned attemptId, even with a forged value.
    const v2Reconcile: FillReport = { ...report, v: 2, trigger: "reconcile", attemptId: "forged-reconcile", rows: [] };
    expect(await ask({ type: "fillReport", report: v2Reconcile }, top)).toEqual({ ok: true });
    await until(() => reports().length === 5);
    expect((reports()[4]!.report as FillReport).attemptId).toBe(ids[0]);

    // When a second fillRun starts on the same tab, a teardown reconcile carrying the previous background-issued attemptId
    // still correlates to the first attemptId instead of being mis-attributed to the second fill.
    await ask({ type: "fillRun", tabId: 3 }, {});
    const v2Teardown: FillReport = { ...report, v: 2, trigger: "reconcile", attemptId: ids[0], rows: [] };
    expect(await ask({ type: "fillReport", report: v2Teardown }, top)).toEqual({ ok: true });
    expect(await ask({ type: "fillReport", report: v2Fill }, top)).toEqual({ ok: true });
    await until(() => reports().length === 7);
    expect((reports()[5]!.report as FillReport).attemptId).toBe(ids[0]);
    expect((reports()[6]!.report as FillReport).attemptId).toBeTruthy();
    expect((reports()[6]!.report as FillReport).attemptId).not.toBe(ids[0]);
  });

  test("tabAttemptIds persists in chrome.storage.session across MV3 service worker restarts and clears on cross-origin nav or tab removal", async () => {
    const v2Step: FillReport = { ...report, v: 2, trigger: "step", attemptId: "forged-after-restart" };
    const v2Submit: FillReport = { ...report, v: 2, trigger: "submit", rows: [] };
    tabsById = [{ id: 77, url: "https://jobs.example/apply/step1" }];
    tabReply = () => ({ filled: 1, skipped: 0, total: 1 });
    await ask({ type: "fillRun", tabId: 77 }, {});

    const storedBefore = session["vani.tabAttemptIds"] as Record<string, { id: string; origin?: string; at: number }>;
    expect(storedBefore?.["77"]?.id).toBeTruthy();
    const originalAttemptId = storedBefore["77"]!.id;
    expect(storedBefore["77"]!.origin).toBe("https://jobs.example");

    // Simulate MV3 service worker restart by loading a fresh background.ts instance sharing chrome.storage.session.
    const prevListener = listener;
    const prevUpdated = [...onUpdatedListeners];
    const prevRemoved = [...onRemovedListeners];
    onUpdatedListeners = [];
    onRemovedListeners = [];
    try {
      await import("../src/background.ts?fillreport-bg-restart");
      const restartedUpdated = onUpdatedListeners[0]!;
      const restartedRemoved = onRemovedListeners[0]!;

      // Same-origin navigation preserves the persisted attemptId.
      restartedUpdated(77, { url: "https://jobs.example/apply/step2" });
      await settle();

      const stepSender = { tab: { id: 77, url: "https://jobs.example/apply/step2" }, frameId: 0, url: "https://jobs.example/apply/step2" };
      expect(await ask({ type: "fillReport", report: v2Step }, stepSender)).toEqual({ ok: true });
      expect(await ask({ type: "fillReport", report: v2Submit }, stepSender)).toEqual({ ok: true });
      // Background-originated submit report also picks up the persisted attemptId.
      expect(await ask({ type: "submitPage", armed: false, tabId: 77 }, {})).toMatchObject({ sent: false, code: "off" });
      await until(() => reports().length === 3);
      for (const sent of reports()) {
        expect((sent.report as FillReport).attemptId).toBe(originalAttemptId);
      }

      // Cross-origin navigation clears the persisted attemptId from chrome.storage.session.
      restartedUpdated(77, { url: "https://other.example/home" });
      await until(() => !((session["vani.tabAttemptIds"] as Record<string, unknown>)?.["77"]));
      expect((session["vani.tabAttemptIds"] as Record<string, unknown>)["77"]).toBeUndefined();

      // Re-issue on tab 78 and verify tab removal clears it from chrome.storage.session.
      tabsById = [{ id: 78, url: "https://jobs.example/apply" }];
      await ask({ type: "fillRun", tabId: 78 }, {});
      expect((session["vani.tabAttemptIds"] as Record<string, { id: string }>)["78"]?.id).toBeTruthy();
      restartedRemoved(78);
      await until(() => !((session["vani.tabAttemptIds"] as Record<string, unknown>)?.["78"]));
      expect((session["vani.tabAttemptIds"] as Record<string, unknown>)["78"]).toBeUndefined();
    } finally {
      listener = prevListener;
      onUpdatedListeners = prevUpdated;
      onRemovedListeners = prevRemoved;
    }
  });

  test("store mirrors normalized disabledHosts on loadSnapshot, updateBank, replaceBank and clears on clearLocal", async () => {
    let hostDisabled = [" Jobs.Example. ", "jobs.example", "ATS.Example"];
    const m = mac(x => {
      if (x.op === "get") return { rev: 1, bank: { version: 1, answers: {}, settings: { captureSelfId: false, disabledHosts: hostDisabled } } };
      if (x.op === "put") {
        const b = x.bank as { settings: { disabledHosts: string[] } };
        hostDisabled = b.settings.disabledHosts;
        return { ok: true, rev: 2 };
      }
      return ok(x);
    });
    expect(await m.store.loadCachedDisabledHosts()).toBeNull();
    await m.store.loadSnapshot();
    expect(m.localData[DISABLED_HOSTS_CACHE_KEY]).toEqual(["jobs.example", "ats.example"]);
    expect(await m.store.loadCachedDisabledHosts()).toEqual(["jobs.example", "ats.example"]);

    await m.store.updateBank(b => ({ ...b, settings: { ...b.settings, disabledHosts: ["Updated.Example."] } }));
    expect(m.localData[DISABLED_HOSTS_CACHE_KEY]).toEqual(["updated.example"]);

    await m.store.replaceBank({ version: 1, answers: {}, settings: { captureSelfId: false, disabledHosts: ["Replaced.Example"] } });
    expect(m.localData[DISABLED_HOSTS_CACHE_KEY]).toEqual(["replaced.example"]);

    await m.store.clearLocal();
    expect(m.localData[DISABLED_HOSTS_CACHE_KEY]).toBeUndefined();
    expect(await m.store.loadCachedDisabledHosts()).toBeNull();
  });

  test("store browser-only locked encrypted vault rejects loadBank with VaultLockedError while keeping disabledHosts mirror readable", async () => {
    const m = mac(() => { throw new Error("no host"); });
    await m.store.updateBank(b => ({ ...b, settings: { ...b.settings, disabledHosts: ["Blocked.Example"] } }));
    await m.store.enableVault("strong passphrase for test");
    await m.store.lockVault();
    await expect(m.store.loadBank()).rejects.toThrow(VaultLockedError);
    expect(await m.store.loadCachedDisabledHosts()).toEqual(["blocked.example"]);
  });
});

describe("transport", () => {
  test("fillReport rides the persistent port, not a process per message", async () => {
    const posted: object[] = [];
    let onMsg: (m: unknown) => void = () => undefined;
    const port: NativePort = {
      postMessage(m) { posted.push(m); queueMicrotask(() => onMsg({ ok: true })); },
      disconnect() {},
      onMessage: { addListener(cb) { onMsg = cb; } },
      onDisconnect: { addListener() {} },
    };
    let spawned = 0;
    const t = createPortTransport({ connect: () => port, spawn: async () => { spawned++; return { ok: true }; } });
    await t({ op: "fillReport", report, meta: {} });
    expect(posted).toHaveLength(1);
    expect(spawned).toBe(0);
  });
});

describe("fillReport active-secret redaction", () => {
  const FAKE_PASS = ["banana", "banana", "banana"].join("-");
  const FAKE_LOGIN = ["mango", "portal", "handle"].join("_");
  const FAKE_PHRASE = ["melon", "melon", "melon"].join("-");

  test("redactSecrets replaces active passwords and login tokens without blanking surrounding text", () => {
    const secrets = credentialSecrets([{ username: FAKE_LOGIN, password: FAKE_PASS }]);
    const html = `<div><label>Account ${FAKE_LOGIN}</label><span>Token ${FAKE_PASS}</span></div>`;
    const redacted = redactSecrets(html, secrets);
    expect(redacted).toBe("<div><label>Account [redacted]</label><span>Token [redacted]</span></div>");
    expect(redacted).not.toContain(FAKE_PASS);
    expect(redacted).not.toContain(FAKE_LOGIN);
  });

  test("native fillReport scrubs active password and non-email username while preserving required enums", async () => {
    const origin = "https://portal-secret.example";
    const sender = { tab: { id: 77, url: `${origin}/apply` }, frameId: 0, url: `${origin}/apply` };
    credReply = m => m.origin === origin
      ? { found: true, username: FAKE_LOGIN, password: FAKE_PASS }
      : { found: false };

    const leaky: FillReport = {
      v: 2,
      trigger: "fill",
      exit: "done",
      portal: "other",
      scan: { fields: 1, capped: false, nodesCapped: false, unread: 0 },
      filled: 0,
      rowsDropped: 0,
      rows: [{
        reason: "no_match",
        kind: "text",
        widget: "native",
        cls: "standard",
        label: `Sign in as ${FAKE_LOGIN} with ${FAKE_PASS}`,
        name: `field_${FAKE_LOGIN}`,
        automationId: `id_${FAKE_PASS}`,
        autocomplete: "",
        required: true,
        options: 0,
        section: `Section ${FAKE_LOGIN}`,
      }],
      error: {
        name: "Error",
        message: `Failed for ${FAKE_LOGIN}: ${FAKE_PASS}`,
        at: [`${FAKE_LOGIN}.js:10:2`, "content.js:42:7"],
      },
    };

    expect(await ask({ type: "fillReport", report: leaky }, sender)).toEqual({ ok: true });
    await until(() => reports().length === 1);
    const sent = reports()[0]!.report as FillReport;
    const serialized = JSON.stringify(sent);
    expect(serialized).not.toContain(FAKE_PASS);
    expect(serialized).not.toContain(FAKE_LOGIN);
    expect(sent.trigger).toBe("fill");
    expect(sent.exit).toBe("done");
    expect(sent.portal).toBe("other");
    expect(sent.rows[0]!.reason).toBe("no_match");
    expect(sent.rows[0]!.widget).toBe("native");
    expect(sent.rows[0]!.cls).toBe("standard");
    expect(sent.rows[0]!.label).toBe("Sign in as [redacted] with [redacted]");
    expect(sent.rows[0]!.name).toBe("field_[redacted]");
    expect(sent.rows[0]!.automationId).toBe("id_[redacted]");
    expect(sent.rows[0]!.section).toBe("Section [redacted]");
    expect(sent.error?.message).toBe("Failed for [redacted]: [redacted]");
    expect(sent.error?.at).toEqual(["content.js:42:7"]);
    expect(validateFillReport(sent)).toEqual(sent);
  });

  test("buffered browser-only exportFillReports JSONL never contains active passwords or non-email usernames", async () => {
    const origin = "https://offline-secret.example";
    const sender = { tab: { id: 78, url: `${origin}/apply` }, frameId: 0, url: `${origin}/apply` };
    const offlinePass = ["guava", "guava", "guava"].join("-");
    const offlineLogin = ["papaya", "account", "id"].join("-");
    const prevLocal = { ...local };
    const prevSession = { ...session };
    try {
      hostGone = true;
      local = {};
      session = {};
      await ask({ type: "resetHome" }, {});
      await ask({ type: "getBank", fresh: true }, {});
      expect(await ask({ type: "credUnlock", passphrase: FAKE_PHRASE }, {})).toMatchObject({ ok: true });
      expect(await ask({ type: "credPut", origin, username: offlineLogin, password: offlinePass }, {})).toMatchObject({ ok: true });

      const leaky: FillReport = {
        v: 2,
        trigger: "fill",
        exit: "done",
        portal: "greenhouse",
        scan: { fields: 1, capped: false, nodesCapped: false, unread: 0 },
        filled: 1,
        rowsDropped: 0,
        rows: [{
          reason: "filled",
          kind: "text",
          widget: "native",
          cls: "standard",
          label: `Portal user ${offlineLogin} secret ${offlinePass}`,
          name: `user_${offlineLogin}`,
          automationId: "",
          autocomplete: "",
          required: false,
          options: 0,
          section: `Profile ${offlinePass}`,
        }],
      };

      expect(await ask({ type: "fillReport", report: leaky }, sender)).toEqual({ ok: true });
      await settle();
      const exported = await ask({ type: "exportFillReports" }, {}) as { jsonl: string; count: number };
      expect(exported.count).toBeGreaterThanOrEqual(1);
      expect(exported.jsonl).not.toContain(offlinePass);
      expect(exported.jsonl).not.toContain(offlineLogin);
      expect(exported.jsonl).toContain("[redacted]");
      const lastLine = JSON.parse(exported.jsonl.trim().split("\n").at(-1)!) as { report: FillReport };
      expect(lastLine.report.portal).toBe("greenhouse");
      expect(lastLine.report.rows[0]!.label).toBe("Portal user [redacted] secret [redacted]");
      expect(lastLine.report.rows[0]!.section).toBe("Profile [redacted]");
      expect(validateFillReport(lastLine.report)).toEqual(lastLine.report);
    } finally {
      local = prevLocal;
      session = prevSession;
      hostGone = false;
      await ask({ type: "resetHome" }, {});
      await ask({ type: "getBank", fresh: true }, {});
    }
  });
});
