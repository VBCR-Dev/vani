#!/usr/bin/env node
// Prints what matters of macOS crash reports (.ips: a line of JSON, then a JSON document): the exception and the
// stack of the thread that crashed. A report that cannot be read is said to be so; the file itself is uploaded either way.
//
// Usage: crash-report.mjs FILE...
import { readFileSync, realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";

const MAX_FRAMES = 60;

/** The readable lines of one report's text. */
export function describeCrash(text) {
  const body = JSON.parse(text.slice(text.indexOf("\n") + 1));
  const { type, signal, subtype } = body.exception ?? {};
  const lines = [`${body.procName ?? "?"}: ${[type, signal, subtype].filter(Boolean).join(", ") || "no exception named"}`];
  const at = body.faultingThread ?? body.threads?.findIndex(thread => thread.triggered);
  const thread = body.threads?.[at];
  if (!thread) return [...lines, "  no crashed thread named"];
  lines.push(`  thread ${at} ${thread.name ?? thread.queue ?? ""}`.trimEnd());
  const frames = thread.frames ?? [];
  for (const [i, frame] of frames.slice(0, MAX_FRAMES).entries()) {
    const image = body.usedImages?.[frame.imageIndex]?.name ?? "?";
    const where = frame.symbol ? `${frame.symbol} + ${frame.symbolLocation ?? 0}` : `+ ${frame.imageOffset ?? 0}`;
    lines.push(`  ${i} ${image} ${where}${frame.sourceFile ? ` (${frame.sourceFile}:${frame.sourceLine ?? "?"})` : ""}`);
  }
  if (frames.length > MAX_FRAMES) lines.push(`  ... ${frames.length - MAX_FRAMES} more`);
  return lines;
}

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  for (const file of process.argv.slice(2)) {
    console.log(`=== ${file} ===`);
    try {
      console.log(describeCrash(readFileSync(file, "utf8")).join("\n"));
    } catch (error) {
      console.log(`could not be read: ${error.message}`);
    }
  }
}
