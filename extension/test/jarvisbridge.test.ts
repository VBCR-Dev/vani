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
      },
    ) as JarvisFlowStateSnapshot;
    expect(mfaSnap.halt_reason).toBe("mfa_or_captcha");
  });
});
