import { test, expect } from "@playwright/test";
import { readFileSync } from "node:fs";

/** Fail the test on any console error or uncaught exception. */
function watchErrors(page) {
  const errors = [];
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
  page.on("pageerror", (e) => errors.push(e.message));
  return errors;
}

test("overview renders the Geomean and every benchmark", async ({ page }) => {
  const errors = watchErrors(page);
  await page.goto("./");
  await expect(page.locator("#geomean canvas")).toHaveCount(1);
  await expect(page.locator("#grid .card")).toHaveCount(2);
  await expect(page.locator("#grid canvas")).toHaveCount(2);
  await page.screenshot({ path: "test-results/overview.png", fullPage: true });
  expect(errors).toEqual([]);
});

test("microbenchmarks have a collapsed section of their own", async ({ page }) => {
  const errors = watchErrors(page);
  await page.goto("./");
  const section = page.locator("#microbenchmarks");
  await expect(section).toBeVisible();
  // One group per bench target, closed, so nothing is drawn yet.
  const groups = section.locator("details");
  await expect(groups).toHaveCount(2);
  await expect(groups.first().locator("summary")).toHaveText("call (1)");
  await expect(section.locator("canvas")).toHaveCount(0);
  // Not mixed into the benchmarks' grid, nor the Geomean.
  await expect(page.locator("#grid .card")).toHaveCount(2);

  await groups.first().locator("summary").click();
  const card = groups.first().locator(".card");
  await expect(card.locator("h3")).toHaveText("sync/no-hook/core - host-to-wasm - typed - nop");
  await expect(card.locator("canvas")).toHaveCount(1);
  // Microbenchmarks are all execution: another phase still plots them.
  await page.getByLabel("Phase").selectOption("compilation");
  await expect(groups.first()).toHaveAttribute("open", "");
  await expect(card.locator("canvas")).toHaveCount(1);
  await page.screenshot({ path: "test-results/overview-micro.png", fullPage: true });

  await card.click();
  await expect(page).toHaveURL(/benchmark\.html\?m=call%2Fsync%2Fno-hook%2Fcore\+-\+host-to-wasm\+-\+typed\+-\+nop$/);
  await expect(page.locator("#title")).toHaveText("call/sync/no-hook/core - host-to-wasm - typed - nop");
  await expect(page.locator("#plots canvas")).toHaveCount(1);
  await expect(page.locator("#plots h2")).toHaveText("execution");
  await page.screenshot({ path: "test-results/microbenchmark.png", fullPage: true });
  expect(errors).toEqual([]);
});

test("run page lists microbenchmark changes separately", async ({ page }) => {
  const errors = watchErrors(page);
  await page.goto("run.html?run=00006");
  const micro = page.locator("#micro-changes");
  await expect(micro.locator("tbody tr")).toHaveCount(2);
  await expect(page.locator("#changes")).not.toContainText("host-to-wasm");
  const row = micro.locator("tbody tr", { hasText: "host-to-wasm" });
  await expect(row.locator("td").nth(3)).toHaveText("+2.00%");
  await expect(row.locator("a")).toHaveAttribute("href", "benchmark.html?m=call%2Fsync%2Fno-hook%2Fcore+-+host-to-wasm+-+typed+-+nop");
  await expect(page.locator("#summary")).toContainText("microbenchmarks.csv.gz");
  await expect(page.locator("#summary")).toContainText("iteration 3: exit status: 101: boom");
  await expect(page.locator("#summary")).toContainText("Unmeasured microbenchmarks");
  await expect(page.locator("#summary")).toContainText("host-to-wasm - typed - new: no wasmtime-bench dump; does it time with wasmtime_bench_util::Timer?");
  await page.screenshot({ path: "test-results/run-micro.png", fullPage: true });
  expect(errors).toEqual([]);
});

test("runs without microbenchmarks have no section for them", async ({ page }) => {
  await page.goto("run.html?run=00003");
  await expect(page.locator("#changes tbody tr")).toHaveCount(9);
  await expect(page.locator("#microbenchmarks")).toBeHidden();
  await expect(page.locator("#summary")).not.toContainText("microbenchmarks.csv.gz");
});

test("changing a selector updates the URL", async ({ page }) => {
  const errors = watchErrors(page);
  await page.goto("./");
  await expect(page.locator("#geomean canvas")).toHaveCount(1);
  await page.getByLabel("Phase").selectOption("compilation");
  await expect(page).toHaveURL(/\?phase=compilation$/);
  await page.getByLabel("Metric").selectOption("instructions-retired");
  await expect(page).toHaveURL(/phase=compilation&metric=instructions-retired/);
  await page.getByLabel("relative to first visible point").check();
  await expect(page).toHaveURL(/rel=1/);
  await expect(page.locator("#geomean canvas")).toHaveCount(1);
  expect(errors).toEqual([]);
});

test("benchmark page has a plot per phase", async ({ page }) => {
  const errors = watchErrors(page);
  await page.goto("benchmark.html?b=bz2-benchmark&metric=virtual-cycles");
  await expect(page.locator("#title")).toHaveText("bz2/benchmark.wasm");
  await expect(page.locator("#plots canvas")).toHaveCount(3);
  await page.screenshot({ path: "test-results/benchmark.png", fullPage: true });
  expect(errors).toEqual([]);
});

test("run page shows metadata and changes", async ({ page }) => {
  const errors = watchErrors(page);
  await page.goto("run.html?run=00003");
  await expect(page.locator("#title")).toHaveText("Run 00003");
  await expect(page.locator("#changes tbody tr")).toHaveCount(9);
  await expect(page.locator("#changes tbody tr").first()).toContainText("Geomean");
  await page.getByRole("button", { name: /Benchmark/ }).click();
  await page.screenshot({ path: "test-results/run.png", fullPage: true });
  expect(errors).toEqual([]);
});

test("run page lists each shard's host", async ({ page }) => {
  const errors = watchErrors(page);
  await page.goto("run.html?run=00006");
  const hosts = page.locator("#hosts > li");
  await expect(hosts).toHaveCount(3);
  await expect(hosts.nth(1)).toContainText("Iterations 1, 4: Intel(R) Xeon(R) Platinum 8370C");
  await hosts.nth(1).locator("summary").click();
  await expect(hosts.nth(1)).toContainText("avx512f");

  // Runs recorded before sharding had one host for every iteration.
  await page.goto("run.html?run=00003");
  await expect(page.locator("#hosts > li")).toHaveCount(1);
  await expect(page.locator("#hosts > li")).toContainText("Iterations 0, 1, 2, 3, 4, 5: AMD EPYC 7763");
  expect(errors).toEqual([]);
});

test("run page shows each benchmark's noise", async ({ page }) => {
  const errors = watchErrors(page);
  await page.goto("run.html?run=00003");
  const header = page.getByRole("button", { name: /Noise/ });
  await expect(header).toBeVisible();

  // bz2 execution spans 2030000 +/- 200, so 400/2030000 as a percentage.
  const row = page
    .locator("#changes tbody tr", { hasText: "bz2/benchmark.wasm" })
    .filter({ hasText: "execution" });
  await expect(row.locator("td").last()).toHaveText("0.020%");

  // The Geomean's noise is a standard error over the benchmarks it
  // aggregates, which the note under the table has to say.
  await expect(page.locator("#changes")).toContainText("2 benchmarks");
  await expect(page.locator("#changes")).toContainText("standard error");
  expect(errors).toEqual([]);
});

test("run page lists the commits new since the previous run", async ({ page }) => {
  const errors = watchErrors(page);
  await page.goto("run.html?run=00003");
  const commits = page.locator("#commits li");
  await expect(commits).toHaveCount(3);
  await expect(commits.first()).toContainText("Speed up the thing");
  await expect(commits.first().locator("code")).toHaveText("3a3a3a3a3a3a");
  await expect(commits.first().locator("a")).toHaveAttribute(
    "href",
    `https://github.com/bytecodealliance/wasmtime/commit/${"3a".repeat(20)}`,
  );
  // A subject with quotes in it renders as text, not markup.
  await expect(commits.nth(1)).toContainText('Revert "Slow down the thing"');
  await expect(page.getByRole("link", { name: "Compare on GitHub" })).toHaveAttribute(
    "href",
    `https://github.com/bytecodealliance/wasmtime/compare/${"2".repeat(40)}...${"3".repeat(40)}`,
  );
  expect(errors).toEqual([]);
});

test("run page notes commits left out of a long log", async ({ page }) => {
  await page.goto("run.html?run=00002");
  await expect(page.locator("#commits li")).toHaveCount(1);
  await expect(page.locator("#commits")).toContainText("and 1 more");
});

test("commit subjects with markup render as text", async ({ page }) => {
  const errors = watchErrors(page);
  await page.goto("run.html?run=00005");
  const commit = page.locator("#commits li").first();
  await expect(commit).toContainText("Return Box<dyn Error> & drop the <script> hack");
  // The angle brackets are text, not an element the browser parsed.
  await expect(page.locator("#commits script")).toHaveCount(0);
  expect(errors).toEqual([]);
});

test("the first run has no commits to list", async ({ page }) => {
  await page.goto("run.html?run=00001");
  await expect(page.locator("#commits li")).toHaveCount(0);
  await expect(page.locator("#commits")).toContainText("No previous run to compare with.");
  await expect(page.getByRole("link", { name: "Compare on GitHub" })).toHaveCount(0);
});

test("bad parameters show a message", async ({ page }) => {
  for (const url of ["benchmark.html", "benchmark.html?b=nope", "benchmark.html?m=nope", "run.html", "run.html?run=99999", "run.html?run=abc"]) {
    await page.goto(url);
    await expect(page.locator(".error").first()).toBeVisible();
  }
  await page.goto("./?phase=nope");
  await expect(page.locator(".error")).toContainText('unknown phase "nope"');
  await expect(page.locator("#geomean canvas")).toHaveCount(1);
});

test("issue links open a rendered benchmark page", async ({ page }) => {
  const errors = watchErrors(page);
  // The benchmark link from the regression issue snapshot, made relative.
  const body = readFileSync(new URL("../../../crates/awfy/tests/snapshots/issue/one.md", import.meta.url), "utf8");
  const match = body.match(/\]\(https:\/\/[^)]*\/(benchmark\.html\?[^)]+)\)/);
  expect(match).not.toBeNull();
  await page.goto(match[1]);
  await expect(page.locator("#plots canvas")).toHaveCount(3);
  expect(errors).toEqual([]);
});
