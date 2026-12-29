import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { describeCrash } from "./crash-report.mjs";

const report = body => `{"app_name":"xctest"}\n${JSON.stringify(body, null, 2)}`;
const crash = {
  procName: "xctest",
  exception: { type: "EXC_BAD_ACCESS", signal: "SIGSEGV", subtype: "KERN_INVALID_ADDRESS at 0x0" },
  faultingThread: 1,
  usedImages: [{ name: "VaniApplyPackageTests" }],
  threads: [
    { frames: [{ imageIndex: 0, symbol: "main" }] },
    { queue: "writer", triggered: true, frames: [
      { imageIndex: 0, symbol: "append", symbolLocation: 8, sourceFile: "Writer.swift", sourceLine: 12 },
      { imageIndex: 9, imageOffset: 40 },
    ] },
  ],
};

test("it names the exception and only the crashed thread's stack", () => {
  assert.deepEqual(describeCrash(report(crash)), [
    "xctest: EXC_BAD_ACCESS, SIGSEGV, KERN_INVALID_ADDRESS at 0x0",
    "  thread 1 writer",
    "  0 VaniApplyPackageTests append + 8 (Writer.swift:12)",
    "  1 ? + 40",
  ]);
  const { faultingThread, ...triggeredOnly } = crash;
  assert.deepEqual(describeCrash(report(triggeredOnly)), describeCrash(report(crash)));
});

test("a report with nothing in it says so, and a very deep stack is cut", () => {
  assert.deepEqual(describeCrash(report({})), ["?: no exception named", "  no crashed thread named"]);
  const deep = describeCrash(report({ faultingThread: 0, threads: [{ frames: Array(5000).fill({ symbol: "f" }) }] }));
  assert.equal(deep.length, 63);
  assert.equal(deep.at(-1), "  ... 4940 more");
});

test("a broken or missing file is said to be unreadable and the others are still printed", () => {
  const dir = mkdtempSync(join(tmpdir(), "vani-crash-"));
  try {
    writeFileSync(join(dir, "bad.ips"), "not json");
    writeFileSync(join(dir, "good.ips"), report(crash));
    const script = fileURLToPath(new URL("./crash-report.mjs", import.meta.url));
    const args = ["bad.ips", "gone.ips", "good.ips"].map(name => join(dir, name));
    const res = spawnSync(process.execPath, [script, ...args], { encoding: "utf8", timeout: 10_000 });
    assert.equal(res.status, 0, res.stderr);
    assert.equal(res.stdout.match(/could not be read/g).length, 2);
    assert.match(res.stdout, /SIGSEGV/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
