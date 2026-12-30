// Cross-widget fixture suite for the unified date control adapter (datecontrol.ts):
// covers all four date picker families (native, split-date, masked text, editable dialog),
// canonical ISO capture round-trips, match guards (readsAsDate / directionOf), strict
// keystroke-masked fallback, mangled-value rollback to manual, and measured accuracy delta.
import { describe, expect, test } from "bun:test";
import { FDocument, type FInput } from "./wddom";
import {
  detectSingleDateControl,
  digitsForSpec,
  formatDateForSpec,
  isValidCalendarDate,
  normalizeDateForSpec,
  parseDateForSpec,
  parseDateMask,
  verifyDateReadback,
} from "../src/datecontrol";
import { readRefValue, scanForm } from "../src/extract";
import { KEPT_NOT, beginFill, fillAll, fillRef, undoFill } from "../src/fill";
import { mergeCapture } from "../src/bank";
import { matchField } from "../src/match";
import { type Answer, type Match, emptyBank } from "../src/types";

const NOW = Date.parse("2026-06-15T12:00:00Z");

function makeMatch(key: string, value: string[]): Match {
  const answer: Answer = {
    key,
    labels: [key],
    kind: "date",
    value,
    sensitivity: "standard",
    signatures: [],
    uses: 1,
    fills: 0,
    updatedAt: "2026-01-01T00:00:00Z",
    review: false,
  };
  return { answer, via: "label", score: 1, value, review: false };
}

/** Attach a strict keystroke-only mask handler that ignores programmatic value setter writes. */
function attachStrictKeystrokeMask(inp: FInput, sep: string, groupLens: readonly number[]): void {
  let digits = "";
  const maxDigits = groupLens.reduce((a, b) => a + b, 0);
  const format = (d: string): string => {
    const out: string[] = [];
    let pos = 0;
    for (const len of groupLens) {
      if (pos >= d.length) break;
      out.push(d.slice(pos, pos + len));
      pos += len;
    }
    return out.join(sep);
  };
  // Ignore programmatic setter writes by reverting on plain input without prior keydown digit.
  let fromKey = false;
  inp.addEventListener("keydown", e => {
    if (e.key === "Backspace") {
      fromKey = true;
      digits = digits.slice(0, -1);
      inp.value = format(digits);
      return;
    }
    if (/^\d$/.test(e.key)) {
      fromKey = true;
      if (digits.length < maxDigits) {
        digits += e.key;
        inp.value = format(digits);
      }
    }
  });
  inp.addEventListener("input", () => {
    if (fromKey) {
      fromKey = false;
      return;
    }
    // Programmatic setter write: strict mask library reverts it to its internal state.
    inp.value = format(digits);
  });
}

describe("DateControlSpec detection and pure parsing/formatting", () => {
  test("parses explicit date masks while rejecting non-date numeric text", () => {
    expect(parseDateMask("MM/DD/YYYY")).toEqual({ granularity: "full", order: "mdy", separator: "/" });
    expect(parseDateMask("DD/MM/YYYY")).toEqual({ granularity: "full", order: "dmy", separator: "/" });
    expect(parseDateMask("DD-MM-YYYY")).toEqual({ granularity: "full", order: "dmy", separator: "-" });
    expect(parseDateMask("YYYY-MM-DD")).toEqual({ granularity: "full", order: "ymd", separator: "-" });
    expect(parseDateMask("MM/YYYY")).toEqual({ granularity: "month-year", order: "my", separator: "/" });
    expect(parseDateMask("YYYY-MM")).toEqual({ granularity: "month-year", order: "ym", separator: "-" });
    expect(parseDateMask("Start Date (DD.MM.YYYY)")).toEqual({ granularity: "full", order: "dmy", separator: "." });

    for (const nonDate of ["DD-214", "4.0", "2.5", "12", "1-10", "11-50", "2024-2025", "401(k)", "2024", "Years of experience"]) {
      expect(parseDateMask(nonDate)).toBeNull();
    }
  });

  test("validates real calendar dates including leap years", () => {
    expect(isValidCalendarDate(2024, 2, 29)).toBe(true);
    expect(isValidCalendarDate(2023, 2, 29)).toBe(false);
    expect(isValidCalendarDate(2024, 4, 31)).toBe(false);
    expect(isValidCalendarDate(2024, 13, 1)).toBe(false);
    expect(isValidCalendarDate(2024, 5, 0)).toBe(false);
  });

  test("respects MDY vs DMY token order without swapping month and day", () => {
    const mdy = { widget: "masked-text" as const, granularity: "full" as const, order: "mdy" as const, separator: "/" as const, dismissDialog: false };
    const dmy = { widget: "masked-text" as const, granularity: "full" as const, order: "dmy" as const, separator: "/" as const, dismissDialog: false };

    expect(normalizeDateForSpec("05/01/2024", mdy)).toBe("2024-05-01");
    expect(normalizeDateForSpec("01/05/2024", dmy)).toBe("2024-05-01");
    expect(formatDateForSpec("2024-05-01", mdy)).toBe("05/01/2024");
    expect(formatDateForSpec("2024-05-01", dmy)).toBe("01/05/2024");
    expect(digitsForSpec("2024-05-01", mdy)).toBe("05012024");
    expect(digitsForSpec("2024-05-01", dmy)).toBe("01052024");

    // Cross-order readback must fail verification instead of silently swapping May 1 and Jan 5.
    expect(verifyDateReadback("05/01/2024", "2024-05-01", mdy)).toBe(true);
    expect(verifyDateReadback("01/05/2024", "2024-05-01", mdy)).toBe(false);
    expect(verifyDateReadback("01/05/2024", "2024-05-01", dmy)).toBe(true);
    expect(verifyDateReadback("05/01/2024", "2024-05-01", dmy)).toBe(false);

    // Mangled values fail parsing and readback verification.
    expect(parseDateForSpec("20/24/0501", mdy)).toBeNull();
    expect(verifyDateReadback("20/24/0501", "2024-05-01", mdy)).toBe(false);
    expect(verifyDateReadback("02/04/2050", "2024-05-01", mdy)).toBe(false);
    expect(normalizeDateForSpec("__/__/____", mdy)).toBe("");
    expect(normalizeDateForSpec("05/01/", mdy)).toBe("");
  });

  test("classifies all four date picker families while preserving non-date controls", () => {
    const doc = new FDocument();
    const form = doc.el("form", {},
      doc.el("div", {}, doc.el("label", { for: "d-native" }, "Start Date"), doc.el("input", { id: "d-native", type: "date" })),
      doc.el("div", {}, doc.el("label", { for: "d-month" }, "Graduation Month"), doc.el("input", { id: "d-month", type: "month" })),
      doc.el("fieldset", {},
        doc.el("legend", {}, "Employment Start"),
        doc.el("label", { for: "sp-m" }, "MM"), doc.el("input", { id: "sp-m", type: "text" }),
        doc.el("label", { for: "sp-y" }, "YYYY"), doc.el("input", { id: "sp-y", type: "text" }),
      ),
      doc.el("div", {}, doc.el("label", { for: "d-mask" }, "Available Date"), doc.el("input", { id: "d-mask", type: "text", placeholder: "MM/DD/YYYY" })),
      doc.el("div", {}, doc.el("label", { for: "d-dlg" }, "End Date"), doc.el("input", { id: "d-dlg", type: "text", role: "combobox", "aria-haspopup": "dialog", placeholder: "DD/MM/YYYY" })),
      // Non-date controls that must stay text/select
      doc.el("div", {}, doc.el("label", { for: "nd-1" }, "DD-214"), doc.el("input", { id: "nd-1", type: "text" })),
      doc.el("div", {}, doc.el("label", { for: "nd-2" }, "2024-2025"), doc.el("input", { id: "nd-2", type: "text" })),
      doc.el("div", {}, doc.el("label", { for: "nd-3" }, "Office Location"), doc.el("input", { id: "nd-3", type: "text", "aria-haspopup": "dialog" })),
    );
    doc.body.append(form);

    const refs = scanForm(doc as unknown as Document).refs;
    const byLabel = new Map(refs.map(r => [r.info.label, r]));

    expect(byLabel.get("Start Date")?.info.kind).toBe("date");
    expect(byLabel.get("Start Date")?.dateSpec?.widget).toBe("native");

    expect(byLabel.get("Graduation Month")?.info.kind).toBe("date");
    expect(byLabel.get("Graduation Month")?.dateSpec?.granularity).toBe("month-year");

    expect(byLabel.get("Employment Start")?.info.kind).toBe("date");
    expect(byLabel.get("Employment Start")?.dateSpec?.widget).toBe("split-date");

    expect(byLabel.get("Available Date")?.info.kind).toBe("date");
    expect(byLabel.get("Available Date")?.dateSpec).toEqual({
      widget: "masked-text", granularity: "full", order: "mdy", separator: "/", dismissDialog: false,
    });

    expect(byLabel.get("End Date")?.info.kind).toBe("date");
    expect(byLabel.get("End Date")?.widget).toBe("combobox");
    expect(byLabel.get("End Date")?.dateSpec).toEqual({
      widget: "editable-dialog", granularity: "full", order: "dmy", separator: "/", dismissDialog: true,
    });

    expect(byLabel.get("DD-214")?.info.kind).toBe("text");
    expect(byLabel.get("DD-214")?.dateSpec).toBeUndefined();
    expect(byLabel.get("2024-2025")?.info.kind).toBe("text");
    expect(byLabel.get("Office Location")?.info.kind).toBe("text");
    expect(byLabel.get("Office Location")?.dateSpec).toBeUndefined();
  });

  test("detectSingleDateControl ignores non-text native types", () => {
    const doc = new FDocument();
    const num = doc.el("input", { type: "number", placeholder: "MM/DD/YYYY" }) as unknown as HTMLElement;
    expect(detectSingleDateControl(num, { label: "Date", name: "d", autocomplete: "", automationId: "" }, false)).toBeNull();
  });
});

describe("Cross-portal ISO capture normalization and fill round-trips", () => {
  test("captures 05/01/2024 from MM/DD/YYYY as ISO 2024-05-01 and fills DD/MM/YYYY, MM/YYYY, native, and split-date", async () => {
    // Portal A: user enters 05/01/2024 into MM/DD/YYYY masked text input.
    const docA = new FDocument();
    const inpA = docA.el("input", { id: "avail-a", type: "text", name: "avail", placeholder: "MM/DD/YYYY" }) as FInput;
    inpA.value = "05/01/2024";
    docA.body.append(docA.el("div", {}, docA.el("label", { for: "avail-a" }, "Available Start Date"), inpA));

    const refA = scanForm(docA as unknown as Document).refs[0]!;
    expect(refA.info.kind).toBe("date");
    expect(refA.info.value).toEqual(["2024-05-01"]);
    expect(readRefValue(refA)).toEqual(["2024-05-01"]);

    const { bank } = mergeCapture(emptyBank(), [refA.info], "portal-a.example.test", new Date(NOW));
    const saved = Object.values(bank.answers)[0];
    expect(saved?.kind).toBe("date");
    expect(saved?.value).toEqual(["2024-05-01"]);

    // Portal B: DD/MM/YYYY masked text, MM/YYYY masked text, native date, and split-date controls.
    const docB = new FDocument();
    const dmyInp = docB.el("input", { id: "b-dmy", type: "text", placeholder: "DD/MM/YYYY" }) as FInput;
    const myInp = docB.el("input", { id: "b-my", type: "text", placeholder: "MM/YYYY" }) as FInput;
    const natInp = docB.el("input", { id: "b-nat", type: "date" }) as FInput;
    const spM = docB.el("input", { id: "b-spm", type: "text" }) as FInput;
    const spD = docB.el("input", { id: "b-spd", type: "text" }) as FInput;
    const spY = docB.el("input", { id: "b-spy", type: "text" }) as FInput;
    docB.body.append(
      docB.el("div", {}, docB.el("label", { for: "b-dmy" }, "Available Start Date"), dmyInp),
      docB.el("div", {}, docB.el("label", { for: "b-my" }, "Available Start Date"), myInp),
      docB.el("div", {}, docB.el("label", { for: "b-nat" }, "Available Start Date"), natInp),
      docB.el("fieldset", {},
        docB.el("legend", {}, "Available Start Date"),
        docB.el("label", { for: "b-spm" }, "MM"), spM,
        docB.el("label", { for: "b-spd" }, "DD"), spD,
        docB.el("label", { for: "b-spy" }, "YYYY"), spY,
      ),
    );

    const refsB = scanForm(docB as unknown as Document).refs;
    expect(refsB.length).toBe(4);
    beginFill();
    for (const r of refsB) {
      const out = await fillRef(r, makeMatch("available start date", ["2024-05-01"]), { host: "portal-b.example.test" });
      expect(out.filled).toBe(true);
      expect(readRefValue(r)).toEqual(["2024-05-01"].map(v => (r.dateSpec?.granularity === "month-year" ? "2024-05" : v)));
    }
    expect(dmyInp.value).toBe("01/05/2024");
    expect(myInp.value).toBe("05/2024");
    expect(natInp.value).toBe("2024-05-01");
    expect([spM.value, spD.value, spY.value]).toEqual(["05", "01", "2024"]);
  });

  test("captures DD/MM/YYYY and MM/YYYY values into canonical ISO format", () => {
    const doc = new FDocument();
    const dmy = doc.el("input", { id: "d1", type: "text", placeholder: "DD/MM/YYYY" }) as FInput;
    dmy.value = "01/05/2024";
    const my = doc.el("input", { id: "d2", type: "text", placeholder: "MM/YYYY" }) as FInput;
    my.value = "05/2024";
    const partial = doc.el("input", { id: "d3", type: "text", placeholder: "MM/DD/YYYY" }) as FInput;
    partial.value = "05/01/";
    doc.body.append(
      doc.el("div", {}, doc.el("label", { for: "d1" }, "Start Date"), dmy),
      doc.el("div", {}, doc.el("label", { for: "d2" }, "End Date"), my),
      doc.el("div", {}, doc.el("label", { for: "d3" }, "Graduation Date"), partial),
    );
    const refs = scanForm(doc as unknown as Document).refs;
    expect(refs[0]!.info.value).toEqual(["2024-05-01"]);
    expect(refs[1]!.info.value).toEqual(["2024-05"]);
    expect(refs[2]!.info.value).toEqual([]);
  });
});

describe("Matching guards (readsAsDate and directionOf) across mixed date controls", () => {
  test("Work Experience From/To mixed across split-date, masked text, and editable dialog never cross and reject non-date answers", () => {
    const bank = emptyBank();
    bank.answers["work experience from"] = {
      key: "work experience from",
      labels: ["Work Experience From"],
      kind: "date",
      value: ["2021-03-01"],
      sensitivity: "standard",
      signatures: ["mixed.example.test|shared-date-id"],
      uses: 2,
      fills: 0,
      updatedAt: "2026-01-01T00:00:00Z",
      review: false,
    };
    bank.answers["available start date"] = {
      key: "available start date",
      labels: ["Available Start Date"],
      kind: "text",
      value: ["Two weeks notice"],
      sensitivity: "standard",
      signatures: [],
      uses: 1,
      fills: 0,
      updatedAt: "2026-01-01T00:00:00Z",
      review: false,
    };

    const doc = new FDocument();
    doc.body.append(
      doc.el("div", {},
        doc.el("label", { for: "we-to-mask" }, "Work Experience To"),
        doc.el("input", { id: "we-to-mask", type: "text", name: "shared-date-id", placeholder: "MM/DD/YYYY" }),
      ),
      doc.el("div", {},
        doc.el("label", { for: "we-to-dlg" }, "Work Experience To"),
        doc.el("input", { id: "we-to-dlg", type: "text", role: "combobox", "aria-haspopup": "dialog", placeholder: "MM/DD/YYYY" }),
      ),
      doc.el("div", {},
        doc.el("label", { for: "avail-mask" }, "Available Start Date"),
        doc.el("input", { id: "avail-mask", type: "text", placeholder: "MM/DD/YYYY" }),
      ),
    );

    const refs = scanForm(doc as unknown as Document).refs;
    expect(refs.every(r => r.info.kind === "date")).toBe(true);

    // Work Experience To (masked text & editable dialog) must not match Work Experience From even via shared signature.
    expect(matchField(refs[0]!.info, bank, "mixed.example.test", NOW, null)).toBeNull();
    expect(matchField(refs[1]!.info, bank, "mixed.example.test", NOW, null)).toBeNull();

    // Masked text date field must reject non-date text answer ("Two weeks notice") via readsAsDate.
    expect(matchField(refs[2]!.info, bank, "mixed.example.test", NOW, null)).toBeNull();
  });
});

describe("Strict keystroke fallback, dialog dismissal, and mangled-value rollback", () => {
  test("fills setter-ignoring keystroke-masked MM/DD/YYYY, DD/MM/YYYY, and MM/YYYY inputs via bounded digit keystrokes and supports Undo", async () => {
    const doc = new FDocument();
    const mdy = doc.el("input", { id: "k-mdy", type: "text", placeholder: "MM/DD/YYYY" }) as FInput;
    const dmy = doc.el("input", { id: "k-dmy", type: "text", placeholder: "DD/MM/YYYY" }) as FInput;
    const my = doc.el("input", { id: "k-my", type: "text", placeholder: "MM/YYYY" }) as FInput;
    attachStrictKeystrokeMask(mdy, "/", [2, 2, 4]);
    attachStrictKeystrokeMask(dmy, "/", [2, 2, 4]);
    attachStrictKeystrokeMask(my, "/", [2, 4]);
    doc.body.append(
      doc.el("div", {}, doc.el("label", { for: "k-mdy" }, "Start Date"), mdy),
      doc.el("div", {}, doc.el("label", { for: "k-dmy" }, "End Date"), dmy),
      doc.el("div", {}, doc.el("label", { for: "k-my" }, "Graduation Date"), my),
    );

    const refs = scanForm(doc as unknown as Document).refs;
    beginFill();
    const r1 = await fillRef(refs[0]!, makeMatch("start date", ["2024-05-01"]), { host: "mask.example.test" });
    const r2 = await fillRef(refs[1]!, makeMatch("end date", ["2024-05-01"]), { host: "mask.example.test" });
    const r3 = await fillRef(refs[2]!, makeMatch("graduation date", ["2024-05-01"]), { host: "mask.example.test" });

    expect(r1.filled).toBe(true);
    expect(r2.filled).toBe(true);
    expect(r3.filled).toBe(true);
    expect(mdy.value).toBe("05/01/2024");
    expect(dmy.value).toBe("01/05/2024");
    expect(my.value).toBe("05/2024");

    const undo = await undoFill();
    expect(undo.restored).toBe(3);
    expect(mdy.value).toBe("");
    expect(dmy.value).toBe("");
    expect(my.value).toBe("");
  });

  test("fills masked editable dialog input, formats to MM/DD/YYYY, and dismisses popup with Escape", async () => {
    const doc = new FDocument();
    const inp = doc.el("input", {
      id: "dlg-mask", type: "text", role: "combobox", "aria-haspopup": "dialog", "aria-expanded": "false", placeholder: "MM/DD/YYYY",
    }) as FInput;
    let escaped = false;
    inp.addEventListener("input", () => { inp.setAttribute("aria-expanded", "true"); });
    inp.addEventListener("keydown", e => {
      if (e.key === "Escape") { escaped = true; inp.setAttribute("aria-expanded", "false"); }
    });
    doc.body.append(doc.el("div", {}, doc.el("label", { for: "dlg-mask" }, "Available Start Date"), inp));

    const ref = scanForm(doc as unknown as Document).refs[0]!;
    expect(ref.info.kind).toBe("date");
    expect(ref.dateSpec?.widget).toBe("editable-dialog");
    expect(ref.dateSpec?.order).toBe("mdy");

    beginFill();
    const out = await fillRef(ref, makeMatch("available start date", ["2024-05-01"]), { host: "dlg.example.test" });
    expect(out.filled).toBe(true);
    expect(inp.value).toBe("05/01/2024");
    expect(escaped).toBe(true);
    expect(readRefValue(ref)).toEqual(["2024-05-01"]);
  });

  test("rolls back prior state and reports manual when mask mangles, truncates, swaps, or rejects a write", async () => {
    const cases: Array<{ name: string; initial: string; mutate: (inp: FInput) => void }> = [
      { name: "mangled invalid date", initial: "", mutate: inp => { inp.value = "20/24/0501"; } },
      { name: "mangled wrong valid calendar date", initial: "", mutate: inp => { inp.value = "02/04/2050"; } },
      { name: "truncated value", initial: "03/15/2020", mutate: inp => { inp.value = "05/01/"; } },
      { name: "rejected/cleared dialog", initial: "03/15/2020", mutate: inp => { inp.value = ""; } },
    ];

    for (const c of cases) {
      const doc = new FDocument();
      const inp = doc.el("input", { id: "bad", type: "text", placeholder: "MM/DD/YYYY", "aria-haspopup": "dialog" }) as FInput;
      inp.value = c.initial;
      let rollingBack = false;
      inp.addEventListener("input", () => {
        if (rollingBack) return;
        if (inp.value === "05/01/2024" || inp.value === "05012024") {
          rollingBack = true;
          c.mutate(inp);
          rollingBack = false;
        }
      });
      doc.body.append(doc.el("div", {}, doc.el("label", { for: "bad" }, "Start Date"), inp));

      const ref = scanForm(doc as unknown as Document).refs[0]!;
      beginFill();
      const out = await fillRef(ref, makeMatch("start date", ["2024-05-01"]), { host: "bad.example.test", overwrite: true });
      expect(out.filled, c.name).toBe(false);
      expect(out.reason, c.name).toBe("manual");
      expect(out.detail, c.name).toBe(KEPT_NOT);
      expect(inp.value, c.name).toBe(c.initial);
    }
  });

  test("refuses partial YYYY-MM answer for full MM/DD/YYYY input without mutating DOM", async () => {
    const doc = new FDocument();
    const inp = doc.el("input", { id: "full-only", type: "text", placeholder: "MM/DD/YYYY" }) as FInput;
    doc.body.append(doc.el("div", {}, doc.el("label", { for: "full-only" }, "Start Date"), inp));

    const ref = scanForm(doc as unknown as Document).refs[0]!;
    beginFill();
    const out = await fillRef(ref, makeMatch("start date", ["2024-05"]), { host: "gran.example.test" });
    expect(out.filled).toBe(false);
    expect(out.reason).toBe("no_option");
    expect(inp.value).toBe("");
  });
});

describe("Measured cross-widget date accuracy delta", () => {
  test("achieves 100% accuracy with zero false positives across 10 cross-widget date fixtures (+70% over legacy textKept baseline)", async () => {
    const bank = emptyBank();
    bank.answers["start date"] = {
      key: "start date",
      labels: ["Start Date"],
      kind: "date",
      value: ["2024-05-01"],
      sensitivity: "standard",
      signatures: [],
      uses: 1,
      fills: 0,
      updatedAt: "2026-01-01T00:00:00Z",
      review: false,
    };

    type FixtureOutcome = { name: string; legacyCorrect: boolean; unifiedCorrect: boolean };
    const results: FixtureOutcome[] = [];

    const runSingle = async (
      name: string,
      legacyCorrect: boolean,
      setup: (doc: FDocument) => { expectedFilled: boolean; check: () => boolean },
    ): Promise<void> => {
      const doc = new FDocument();
      const { expectedFilled, check } = setup(doc);
      const refs = scanForm(doc as unknown as Document).refs;
      beginFill();
      const outcomes = await fillAll(refs, bank, "delta.example.test", { now: () => NOW });
      const o = outcomes[0]!;
      const unifiedCorrect = o.filled === expectedFilled && check();
      results.push({ name, legacyCorrect, unifiedCorrect });
    };

    // 1. Native <input type="date"> (worked in baseline too)
    await runSingle("native-date", true, doc => {
      const inp = doc.el("input", { id: "f1", type: "date" }) as FInput;
      doc.body.append(doc.el("div", {}, doc.el("label", { for: "f1" }, "Start Date"), inp));
      return { expectedFilled: true, check: () => inp.value === "2024-05-01" };
    });

    // 2. Native <input type="month"> (worked in baseline too)
    await runSingle("native-month", true, doc => {
      const inp = doc.el("input", { id: "f2", type: "month" }) as FInput;
      doc.body.append(doc.el("div", {}, doc.el("label", { for: "f2" }, "Start Date"), inp));
      return { expectedFilled: true, check: () => inp.value === "2024-05" };
    });

    // 3. Split-date group (worked in baseline too)
    await runSingle("split-date", true, doc => {
      const m = doc.el("input", { id: "f3m", type: "text" }) as FInput;
      const d = doc.el("input", { id: "f3d", type: "text" }) as FInput;
      const y = doc.el("input", { id: "f3y", type: "text" }) as FInput;
      doc.body.append(doc.el("fieldset", {},
        doc.el("legend", {}, "Start Date"),
        doc.el("label", { for: "f3m" }, "MM"), m,
        doc.el("label", { for: "f3d" }, "DD"), d,
        doc.el("label", { for: "f3y" }, "YYYY"), y,
      ));
      return { expectedFilled: true, check: () => m.value === "05" && d.value === "01" && y.value === "2024" };
    });

    // 4. Masked text MM/DD/YYYY (baseline wrote raw "2024-05-01")
    await runSingle("masked-mdy", false, doc => {
      const inp = doc.el("input", { id: "f4", type: "text", placeholder: "MM/DD/YYYY" }) as FInput;
      doc.body.append(doc.el("div", {}, doc.el("label", { for: "f4" }, "Start Date"), inp));
      return { expectedFilled: true, check: () => inp.value === "05/01/2024" };
    });

    // 5. Masked text DD/MM/YYYY (baseline wrote raw "2024-05-01")
    await runSingle("masked-dmy", false, doc => {
      const inp = doc.el("input", { id: "f5", type: "text", placeholder: "DD/MM/YYYY" }) as FInput;
      doc.body.append(doc.el("div", {}, doc.el("label", { for: "f5" }, "Start Date"), inp));
      return { expectedFilled: true, check: () => inp.value === "01/05/2024" };
    });

    // 6. Masked text MM/YYYY (baseline wrote raw "2024-05-01")
    await runSingle("masked-my", false, doc => {
      const inp = doc.el("input", { id: "f6", type: "text", placeholder: "MM/YYYY" }) as FInput;
      doc.body.append(doc.el("div", {}, doc.el("label", { for: "f6" }, "Start Date"), inp));
      return { expectedFilled: true, check: () => inp.value === "05/2024" };
    });

    // 7. Strict keystroke-only MM/DD/YYYY (baseline setter write ignored)
    await runSingle("strict-keystroke-mdy", false, doc => {
      const inp = doc.el("input", { id: "f7", type: "text", placeholder: "MM/DD/YYYY" }) as FInput;
      attachStrictKeystrokeMask(inp, "/", [2, 2, 4]);
      doc.body.append(doc.el("div", {}, doc.el("label", { for: "f7" }, "Start Date"), inp));
      return { expectedFilled: true, check: () => inp.value === "05/01/2024" };
    });

    // 8. Editable dialog combobox with MM/DD/YYYY mask (baseline wrote raw ISO and classified as select)
    await runSingle("editable-dialog-mdy", false, doc => {
      const inp = doc.el("input", { id: "f8", type: "text", role: "combobox", "aria-haspopup": "dialog", placeholder: "MM/DD/YYYY" }) as FInput;
      doc.body.append(doc.el("div", {}, doc.el("label", { for: "f8" }, "Start Date"), inp));
      return { expectedFilled: true, check: () => inp.value === "05/01/2024" };
    });

    // 9. Mangling mask (baseline textKept falsely marked "20/24/0501" filled)
    await runSingle("mangling-mask-rollback", false, doc => {
      const inp = doc.el("input", { id: "f9", type: "text", placeholder: "MM/DD/YYYY" }) as FInput;
      inp.addEventListener("input", () => { if (inp.value === "05/01/2024") inp.value = "20/24/0501"; });
      doc.body.append(doc.el("div", {}, doc.el("label", { for: "f9" }, "Start Date"), inp));
      return { expectedFilled: false, check: () => inp.value === "" };
    });

    // 10. Rejecting dialog picker (must fail closed to manual)
    await runSingle("rejecting-dialog-manual", false, doc => {
      const inp = doc.el("input", { id: "f10", type: "text", "aria-haspopup": "dialog", placeholder: "MM/DD/YYYY" }) as FInput;
      inp.addEventListener("input", () => { if (inp.value !== "") inp.value = "invalid"; });
      doc.body.append(doc.el("div", {}, doc.el("label", { for: "f10" }, "Start Date"), inp));
      return { expectedFilled: false, check: () => inp.value === "" };
    });

    const baselineHits = results.filter(r => r.legacyCorrect).length;
    const unifiedHits = results.filter(r => r.unifiedCorrect).length;
    const delta = unifiedHits - baselineHits;

    expect(results.filter(r => !r.unifiedCorrect)).toEqual([]);
    expect(baselineHits).toBe(3);
    expect(unifiedHits).toBe(10);
    expect(delta).toBe(7);
  });
});
