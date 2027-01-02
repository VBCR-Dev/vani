# CI: what runs, and why it has this shape

One workflow, `.github/workflows/ci.yml`, tests pull requests, `main` and the schedules. `release.yml`, `security.yml`
and `auto-merge.yml` stay separate. `scripts/test.sh` is still the gate you run yourself ([TESTING.md](TESTING.md)).

## The bottleneck is the wait for a runner

Measured over 687 jobs, 2026-12-19 to 2027-01-01:

- A job worked for 0.1 to 27 minutes. It waited up to 24 hours first: a Mac job 505 minutes at the median in the
  December burst, a Linux job up to 160.
- In 84% of the minutes in which a Linux job waited (83% for Mac jobs), **no other Vani job was running**. So Vani was
  not filling the slots itself. GitHub gives an account 20 jobs at once on the Free plan, 5 of them Macs, shared by all its
  repositories; that the others held them is the likely reason, and was not checked.

So a faster test saves minutes and a wait avoided saves hours. Everything below removes waits.

## What a pull request runs

| job | when | what |
|---|---|---|
| `linux-go` | always starts; ends in seconds if no Go input changed | gofmt, vet (Linux, macOS, Windows), Go suite, race detector |
| `linux-extension` | the same, for the extension | typecheck, Bun tests, headless Chromium gate |
| `linux-app` | the same, for the Rust app | clippy and rustfmt if `app/` changed, tests, the hosted app |
| `macos` | after the lanes, if the change can reach it | Go, Rust and Swift suites in one job, each only if needed |
| `windows` | after the lanes, if `app/` changed | compiles the app and its tests |

Branch protection must require these five, by name ([switching over](#switching-over-from-ci-gate)). `.github/ci-paths.json` maps paths to what they reach, and
`scripts/ci-plan.mjs` reads it. A change to the pipeline itself runs everything.

Replayed over the 334 pull requests of 2026-12-15 to 2027-01-01, one push each:

| | before | now |
|---|---|---|
| waits for a runner, one after another | 3.0 | 1.3 (1, or 2 with a Mac) |
| jobs per pull request | 8.5 | 3.3 |
| Mac jobs, all 334 | 480 | 93 |

## The ideas, and where they come from

- **Tests are split into before and after the merge** (Google TAP, Rust's CI). A Go-only change gets Linux before the
  merge and Macs after it. In the replay no pull request had a regression only a Mac would have caught that this rule
  would have let through, though many December Swift results were hidden by a broken build.
- **Left shift.** `GOOS=darwin go vet` on Linux type-checks the files only a Mac builds, in seconds.
- **Main is tested in batches** (TAP's milestones). Each job on `main` has a queue of one: while it runs, only the newest
  waiting commit is kept, so ten merges in a burst cost about two runs. Queues are per job, so a Mac that takes hours does
  not hold up Linux results.
- **Nothing waits just to plan or to add up.** Each lane plans for itself, and the jobs are the required checks. The old
  verdict job had `always()`, so in a superseded run it still waited for a runner while the new push waited behind it,
  282 minutes in one case.
- **Cancelling needs no runner.** Closing a pull request starts a run that joins the concurrency group of its CI run,
  which cancels that, and whose one job is skipped.
- **Linux first.** 64 of 289 Mac jobs ran on commits that had already failed on Linux. When a lane fails, `macos` and
  `windows` fail at once on a Linux runner, without being tested: a skipped check would count as passed.
- **One retry, on Macs only, and loudly** (`scripts/ci-retry.sh`). 13 of 21 Mac-only failures were flaky timing tests. A
  pass on the second try is a warning on the run: treat it as a bug in the test, or a race.
- **Caches hold compiled code, never test results**, and only `main` writes them. The Swift cache's key holds the
  checkout's path: compiled modules carry absolute paths, and renaming the repository broke every restored one.

## Everyday use

Run everything on a branch before its merge, Macs included:

```bash
gh workflow run ci.yml --ref my-branch
```

This run does not hold the merge, and its result does not show on the pull request. A ready pull request merges as soon
as its own checks pass, so make it a draft first, and ready again when the run is green.

When Macs are scarce for days and hold up pull requests on `app/` or `macos/`, move them after the merge, and back:

```bash
gh variable set MACOS_ON_PR --body after-merge
```

```bash
gh variable delete MACOS_ON_PR
```

A pull request that already waits for a Mac keeps waiting. To release it, cancel its run and re-run what did not finish;
`macos` should then be skipped (not yet tried on GitHub; if it asks for a Mac again, push or re-run all jobs):

```bash
gh run cancel RUN_ID
```

```bash
gh run rerun RUN_ID --failed
```

- **Re-run failed jobs only for a flake or a lost runner.** A re-run tests the same merge with the `main` of that time. If
  `main` was broken then, or the checks are older than seven days (GitHub stops accepting them), update the branch
  instead: `gh pr update-branch N`, or for Dependabot the comment `@dependabot rebase`.

- **A red `main` opens the issue "CI is red on main"**, or comments on it. It is the only alarm for a Mac regression of
  a Go-only change, so act on it, and close it when `main` is green. A job GitHub drops after 24 hours in the queue
  counts as cancelled and opens nothing; the release guard still refuses that commit.
- **A busy `main` can go without a Mac run for a while.** `macos` needs all three lanes to pass on one commit, and in a
  burst each lane may keep a different one. The last commit of the burst gets them all, and Monday's run tests everything.
- **A pull request moved from another base to `main`** has no checks until its next push: CI runs only for `main`.
- **Releases** need every job on the exact commit ([RELEASE.md](RELEASE.md)).

## Switching over from `ci-gate`

`main` required the one check `ci-gate`, which no longer exists, so until protection changes nothing merges by itself.
Administrators are not bound by the list and can still merge by hand, so look at the five checks first. Order matters, because auto-merge lands a pull request at once if the list of required checks is ever empty:

1. Wait for the five jobs to pass on the pull request that brings `ci.yml`.
2. As an administrator of the repository, replace the list in one step:

   ```bash
   gh api -X PATCH repos/bharathvbcr/vani/branches/main/protection/required_status_checks --input - <<'JSON'
   {"strict": false, "checks": [
     {"context": "linux-go", "app_id": 15368}, {"context": "linux-extension", "app_id": 15368},
     {"context": "linux-app", "app_id": 15368}, {"context": "macos", "app_id": 15368},
     {"context": "windows", "app_id": 15368}]}
   JSON
   ```

3. Merge that pull request by hand, then update the branch of every other open one, so that it gets the new checks.
4. Once, check that closing cancels: open a draft pull request, close it while its jobs wait, and see that its `ci` run
   ends as cancelled. GitHub does not document this for a run whose only job is skipped.

## The part this repository cannot fix

The pool is the account's. In order of effect:

1. **Move Vani to a free organization.** GitHub counts concurrency per user or organization account, so it should get
   its own 20 jobs and 5 Macs, and a public repository in an organization can use GitHub's merge queue, which batches
   bursts properly. GitHub's docs do not say outright that the pools are separate, so test it first: put a public
   throwaway repository with one Mac and one Linux job in a new organization, and start it while Vani's jobs wait. If it
   starts at once, move. If it waits too, Macs are scarce at GitHub and a move will not help. After a move, check branch
   protection, the `auto-merge` environment and its token, and the apps. One organization for the project; many, to
   multiply the quota, would invite trouble with GitHub's terms.
2. **Give the busiest other repositories the same treatment**: cancel superseded runs, no nightly when nothing changed,
   Macs only when needed.
3. **A paid plan does not add Macs**: Pro and Team have 40 and 60 jobs, still 5 Macs.

## Considered and left out

- **Caching test results** (Bazel's idea, through Go's test cache). Several packages run `go build` or read files the
  cache does not see, so it could replay a pass over a broken tree. It saves minutes, not waits.
- **A home-made merge train.** 5 of 22 complete gate runs failed; at that rate a batch of 14 passes about 3% of the
  time, and each split waits for runners again. Bursts also conflict in ways a script cannot settle.
- **A self-hosted Mac.** GitHub advises against one on a public repository, and the owner's Mac holds the owner's keys.
- **A `ci-gate` job skipped when all is well.** It saves the wait too, but one more thing has to be right for a green
  check to mean that the tests ran.
