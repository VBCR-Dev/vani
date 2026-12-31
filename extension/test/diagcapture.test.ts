import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  DIAG_CHUNK_BYTES,
  MAX_DIAG_INVENTORY_ROWS,
  MAX_DIAG_PAYLOAD_BYTES,
  MAX_DOM_DEPTH,
  buildFieldInventory,
  captureGapsNote,
  chunkDiagnosticPayload,
  htmlSecrets,
  prestripDocument,
} from "../src/diagcapture";
import { classify } from "../src/classify";
import { redactSecrets } from "../src/privacy";
import type { FieldInfo } from "../src/types";

interface MockAttr { name: string; value: string }

class MockNode {
  nodeType: number;
  parentNode: MockNode | null = null;
  childNodes: MockNode[] = [];
  private _text = "";
  constructor(nodeType: number, text = "") {
    this.nodeType = nodeType;
    this._text = text;
  }
  get textContent(): string {
    if (this.nodeType === 3 || this.nodeType === 8) return this._text;
    return this.childNodes.map(c => c.textContent).join("");
  }
  set textContent(v: string) {
    if (this.nodeType === 3 || this.nodeType === 8) {
      this._text = v;
    } else {
      this.childNodes = v ? [new MockNode(3, v)] : [];
      for (const c of this.childNodes) c.parentNode = this;
    }
  }
  appendChild(c: MockNode): MockNode {
    c.parentNode = this;
    this.childNodes.push(c);
    return c;
  }
  removeChild(c: MockNode): MockNode {
    const idx = this.childNodes.indexOf(c);
    if (idx >= 0) this.childNodes.splice(idx, 1);
    c.parentNode = null;
    return c;
  }
  remove(): void {
    this.parentNode?.removeChild(this);
  }
  cloneNode(deep = false): MockNode {
    const copy = new MockNode(this.nodeType, this._text);
    if (deep) for (const c of this.childNodes) copy.appendChild(c.cloneNode(true));
    return copy;
  }
}

class MockEl extends MockNode {
  tagName: string;
  attrs: Map<string, string>;
  value = "";
  defaultValue = "";
  checked = false;
  defaultChecked = false;
  selected = false;
  defaultSelected = false;
  shadowRoot: { mode: "open" | "closed"; childNodes: MockNode[] } | null = null;
  ownerDocument: { createTreeWalker(root: MockNode, what: number): { nextNode(): MockNode | null } } | null = null;

  constructor(tag: string, attrs: Record<string, string> = {}, children: MockNode[] = []) {
    super(1);
    this.tagName = tag.toUpperCase();
    this.attrs = new Map(Object.entries(attrs));
    if ("value" in attrs) this.value = this.defaultValue = attrs.value!;
    if ("checked" in attrs) this.checked = this.defaultChecked = true;
    if ("selected" in attrs) this.selected = this.defaultSelected = true;
    for (const c of children) this.appendChild(c);
  }
  get attributes(): MockAttr[] {
    return [...this.attrs.entries()].map(([name, value]) => ({ name, value }));
  }
  getAttribute(k: string): string | null { return this.attrs.get(k) ?? null; }
  removeAttribute(k: string): void { this.attrs.delete(k); }
  override cloneNode(deep = false): MockEl {
    const copy = new MockEl(this.tagName.toLowerCase(), Object.fromEntries(this.attrs.entries()));
    copy.value = this.value;
    copy.defaultValue = this.defaultValue;
    copy.checked = this.checked;
    copy.defaultChecked = this.defaultChecked;
    copy.selected = this.selected;
    copy.defaultSelected = this.defaultSelected;
    copy.ownerDocument = this.ownerDocument;
    if (deep) for (const c of this.childNodes) copy.appendChild(c.cloneNode(true));
    return copy;
  }
  private descendants(): MockEl[] {
    const out: MockEl[] = [];
    const walk = (n: MockNode) => {
      for (const c of n.childNodes) {
        if (c instanceof MockEl) { out.push(c); walk(c); }
      }
    };
    walk(this);
    return out;
  }
  querySelectorAll(sel: string): MockEl[] {
    const all = this.descendants();
    if (sel === "*") return all;
    const parts = sel.split(",").map(s => s.trim());
    return all.filter(el => parts.some(p => matchesSimple(el, p)));
  }
  get outerHTML(): string {
    const tag = this.tagName.toLowerCase();
    const attrStr = [...this.attrs.entries()].map(([k, v]) => ` ${k}="${v}"`).join("");
    const inner = this.childNodes.map(c => {
      if (c instanceof MockEl) return c.outerHTML;
      if (c.nodeType === 8) return `<!--${c.textContent}-->`;
      return c.textContent;
    }).join("");
    return `<${tag}${attrStr}>${inner}</${tag}>`;
  }
}

function matchesSimple(el: MockEl, sel: string): boolean {
  const tag = el.tagName.toLowerCase();
  if (/^[a-z]+$/.test(sel)) return tag === sel;
  if (sel === "[data-automation-id='selectedItem']") return el.getAttribute("data-automation-id") === "selectedItem";
  if (sel === "[data-automation-id='selectedItemList'] li") {
    return tag === "li" && (el.parentNode instanceof MockEl) && el.parentNode.getAttribute("data-automation-id") === "selectedItemList";
  }
  if (sel === "button[aria-haspopup='listbox']") return tag === "button" && el.getAttribute("aria-haspopup") === "listbox";
  if (sel === "[role='combobox']") return el.getAttribute("role") === "combobox";
  if (sel === "[role='option'][aria-selected='true']") return el.getAttribute("role") === "option" && el.getAttribute("aria-selected") === "true";
  return false;
}

function makeDoc(root: MockEl): Document {
  const doc = {
    documentElement: root,
    createTreeWalker(start: MockNode, what: number) {
      const nodes: MockNode[] = [];
      const walk = (n: MockNode) => {
        for (const c of n.childNodes) {
          if (what === 128 && c.nodeType === 8) nodes.push(c);
          walk(c);
        }
      };
      walk(start);
      let idx = 0;
      return { nextNode: () => (idx < nodes.length ? nodes[idx++]! : null) };
    },
  };
  const setOwner = (n: MockNode) => {
    if (n instanceof MockEl) n.ownerDocument = doc;
    for (const c of n.childNodes) setOwner(c);
  };
  setOwner(root);
  return doc as unknown as Document;
}

describe("prestripDocument", () => {
  test("strips scripts, comments, handlers, values, selections, and choice button text without mutating live DOM", () => {
    const input = new MockEl("input", { id: "first", name: "firstName", value: "Alex", onclick: "track()" });
    const area = new MockEl("textarea", { id: "bio" }, [new MockNode(3, "My private cover note")]);
    const opt = new MockEl("option", { value: "MS", selected: "" }, [new MockNode(3, "Master of Science")]);
    const chk = new MockEl("input", { id: "agree", type: "checkbox", checked: "", "aria-checked": "true" });
    const btn = new MockEl("button", { id: "country", "aria-haspopup": "listbox", "data-automation-id": "countryDropdown" }, [
      new MockNode(3, "United States of America"),
    ]);
    const chipList = new MockEl("ul", { "data-automation-id": "selectedItemList" }, [
      new MockEl("li", { "data-automation-id": "selectedItem" }, [new MockNode(3, "Private Selected Chip")]),
    ]);
    const form = new MockEl("form", { action: "javascript:alert(1)" }, [
      new MockEl("label", { for: "first" }, [new MockNode(3, "First Name")]),
      input,
      area,
      new MockEl("select", { id: "degree" }, [opt]),
      chk,
      btn,
      chipList,
      new MockEl("iframe", { src: "https://tracker.example.test" }),
    ]);
    const body = new MockEl("body", { onload: "evil()" }, [
      new MockNode(8, "private comment"),
      form,
    ]);
    const head = new MockEl("head", {}, [
      new MockEl("script", {}, [new MockNode(3, 'window.__secret = "SHOULD_BE_REMOVED";')]),
    ]);
    const htmlEl = new MockEl("html", {}, [head, body]);
    const doc = makeDoc(htmlEl);

    const { html: stripped, truncated } = prestripDocument(doc);
    expect(truncated).toBe(false);

    // Live DOM is untouched.
    expect(input.value).toBe("Alex");
    expect(area.textContent).toBe("My private cover note");
    expect(opt.selected).toBe(true);

    // Stripped HTML removes active content and applicant values.
    expect(stripped).not.toContain("<script");
    expect(stripped).not.toContain("SHOULD_BE_REMOVED");
    expect(stripped).not.toContain("<iframe");
    expect(stripped).not.toContain("private comment");
    expect(stripped).not.toContain("onload");
    expect(stripped).not.toContain("onclick");
    expect(stripped).not.toContain("javascript:");
    expect(stripped).not.toContain("Alex");
    expect(stripped).not.toContain("My private cover note");
    expect(stripped).not.toContain("Private Selected Chip");
    expect(stripped).not.toContain("United States of America");
    expect(stripped).not.toContain("aria-checked");
    expect(stripped).not.toMatch(/<option[^>]*\bselected\b/);

    // Structural ATS labels and attributes remain intact for replay.
    expect(stripped).toContain("First Name");
    expect(stripped).toContain('data-automation-id="countryDropdown"');
    expect(stripped).toContain('data-automation-id="selectedItemList"');
    expect(stripped).toContain("Master of Science");
  });

  test("serializes open shadow DOM as declarative shadowrootmode=open, strips inside shadow roots, and skips closed shadow roots and non-shadow templates", () => {
    const shadowInput = new MockEl("input", {
      id: "sh-first",
      name: "firstName",
      value: "ShadowApplicant",
      "aria-valuenow": "42",
      "aria-valuetext": "FortyTwo",
      onclick: "evilShadow()",
    });
    const shadowBtn = new MockEl("button", { "aria-haspopup": "listbox", "data-automation-id": "shCountry" }, [
      new MockNode(3, "Selected Shadow Country"),
    ]);
    const shadowOpt = new MockEl("div", { role: "option", "aria-selected": "true" }, [
      new MockNode(3, "Private Chosen Option"),
    ]);
    const shadowScript = new MockEl("script", {}, [new MockNode(3, "window.shadowLeak = 1;")]);
    const shadowNonShadowTpl = new MockEl("template", { id: "unused-tpl" }, [new MockNode(3, "HIDDEN_TEMPLATE")]);
    const shadowForm = new MockEl("form", {}, [
      new MockEl("label", { for: "sh-first" }, [new MockNode(3, "Shadow First Name")]),
      shadowInput,
      shadowBtn,
      shadowOpt,
      shadowScript,
      shadowNonShadowTpl,
    ]);
    const openHost = new MockEl("div", { id: "shadow-host" });
    openHost.shadowRoot = { mode: "open", childNodes: [shadowForm] };

    const closedHost = new MockEl("div", { id: "closed-host" });
    closedHost.shadowRoot = {
      mode: "closed",
      childNodes: [new MockEl("input", { id: "closed-secret", value: "CLOSED_SECRET" })],
    };

    const nonShadowTpl = new MockEl("template", { id: "top-tpl" }, [new MockNode(3, "TOP_NON_SHADOW_TEMPLATE")]);
    const doc = makeDoc(new MockEl("html", {}, [new MockEl("body", {}, [openHost, closedHost, nonShadowTpl])]));

    const { html: stripped, truncated } = prestripDocument(doc);
    expect(truncated).toBe(false);

    // Open shadow root is emitted as declarative shadow DOM.
    expect(stripped).toContain('<template shadowrootmode="open">');
    expect(stripped).toContain("Shadow First Name");
    expect(stripped).toContain('id="sh-first"');
    expect(stripped).toContain('data-automation-id="shCountry"');

    // Sensitive values, ARIA states, scripts, and choice text inside shadow DOM are stripped.
    expect(stripped).not.toContain("ShadowApplicant");
    expect(stripped).not.toContain("aria-valuenow");
    expect(stripped).not.toContain("aria-valuetext");
    expect(stripped).not.toContain("aria-selected");
    expect(stripped).not.toContain("evilShadow");
    expect(stripped).not.toContain("Selected Shadow Country");
    expect(stripped).not.toContain("Private Chosen Option");
    expect(stripped).not.toContain("shadowLeak");
    expect(stripped).not.toContain("HIDDEN_TEMPLATE");
    expect(stripped).not.toContain("TOP_NON_SHADOW_TEMPLATE");

    // Closed shadow root is untouched and never serialized.
    expect(stripped).not.toContain("closed-secret");
    expect(stripped).not.toContain("CLOSED_SECRET");

    // Live shadow DOM is untouched.
    expect(shadowInput.value).toBe("ShadowApplicant");
  });
});

describe("prestripDocument limits", () => {
  const nested = (levels: number): Document => {
    let el = new MockEl("input", { id: "deep" });
    for (let i = 0; i < levels; i++) el = new MockEl("div", {}, [el]);
    return makeDoc(new MockEl("html", {}, [el]));
  };

  test("a form under a few hundred wrappers is kept, and content past the depth limit is reported", () => {
    const kept = prestripDocument(nested(400));
    expect(kept.html).toContain('id="deep"');
    expect(kept.truncated).toBe(false);
    const cut = prestripDocument(nested(MAX_DOM_DEPTH + 1));
    expect(cut.html).not.toContain('id="deep"');
    expect(cut.truncated).toBe(true);
  });

  test("a secret holding &, <, > or a quote is redacted from text and attributes as the serializer writes them", () => {
    const password = 'Pa&ss<9>"x';
    const login = "ann&co";
    const { html } = prestripDocument(makeDoc(new MockEl("html", {}, [
      new MockEl("p", { title: password }, [new MockNode(3, `Your password is ${password}, ${login}`)]),
    ])));
    expect(redactSecrets(html, htmlSecrets({ passwords: [password], logins: [login] })))
      .toBe('<!DOCTYPE html>\n<html><p title="[redacted]">Your password is [redacted], [redacted]</p></html>');
  });
});

describe("captureGapsNote", () => {
  test("says how many frames were left out and why, and nothing for a complete capture", () => {
    expect(captureGapsNote({})).toBe("");
    expect(captureGapsNote({ frames_omitted: { failed: 1 } })).toBe(" Incomplete: 1 embedded frame left out (1 did not answer).");
    expect(captureGapsNote({ frames_omitted: { failed: 1, no_host: 1, too_large: 2, limit: 3 }, html_truncated: true }))
      .toBe(" Incomplete: 7 embedded frames left out (1 did not answer, 1 without a usable host name, 2 too large, 3 over the 8-frame limit); deeply nested page content was cut.");
  });

  test("the popup adds it to the saved line", () => {
    const popup = readFileSync(join(import.meta.dir, "../src/popup.ts"), "utf8");
    expect(popup).toMatch(/Saved locally: \$\{dest\}\$\{r \? captureGapsNote\(r\) : ""\}/);
  });
});

describe("buildFieldInventory", () => {
  test("emits value-free DiagnosticFieldRow entries and scrubs contact tokens from labels", () => {
    const rows = buildFieldInventory(
      [
        {
          info: {
            kind: "email",
            label: "Confirm email for alex.synthetic@example.test",
            name: "email",
            automationId: "input-email",
            autocomplete: "email",
            options: [],
            required: true,
          },
          widget: "native",
        },
        {
          info: {
            kind: "select",
            label: "Work Authorization",
            name: "work_auth",
            automationId: "workAuth",
            autocomplete: "",
            options: ["Yes", "No"],
            required: false,
          },
          widget: "workday-listbox",
        },
      ],
      () => "standard",
    );

    expect(rows).toEqual([
      {
        kind: "email",
        widget: "native",
        cls: "standard",
        label: "Confirm email for [redacted]",
        name: "email",
        automationId: "input-email",
        autocomplete: "email",
        required: true,
        options: 0,
      },
      {
        kind: "select",
        widget: "workday-listbox",
        cls: "standard",
        label: "Work Authorization",
        name: "work_auth",
        automationId: "workAuth",
        autocomplete: "",
        required: false,
        options: 2,
      },
    ]);
  });

  test("clears label, name, automationId, and autocomplete for self_id and secret rows while preserving metadata", () => {
    const rows = buildFieldInventory(
      [
        {
          info: {
            kind: "select",
            label: "Gender Identity (Voluntary EEO)",
            name: "eeo_gender",
            automationId: "genderSelect",
            autocomplete: "sex",
            options: ["Female", "Male", "Decline"],
            required: false,
          },
          widget: "workday-listbox",
        },
        {
          info: {
            kind: "password",
            label: "Create Account Password",
            name: "new_password",
            automationId: "passwordInput",
            autocomplete: "new-password",
            options: [],
            required: true,
          },
          widget: "native",
        },
        {
          info: {
            kind: "text",
            label: "Social Security Number",
            name: "ssn_field",
            automationId: "ssnBox",
            autocomplete: "off",
            options: [],
            required: false,
          },
          widget: "native",
        },
        {
          info: {
            kind: "text",
            label: "First Name",
            name: "firstName",
            automationId: "firstNameInput",
            autocomplete: "given-name",
            options: [],
            required: true,
          },
          widget: "native",
        },
      ],
      info => classify(info as FieldInfo),
    );

    expect(rows).toEqual([
      {
        kind: "select",
        widget: "workday-listbox",
        cls: "self_id",
        label: "",
        name: "",
        automationId: "",
        autocomplete: "",
        required: false,
        options: 3,
      },
      {
        kind: "password",
        widget: "native",
        cls: "secret",
        label: "",
        name: "",
        automationId: "",
        autocomplete: "",
        required: true,
        options: 0,
      },
      {
        kind: "text",
        widget: "native",
        cls: "secret",
        label: "",
        name: "",
        automationId: "",
        autocomplete: "",
        required: false,
        options: 0,
      },
      {
        kind: "text",
        widget: "native",
        cls: "standard",
        label: "First Name",
        name: "firstName",
        automationId: "firstNameInput",
        autocomplete: "given-name",
        required: true,
        options: 0,
      },
    ]);
  });

  test("truncates inventories exceeding MAX_DIAG_INVENTORY_ROWS (200)", () => {
    const refs = Array.from({ length: MAX_DIAG_INVENTORY_ROWS + 35 }, (_, idx) => ({
      info: {
        kind: "text",
        label: `Field ${idx + 1}`,
        name: `field_${idx + 1}`,
        automationId: "",
        autocomplete: "",
        options: [],
        required: false,
      },
      widget: "native",
    }));
    const rows = buildFieldInventory(refs, () => "standard");
    expect(MAX_DIAG_INVENTORY_ROWS).toBe(200);
    expect(rows.length).toBe(MAX_DIAG_INVENTORY_ROWS);
    expect(rows[0]?.name).toBe("field_1");
    expect(rows[MAX_DIAG_INVENTORY_ROWS - 1]?.name).toBe(`field_${MAX_DIAG_INVENTORY_ROWS}`);
  });
});

describe("chunkDiagnosticPayload", () => {
  test("returns a single chunk when under limit and round-trips multi-chunk UTF-8 payloads", () => {
    expect(chunkDiagnosticPayload('{"version":1}', DIAG_CHUNK_BYTES)).toEqual(['{"version":1}']);

    const unit = "a\u00e9\ud83d\ude80";
    const big = unit.repeat(60);
    const chunks = chunkDiagnosticPayload(big, 64);
    expect(chunks.length).toBeGreaterThan(1);
    const enc = new TextEncoder();
    for (const c of chunks) {
      expect(enc.encode(c).byteLength).toBeLessThanOrEqual(64);
    }
    expect(chunks.join("")).toBe(big);
    expect(() => chunkDiagnosticPayload(unit.repeat(200), 64)).toThrow(/too many chunks/);
  });

  test("rejects payloads above MAX_DIAG_PAYLOAD_BYTES", () => {
    const huge = "x".repeat(MAX_DIAG_PAYLOAD_BYTES + 1);
    expect(() => chunkDiagnosticPayload(huge)).toThrow();
  });
});

describe("popup support card markup", () => {
  test("includes opt-in Export diagnostic bundle button and status region", () => {
    const html = readFileSync(join(import.meta.dir, "../static/popup.html"), "utf8");
    expect(html).toContain('id="support-export-bundle"');
    expect(html).toContain('id="support-export-status"');
    expect(html).toContain("Export diagnostic bundle");
  });
});
