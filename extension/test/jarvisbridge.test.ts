import { afterAll, afterEach, beforeAll, describe, expect, test } from "bun:test";
import {
  JARVIS_NATIVE_HOST,
  NATIVE_HOST,
  resolveNativeHost,
} from "../src/nativehost";
import {
  type JarvisDOMQueryResult,
  type JarvisDOMWriteResult,
  type JarvisFlowStateSnapshot,
  type JarvisReadbackResult,
  clampBudget,
  createJarvisBridgeTransport,
  handleJarvisBridgeRequest,
} from "../src/jarvisbridge";
import { installShadowHook } from "../src/shadow-hook";
import { DRAFT_VALUE_ATTR } from "../src/readback";
import type { FieldRef } from "../src/extract";
import type { FrameStepEvaluation, MultiStepFlowRecord } from "../src/multistep";
import { FDocument, FElement, FInput } from "./wddom";

const g = globalThis as Record<string, unknown>;
const savedGlobals: Record<string, unknown> = {};

beforeAll(() => {
  savedGlobals["Node"] = g["Node"];
  savedGlobals["chrome"] = g["chrome"];
  savedGlobals["browser"] = g["browser"];
  Object.assign(globalThis, {
    Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
  });
});

afterEach(() => {
  g["chrome"] = savedGlobals["chrome"];
  g["browser"] = savedGlobals["browser"];
});

afterAll(() => {
  Object.assign(globalThis, savedGlobals);
});

class FShadowRoot extends FElement {
  readonly nodeType = 11;
  host: FElement;
  mode: "open" | "closed";
  constructor(doc: FDocument, host: FElement, mode: "open" | "closed") {
    super(doc, "#shadow-root");
    this.host = host;
    this.mode = mode;
  }
  override get isConnected(): boolean {
    return this.host.isConnected;
  }
  override getRootNode(): FShadowRoot {
    return this;
  }
}

describe("nativehost Jarvis bridge identity", () => {
  test("preserves Vani Apply host and exposes Jarvis bridge host", () => {
    expect(NATIVE_HOST).toBe("dev.vbcr.vani_apply");
    expect(JARVIS_NATIVE_HOST).toBe("dev.vbcr.jarvis_bridge");
    expect(resolveNativeHost("vani")).toBe("dev.vbcr.vani_apply");
    expect(resolveNativeHost("jarvis")).toBe("dev.vbcr.jarvis_bridge");
  });

  test("createJarvisBridgeTransport dispatches to dev.vbcr.jarvis_bridge", async () => {
    let calledHost = "";
    let calledMsg: unknown = null;
    g["chrome"] = {
      runtime: {
        sendNativeMessage(host: string, msg: object, cb: (r: unknown) => void) {
          calledHost = host;
          calledMsg = msg;
          cb({ ok: true });
        },
      },
    };
    const transport = createJarvisBridgeTransport();
    const res = await transport({ op: "ping" }, 1000);
    expect(calledHost).toBe(JARVIS_NATIVE_HOST);
    expect(calledMsg).toEqual({ op: "ping" });
    expect(res).toEqual({ ok: true });
  });
});

describe("Jarvis bridge composed Shadow DOM querying", () => {
  test("pierces closed shadow root via Chrome chrome.dom.openOrClosedShadowRoot", () => {
    const doc = new FDocument();
    const host = new FElement(doc, "x-secure-form");
    doc.body.append(host);
    const closedRoot = new FShadowRoot(doc, host, "closed");
    const input = new FInput(doc, "input");
    input.setAttribute("name", "member_id");
    input.setAttribute("id", "member-id");
    closedRoot.append(input);

    const closedMap = new WeakMap<object, unknown>([[host, closedRoot]]);
    g["chrome"] = {
      dom: {
        openOrClosedShadowRoot: (el: object) => closedMap.get(el) ?? null,
      },
    };

    const res = handleJarvisBridgeRequest(
      {
        op: "dom_query",
        expected_origin: "https://portal.example.com",
        selector: { css_selector: "input[name='member_id']" },
      },
      { doc: doc as unknown as ParentNode, url: "https://portal.example.com/apply/step-1" },
    ) as JarvisDOMQueryResult;

    expect(res.halt_reason).toBeUndefined();
    expect(res.origin).toBe("https://portal.example.com");
    expect(res.nodes.length).toBe(1);
    expect(res.nodes[0]?.id).toBe("member-id");
    expect(res.nodes[0]?.in_closed_shadow).toBe(true);
    expect(res.nodes[0]?.shadow_depth).toBe(1);
  });

  test("pierces closed shadow root via Safari-equivalent attachShadow hook", () => {
    const doc = new FDocument();
    const host = new FElement(doc, "x-safari-widget");
    doc.body.append(host);
    const closedRoot = new FShadowRoot(doc, host, "closed");
    const input = new FInput(doc, "input");
    input.setAttribute("id", "safari-input");
    closedRoot.append(input);

    // Simulate attachShadow on a prototype and install Vani's shadow hook.
    const proto = {
      attachShadow(this: FElement, _init: { mode: "open" | "closed" }) {
        return closedRoot;
      },
    };
    expect(installShadowHook(proto as unknown as typeof Element.prototype)).toBe(true);
    proto.attachShadow.call(host, { mode: "closed" });

    const res = handleJarvisBridgeRequest(
      {
        op: "dom_query",
        expected_origin: "https://portal.example.com",
        selector: { css_selector: "#safari-input", shadow_path: ["x-safari-widget"] },
      },
      { doc: doc as unknown as ParentNode, url: "https://portal.example.com/form" },
    ) as JarvisDOMQueryResult;

    expect(res.nodes.length).toBe(1);
    expect(res.nodes[0]?.id).toBe("safari-input");
    expect(res.nodes[0]?.in_closed_shadow).toBe(true);
  });

  test("clamps excessive budgets to Vani composeddom limits", () => {
    expect(clampBudget({ max_depth: 50, max_nodes: 999_999, max_ms: 99_999 })).toEqual({
      maxDepth: 4,
      maxNodes: 15_000,
      maxMs: 200,
    });
  });
});

describe("Jarvis bridge controlled-input readback and origin/submit halts", () => {
  test("detects controlled-input reversion on dom_write and dom_readback", () => {
    const doc = new FDocument();
    const input = new FInput(doc, "input");
    input.setAttribute("id", "email");
    input.setAttribute("name", "email");
    input.setAttribute("data-vani-draft", "1");
    input.setAttribute(DRAFT_VALUE_ATTR, JSON.stringify(["alice@example.com"]));
    doc.body.append(input);

    // Simulate a React controlled input that reverts the written value to "".
    const writeRes = handleJarvisBridgeRequest(
      {
        op: "dom_write",
        expected_origin: "https://portal.example.com",
        selector: { css_selector: "#email" },
        value: "alice@example.com",
        verify_readback: true,
      },
      {
        doc: doc as unknown as ParentNode,
        url: "https://portal.example.com/form",
        writeElement: (el, _v) => {
          (el as unknown as FInput).value = "";
        },
      },
    ) as JarvisDOMWriteResult;

    expect(writeRes.written).toBe(true);
    expect(writeRes.readback_held).toBe(false);
    expect(writeRes.halt_reason).toBe("fill_error");

    const ref: FieldRef = {
      info: {
        id: "email",
        label: "Email",
        name: "email",
        kind: "text",
        required: true,
        options: [],
      } as unknown as FieldRef["info"],
      els: [input as unknown as HTMLElement],
      widget: "text",
      manual: "",
    };
    const readbackRes = handleJarvisBridgeRequest(
      { op: "dom_readback", expected_origin: "https://portal.example.com" },
      {
        doc: doc as unknown as ParentNode,
        url: "https://portal.example.com/form",
        fieldRefs: [ref],
      },
    ) as JarvisReadbackResult;

    expect(readbackRes.all_held).toBe(false);
    expect(readbackRes.halt_reason).toBe("fill_error");
    expect(readbackRes.checks[0]?.held).toBe(false);
  });

  test("halts with origin_changed when active URL origin diverges", () => {
    const doc = new FDocument();
    const res = handleJarvisBridgeRequest(
      {
        op: "dom_query",
        expected_origin: "https://portal.example.com",
        selector: { css_selector: "input" },
      },
      { doc: doc as unknown as ParentNode, url: "https://evil.example.net/phish" },
    ) as JarvisDOMQueryResult;

    expect(res.halt_reason).toBe("origin_changed");
    expect(res.nodes).toEqual([]);
  });

  test("halts with final_submit and mfa_or_captcha via aggregateStepEvaluations", () => {
    const doc = new FDocument();
    const flow: MultiStepFlowRecord = {
      flowId: "flow-1",
      tabId: 1,
      origin: "https://portal.example.com",
      portalId: "workday",
      state: "running",
      stepCount: 2,
      maxSteps: 12,
      lastStepSignature: "sig-1",
      expiresAt: Date.now() + 60_000,
    };

    const submitEval: FrameStepEvaluation = {
      frameId: 0,
      missedCount: 0,
      fileMissing: false,
      validationError: null,
      authGate: null,
      hasFinalSubmit: true,
      advanceCount: 0,
      stepSignature: "step-final",
      hasFields: true,
    };
    const submitSnap = handleJarvisBridgeRequest(
      { op: "flow_state", expected_origin: "https://portal.example.com" },
      {
        doc: doc as unknown as ParentNode,
        url: "https://portal.example.com/review",
        flow,
        frameEvaluations: [submitEval],
        failedFrames: [],
      },
    ) as JarvisFlowStateSnapshot;
    expect(submitSnap.halt_reason).toBe("final_submit");

    const mfaEval: FrameStepEvaluation = {
      ...submitEval,
      authGate: "mfa",
      hasFinalSubmit: false,
    };
    const mfaSnap = handleJarvisBridgeRequest(
      { op: "flow_state", expected_origin: "https://portal.example.com" },
      {
        doc: doc as unknown as ParentNode,
        url: "https://portal.example.com/verify",
        flow,
        frameEvaluations: [mfaEval],
        failedFrames: [],
      },
    ) as JarvisFlowStateSnapshot;
    expect(mfaSnap.halt_reason).toBe("mfa_or_captcha");
  });
});

describe("Jarvis bridge refuses what it cannot vouch for", () => {
  const ORIGIN = "https://portal.example.com";
  const URL_OK = `${ORIGIN}/form`;
  const el = (doc: FDocument, attrs: Record<string, string>, value = ""): FInput => {
    const i = new FInput(doc, "input");
    for (const [k, v] of Object.entries(attrs)) i.setAttribute(k, v);
    if (value) i.value = value;
    doc.body.append(i);
    return i;
  };
  const query = (doc: FDocument, extra: object = {}, ctx: object = {}): JarvisDOMQueryResult =>
    handleJarvisBridgeRequest(
      { op: "dom_query", expected_origin: ORIGIN, selector: { css_selector: "input" }, ...extra },
      { doc: doc as unknown as ParentNode, url: URL_OK, ...ctx },
    ) as JarvisDOMQueryResult;
  const write = (doc: FDocument, css: string, value: string, extra: object = {}, ctx: object = {}): JarvisDOMWriteResult =>
    handleJarvisBridgeRequest(
      { op: "dom_write", expected_origin: ORIGIN, selector: { css_selector: css }, value, ...extra },
      { doc: doc as unknown as ParentNode, url: URL_OK, ...ctx },
    ) as JarvisDOMWriteResult;
  const refFor = (i: FInput, label: string): FieldRef => ({
    info: { label, name: i.name, kind: "text", autocomplete: "", required: false, options: [], value: [] } as unknown as FieldRef["info"],
    els: [i as unknown as HTMLElement],
    widget: "native",
    manual: "",
  });

  test("dom_query withholds secret, personal and unnamed values", () => {
    const doc = new FDocument();
    el(doc, { type: "password", name: "pw" }, "synthetic-a");
    el(doc, { type: "hidden", name: "token" }, "synthetic-b");
    el(doc, { type: "file", name: "resume" }, "synthetic-c");
    el(doc, { name: "login", autocomplete: "current-password" }, "synthetic-d");
    el(doc, { type: "email", name: "contact" }, "synthetic-e");
    el(doc, { name: "q7", "aria-label": "Do you require visa sponsorship?" }, "synthetic-f");
    el(doc, {}, "synthetic-g");
    el(doc, { type: "password", name: "pw2" });
    const choice = el(doc, { type: "radio", name: "q8" }, "synthetic-h");
    el(doc, { name: "team_size", "aria-label": "Team size" }, "12");

    const res = query(doc, {}, { fieldRefs: [refFor(choice, "Are you legally authorized to work?")] });
    expect(JSON.stringify(res)).not.toContain("synthetic");
    expect(res.nodes.slice(0, 7).every(n => n.value_withheld === true && n.has_value === true)).toBe(true);
    expect(res.nodes[7]).toMatchObject({ value_withheld: true, has_value: false });
    expect(res.nodes[8]?.value_withheld).toBe(true);
    expect(res.nodes[8]).not.toHaveProperty("has_value");
    expect(res.nodes[9]?.value).toBe("12");
  });

  test("a rich-text editor's text is not sent as a name", () => {
    class FEditor extends FElement {
      override get isContentEditable(): boolean { return true; }
    }
    const doc = new FDocument();
    const wrap = new FElement(doc, "section");
    const editor = new FEditor(doc, "div");
    editor.setAttribute("contenteditable", "true");
    const line = new FEditor(doc, "p");
    line.append("synthetic typed text");
    editor.append(line);
    wrap.append(editor);
    doc.body.append(wrap);
    const res = query(doc, { selector: {} });
    expect(res.nodes.map(n => n.tag)).toEqual(expect.arrayContaining(["section", "div", "p"]));
    expect(JSON.stringify(res)).not.toContain("synthetic");
  });

  test("dom_write refuses inputs that hold no typed text", () => {
    for (const type of ["password", "hidden", "file", "checkbox", "radio", "submit", "button"]) {
      const doc = new FDocument();
      const input = el(doc, { id: "x", type }, "before");
      const res = write(doc, "#x", "true");
      expect(res).toMatchObject({ written: false, readback_held: false, halt_reason: "fill_error" });
      expect(input.value).toBe("before");
      expect(query(doc).nodes[0]?.editable).toBe(false);
    }
  });

  test("a writer that throws is a failed write", () => {
    const doc = new FDocument();
    el(doc, { id: "x" });
    const res = write(doc, "#x", "new", {}, { writeElement: () => { throw new Error("InvalidStateError"); } });
    expect(res).toMatchObject({ written: false, readback_held: false, halt_reason: "fill_error" });
  });

  test("dom_write checks the value it wrote, not the draft that was there", () => {
    const doc = new FDocument();
    const input = el(doc, { id: "x", name: "x", "data-vani-draft": "1", "data-vani-draft-text": "old draft" }, "old draft");
    const ctx = { fieldRefs: [refFor(input, "Notes")] };

    // The page ignores the write: the field still holds the old draft, and still owns it.
    const ignored = write(doc, "#x", "new", {}, { ...ctx, writeElement: () => {} });
    expect(ignored).toMatchObject({ written: true, readback_held: false, halt_reason: "fill_error" });
    expect(input.getAttribute("data-vani-draft-text")).toBe("old draft");
    // Also when the person had edited it.
    expect(write(doc, "#x", "new", {}, { ...ctx, userEdited: { has: () => true }, writeElement: () => {} }).readback_held).toBe(false);

    input.setAttribute(DRAFT_VALUE_ATTR, JSON.stringify(["old draft"]));
    const ok = write(doc, "#x", "new", {}, ctx);
    expect(ok).toMatchObject({ written: true, readback_held: true });
    expect(ok.halt_reason).toBeUndefined();
    expect(ok.checks).toEqual([{ label: "x", held: true }]);

    const readback = (): JarvisReadbackResult => handleJarvisBridgeRequest(
      { op: "dom_readback", expected_origin: ORIGIN },
      { doc: doc as unknown as ParentNode, url: URL_OK, ...ctx },
    ) as JarvisReadbackResult;
    expect(readback().all_held).toBe(true);
    input.value = "old draft";
    expect(readback().all_held).toBe(false);
  });

  test("a scan cut short is not proof of one match", () => {
    const doc = new FDocument();
    const inputs = [1, 2, 3].map(n => el(doc, { class: "f", name: `f${n}` }));
    expect(write(doc, ".f", "new", { budget: { max_nodes: 1 } })).toMatchObject({ written: false, halt_reason: "fill_error" });
    // The same on an explicit shadow path, whose own scan is the only bound.
    const host = new FElement(doc, "x-host");
    const root = new FShadowRoot(doc, host, "open");
    (host as { shadowRoot: unknown }).shadowRoot = root;
    doc.body.append(host);
    for (const i of inputs) { i.remove(); root.append(i); }
    expect(write(doc, ".f", "new", { selector: { css_selector: ".f", shadow_path: ["x-host"] }, budget: { max_nodes: 2 } }))
      .toMatchObject({ written: false, halt_reason: "fill_error" });
    expect(inputs.every(i => i.value === "")).toBe(true);
  });

  test("a walk that did not reach every shadow root says truncated", () => {
    const doc = new FDocument();
    let parent: FElement = doc.body;
    for (let d = 0; d < 2; d++) {
      const host = new FElement(doc, "x-host");
      const root = new FShadowRoot(doc, host, "open");
      (host as { shadowRoot: unknown }).shadowRoot = root;
      parent.append(host);
      parent = root;
    }
    const target = new FInput(doc, "input");
    target.setAttribute("id", "deep");
    parent.append(target);
    const ask = (budget: object): JarvisDOMQueryResult => query(doc, { selector: { css_selector: "#deep" }, budget });
    expect(ask({ max_depth: 1 })).toMatchObject({ nodes: [], truncated: true });
    expect(ask({ max_nodes: 1 })).toMatchObject({ nodes: [], truncated: true });
    const full = ask({ max_depth: 2 });
    expect(full.nodes.length).toBe(1);
    expect(full.truncated).toBe(false);
  });

  test("a request aimed at another frame is refused", () => {
    const doc = new FDocument();
    const input = el(doc, { id: "x" });
    const aimed = (sel: object, frameId?: number): JarvisDOMWriteResult =>
      write(doc, "#x", "new", { selector: { css_selector: "#x", ...sel } }, frameId === undefined ? {} : { frameId });
    expect(aimed({ frame_id: 7 }, 0)).toMatchObject({ written: false, halt_reason: "frame_blocked" });
    expect(aimed({ frame_id: 0 })).toMatchObject({ written: false, halt_reason: "frame_blocked" });
    expect(aimed({ frame_id: 7, frame_origin: "https://ats.example.net" }, 7)).toMatchObject({ written: false, halt_reason: "origin_changed" });
    expect(input.value).toBe("");
    expect(query(doc, { selector: { css_selector: "#x", frame_id: 7 } }, { frameId: 0 })).toMatchObject({ nodes: [], halt_reason: "frame_blocked" });
    expect(aimed({ frame_id: 7, frame_origin: ORIGIN }, 7).written).toBe(true);
  });

  test("a readback that did not run is unverified, not held", () => {
    const doc = new FDocument();
    el(doc, { id: "x" });
    const res = write(doc, "#x", "new", { verify_readback: false }, { writeElement: () => {} });
    expect(res).toMatchObject({ written: true, unverified: true });
    expect(res).not.toHaveProperty("readback_held");
    const none = handleJarvisBridgeRequest(
      { op: "dom_readback", expected_origin: ORIGIN },
      { doc: doc as unknown as ParentNode, url: URL_OK, fieldRefs: [] },
    ) as JarvisReadbackResult;
    expect(none).toMatchObject({ all_held: false, unverified: true, checks: [] });
    expect(none.halt_reason).toBeUndefined();
  });

  const clear: FrameStepEvaluation = {
    frameId: 0, missedCount: 0, fileMissing: false, validationError: null, authGate: null,
    hasFinalSubmit: false, advanceCount: 1, advanceLabel: "Next", stepSignature: "s", hasFields: true,
  };
  const flowState = (url: string, ctx: object): JarvisFlowStateSnapshot => handleJarvisBridgeRequest(
    { op: "flow_state", expected_origin: ORIGIN },
    { doc: new FDocument() as unknown as ParentNode, url, frameEvaluations: [clear], ...ctx },
  ) as JarvisFlowStateSnapshot;

  test("flow_state halts when a frame did not answer, or when that is unknown", () => {
    expect(flowState(URL_OK, { failedFrames: [] }).halt_reason).toBeUndefined();
    expect(flowState(URL_OK, { failedFrames: [{ frameId: 7, error: "timeout" }] }).halt_reason).toBe("frame_blocked");
    expect(flowState(URL_OK, {}).halt_reason).toBe("frame_blocked");
  });

  test("another site's address and page text stay out of the refusal, and tokens out of every url", () => {
    const other = "https://sso.example.net/reset/secret-path?code=secret-code#secret-fragment";
    const doc = new FDocument() as unknown as ParentNode;
    const reqs = [
      { op: "dom_query", expected_origin: ORIGIN, selector: {} },
      { op: "dom_write", expected_origin: ORIGIN, selector: {}, value: "v" },
      { op: "dom_readback", expected_origin: ORIGIN },
      { op: "flow_state", expected_origin: ORIGIN },
    ] as const;
    for (const req of reqs) {
      const res = handleJarvisBridgeRequest(req, { doc, url: other, frameEvaluations: [{ ...clear, validationError: "secret-text" }], failedFrames: [] });
      expect(res).toMatchObject({ halt_reason: "origin_changed", origin: "https://sso.example.net", url: "" });
      expect(JSON.stringify(res)).not.toContain("secret");
    }
    expect(flowState(other, { failedFrames: [] }).frames).toEqual([]);
    expect(flowState(`${URL_OK}?code=secret#secret`, { failedFrames: [] }).url).toBe(URL_OK);
  });
});
