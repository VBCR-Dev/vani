import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { FakeDoc, FakeEl, FakeInput } from "./fakedom";
import {
  CREDENTIALS_KEY,
  CREDENTIALS_SESSION_KEY,
  createCredentialStore,
  normalizeOrigin,
} from "../src/credentials";
import type { LocalArea, SessionArea } from "../src/store";
import { detectLoginForm, fillLoginForm } from "../src/login";
import { collectScanRoots } from "../src/composeddom";
import { detectChallengeGate } from "../src/gates";
import { mountUi, signInPill } from "../src/pageui";
import { checkSender, checkToBackground, senderContext } from "../src/messages";
import { VaultDecryptionError, VaultLockedError, isEncryptedBankEnvelope } from "../src/vault";
import { mergeCapture, parseBank } from "../src/bank";
import { classify, untouchable } from "../src/classify";
import { emptyBank } from "../src/types";
import { buildAutofillRequest } from "../src/autofilljob";

// Fixtures are repeated words so that no scanner, and no reader, can take one for a real secret.
const words = (word: string): string => Array(3).fill(word).join("-");
const FAKE_PASS = words("banana");
const FAKE_PHRASE = words("melon");
const WRONG_PHRASE = words("kiwi");

function makeMemArea(opts?: { failRemove?: boolean }): { area: LocalArea & SessionArea; data: Record<string, unknown> } {
  const data: Record<string, unknown> = {};
  return {
    data,
    area: {
      async get(key: string | string[]) {
        const keys = Array.isArray(key) ? key : [key];
        return Object.fromEntries(keys.filter(k => k in data).map(k => [k, data[k]]));
      },
      async set(items: Record<string, unknown>) {
        Object.assign(data, items);
      },
      async remove(key: string | string[]) {
        if (opts?.failRemove) throw new Error("session remove failed");
        for (const k of Array.isArray(key) ? key : [key]) delete data[k];
      },
    },
  };
}

function makeTestDoc(url = "https://acme.myworkdayjobs.com/en-US/Careers/login"): FakeDoc & { location: URL; querySelector(s: string): FakeEl | null } {
  const doc = new FakeDoc() as FakeDoc & { location: URL; querySelector(s: string): FakeEl | null };
  doc.location = new URL(url);
  doc.querySelector = (s: string) => doc.body.querySelector(s);
  return doc;
}

function addEl(doc: FakeDoc, parent: FakeEl, tag: string, attrs: Record<string, string> = {}, text = ""): FakeEl {
  const el = new FakeEl(doc, tag, text);
  for (const [k, v] of Object.entries(attrs)) {
    el.setAttribute(k, v);
    if (k === "id") doc.ids.set(v, el);
  }
  parent.append(el);
  return el;
}

function addInput(doc: FakeDoc, parent: FakeEl, attrs: Record<string, string> = {}): FakeInput {
  const inp = new FakeInput(doc, () => {});
  for (const [k, v] of Object.entries(attrs)) {
    inp.setAttribute(k, v);
    if (k === "id") doc.ids.set(v, inp);
  }
  parent.append(inp);
  return inp;
}

class PillNode {
  attrs = new Map<string, string>();
  children: PillNode[] = [];
  listeners = new Map<string, Array<(e: unknown) => void>>();
  parent: PillNode | null = null;
  shadow: PillNode | null = null;
  own = "";
  disabled = false;
  constructor(public tagName: string) {}
  get isConnected(): boolean { let n: PillNode | null = this; while (n?.parent) n = n.parent; return n?.tagName === "#document-root"; }
  get textContent(): string { return this.own + this.children.map(c => c.textContent).join(""); }
  set textContent(v: string) { this.own = v; this.children = []; }
  get className(): string { return this.attrs.get("class") ?? ""; }
  set className(v: string) { this.attrs.set("class", v); }
  setAttribute(k: string, v: string): void { this.attrs.set(k, String(v)); }
  removeAttribute(k: string): void { this.attrs.delete(k); }
  hasAttribute(k: string): boolean { return this.attrs.has(k); }
  getAttribute(k: string): string | null { return this.attrs.get(k) ?? null; }
  append(...nodes: PillNode[]): void { for (const n of nodes) { n.parent = this; this.children.push(n); } }
  remove(): void { if (this.parent) this.parent.children = this.parent.children.filter(c => c !== this); this.parent = null; }
  attachShadow(): PillNode { this.shadow = new PillNode("#shadow-root"); this.shadow.parent = this; return this.shadow; }
  addEventListener(t: string, fn: (e: unknown) => void): void { this.listeners.set(t, [...(this.listeners.get(t) ?? []), fn]); }
  click(isTrusted = false): void { for (const fn of this.listeners.get("click") ?? []) fn({ isTrusted }); }
}

function makePillDoc(): Document {
  const root = new PillNode("#document-root");
  const docEl = new PillNode("html");
  root.append(docEl);
  return {
    documentElement: docEl,
    body: docEl,
    createElement: (tag: string) => new PillNode(tag),
    createElementNS: (_ns: string, tag: string) => new PillNode(tag),
    addEventListener: () => {},
    removeEventListener: () => {},
  } as unknown as Document;
}

describe("isolated encrypted sign-in credential store", () => {
  test("normalizeOrigin keys strictly by exact protocol, host, and port", () => {
    expect(normalizeOrigin("https://acme.myworkdayjobs.com")).toBe("https://acme.myworkdayjobs.com");
    expect(normalizeOrigin("https://acme.myworkdayjobs.com:8443")).toBe("https://acme.myworkdayjobs.com:8443");
    expect(normalizeOrigin("http://localhost:3000")).toBe("http://localhost:3000");
    expect(normalizeOrigin("https://acme.myworkdayjobs.com/en-US/Careers/login")).toBeNull();
    expect(normalizeOrigin("javascript:alert(1)")).toBeNull();
    expect(normalizeOrigin("https://user:pass@acme.myworkdayjobs.com")).toBeNull();
    expect(normalizeOrigin("not-a-url")).toBeNull();
  });

  test("encrypts credentials at rest with AES-256-GCM, caches key only in session, and enforces exact origin matching", async () => {
    const local = makeMemArea();
    const session = makeMemArea();
    const store = createCredentialStore({
      storageMode: async () => "browser",
      nativeCall: async () => ({ error: "no native" }),
      local: local.area,
      session: session.area,
      iterations: 1_000,
    });

    expect(await store.status()).toEqual({ mode: "browser", initialized: false, locked: true, migrationPending: false });
    expect(await store.checkOrigin("https://acme.myworkdayjobs.com")).toEqual({ state: "unconfigured" });

    await expect(store.unlock("short")).rejects.toThrow(/at least 8/);
    await store.unlock(FAKE_PHRASE);
    expect(await store.status()).toEqual({ mode: "browser", initialized: true, locked: false, migrationPending: false });

    await store.put("https://acme.myworkdayjobs.com", "applicant@example.test", FAKE_PASS);
    const summaries = await store.listSummaries();
    expect(summaries.length).toBe(1);
    expect(summaries[0]?.origin).toBe("https://acme.myworkdayjobs.com");
    expect(summaries[0]?.username).toBe("applicant@example.test");
    expect(JSON.stringify(summaries)).not.toContain(FAKE_PASS);
    expect(isEncryptedBankEnvelope(local.data[CREDENTIALS_KEY])).toBe(true);
    expect(JSON.stringify(local.data)).not.toContain(FAKE_PASS);
    expect(JSON.stringify(local.data)).not.toContain("applicant@example.test");
    expect(local.data["vaniBank"]).toBeUndefined();
    expect(session.data[CREDENTIALS_SESSION_KEY]).toBeDefined();

    // Exact origin match only
    expect(await store.checkOrigin("https://acme.myworkdayjobs.com")).toEqual({ state: "ready", username: "applicant@example.test" });
    expect(await store.get("https://acme.myworkdayjobs.com")).toMatchObject({
      origin: "https://acme.myworkdayjobs.com",
      username: "applicant@example.test",
      password: FAKE_PASS,
    });
    expect(await store.get("http://acme.myworkdayjobs.com")).toBeNull();
    expect(await store.get("https://acme.myworkdayjobs.com:8443")).toBeNull();
    expect(await store.get("https://other.myworkdayjobs.com")).toBeNull();

    // Lock clears session key and returns no credential material
    await store.lock();
    expect(await store.status()).toEqual({ mode: "browser", initialized: true, locked: true, migrationPending: false });
    expect(session.data[CREDENTIALS_SESSION_KEY]).toBeUndefined();
    expect(await store.checkOrigin("https://acme.myworkdayjobs.com")).toEqual({ state: "locked" });
    await expect(store.get("https://acme.myworkdayjobs.com")).rejects.toBeInstanceOf(VaultLockedError);
    await expect(store.put("https://acme.myworkdayjobs.com", "a@b.test", "pw")).rejects.toBeInstanceOf(VaultLockedError);

    // Wrong passphrase fails closed; right passphrase unlocks
    await expect(store.unlock(WRONG_PHRASE)).rejects.toBeInstanceOf(VaultDecryptionError);
    await store.unlock(FAKE_PHRASE);
    expect((await store.listSummaries()).length).toBe(1);

    // Delete and reset
    expect(await store.delete("https://acme.myworkdayjobs.com")).toEqual({ removed: true });
    expect(await store.listSummaries()).toEqual([]);
    await store.reset();
    expect(await store.status()).toEqual({ mode: "browser", initialized: false, locked: true, migrationPending: false });
    expect(local.data[CREDENTIALS_KEY]).toBeUndefined();
  });

  test("fail-closed revocation prevents a stale session record from unlocking after a failed session remove", async () => {
    const local = makeMemArea();
    const session = makeMemArea({ failRemove: true });
    const store1 = createCredentialStore({
      storageMode: async () => "browser",
      nativeCall: async () => ({ error: "no native" }),
      local: local.area,
      session: session.area,
      iterations: 1_000,
    });
    await store1.unlock(FAKE_PHRASE);
    await store1.put("https://acme.myworkdayjobs.com", "applicant@example.test", FAKE_PASS);

    await expect(store1.lock()).rejects.toThrow(/Could not clear credential session key/);
    expect(await store1.checkOrigin("https://acme.myworkdayjobs.com")).toEqual({ state: "locked" });

    // Even a fresh service worker instance seeing the stale session key must stay locked
    const store2 = createCredentialStore({
      storageMode: async () => "browser",
      nativeCall: async () => ({ error: "no native" }),
      local: local.area,
      session: session.area,
      iterations: 1_000,
    });
    expect(await store2.checkOrigin("https://acme.myworkdayjobs.com")).toEqual({ state: "locked" });
  });
});

describe("login form detector and dedicated sign-in writer", () => {
  test("detects 2-field Workday /login form and fills both inputs without submitting", () => {
    const doc = makeTestDoc("https://acme.myworkdayjobs.com/en-US/Careers/login");
    addEl(doc, doc.body, "h1", {}, "Sign In");
    const form = addEl(doc, doc.body, "form", { id: "wd-login" });
    addEl(doc, form, "label", { for: "email" }, "Email Address");
    const email = addInput(doc, form, { id: "email", type: "email", autocomplete: "username", "data-automation-id": "email" });
    addEl(doc, form, "label", { for: "pw" }, "Password");
    const pw = addInput(doc, form, { id: "pw", type: "password", autocomplete: "current-password", "data-automation-id": "password" });
    const submitBtn = addEl(doc, form, "button", { type: "submit", id: "submit-btn" }, "Sign In");

    let submitted = 0;
    form.on("submit", () => { submitted++; });
    submitBtn.on("click", () => { submitted++; });

    const match = detectLoginForm(doc as unknown as Document, "https://acme.myworkdayjobs.com/en-US/Careers/login");
    expect(match).not.toBeNull();
    expect(match!.fieldCount).toBe(2);
    expect(match!.emailInput).toBe(email as unknown as HTMLInputElement);
    expect(match!.passwordInput).toBe(pw as unknown as HTMLInputElement);

    const events: string[] = [];
    email.on("input", () => events.push("email:input"));
    email.on("change", () => events.push("email:change"));
    pw.on("input", () => events.push("pw:input"));
    pw.on("change", () => events.push("pw:change"));

    const res = fillLoginForm(match!, { username: "applicant@example.test", password: FAKE_PASS });
    expect(res).toEqual({ filledEmail: true, filledPassword: true, filledCount: 2 });
    expect(email.value).toBe("applicant@example.test");
    expect(pw.value).toBe(FAKE_PASS);
    expect(events).toEqual(["email:input", "email:change", "pw:input", "pw:change"]);
    expect(submitted).toBe(0);
  });

  test("falls back to setTextAsTyped when a controlled input reverts on first write", () => {
    const doc = makeTestDoc("https://acme.myworkdayjobs.com/en-US/Careers/login");
    const form = addEl(doc, doc.body, "form");
    const email = addInput(doc, form, { id: "email", type: "email", autocomplete: "username" });
    const pw = addInput(doc, form, { id: "pw", type: "password", autocomplete: "current-password" });

    // Simulate a React/Vue input that ignores non-insertText input events
    const inputTypes: Array<string | undefined> = [];
    pw.on("input", e => {
      inputTypes.push(e.inputType);
      if (e.inputType !== "insertText") pw.value = "";
    });

    const match = detectLoginForm(doc as unknown as Document, "https://acme.myworkdayjobs.com/en-US/Careers/login");
    expect(match).not.toBeNull();
    const res = fillLoginForm(match!, { username: "applicant@example.test", password: FAKE_PASS });
    expect(res).toEqual({ filledEmail: true, filledPassword: true, filledCount: 2 });
    expect(email.value).toBe("applicant@example.test");
    expect(pw.value).toBe(FAKE_PASS);
    expect(inputTypes).toEqual([undefined, "insertText"]);
  });

  test("detects 1-field email-first and 1-field password-only login forms", () => {
    const doc1 = makeTestDoc("https://portal.example.com/login");
    const f1 = addEl(doc1, doc1.body, "form");
    addEl(doc1, f1, "h2", {}, "Sign in to your account");
    const u = addInput(doc1, f1, { id: "u", type: "email", autocomplete: "username" });
    const m1 = detectLoginForm(doc1 as unknown as Document, "https://portal.example.com/login");
    expect(m1?.fieldCount).toBe(1);
    expect(m1?.emailInput).toBe(u as unknown as HTMLInputElement);
    expect(m1?.passwordInput).toBeNull();

    const doc2 = makeTestDoc("https://portal.example.com/login");
    const f2 = addEl(doc2, doc2.body, "form");
    addEl(doc2, f2, "h2", {}, "Enter password");
    const p = addInput(doc2, f2, { id: "p", type: "password", autocomplete: "current-password" });
    const m2 = detectLoginForm(doc2 as unknown as Document, "https://portal.example.com/login");
    expect(m2?.fieldCount).toBe(1);
    expect(m2?.emailInput).toBeNull();
    expect(m2?.passwordInput).toBe(p as unknown as HTMLInputElement);
  });

  test("excludes new-password, registration, OTP, CAPTCHA, and job search forms", () => {
    const newPw = makeTestDoc();
    const f1 = addEl(newPw, newPw.body, "form");
    addInput(newPw, f1, { type: "email" });
    addInput(newPw, f1, { type: "password", autocomplete: "new-password" });
    expect(detectLoginForm(newPw as unknown as Document)).toBeNull();

    const reg = makeTestDoc();
    const f2 = addEl(reg, reg.body, "form");
    addEl(reg, f2, "h1", {}, "Create Account");
    addInput(reg, f2, { type: "email" });
    addInput(reg, f2, { type: "password" });
    addInput(reg, f2, { type: "password", name: "confirm_password" });
    expect(detectLoginForm(reg as unknown as Document)).toBeNull();

    const otp = makeTestDoc();
    const f3 = addEl(otp, otp.body, "form");
    addEl(otp, f3, "h1", {}, "Two-Factor Verification");
    addInput(otp, f3, { type: "text", autocomplete: "one-time-code", name: "otp" });
    expect(detectLoginForm(otp as unknown as Document)).toBeNull();

    const captcha = makeTestDoc();
    const f4 = addEl(captcha, captcha.body, "form");
    addInput(captcha, f4, { type: "email" });
    addInput(captcha, f4, { type: "password" });
    addEl(captcha, f4, "div", { class: "g-recaptcha", "data-sitekey": "abc" });
    expect(detectLoginForm(captcha as unknown as Document)).toBeNull();

    const search = makeTestDoc("https://acme.myworkdayjobs.com/en-US/Careers");
    const f5 = addEl(search, search.body, "form");
    addInput(search, f5, { type: "search", name: "q", placeholder: "Search jobs" });
    expect(detectLoginForm(search as unknown as Document, "https://acme.myworkdayjobs.com/en-US/Careers")).toBeNull();
  });

  test("detects form-less SPA sign-in modal alongside unrelated <form> elements", () => {
    const doc = makeTestDoc("https://acme.myworkdayjobs.com/en-US/Careers");
    // Unrelated header search form
    const searchForm = addEl(doc, doc.body, "form", { id: "header-search" });
    addInput(doc, searchForm, { type: "search", name: "q", placeholder: "Search jobs" });
    addEl(doc, searchForm, "button", { type: "submit" }, "Search");

    // Form-less SPA modal
    const modal = addEl(doc, doc.body, "div", { id: "signin-modal", role: "dialog", "aria-modal": "true" });
    addEl(doc, modal, "h2", {}, "Sign In");
    const emailWrap = addEl(doc, modal, "div", { class: "field" });
    const email = addInput(doc, emailWrap, { id: "spa-email", type: "email", autocomplete: "username" });
    const pwWrap = addEl(doc, modal, "div", { class: "field" });
    const pw = addInput(doc, pwWrap, { id: "spa-pw", type: "password", autocomplete: "current-password" });
    addEl(doc, modal, "button", { type: "button" }, "Sign In");

    // Unrelated footer newsletter form
    const footerForm = addEl(doc, doc.body, "form", { id: "newsletter" });
    addInput(doc, footerForm, { type: "email", name: "newsletter_email" });

    const match = detectLoginForm(doc as unknown as Document, "https://acme.myworkdayjobs.com/en-US/Careers");
    expect(match).not.toBeNull();
    expect(match!.fieldCount).toBe(2);
    expect(match!.emailInput).toBe(email as unknown as HTMLInputElement);
    expect(match!.passwordInput).toBe(pw as unknown as HTMLInputElement);

    const res = fillLoginForm(match!, { username: "applicant@example.test", password: FAKE_PASS });
    expect(res).toEqual({ filledEmail: true, filledPassword: true, filledCount: 2 });
    expect(email.value).toBe("applicant@example.test");
    expect(pw.value).toBe(FAKE_PASS);
  });

  /** A form-less field in its own wrapper; a password gets a show/hide toggle there, as SPA forms do. */
  function addField(doc: FakeDoc, parent: FakeEl, type: string, label: string): FakeInput {
    const wrap = addEl(doc, parent, "div", { class: "field" });
    const inp = addInput(doc, wrap, { type, "aria-label": label });
    if (type === "password") addEl(doc, wrap, "button", { type: "button", "aria-label": "Show password" }, "Show");
    return inp;
  }

  test("keeps a form-less sign-in's email and password together when the password has a show toggle", () => {
    for (const heading of ["Sign In", ""]) {
      const doc = makeTestDoc("https://acme.myworkdayjobs.com/login");
      const card = addEl(doc, doc.body, "div");
      if (heading) addEl(doc, card, "h1", {}, heading);
      const email = addField(doc, card, "email", "Email Address");
      const pw = addField(doc, card, "password", "Password");
      addEl(doc, card, "button", { type: "button" }, heading ? "Sign In" : "Anmelden");
      const match = detectLoginForm(doc as unknown as Document, "https://acme.myworkdayjobs.com/login");
      expect(match?.fieldCount).toBe(2);
      expect(match?.emailInput).toBe(email as unknown as HTMLInputElement);
      expect(match?.passwordInput).toBe(pw as unknown as HTMLInputElement);
    }

    // The submit button shares the password's row.
    const row = makeTestDoc("https://acme.myworkdayjobs.com/login");
    const card = addEl(row, row.body, "div");
    addEl(row, card, "h1", {}, "Sign In");
    addField(row, card, "email", "Email Address");
    const last = addEl(row, card, "div");
    addInput(row, last, { type: "password", "aria-label": "Password" });
    addEl(row, last, "button", {}, "Sign In");
    expect(detectLoginForm(row as unknown as Document, "https://acme.myworkdayjobs.com/login")?.fieldCount).toBe(2);
  });

  test("never takes a form-less Create Account page with show toggles for a sign-in", () => {
    const doc = makeTestDoc("https://acme.myworkdayjobs.com/login");
    const card = addEl(doc, doc.body, "div");
    addEl(doc, card, "h1", {}, "Create Account");
    addField(doc, card, "email", "Email Address");
    addField(doc, card, "password", "Password");
    addField(doc, card, "password", "Password again");
    addEl(doc, card, "button", {}, "Create Account");
    expect(detectLoginForm(doc as unknown as Document, "https://acme.myworkdayjobs.com/login")).toBeNull();

    // No heading and no wording to go by, and each password under a heading of its own.
    const bare = makeTestDoc("https://acme.myworkdayjobs.com/login");
    const outer = addEl(bare, bare.body, "div");
    addField(bare, outer, "email", "Email Address");
    for (const label of ["Password", "Password again"]) {
      const group = addEl(bare, outer, "div");
      addEl(bare, group, "h3", {}, label);
      addField(bare, group, "password", label);
    }
    addEl(bare, outer, "button", {}, "Continue");
    expect(detectLoginForm(bare as unknown as Document, "https://acme.myworkdayjobs.com/login")).toBeNull();
  });

  test("a sign-in section is still found beside an unrelated form-less search box", () => {
    const doc = makeTestDoc("https://acme.myworkdayjobs.com/careers");
    const main = addEl(doc, doc.body, "div");
    addEl(doc, main, "h1", {}, "Careers");
    addInput(doc, main, { type: "text", "aria-label": "Search jobs" });
    const section = addEl(doc, main, "div");
    addEl(doc, section, "h2", {}, "Sign In");
    addField(doc, section, "email", "Email Address");
    addField(doc, section, "password", "Password");
    expect(detectLoginForm(doc as unknown as Document, "https://acme.myworkdayjobs.com/careers")?.fieldCount).toBe(2);
  });

  test("label lookups do not walk the document again for each input", () => {
    const doc = makeTestDoc("https://acme.example/apply");
    for (let i = 0; i < 100; i++) {
      const group = addEl(doc, doc.body, "div");
      addEl(doc, group, "h3", {}, `Question ${i}`);
      addInput(doc, group, { type: "text", id: `q${i}`, "aria-labelledby": `missing-${i} gone-${i}` });
    }
    const roots = collectScanRoots(doc as unknown as Document);
    let walks = 0;
    const qsa = doc.querySelectorAll.bind(doc);
    doc.querySelectorAll = (sel: string) => { walks++; return qsa(sel); };
    expect(detectLoginForm(doc as unknown as Document, "https://acme.example/apply", { roots, challengeGate: null })).toBeNull();
    expect(walks).toBeLessThan(5);
  });

  test("detects sign-in widgets inside open and closed shadow roots and resolves labels across shadow boundaries", () => {
    const makeShadow = (doc: FakeDoc, host: FakeEl, mode: "open" | "closed") => {
      const sr = new FakeEl(doc, "#shadow-root") as FakeEl & { nodeType: number; host: FakeEl; mode: "open" | "closed" };
      sr.nodeType = 11;
      sr.host = host;
      sr.mode = mode;
      const origAppend = sr.append.bind(sr);
      sr.append = (child: FakeEl) => {
        origAppend(child);
        const patch = (n: FakeEl, top: boolean): void => {
          n.getRootNode = () => sr as unknown as FakeDoc;
          if (top) n.parent = null;
          for (const c of n.children) patch(c, false);
        };
        patch(child, true);
        return child;
      };
      if (mode === "open") (host as unknown as { shadowRoot: FakeEl }).shadowRoot = sr;
      return sr;
    };

    // 1. Open shadow DOM sign-in widget
    const openDoc = makeTestDoc("https://acme.myworkdayjobs.com/login");
    const openHost = addEl(openDoc, openDoc.body, "div", { id: "open-signin-host" });
    const openSr = makeShadow(openDoc, openHost, "open");
    const openHeading = new FakeEl(openDoc, "h2", "Sign In");
    const openEmail = new FakeInput(openDoc, () => {});
    openEmail.setAttribute("id", "open-email");
    openEmail.setAttribute("type", "email");
    const openPw = new FakeInput(openDoc, () => {});
    openPw.setAttribute("id", "open-pw");
    openPw.setAttribute("type", "password");
    openSr.append(openHeading);
    openSr.append(openEmail);
    openSr.append(openPw);

    const openMatch = detectLoginForm(openDoc as unknown as Document, "https://acme.myworkdayjobs.com/login");
    expect(openMatch).not.toBeNull();
    expect(openMatch!.fieldCount).toBe(2);
    expect(openMatch!.emailInput).toBe(openEmail as unknown as HTMLInputElement);
    expect(openMatch!.passwordInput).toBe(openPw as unknown as HTMLInputElement);

    // 2. Closed shadow DOM sign-in widget with cross-shadow aria-labelledby + label[for]
    const g = globalThis as Record<string, unknown>;
    const savedChrome = g.chrome;
    try {
      const closedDoc = makeTestDoc("https://acme.myworkdayjobs.com/login");
      const extLabel = addEl(closedDoc, closedDoc.body, "span", { id: "ext-user-lbl" }, "Username");
      expect(extLabel.textContent).toBe("Username");
      const closedHost = addEl(closedDoc, closedDoc.body, "div", { id: "closed-signin-host" });
      const closedSr = makeShadow(closedDoc, closedHost, "closed");
      const h2 = new FakeEl(closedDoc, "h2", "Sign In");
      const userInp = new FakeInput(closedDoc, () => {});
      userInp.setAttribute("id", "closed-user");
      userInp.setAttribute("type", "text");
      userInp.setAttribute("aria-labelledby", "ext-user-lbl");
      closedSr.append(h2);
      closedSr.append(userInp);

      const closedMap = new WeakMap<Element, ShadowRoot>([
        [closedHost as unknown as Element, closedSr as unknown as ShadowRoot],
      ]);
      g.chrome = { dom: { openOrClosedShadowRoot: (el: Element) => closedMap.get(el) ?? null } };

      const closedMatch = detectLoginForm(closedDoc as unknown as Document, "https://acme.myworkdayjobs.com/login");
      expect(closedMatch).not.toBeNull();
      expect(closedMatch!.fieldCount).toBe(1);
      expect(closedMatch!.emailInput).toBe(userInp as unknown as HTMLInputElement);
      expect(closedMatch!.passwordInput).toBeNull();
    } finally {
      g.chrome = savedChrome;
    }
  });

  test("detects sign-in forms in verified same-origin iframes and rejects cross-origin and sandboxed opaque iframes", () => {
    // Verified same-origin iframe
    const topDoc = makeTestDoc("https://acme.myworkdayjobs.com/en-US/Careers");
    const sameDoc = makeTestDoc("https://acme.myworkdayjobs.com/en-US/Careers/embed-login");
    const sameForm = addEl(sameDoc, sameDoc.body, "form", { id: "iframe-login" });
    const sameEmail = addInput(sameDoc, sameForm, { id: "if-email", type: "email", autocomplete: "username" });
    const samePw = addInput(sameDoc, sameForm, { id: "if-pw", type: "password", autocomplete: "current-password" });
    const sameFrame = addEl(topDoc, topDoc.body, "iframe", { id: "same-origin-frame" }) as FakeEl & { contentDocument: FakeDoc };
    sameFrame.contentDocument = sameDoc;

    const match = detectLoginForm(topDoc as unknown as Document, "https://acme.myworkdayjobs.com/en-US/Careers");
    expect(match).not.toBeNull();
    expect(match!.fieldCount).toBe(2);
    expect(match!.emailInput).toBe(sameEmail as unknown as HTMLInputElement);
    expect(match!.passwordInput).toBe(samePw as unknown as HTMLInputElement);

    // Cross-origin iframe must be rejected
    const crossTop = makeTestDoc("https://acme.myworkdayjobs.com/en-US/Careers");
    const crossDoc = makeTestDoc("https://sso.other-origin.example/login");
    const crossForm = addEl(crossDoc, crossDoc.body, "form");
    addInput(crossDoc, crossForm, { type: "email" });
    addInput(crossDoc, crossForm, { type: "password" });
    const crossFrame = addEl(crossTop, crossTop.body, "iframe", { id: "cross-frame" }) as FakeEl & { contentDocument: FakeDoc };
    crossFrame.contentDocument = crossDoc;
    expect(detectLoginForm(crossTop as unknown as Document, "https://acme.myworkdayjobs.com/en-US/Careers")).toBeNull();

    // Sandboxed iframe without allow-same-origin must be rejected
    const sbTop = makeTestDoc("https://acme.myworkdayjobs.com/en-US/Careers");
    const sbDoc = makeTestDoc("https://acme.myworkdayjobs.com/en-US/Careers/sandboxed");
    const sbForm = addEl(sbDoc, sbDoc.body, "form");
    addInput(sbDoc, sbForm, { type: "email" });
    addInput(sbDoc, sbForm, { type: "password" });
    const sbFrame = addEl(sbTop, sbTop.body, "iframe", { sandbox: "allow-scripts" }) as FakeEl & { contentDocument: FakeDoc };
    sbFrame.contentDocument = sbDoc;
    expect(detectLoginForm(sbTop as unknown as Document, "https://acme.myworkdayjobs.com/en-US/Careers")).toBeNull();

    // Opaque "null" origin iframe must be rejected
    const opTop = makeTestDoc("https://acme.myworkdayjobs.com/en-US/Careers");
    const opDoc = new FakeDoc() as FakeDoc & { location: { origin: string; href: string }; querySelector(s: string): FakeEl | null };
    opDoc.location = { origin: "null", href: "about:blank" };
    opDoc.querySelector = (s: string) => opDoc.body.querySelector(s);
    const opForm = addEl(opDoc, opDoc.body, "form");
    addInput(opDoc, opForm, { type: "email" });
    addInput(opDoc, opForm, { type: "password" });
    const opFrame = addEl(opTop, opTop.body, "iframe", { id: "opaque-frame" }) as FakeEl & { contentDocument: FakeDoc };
    opFrame.contentDocument = opDoc;
    expect(detectLoginForm(opTop as unknown as Document, "https://acme.myworkdayjobs.com/en-US/Careers")).toBeNull();
  });

  test("allows passive invisible reCAPTCHA badges while blocking active sibling CAPTCHA widgets outside <form>", () => {
    // Passive reCAPTCHA badge must NOT suppress sign-in detection
    const passiveDoc = makeTestDoc("https://acme.myworkdayjobs.com/login");
    const pf = addEl(passiveDoc, passiveDoc.body, "form");
    const pEmail = addInput(passiveDoc, pf, { type: "email", autocomplete: "username" });
    const pPw = addInput(passiveDoc, pf, { type: "password", autocomplete: "current-password" });
    const badge = addEl(passiveDoc, passiveDoc.body, "div", { class: "grecaptcha-badge" });
    addEl(passiveDoc, badge, "div", { class: "g-recaptcha", "data-size": "invisible" });
    addEl(passiveDoc, badge, "iframe", { src: "https://www.google.com/recaptcha/api2/anchor?k=abc&size=invisible", title: "reCAPTCHA" });

    const passiveRoots = collectScanRoots(passiveDoc as unknown as Document);
    const passiveGate = detectChallengeGate(passiveDoc as unknown as Document, { roots: passiveRoots });
    expect(passiveGate).toBeNull();
    const passiveMatch = detectLoginForm(passiveDoc as unknown as Document, "https://acme.myworkdayjobs.com/login", {
      roots: passiveRoots,
      challengeGate: passiveGate,
    });
    expect(passiveMatch).not.toBeNull();
    expect(passiveMatch!.emailInput).toBe(pEmail as unknown as HTMLInputElement);
    expect(passiveMatch!.passwordInput).toBe(pPw as unknown as HTMLInputElement);

    // Active sibling CAPTCHA widget outside <form> MUST block sign-in detection
    const siblingDoc = makeTestDoc("https://acme.myworkdayjobs.com/login");
    const sf = addEl(siblingDoc, siblingDoc.body, "form");
    addInput(siblingDoc, sf, { type: "email", autocomplete: "username" });
    addInput(siblingDoc, sf, { type: "password", autocomplete: "current-password" });
    addEl(siblingDoc, siblingDoc.body, "div", { class: "g-recaptcha", "data-sitekey": "synthetic-key" });

    const siblingRoots = collectScanRoots(siblingDoc as unknown as Document);
    const siblingGate = detectChallengeGate(siblingDoc as unknown as Document, { roots: siblingRoots });
    expect(siblingGate?.kind).toBe("captcha");
    expect(siblingGate?.provider).toBe("recaptcha");
    expect(detectLoginForm(siblingDoc as unknown as Document, "https://acme.myworkdayjobs.com/login", {
      roots: siblingRoots,
      challengeGate: siblingGate,
    })).toBeNull();
    // Standalone detectLoginForm without pre-computed ctx also blocks sibling CAPTCHA.
    expect(detectLoginForm(siblingDoc as unknown as Document, "https://acme.myworkdayjobs.com/login")).toBeNull();
  });

  test("sanitized HTML fixtures validate form-less SPA modal and sibling CAPTCHA detection accuracy", () => {
    const parseFixture = (filename: string, url: string): FakeDoc & { location: URL; querySelector(s: string): FakeEl | null } => {
      const html = readFileSync(join(import.meta.dir, "fixtures", filename), "utf8");
      const doc = makeTestDoc(url);
      const bodyMatch = /<body[^>]*>([\s\S]*?)<\/body>/i.exec(html);
      const content = bodyMatch ? bodyMatch[1]! : html;
      const stack: FakeEl[] = [doc.body];
      const voidTags = new Set(["input", "br", "hr", "img", "meta", "link"]);
      const tokenRe = /<!--[\s\S]*?-->|<\/([a-z0-9-]+)\s*>|<([a-z0-9-]+)((?:\s+[^<>]*?)?)\s*(\/?)>|([^<]+)/gi;
      let m: RegExpExecArray | null;
      while ((m = tokenRe.exec(content)) !== null) {
        if (m[1]) {
          if (stack.length > 1) stack.pop();
        } else if (m[2]) {
          const tag = m[2].toLowerCase();
          const attrs: Record<string, string> = {};
          const attrStr = m[3] ?? "";
          const attrRe = /([a-z0-9_-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/gi;
          let am: RegExpExecArray | null;
          while ((am = attrRe.exec(attrStr)) !== null) {
            attrs[am[1]!.toLowerCase()] = am[2] ?? am[3] ?? am[4] ?? "";
          }
          const parent = stack[stack.length - 1]!;
          const node = tag === "input" ? addInput(doc, parent, attrs) : addEl(doc, parent, tag, attrs);
          if (!m[4] && !voidTags.has(tag)) stack.push(node);
        } else if (m[5]) {
          const txt = m[5].replace(/\s+/g, " ");
          if (txt.trim()) stack[stack.length - 1]!.text += txt;
        }
      }
      return doc;
    };

    // 1. Form-less SPA modal alongside unrelated forms + passive reCAPTCHA badge -> matched
    const spaDoc = parseFixture("signin-spa-modal-2026-12.html", "https://apply.northstar-jobs.example/careers");
    const spaRoots = collectScanRoots(spaDoc as unknown as Document);
    const spaGate = detectChallengeGate(spaDoc as unknown as Document, { roots: spaRoots });
    expect(spaGate).toBeNull();
    const spaMatch = detectLoginForm(spaDoc as unknown as Document, "https://apply.northstar-jobs.example/careers", {
      roots: spaRoots,
      challengeGate: spaGate,
    });
    expect(spaMatch).not.toBeNull();
    expect(spaMatch!.fieldCount).toBe(2);
    expect(spaMatch!.emailInput?.getAttribute("id")).toBe("spa-email");
    expect(spaMatch!.passwordInput?.getAttribute("id")).toBe("spa-password");

    // 2. Sibling active CAPTCHA widget outside <form> -> blocked by challenge gate
    const sibDoc = parseFixture("signin-sibling-captcha-2026-12.html", "https://apply.northstar-jobs.example/login");
    const sibRoots = collectScanRoots(sibDoc as unknown as Document);
    const sibGate = detectChallengeGate(sibDoc as unknown as Document, { roots: sibRoots });
    expect(sibGate?.kind).toBe("captcha");
    expect(sibGate?.provider).toBe("recaptcha");
    expect(detectLoginForm(sibDoc as unknown as Document, "https://apply.northstar-jobs.example/login", {
      roots: sibRoots,
      challengeGate: sibGate,
    })).toBeNull();

    // 3. Baseline fixtures remain matched
    const portalDoc = parseFixture("signin-portal-2026-12.html", "https://apply.northstar-jobs.example/login");
    expect(detectLoginForm(portalDoc as unknown as Document, "https://apply.northstar-jobs.example/login")?.fieldCount).toBe(2);
    const acmeDoc = parseFixture("gate-signin-acme-2026-12.html", "https://wd5.myworkdayjobs.com/login");
    expect(detectLoginForm(acmeDoc as unknown as Document, "https://wd5.myworkdayjobs.com/login")?.fieldCount).toBe(2);
  });
});

describe("sign-in pill UI and sender-origin verification", () => {
  test("signInPill renders inside closed shadow root, hides passwords, and requires trusted clicks", () => {
    const doc = makePillDoc();
    const ui = mountUi(doc);
    let clicks = 0;
    const pill = signInPill(doc, {
      state: { kind: "ready", username: "applicant@example.test" },
      onAction: () => { clicks++; },
      onClose: () => {},
    });
    ui.dock.append(pill.el);

    expect(pill.el.textContent).toContain("applicant@example.test");
    // Untrusted synthetic click from page script is ignored
    (pill.action as unknown as PillNode).click(false);
    expect(clicks).toBe(0);
    // Trusted user click runs action
    (pill.action as unknown as PillNode).click(true);
    expect(clicks).toBe(1);

    pill.setState({ kind: "locked" });
    expect(pill.el.textContent).toContain("Sign-in locked");
    ui.destroy();
  });

  test("sender policy enforces browser-verified origin, blocks subframes, and blocks page access to popup store controls", () => {
    const extBase = "chrome-extension://vani-test/";
    const pageA = senderContext({ tab: { id: 1 }, frameId: 0, url: "https://a.myworkdayjobs.com/login" }, extBase);
    const subA = senderContext({ tab: { id: 1, url: "https://a.myworkdayjobs.com/login" }, frameId: 2, url: "https://a.myworkdayjobs.com/embed" }, extBase);
    const popup = senderContext({ url: extBase + "popup.html" }, extBase);

    expect(pageA.origin).toBe("https://a.myworkdayjobs.com");
    expect(checkSender({ type: "credCheck" }, pageA)).toBeNull();
    expect(checkSender({ type: "credGet" }, pageA)).toBeNull();
    // Subframes are refused on credCheck and credGet
    expect(checkSender({ type: "credCheck" }, subA)).not.toBeNull();
    expect(checkSender({ type: "credGet" }, subA)).not.toBeNull();
    // Page cannot spoof origin, url, or tabId on credGet/credCheck
    expect(checkSender({ type: "credGet", origin: "https://b.myworkdayjobs.com" } as never, pageA)).not.toBeNull();
    expect(checkSender({ type: "credGet", url: "https://b.myworkdayjobs.com" } as never, pageA)).not.toBeNull();
    expect(checkSender({ type: "credGet", tabId: 2 } as never, pageA)).not.toBeNull();
    // Page cannot call popup-only credential store operations
    expect(checkSender({ type: "credStatus" }, pageA)).not.toBeNull();
    expect(checkSender({ type: "credReset" }, pageA)).not.toBeNull();
    // Popup can call store operations, not top-frame-only credCheck
    expect(checkSender({ type: "credStatus" }, popup)).toBeNull();
    expect(checkSender({ type: "credCheck" }, popup)).not.toBeNull();
    expect(checkToBackground({ type: "credPut", origin: "https://a.example", username: "u", password: "" })).toHaveProperty("error");
  });
});

describe("privacy and zero-leak guardrails", () => {
  test("passwords remain secret/untouchable across classify, mergeCapture, parseBank, and AI Review", () => {
    expect(classify({ kind: "password", label: "Password", name: "password", autocomplete: "current-password" })).toBe("secret");
    expect(untouchable("password")).toBe(true);

    const b = emptyBank();
    const cap = mergeCapture(b, [
      { label: "Password", name: "password", kind: "password", autocomplete: "current-password", value: [FAKE_PASS], options: [] },
    ], "acme.myworkdayjobs.com");
    expect(cap.skippedSecret).toBe(1);
    expect(Object.keys(cap.bank.answers)).toEqual([]);
    expect(JSON.stringify(cap.bank)).not.toContain(FAKE_PASS);

    const parsed = parseBank(JSON.stringify({
      version: 1,
      answers: {
        pw: { key: "pw", labels: ["Password"], kind: "password", value: [FAKE_PASS], sensitivity: "secret", signatures: [], uses: 1, fills: 0, updatedAt: "", review: false },
      },
      settings: { captureSelfId: false, disabledHosts: [] },
    }));
    expect(parsed.droppedSecret).toBe(1);
    expect(JSON.stringify(parsed.bank)).not.toContain(FAKE_PASS);

    const reviewReq = buildAutofillRequest(
      [
        {
          info: { label: "Password", name: "password", kind: "password", autocomplete: "current-password", value: [FAKE_PASS], options: [] },
          current: FAKE_PASS,
        },
      ],
      {
        bank: emptyBank(),
        job: { company: "Acme", title: "Engineer", description: "Role" },
        host: "acme.myworkdayjobs.com",
      },
    );
    expect(JSON.stringify(reviewReq)).not.toContain(FAKE_PASS);
  });
});
