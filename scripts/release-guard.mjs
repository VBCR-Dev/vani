// Refuses a tag release unless the tagged commit is on main and its checks on main passed.
// Used by .github/workflows/release.yml; every doubt (no run, unfinished run, API error) refuses.
//   GITHUB_REPOSITORY=owner/repo GITHUB_SHA=<commit> GH_TOKEN=<read token> node scripts/release-guard.mjs
import { pathToFileURL } from "node:url";

// The pipeline that runs on every push to main, and the jobs of it that must have passed on the tagged commit. A run's
// own conclusion is not enough: the daily schedule runs linux-go alone and is green with the rest skipped.
// security.yml is left out: it runs only when dependency files change.
export const REQUIRED_WORKFLOW = "ci.yml";
export const REQUIRED_JOBS = ["linux-go", "linux-extension", "linux-app", "macos", "windows"];

// The events that test main itself. A pull request's run is not evidence, even from a fork's branch named main.
const MAIN_EVENTS = ["push", "schedule", "workflow_dispatch"];

const REQUEST_TIMEOUT_MS = 30_000;

// problems returns the reasons to refuse `sha`; `get` maps an API path under the repository to parsed JSON.
export async function problems(sha, get) {
  if (!/^[0-9a-f]{40}$/.test(sha ?? "")) return [`commit: ${JSON.stringify(sha)} is not a full commit id`];
  const out = [];
  const attempt = async (label, check) => {
    try {
      const reason = await check();
      if (reason) out.push(`${label}: ${reason}`);
    } catch (err) {
      out.push(`${label}: could not check (${err.message})`);
    }
  };

  // ahead_by counts commits reachable from sha but not from main: 0 means main contains it.
  await attempt("not-on-main", async () => {
    const { ahead_by } = await get(`compare/main...${sha}`);
    if (!Number.isInteger(ahead_by)) throw new Error("no ahead_by in the comparison");
    return ahead_by === 0 ? "" : `${sha} has ${ahead_by} commit(s) that main does not`;
  });

  await attempt(REQUIRED_WORKFLOW, async () => {
    const { workflow_runs } = await get(`actions/workflows/${REQUIRED_WORKFLOW}/runs?branch=main&head_sha=${sha}&per_page=100`);
    if (!Array.isArray(workflow_runs)) throw new Error("no workflow_runs in the answer");
    const runs = workflow_runs
      .filter(r => r.head_sha === sha && r.head_branch === "main" && MAIN_EVENTS.includes(r.event))
      .sort((a, b) => b.run_number - a.run_number);
    if (runs.length === 0) return "no run on main for this commit";

    // For each job the newest run that did not skip it decides.
    const missing = new Set(REQUIRED_JOBS);
    const bad = [];
    for (const run of runs) {
      if (missing.size === 0) break;
      if (run.status !== "completed") return `not finished (${run.status}): ${run.html_url}`;
      const { jobs } = await get(`actions/runs/${run.id}/jobs?filter=latest&per_page=100`);
      if (!Array.isArray(jobs)) throw new Error("no jobs in the answer");
      for (const name of [...missing]) {
        const found = jobs.filter(job => job.name === name && job.conclusion !== "skipped");
        if (found.length === 0) continue;
        missing.delete(name);
        if (found.some(job => job.conclusion !== "success")) bad.push(`${name} ${found.map(job => job.conclusion).join(", ")}: ${run.html_url}`);
      }
    }
    for (const name of missing) bad.push(`${name} did not run on this commit`);
    return bad.join("; ");
  });
  return out;
}

async function main() {
  const { GITHUB_REPOSITORY: repo, GITHUB_SHA: sha, GH_TOKEN: token } = process.env;
  if (!repo || !token) throw new Error("GITHUB_REPOSITORY and GH_TOKEN are required");
  const get = async path => {
    const res = await fetch(`https://api.github.com/repos/${repo}/${path}`, {
      headers: { accept: "application/vnd.github+json", authorization: `Bearer ${token}` },
      signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return res.json();
  };
  const found = await problems(sha, get);
  if (found.length > 0) {
    console.error(`release: refusing ${sha}:\n${found.map(p => `  - ${p}`).join("\n")}`);
    console.error(`If a job did not finish or a newer merge took its place, run "gh workflow run ${REQUIRED_WORKFLOW} --ref main" while the commit is main's newest, then re-run this workflow's failed jobs.`);
    process.exit(1);
  }
  console.log(`release: ${sha} is on main and passed ${REQUIRED_JOBS.join(", ")}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch(err => {
    console.error(`release: refusing: ${err.message}`);
    process.exit(1);
  });
}
