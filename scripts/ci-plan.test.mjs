import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { describe, test } from "node:test";
import { evaluateChangedPaths, GATE_FILES, matchesWorkflowPaths, PATHS_FILE, plan, PLATFORM_JOBS, REPO_ROOT, TARGETS } from "./ci-plan.mjs";

const read = rel => readFileSync(join(REPO_ROOT, rel), "utf8");
const CI = ".github/workflows/ci.yml";
const on = result => Object.keys(result).filter(key => result[key]).sort();
const pr = files => plan({ event: "pull_request", changedFiles: () => files });

describe("what a pull request tests", () => {
  const cases = [
    ["a Go package the extension and the app stand on", ["internal/posting/posting.go"], ["linux_app", "linux_extension", "linux_go"]],
    ["a vani command", ["cmd/vani/main.go"], ["linux_app", "linux_go"]],
    ["rkb, which the app's resume studio runs", ["rkb/util.go"], ["linux_app", "linux_go"]],
    ["a Go file only a Mac builds", ["internal/posting/x_darwin.go"], ["linux_app", "linux_extension", "linux_go", "macos", "macos_go"]],
    ["a package with a branch per platform", ["internal/filelock/filelock.go"], ["linux_app", "linux_extension", "linux_go", "macos", "macos_go"]],
    ["the extension", ["extension/src/bank.ts"], ["linux_extension"]],
    ["a vector all sides read", ["extension/test/vectors/joburl.json"], ["linux_app", "linux_extension", "linux_go", "macos", "macos_swift"]],
    ["the Swift app, whose sources some Go tests read", ["macos/Sources/VaniApply/App.swift"], ["linux_go", "macos", "macos_swift"]],
    ["the Rust app", ["app/crates/vani-kit/src/lib.rs"], ["app_lint", "linux_app", "macos", "macos_app", "windows", "windows_app"]],
    ["a script", ["scripts/release-guard.mjs"], ["linux_go"]],
    ["the release script, whose tests need a Mac", ["scripts/release.sh"], ["linux_go", "macos", "macos_go"]],
    ["the demo tool, which the Go and the Swift tests both run on a Mac", ["cmd/vani-demo/shim.go"], ["linux_app", "linux_go", "macos", "macos_go", "macos_swift"]],
    ["the resume codes the Swift app has words for", ["cmd/vani/jobsresume.go", "internal/rkbresume/redraft.go"], ["linux_app", "linux_extension", "linux_go", "macos", "macos_swift"]],
    ["the extension's lockfile", ["extension/bun.lock"], ["audit_bun", "linux_extension"]],
    ["docs", ["docs/TESTING.md", "CHANGELOG.md"], []],
    ["nothing", [], []],
  ];
  for (const [what, files, want] of cases) {
    test(what, () => assert.deepEqual(on(pr(files)), want));
  }

  test("a pin reaches everything that builds on it", () => {
    const want = ["audit_go", "linux_app", "linux_extension", "linux_go", "macos", "macos_app", "macos_go", "macos_swift"];
    assert.deepEqual(on(pr(["scripts/deps.lock"])), want);
  });

  test("a change to the pipeline itself tests everything", () => {
    for (const file of GATE_FILES) assert.ok(Object.values(pr([file])).every(Boolean), file);
  });

  test("the pipeline's files are ci.yml, its table and every ci- script it runs", () => {
    const scripts = [...new Set([...read(CI).matchAll(/\b(?:app\/)?scripts\/ci-[\w.-]+\.(?:sh|mjs)\b/g)].map(m => m[0]))];
    assert.ok(scripts.length >= 5, `found only ${scripts}`);
    assert.deepEqual([...GATE_FILES].sort(), [CI, PATHS_FILE, ...scripts].sort());
  });
});

describe("off a pull request", () => {
  test("everything runs, without asking git; security.yml has the audits", () => {
    for (const event of ["push", "schedule", "workflow_dispatch", "something_new"]) {
      const res = plan({ event, changedFiles: () => assert.fail("asked git") });
      assert.deepEqual(Object.keys(res).filter(key => !res[key]), ["audit_go", "audit_bun"], event);
    }
    assert.throws(() => plan({ event: "", changedFiles: () => [] }), /--event is required/);
  });
});

describe("the path table", () => {
  const table = JSON.parse(read(PATHS_FILE));

  test("covers exactly the targets", () => {
    assert.deepEqual(Object.keys(table).sort(), [...TARGETS].sort());
    for (const parts of Object.values(PLATFORM_JOBS)) for (const part of parts) assert.ok(TARGETS.includes(part), part);
  });

  // app_lint and the audits are steps of a lane, and stand on what its other steps install.
  test("a target that is a step of a lane never runs without the lane", () => {
    for (const [part, lane] of [["app_lint", "linux_app"], ["audit_go", "linux_go"], ["audit_bun", "linux_extension"]]) {
      for (const pattern of table[part]) {
        const sample = pattern.replace("**", "x/y");
        assert.ok(matchesWorkflowPaths(sample, table[lane]), `${part} runs on ${sample}, ${lane} does not`);
      }
    }
  });

  test("every repository file a Swift test names reaches the Swift suite", () => {
    const files = execFileSync("git", ["-C", REPO_ROOT, "ls-files", "-z", "macos/Tests"], { encoding: "utf8" }).split("\0").filter(f => f.endsWith(".swift"));
    const named = new Set(files.flatMap(file => [...read(file).matchAll(/"((?:cmd|internal|rkb|decide|extension|docs|scripts)\/[\w./-]+)"/g)].map(m => m[1])));
    const real = [...named].filter(path => existsSync(join(REPO_ROOT, path)) && /\.\w+$/.test(path));
    assert.ok(real.length >= 8, `found only ${real}`);
    assert.deepEqual(real.filter(path => !matchesWorkflowPaths(path, table.macos_swift)), []);
  });

  test("a package with a test that only a Mac runs reaches the Go suite there", () => {
    const files = execFileSync("git", ["-C", REPO_ROOT, "ls-files", "-z", "*_test.go"], { encoding: "utf8" }).split("\0").filter(Boolean);
    const only = files.filter(file => /runtime\.GOOS != "darwin" \{\n\s*t\.Skip/.test(read(file)));
    assert.ok(only.length >= 3, `found only ${only}`);
    assert.deepEqual(only.filter(path => !matchesWorkflowPaths(path, table.macos_go)), []);
  });

  test("a Go source with a branch for macOS, Linux or any Unix reaches the Go suite on a Mac", () => {
    const files = execFileSync("git", ["-C", REPO_ROOT, "ls-files", "-z", "*.go"], { encoding: "utf8" }).split("\0").filter(f => f && !f.endsWith("_test.go"));
    const branches = files.filter(file => {
      const text = read(file);
      return /_(darwin|linux|unix)\.go$/.test(file) || /^\/\/go:build .*\b(darwin|linux|unix)\b/m.test(text) ||
        /runtime\.GOOS [!=]= "(darwin|linux)"/.test(text) || (/switch runtime\.GOOS/.test(text) && /case .*"(darwin|linux)"/.test(text));
    });
    assert.ok(branches.length >= 20, `found only ${branches}`);
    assert.deepEqual(branches.filter(path => !matchesWorkflowPaths(path, table.macos_go)), []);
  });

  test("every extension file a Go test names reaches the Go suite", () => {
    const files = execFileSync("git", ["-C", REPO_ROOT, "ls-files", "-z", "*_test.go"], { encoding: "utf8" }).split("\0").filter(Boolean);
    const named = new Set();
    for (const file of files) {
      const text = read(file).replace(/^\s*\/\/.*$/gm, "");
      for (const m of text.matchAll(/"(?:\.\.\/)*(extension\/[\w./-]+)"/g)) named.add(m[1]);
      // filepath.Join("..", "extension", "test", "vectors", "x.json"), also when a variable ends it
      for (const m of text.matchAll(/"(extension(?:\/[\w./-]+)?)"((?:,\s*"[\w./-]+")+)/g)) named.add([m[1], ...[...m[2].matchAll(/"([^"]+)"/g)].map(p => p[1])].join("/"));
    }
    const real = [...named].filter(path => existsSync(join(REPO_ROOT, path)) && path.startsWith("extension/test"));
    assert.ok(real.length >= 10, `found only ${real}`);
    assert.deepEqual(real.filter(path => !matchesWorkflowPaths(statSync(join(REPO_ROOT, path)).isDirectory() ? `${path}/x` : path, table.linux_go)), []);
  });

  test("every pattern matches a tracked file, so a renamed file cannot leave a dead one behind", () => {
    const tracked = execFileSync("git", ["-C", REPO_ROOT, "ls-files", "-z"], { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 }).split("\0");
    const dead = Object.entries(table).flatMap(([key, patterns]) =>
      // There is no go.sum today; one that appears must count.
      patterns.filter(pattern => !/(^|\/)go\.sum$/.test(pattern) && !tracked.some(file => matchesWorkflowPaths(file, [pattern]))).map(pattern => `${key}: ${pattern}`));
    assert.deepEqual(dead, []);
  });

  test("the audits' paths are security.yml's, but for that file itself", () => {
    const push = read(".github/workflows/security.yml").match(/^  push:\n    branches: \[main\]\n    paths:\n((?:      - .+\n)+)/m);
    const listed = [...push[1].matchAll(/- "(.+)"/g)].map(m => m[1]).filter(path => path !== ".github/workflows/security.yml");
    assert.deepEqual(listed.sort(), [...table.audit_go, ...table.audit_bun].sort());
  });
});

describe("ci.yml", () => {
  const yaml = read(CI);
  const code = yaml.replace(/^\s*#.*$/gm, "").replace(/ #.*$/gm, "");
  const jobs = Object.fromEntries(
    [...code.slice(code.indexOf("\njobs:\n")).matchAll(/^  ([a-z0-9-]+):\n((?:(?:    .*)?\n)+)/gm)].map(m => [m[1], m[2]]),
  );
  const LANES = { "linux-go": "linux_go", "linux-extension": "linux_extension", "linux-app": "linux_app" };
  const PLATFORMS = ["macos", "windows"];
  const steps = job => jobs[job].slice(jobs[job].indexOf("    steps:\n")).split(/^      - /m).slice(1);
  const condition = step => step.match(/^\s*if: (.+)$/m)?.[1];

  test("has the lanes, the platform jobs and the report, and no other job", () => {
    assert.deepEqual(Object.keys(jobs), [...Object.keys(LANES), ...PLATFORMS, "report-red-main"]);
  });

  // A skipped job counts as passed in branch protection. These are the only ways a required job may be skipped.
  test("a lane is never skipped on a pull request", () => {
    const daily = yaml.match(/cron: "([^"]+)" # daily/)[1];
    for (const lane of Object.keys(LANES)) {
      assert.doesNotMatch(jobs[lane], /^    needs:/m, lane);
      const skip = jobs[lane].match(/^    if: (.+)$/m)?.[1];
      assert.equal(skip, lane === "linux-go" ? undefined : `github.event.schedule != '${daily}'`, lane);
    }
  });

  // GitHub's expressions read as JavaScript here; cancelled() and the contexts are what a case says they are.
  const evaluate = (expression, { needs, event, cancelled = false, vars = {} }) => {
    const js = expression.replace(/^\$\{\{|\}\}$/g, "").replace(/needs\.([a-z-]+)\./g, 'needs["$1"].').replace(/ (!=|==) /g, " $1= ");
    return new Function("needs", "github", "cancelled", "vars", `return ${js}`)(needs, { event_name: event }, () => cancelled, vars);
  };
  const folded = (job, key) => jobs[job].match(new RegExp(`^    ${key}: >-\\n((?:      .+\\n)+)`, "m"))[1].trim().replace(/\n\s+/g, " ");

  test("a platform job is skipped on a pull request only by the plan's exact 'false', and fails behind a red lane", () => {
    for (const job of PLATFORMS) {
      assert.match(jobs[job], new RegExp(`^    needs: \\[${Object.keys(LANES).join(", ")}\\]$`, "m"));
      assert.match(jobs["linux-go"], new RegExp(`^      ${job}: \\$\\{\\{ steps\\.plan\\.outputs\\.${job} \\}\\}$`, "m"));
      const needs = (answer, results = {}) =>
        Object.fromEntries(Object.keys(LANES).map(lane => [lane, { result: results[lane] ?? "success", outputs: { [job]: answer } }]));
      const runs = state => evaluate(folded(job, "if"), state);
      const image = state => evaluate(folded(job, "runs-on"), state);
      const refuse = condition(steps(job)[0]);
      assert.match(steps(job)[0], /\n          exit 1\n/);

      for (const event of ["pull_request", "push"]) {
        assert.equal(runs({ event, needs: needs("true") }), true);
        assert.equal(image({ event, needs: needs("true") }), `${job}-latest`);
        assert.equal(evaluate(refuse, { event, needs: needs("true") }), false);
        assert.equal(runs({ event, needs: needs("false") }), false);
        assert.equal(runs({ event, needs: needs("true"), cancelled: true }), false, "a superseded run must not wait for a runner");
        for (const answer of [undefined, "", "False"]) assert.equal(runs({ event, needs: needs(answer) }), true, `${answer}`);
      }
      for (const lane of Object.keys(LANES)) {
        for (const result of ["failure", "cancelled", "skipped"]) {
          const red = needs("true", { [lane]: result });
          assert.equal(runs({ event: "pull_request", needs: red }), true, `${lane} ${result}: skipped, which counts as passed`);
          assert.equal(image({ event: "pull_request", needs: red }), "ubuntu-latest");
          assert.equal(evaluate(refuse, { event: "pull_request", needs: red }), true);
          // Nothing merges on main's checks, and a lane replaced in the queue, or not run daily, is no failure.
          assert.equal(runs({ event: "push", needs: red }), false);
        }
      }
    }
  });

  test("MACOS_ON_PR=after-merge leaves macOS out of pull requests and of nothing else, and no other value does", () => {
    const needs = Object.fromEntries(Object.keys(LANES).map(lane => [lane, { result: "success", outputs: { macos: "true", windows: "true" } }]));
    const runs = (job, event, value) => evaluate(folded(job, "if"), { event, needs, vars: { MACOS_ON_PR: value } });
    assert.equal(runs("macos", "pull_request", "after-merge"), false);
    for (const event of ["push", "schedule", "workflow_dispatch"]) assert.equal(runs("macos", event, "after-merge"), true, event);
    assert.equal(runs("windows", "pull_request", "after-merge"), true);
    // GitHub ignores case when it compares strings, which evaluate() does not, so no spelling is tried here.
    for (const value of ["", undefined, "true", "after-merge "]) assert.equal(runs("macos", "pull_request", value), true, `${value}`);
  });

  // The jobs themselves are the required checks, so a deleted or softened check is a green one.
  test("each required job still runs its main checks, and nothing in it can fail quietly", () => {
    const CHECKS = {
      "linux-go": ["run: scripts/test.sh --suite go --fresh\n", "run: scripts/test.sh --suite go --fresh --race\n", "GOOS=darwin", "run: scripts/ci-govulncheck.sh\n"],
      "linux-extension": ["run: bun test --parallel\n", "typecheck.sh\n", "set -o pipefail\n          go run ./cmd/autofill-eval"],
      "linux-app": ["cargo clippy", "run: app/scripts/ci-tests.sh\n", "run: app/scripts/build.sh --debug --test\n"],
      macos: ["scripts/test.sh --suite go --fresh\n", "app/scripts/ci-tests.sh\n", "run: app/scripts/build.sh --debug --test\n", "scripts/test.sh --suite swift\n", "[ -s tmp/test-runs/latest/swift-skips.txt ]"],
      windows: ["run: cargo test --locked"],
    };
    assert.deepEqual(Object.keys(CHECKS), [...Object.keys(LANES), ...PLATFORMS]);
    for (const [job, wanted] of Object.entries(CHECKS)) {
      for (const text of wanted) assert.ok(jobs[job].includes(text), `${job} no longer runs ${text}`);
      // A name or a matrix would change the check's name, and protection would wait for the old one for ever.
      assert.doesNotMatch(jobs[job], /continue-on-error|^    (name|strategy):/m, job);
      for (const step of steps(job).filter(step => /\|\| true/.test(step))) assert.match(condition(step), /^failure\(\)/, step);
    }
    let asked = 0;
    for (const step of steps("macos").filter(step => /outputs\.macos_/.test(step))) {
      const target = /--suite swift|DMAC_APP|swift --version/.test(step) ? "macos_swift" : /app\/scripts|rustup/.test(step) ? "macos_app" : "macos_go";
      assert.equal(condition(step), `\${{ !cancelled() && steps.bootstrap.outcome == 'success' && steps.plan.outputs.${target} != 'false' }}`, step);
      asked++;
    }
    assert.equal(asked, 8);
  });

  test("a red main is reported by a job that waits for every other and may write issues", () => {
    const report = jobs["report-red-main"];
    assert.match(report, /^    needs: \[linux-go, linux-extension, linux-app, macos, windows\]\n    if: failure\(\) && github\.event_name != 'pull_request' && github\.ref == 'refs\/heads\/main'$/m);
    assert.match(report, /^      issues: write$/m);
  });

  test("every action is pinned to a commit, and no workflow starts with more than read access", () => {
    for (const name of readdirSync(join(REPO_ROOT, ".github/workflows"))) {
      const text = read(`.github/workflows/${name}`);
      for (const [line] of text.matchAll(/^.*\buses: .*$/gm)) assert.match(line, /uses: [\w./-]+@[0-9a-f]{40} # v\d/, name);
      assert.match(text, /^permissions:( \{\}|\n  contents: read)$/m, name);
    }
  });

  test("the steps that can hang have a limit inside the job's", () => {
    for (const job of [...Object.keys(LANES), ...PLATFORMS]) {
      const limits = [...jobs[job].matchAll(/^        timeout-minutes: (\d+)$/gm)].map(m => Number(m[1]));
      const whole = Number(jobs[job].match(/^    timeout-minutes: (\d+)$/m)[1]);
      assert.ok(limits.length > 0, job);
      assert.ok(limits.reduce((a, b) => a + b) < whole, `${job}: ${limits} in ${whole}`);
    }
  });

  test("no job or step uses always(), which would keep a superseded run alive", () => {
    for (const name of readdirSync(join(REPO_ROOT, ".github/workflows")).filter(file => /^(ci|cancel-closed-pr-runs)\.yml$/.test(file))) {
      assert.doesNotMatch(read(`.github/workflows/${name}`).replace(/^\s*#.*$/gm, ""), /always\(\)/, name);
    }
  });

  test("the plan is the first thing each lane does, and every later step is left out only by an exact 'false'", () => {
    for (const [lane, target] of Object.entries(LANES)) {
      const all = steps(lane);
      const at = all.findIndex(step => /^name: Plan\n/.test(step));
      assert.match(all[at], /^\s*id: plan$/m);
      assert.equal(condition(all[at]), undefined);
      assert.ok(at <= 2, lane);
      for (const step of all.slice(0, at)) assert.equal(condition(step), undefined, step);
      assert.ok(all.length - at > 5, `${lane}: the steps were not parsed`);
      for (const step of all.slice(at + 1)) {
        const when = condition(step);
        const known =
          when === `steps.plan.outputs.${target} != 'false'` ||
          when === `\${{ !cancelled() && steps.plan.outputs.${target} != 'false' }}` ||
          when === "failure()" ||
          /^steps\.plan\.outputs\.(app_lint|audit_go|audit_bun) != 'false'$/.test(when) ||
          /^github\.ref == 'refs\/heads\/main' && steps\.\w+\.outputs\.cache-hit != 'true'$/.test(when);
        assert.ok(known, `${lane}: unexpected condition ${when} on\n${step}`);
      }
    }
  });

  test("every target is asked about, by name, and no other name is", () => {
    const asked = new Set([...yaml.matchAll(/steps\.plan\.outputs\.(\w+)/g)].map(m => m[1]));
    // windows has one target and no steps of its own to choose between.
    assert.deepEqual([...asked].sort(), [...TARGETS.filter(t => t !== "windows_app"), ...Object.keys(PLATFORM_JOBS)].sort());
    assert.doesNotMatch(code, /(plan|linux-go)\.outputs\.\w+ == /);
  });

  test("the plan gets a pull request's merge commit with its base", () => {
    for (const job of [...Object.keys(LANES), "macos"]) assert.match(steps(job).find(step => step.includes("actions/checkout@")), /fetch-depth: 2$/m, job);
  });

  test("tests run uncached, and only main saves a cache", () => {
    for (const line of code.match(/^.*test\.sh --suite go.*$/gm)) assert.match(line, / --fresh/);
    for (const line of code.match(/^.*\bgo (-C \w+ )?test .*$/gm)) assert.match(line, / -count=1 /);
    assert.doesNotMatch(code, /uses: actions\/cache@/);
    const saves = Object.keys(jobs).filter(job => job !== "report-red-main").flatMap(steps).filter(step => step.includes("actions/cache/save@"));
    assert.ok(saves.length >= 4);
    for (const step of saves) assert.match(condition(step), /^github\.ref == 'refs\/heads\/main' && /);
    assert.equal((code.match(/actions\/setup-go@/g) ?? []).length, (code.match(/^ +cache: false$/gm) ?? []).length);
  });

  test("pull requests replace their own run, and main queues per job without cancelling", () => {
    assert.match(code, /^concurrency:\n  group: ci-\$\{\{ github\.event\.pull_request\.number \|\| github\.run_id \}\}\n  cancel-in-progress: \$\{\{ github\.event_name == 'pull_request' \}\}$/m);
    for (const job of [...Object.keys(LANES), ...PLATFORMS]) {
      assert.ok(
        jobs[job].includes(`      group: ci-${job}-\${{ github.event_name == 'pull_request' && github.run_id || github.ref }}-\${{ github.event.schedule || 'full' }}\n`),
        job,
      );
      assert.doesNotMatch(jobs[job], /cancel-in-progress/, job);
    }
  });

  test("closing a pull request joins its run's group and needs no runner", () => {
    const closed = read(".github/workflows/cancel-closed-pr-runs.yml");
    // Not pull_request: GitHub starts no such run while the pull request has a conflict.
    assert.match(closed, /^  pull_request_target:\n    branches: \[main\]\n    types: \[closed\]$/m);
    assert.match(closed, /^  group: ci-\$\{\{ github\.event\.pull_request\.number \}\}\n  cancel-in-progress: true$/m);
    assert.match(closed, /^permissions: \{\}$/m);
    const ids = [...closed.slice(closed.indexOf("\njobs:\n")).matchAll(/^  ([a-z-]+):\n    if: false$/gm)].map(m => m[1]);
    assert.deepEqual(ids, ["closed"]);
  });

  test("only pull requests into main run, and no other workflow answers under a required name", () => {
    assert.match(code, /^  pull_request:\n    branches: \[main\]\n  push:\n    branches: \[main\]$/m);
    const required = [...Object.keys(LANES), ...PLATFORMS];
    for (const name of readdirSync(join(REPO_ROOT, ".github/workflows")).filter(file => file !== "ci.yml")) {
      const other = read(`.github/workflows/${name}`);
      for (const id of required) assert.doesNotMatch(other, new RegExp(`^  ${id}:$|^    name: ["']?${id}["']?$`, "m"), name);
    }
  });

  test("the pinned Bun is required in ci.yml and security.yml", () => {
    for (const wf of [CI, ".github/workflows/security.yml"]) {
      assert.match(read(wf), /bun-version-file: \.bun-version/, wf);
      // typecheck.sh tolerates a patch difference for local use, so CI has to insist on the exact release itself.
      assert.match(read(wf), /- name: Require the pinned Bun\n(?:        if: .+\n)?        run: test "\$\(bun --version\)" = "\$\(cat \.bun-version\)"\n/, wf);
    }
  });
});

describe("auto-merge leaves the pipeline's own files to the owner", () => {
  const pattern = new RegExp(read(".github/workflows/auto-merge.yml").match(/^          HELD_FILES: '(.+)'$/m)[1]);

  test("every gate file, every script a required job runs and every list of dependencies is held", () => {
    const scripts = [...read(CI).matchAll(/\b((?:app\/|extension\/)?scripts\/[\w.-]+\.(?:sh|mjs))\b/g)].map(m => m[1]);
    assert.ok(scripts.length > 10);
    // These print a crash report; a pull request that changes one is tested like any other.
    const free = ["scripts/crash-report.mjs", "scripts/crash-report.test.mjs"];
    const pins = ["go.mod", "decide/go.mod", "rkb/go.mod", "scripts/deps.lock", ".bun-version", "extension/package.json", "extension/bun.lock",
      "app/Cargo.toml", "app/Cargo.lock", "app/crates/vani-kit/Cargo.toml", "app/engine/Cargo.toml", "app/engine/Cargo.lock"];
    for (const pin of pins) assert.ok(existsSync(join(REPO_ROOT, pin)), pin);
    const open = [...new Set([...GATE_FILES, ...scripts, "scripts/release.sh", ...pins])].filter(file => existsSync(join(REPO_ROOT, file)) && !pattern.test(file) && !free.includes(file));
    assert.deepEqual(open, []);
  });

  test("ordinary files are not held", () => {
    for (const file of ["internal/posting/posting.go", "scripts/demo.sh", "app/crates/vani-kit/src/lib.rs", "docs/CI.md", "extension/src/bank.ts"]) {
      assert.doesNotMatch(file, pattern);
    }
  });
});

describe("ci-retry.sh", () => {
  /** Runs it on a command that exits with `codes` in turn. */
  function retry(...codes) {
    const dir = mkdtempSync(join(tmpdir(), "vani-retry-"));
    try {
      const summary = join(dir, "summary");
      const script = `n=$(cat "$1/n" 2>/dev/null || echo 0); echo $((n + 1)) > "$1/n"; shift; shift $n; exit $1`;
      const res = spawnSync(join(REPO_ROOT, "scripts/ci-retry.sh"), ["a b", "bash", "-c", script, "-", dir, ...codes.map(String)], {
        encoding: "utf8",
        timeout: 10_000,
        env: { PATH: process.env.PATH, GITHUB_STEP_SUMMARY: summary, GITHUB_OUTPUT: join(dir, "output") },
      });
      const runs = Number(readFileSync(join(dir, "n"), "utf8"));
      const output = existsSync(join(dir, "output")) ? readFileSync(join(dir, "output"), "utf8") : "";
      return { ...res, runs, output, summary: existsSync(summary) ? readFileSync(summary, "utf8") : "" };
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }

  test("a pass runs once and says nothing", () => {
    const res = retry(0, 1);
    assert.deepEqual([res.status, res.runs, res.stdout, res.summary, res.output], [0, 1, "", "", ""]);
  });

  test("a pass on the second try passes, and is reported as flaky", () => {
    const res = retry(3, 0);
    assert.deepEqual([res.status, res.runs, res.output], [0, 2, "flaky=true\n"]);
    assert.match(res.stdout, /^::warning title=Flaky: a b::failed once \(exit 3\)/m);
    assert.match(res.summary, /Flaky:\*\* a b failed once/);
  });

  test("two failures fail with the second status, and there is no third try", () => {
    const res = retry(3, 4, 0);
    assert.deepEqual([res.status, res.runs, res.summary], [4, 2, ""]);
  });

  test("a call without a command fails", () => {
    for (const args of [[], ["name"]]) assert.equal(spawnSync(join(REPO_ROOT, "scripts/ci-retry.sh"), args).status, 2);
  });
});

describe("ci-tests.sh and ci-govulncheck.sh", () => {
  /** Runs a script with fakes of the named tools first on PATH. */
  function withFakes(script, fakes) {
    const dir = mkdtempSync(join(tmpdir(), "vani-ci-"));
    try {
      mkdirSync(join(dir, "bin"));
      for (const [name, body] of Object.entries(fakes)) writeFileSync(join(dir, "bin", name), `#!/bin/bash\n${body}\n`, { mode: 0o755 });
      return spawnSync("bash", [join(REPO_ROOT, script)], { encoding: "utf8", timeout: 10_000, env: { PATH: `${dir}/bin:${process.env.PATH}`, RUNNER_TEMP: dir, FAKE: dir } }).status;
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }

  test("a failed or unrun Rust test fails, a clean run passes", () => {
    for (const [body, want] of [["echo ok", 0], ["echo ok; exit 101", 101], ["echo 'SKIPPED: no vani'", 1]])
      assert.equal(withFakes("app/scripts/ci-tests.sh", { cargo: body }), want, body);
  });

  test("a finding in any one module fails the scan", () => {
    const go = 'case "$1" in env) echo "$FAKE" ;; esac';
    assert.equal(withFakes("scripts/ci-govulncheck.sh", { go, govulncheck: "exit 0" }), 0);
    for (const at of ["./...", "-C decide", "-C rkb"])
      assert.equal(withFakes("scripts/ci-govulncheck.sh", { go, govulncheck: `case "$*" in "${at}"*) exit 3 ;; esac` }), 3, at);
  });
});

describe("changed paths from git", () => {
  const env = { PATH: process.env.PATH, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" };

  /**
   * A scratch repository holding the real script and path table. `change` is committed on a branch off `seed` and
   * merged into a main that has moved on, as GitHub does for a pull request.
   */
  function filtered(seed, change, { args = ["--event", "pull_request"], merge = true, link = false } = {}) {
    const repo = mkdtempSync(join(tmpdir(), "vani-plan-"));
    try {
      const git = (...a) =>
        execFileSync("git", ["-C", repo, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", ...a], {
          encoding: "utf8",
          env,
          stdio: ["ignore", "pipe", "ignore"],
        });
      const write = (rel, text = `${rel}\n`.repeat(20)) => {
        mkdirSync(join(repo, dirname(rel)), { recursive: true });
        writeFileSync(join(repo, rel), text);
      };
      mkdirSync(join(repo, "scripts"), { recursive: true });
      cpSync(join(REPO_ROOT, "scripts/ci-plan.mjs"), join(repo, "scripts/ci-plan.mjs"));
      mkdirSync(join(repo, ".github"), { recursive: true });
      cpSync(join(REPO_ROOT, PATHS_FILE), join(repo, PATHS_FILE));
      git("init", "-q", "-b", "main");
      for (const rel of seed) write(rel);
      git("add", "-A");
      git("commit", "-qm", "base");
      git("checkout", "-qb", "topic");
      change({ git, write, repo });
      git("add", "-A");
      git("commit", "-qm", "change", "--allow-empty");
      git("checkout", "-q", "main");
      write("extension/someone-else.ts"); // main moved on after the branch was cut; not this pull request's change
      git("add", "-A");
      git("commit", "-qm", "main moved");
      if (merge) git("merge", "-q", "--no-ff", "-m", "merge", "topic");
      if (link) symlinkSync(join(repo, "scripts"), join(repo, ".git/linked"));
      const output = join(repo, ".git/plan-output");
      const script = join(repo, link ? ".git/linked" : "scripts", "ci-plan.mjs");
      const res = spawnSync(process.execPath, [script, ...args, "--github-output", output], { encoding: "utf8", env, timeout: 30_000 });
      if (res.status !== 0) return { status: res.status, stderr: res.stderr, wrote: existsSync(output) };
      const flags = Object.fromEntries(readFileSync(output, "utf8").trim().split("\n").map(line => line.split("=")));
      return { status: 0, flags, stdout: res.stdout };
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  }

  test("only the pull request's own changes count, not what main gained since", () => {
    const res = filtered([], ({ write }) => write("macos/a.swift"));
    assert.equal(res.flags.macos_swift, "true", res.stdout);
    assert.equal(res.flags.linux_extension, "false", res.stdout);
  });

  test("a file renamed out of a watched directory still runs that directory's tests", () => {
    const res = filtered(["macos/Sources/A.swift"], ({ git, repo }) => {
      git("config", "diff.renames", "true");
      mkdirSync(join(repo, "docs"));
      git("mv", "macos/Sources/A.swift", "docs/A.swift");
    });
    assert.equal(res.flags.macos_swift, "true", res.stdout);
  });

  test("non-ASCII, spaced, padded and newline file names are matched", () => {
    for (const name of ["macos/café.swift", "macos/日本 語.swift", "macos/a\nb/c.swift", "macos/tab\there"]) {
      const res = filtered([], ({ write }) => write(name));
      assert.equal(res.flags.macos_swift, "true", `${JSON.stringify(name)}: ${res.stdout}`);
    }
    // A leading space makes this a different top-level directory, not macos/.
    assert.equal(filtered([], ({ write }) => write(" macos/a.swift")).flags.macos_swift, "false");
  });

  test("an empty diff runs nothing", () => {
    const res = filtered(["README.md"], () => {});
    assert.deepEqual([...new Set(Object.values(res.flags))], ["false"]);
  });

  test("it answers when reached through a symlink, where a silent success would run nothing", () => {
    assert.equal(filtered([], ({ write }) => write("macos/a.swift"), { link: true }).flags.macos_swift, "true");
  });

  test("a commit that is not a merge fails the plan and writes no answer", () => {
    const res = filtered([], ({ write }) => write("macos/a.swift"), { merge: false });
    assert.notEqual(res.status, 0);
    assert.match(res.stderr, /not the 2 of a pull request's merge commit/);
    assert.equal(res.wrote, false);
  });

  test("a push needs no merge commit and runs everything", () => {
    const res = filtered([], () => {}, { merge: false, args: ["--event", "push"] });
    assert.equal(res.flags.macos, "true");
  });

  test("bad arguments fail the plan", () => {
    for (const args of [[], ["--event", ""], ["--event"], ["--files", "a"], ["--toString", "a"]]) {
      assert.notEqual(filtered([], () => {}, { args }).status, 0, JSON.stringify(args));
    }
  });
});
