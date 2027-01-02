import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { describe, test } from "node:test";
import { problems, REQUIRED_JOBS, REQUIRED_WORKFLOW } from "./release-guard.mjs";

const SHA = "a".repeat(40);
const run = (over = {}) => ({
  id: 1, head_sha: SHA, head_branch: "main", event: "push", run_number: 1, status: "completed", conclusion: "success",
  html_url: "https://example.test/run", ...over,
});
/** A run's jobs, all passed unless `over` names another conclusion; null leaves the job out. */
const jobs = (over = {}) =>
  REQUIRED_JOBS.filter(name => over[name] !== null).map(name => ({ name, conclusion: over[name] ?? "success" }));
const dailyOnly = { "linux-extension": "skipped", "linux-app": "skipped", macos: "skipped", windows: "skipped" };

// api answers as GitHub would; `runs` is the list of ci.yml runs and `jobsOf` maps a run id to its jobs.
const api = ({ compare = { ahead_by: 0 }, runs = [run()], jobsOf = {} } = {}) => async path => {
  const id = path.match(/^actions\/runs\/(\d+)\/jobs\?/)?.[1];
  const answer = path.startsWith("compare/") ? compare
    : id ? (id in jobsOf ? jobsOf[id] : { jobs: jobs() })
    : { workflow_runs: runs };
  if (answer instanceof Error) throw answer;
  return answer;
};
const refusal = async (opts, want) => {
  const found = await problems(SHA, api(opts));
  assert.equal(found.length, 1, found.join("\n"));
  assert.match(found[0], want);
};

describe("release guard", () => {
  test("accepts a commit on main whose jobs all passed", async () => {
    assert.deepEqual(await problems(SHA, api()), []);
  });

  test("refuses a commit that is not on main", () => refusal({ compare: { ahead_by: 2 } }, /^not-on-main: .* 2 commit/));

  test("refuses any required job that failed, was cancelled, timed out, was skipped or is missing", async () => {
    for (const name of REQUIRED_JOBS) {
      for (const conclusion of ["failure", "cancelled", "timed_out", "skipped", "neutral", null]) {
        await refusal({ jobsOf: { 1: { jobs: jobs({ [name]: conclusion }) } } }, new RegExp(`^ci\\.yml: ${name} `));
      }
    }
  });

  test("a green run that only skipped is not a pass", () =>
    refusal({ jobsOf: { 1: { jobs: jobs(Object.fromEntries(REQUIRED_JOBS.map(name => [name, "skipped"]))) } } }, /linux-go did not run.*windows did not run/));

  test("the daily run, which skips most jobs, neither hides nor replaces the push's results", async () => {
    const runs = [run({ id: 2, run_number: 2, event: "schedule" }), run()];
    const daily = { jobs: jobs(dailyOnly) };
    assert.deepEqual(await problems(SHA, api({ runs, jobsOf: { 2: daily } })), []);
    await refusal({ runs, jobsOf: { 2: daily, 1: { jobs: jobs({ macos: "failure" }) } } }, /macos failure/);
    await refusal({ runs: [runs[0]], jobsOf: { 2: daily } }, /macos did not run on this commit/);
    await refusal({ runs, jobsOf: { 2: { jobs: jobs({ ...dailyOnly, "linux-go": "failure" }) } } }, /linux-go failure/);
  });

  test("refuses while a run has not finished", async () => {
    for (const status of ["queued", "in_progress"]) {
      await refusal({ runs: [run({ status, conclusion: null })] }, /not finished/);
    }
  });

  test("refuses a missing run, and does not count another commit's, branch's or a pull request's run", async () => {
    await refusal({ runs: [] }, /no run on main/);
    await refusal({ runs: [run({ head_sha: "b".repeat(40) })] }, /no run on main/);
    await refusal({ runs: [run({ head_branch: "v0.1.0" })] }, /no run on main/);
    await refusal({ runs: [run({ event: "pull_request" })] }, /no run on main/);
  });

  test("the latest run decides, whatever the order", async () => {
    const newer = run({ id: 2, run_number: 2 });
    const red = { jobs: jobs({ macos: "failure" }) };
    for (const runs of [[newer, run()], [run(), newer]]) {
      assert.deepEqual(await problems(SHA, api({ runs, jobsOf: { 1: red } })), []);
      await refusal({ runs, jobsOf: { 2: red } }, /macos failure/);
    }
  });

  test("an API error or a malformed answer refuses", async () => {
    await refusal({ compare: new Error("HTTP 500") }, /^not-on-main: could not check \(HTTP 500\)/);
    await refusal({ compare: {} }, /could not check/);
    await refusal({ runs: null }, /^ci\.yml: could not check/);
    await refusal({ jobsOf: { 1: {} } }, /^ci\.yml: could not check/);
    await refusal({ jobsOf: { 1: new Error("HTTP 502") } }, /could not check \(HTTP 502\)/);
  });

  test("a value that is not a commit id is refused without asking GitHub", async () => {
    const get = () => assert.fail("asked GitHub");
    for (const sha of [undefined, "", "main", "../x", SHA.slice(1)]) assert.equal((await problems(sha, get)).length, 1);
  });
});

describe("release workflow wiring", () => {
  const workflowsDir = new URL("../.github/workflows/", import.meta.url);
  const read = name => readFileSync(new URL(name, workflowsDir), "utf8");
  const unfilteredMainPush = /^  push:\n    branches:(?: \[main\]|\n      - main)\n(?!    )/m;

  test("the required workflow is the one that runs on every push to main", () => {
    const unfiltered = readdirSync(workflowsDir)
      .filter(name => name.endsWith(".yml") || name.endsWith(".yaml"))
      .filter(name => unfilteredMainPush.test(read(name)));
    assert.deepEqual(unfiltered, [REQUIRED_WORKFLOW]);
  });

  test("every job of it is required, but for the one that reports a red main", () => {
    const yaml = read(REQUIRED_WORKFLOW);
    const ids = [...yaml.slice(yaml.indexOf("\njobs:\n")).matchAll(/^  ([A-Za-z0-9_-]+):$/gm)].map(m => m[1]);
    assert.deepEqual(ids.filter(id => id !== "report-red-main"), REQUIRED_JOBS);
    // A display name would become the job's name in the API, and in branch protection.
    assert.doesNotMatch(yaml.slice(yaml.indexOf("\njobs:\n")), /^    name:/m);
  });

  test("a release never restores a cache, which code merged earlier could have filled", () => {
    const yaml = read("release.yml");
    assert.doesNotMatch(yaml, /uses: actions\/cache/);
    const setups = yaml.match(/uses: actions\/setup-go@/g) ?? [];
    assert.ok(setups.length > 0);
    assert.equal((yaml.match(/^ +cache: false/gm) ?? []).length, setups.length);
    // setup-bun restores the bun binary from the cache unless told not to.
    assert.equal((yaml.match(/^ +no-cache: true\b/gm) ?? []).length, yaml.match(/uses: oven-sh\/setup-bun@/g).length);
  });

  test("a tag push runs the guard in the job that publishing depends on", () => {
    const yaml = read("release.yml");
    const validate = yaml.slice(yaml.indexOf("\n  validate:"), yaml.indexOf("\n  build:"));
    assert.match(validate, /if: github\.event_name == 'push'\n(?:        .*\n)*        run: node scripts\/release-guard\.mjs$/m);
    assert.match(yaml, /^    needs: \[validate, build\]$/m);
  });
});
