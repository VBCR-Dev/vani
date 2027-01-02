#!/usr/bin/env node
// Decides what one run of .github/workflows/ci.yml tests. Every Linux lane runs this itself as its first step, so
// no lane waits for another job's runner to be told what to do.
//
// A pull request tests what its changed paths reach (.github/ci-paths.json, GitHub `paths` glob syntax). Every other
// event tests everything. Each answer is written as `<target>=true|false`, and the workflow skips a step only on an
// exact 'false': an answer that is missing or misspelt runs the tests.
//
// Usage: ci-plan.mjs --event <event name> [--macos-on-pr <value>] [--github-output <file>]
import { execFileSync } from "node:child_process";
import { appendFileSync, readFileSync, realpathSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = resolve(__dirname, "..");

export const PATHS_FILE = ".github/ci-paths.json";

/** The keys of the path table: what can be tested or left out on its own. */
export const TARGETS = [
  "linux_go",
  "linux_extension",
  "linux_app",
  "app_lint",
  "macos_go",
  "macos_swift",
  "macos_app",
  "windows_app",
  "audit_go",
  "audit_bun",
];

/** Each platform job and the targets it holds: the job runs when one of them does. */
export const PLATFORM_JOBS = {
  macos: ["macos_go", "macos_swift", "macos_app"],
  windows: ["windows_app"],
};

/**
 * The pipeline itself: a change to any of these tests everything, so an edit to it is exercised in full. Kept here
 * rather than in the path table so that editing the table cannot drop it. auto-merge.yml never merges a change to
 * one of them by itself (HELD_FILES there).
 */
export const GATE_FILES = [
  ".github/workflows/ci.yml",
  PATHS_FILE,
  "scripts/ci-plan.mjs",
  "scripts/ci-plan.test.mjs",
  "scripts/ci-retry.sh",
  "scripts/ci-govulncheck.sh",
  "app/scripts/ci-tests.sh",
];

/** Compile a GitHub Actions `paths` glob pattern to a RegExp. */
export function globToRegExp(pattern) {
  let re = "^";
  for (let i = 0; i < pattern.length; i++) {
    const ch = pattern[i];
    if (ch === "*") {
      if (pattern[i + 1] === "*") {
        if (pattern[i + 2] === "/") {
          re += "(?:.*/)?";
          i += 2;
        } else {
          re += ".*";
          i += 1;
        }
      } else {
        re += "[^/]*";
      }
    } else if (ch === "?") {
      re += "[^/]";
    } else if ("\\.^$+{}()|[]".includes(ch)) {
      re += `\\${ch}`;
    } else {
      re += ch;
    }
  }
  re += "$";
  // "s": a file name may contain a newline, which `**` must still cross.
  return new RegExp(re, "s");
}

/** Evaluate GitHub Actions `paths` patterns (including optional `!` negations) against a repo-relative path. */
export function matchesWorkflowPaths(relPath, patterns) {
  let matched = false;
  for (const raw of patterns) {
    const negated = raw.startsWith("!");
    const pat = negated ? raw.slice(1) : raw;
    if (globToRegExp(pat).test(relPath)) {
      matched = !negated;
    }
  }
  return matched;
}

/** Which targets a list of changed repo-relative paths reaches. */
export function evaluateChangedPaths(changedFiles, repoRoot = REPO_ROOT) {
  const table = JSON.parse(readFileSync(join(repoRoot, PATHS_FILE), "utf8"));
  const gateChanged = changedFiles.some(file => GATE_FILES.includes(file));
  const result = {};
  for (const target of TARGETS) {
    const patterns = table[target];
    if (!Array.isArray(patterns) || patterns.length === 0) {
      throw new Error(`No paths listed for ${target} in ${PATHS_FILE}`);
    }
    result[target] = gateChanged || changedFiles.some(file => matchesWorkflowPaths(file, patterns));
  }
  return result;
}

/**
 * The full plan. `changedFiles` is read only for a pull request. `macosOnPr` is the repository variable MACOS_ON_PR:
 * "after-merge" leaves macOS to main while Mac runners are scarce; any other value keeps it on pull requests.
 */
export function plan({ event, changedFiles, macosOnPr = "" }, repoRoot = REPO_ROOT) {
  if (!event) throw new Error("--event is required");
  const pullRequest = event === "pull_request";
  const targets = pullRequest
    ? evaluateChangedPaths(changedFiles(), repoRoot)
    : Object.fromEntries(TARGETS.map(target => [target, true]));
  // Off a pull request security.yml looks for advisories, so that a new one cannot turn an unrelated merge red.
  if (!pullRequest) targets.audit_go = targets.audit_bun = false;
  if (pullRequest && macosOnPr === "after-merge") for (const target of PLATFORM_JOBS.macos) targets[target] = false;
  const jobs = Object.entries(PLATFORM_JOBS).map(([job, parts]) => [job, parts.some(part => targets[part])]);
  return { ...targets, ...Object.fromEntries(jobs) };
}

/**
 * Every path a pull request changes, exactly as git stores it. HEAD must be the merge commit GitHub made for it: its
 * first parent is the base it was merged into, so the difference holds this pull request's changes and no others.
 * NUL separators keep non-ASCII and unusual names unquoted; without rename detection a moved file is listed under
 * both its old and new path.
 */
export function pullRequestFiles(repoRoot = REPO_ROOT) {
  const git = (...args) =>
    execFileSync("git", ["-C", repoRoot, ...args], { encoding: "utf8", maxBuffer: 64 * 1024 * 1024, timeout: 60_000 });
  const parents = git("rev-list", "--parents", "-n", "1", "HEAD").trim().split(" ").slice(1);
  if (parents.length !== 2) {
    throw new Error(`HEAD has ${parents.length} parent(s), not the 2 of a pull request's merge commit (is fetch-depth at least 2?)`);
  }
  return git("diff", "--name-only", "-z", "--no-renames", parents[0], "HEAD").split("\0").filter(Boolean);
}

function main() {
  const options = { "--event": "", "--macos-on-pr": "", "--github-output": "" };
  const args = process.argv.slice(2);
  for (let i = 0; i < args.length; i += 2) {
    if (!Object.hasOwn(options, args[i]) || args[i + 1] === undefined) {
      throw new Error(`unknown or incomplete argument '${args[i]}'`);
    }
    options[args[i]] = args[i + 1];
  }

  const result = plan({
    event: options["--event"],
    macosOnPr: options["--macos-on-pr"],
    changedFiles: () => {
      const files = pullRequestFiles();
      console.log(`Changed paths (${files.length}):`);
      for (const file of files) console.log(`  ${JSON.stringify(file)}`);
      return files;
    },
  });
  if (options["--github-output"]) {
    appendFileSync(options["--github-output"], Object.entries(result).map(([k, v]) => `${k}=${v}\n`).join(""), "utf8");
  }
  process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
}

/** True when `url` is the script node was started with, however it was reached (symlinked checkouts included). */
export const isEntryPoint = url => Boolean(process.argv[1]) && realpathSync(process.argv[1]) === fileURLToPath(url);

if (isEntryPoint(import.meta.url)) {
  main();
}
