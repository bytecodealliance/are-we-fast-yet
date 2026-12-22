import { test } from "node:test";
import assert from "node:assert/strict";
import { Data, benchmarkForSlug, joinSeries, seriesPoints } from "../../js/data.js";

const index = {
  benchmarks: ["Geomean", "bz2/benchmark.wasm"],
  microbenchmarks: ["call/a b", "call/a_b"],
  runs: [
    { run: 1, wasmtime: "a".repeat(40), date: "2026-10-01T00:00:00Z", "fingerprint-change": null },
    { run: 3, wasmtime: "c".repeat(40), date: "2026-10-03T00:00:00Z", "fingerprint-change": null },
    { run: 2, wasmtime: "b".repeat(40), date: "2026-10-02T00:00:00Z", "fingerprint-change": null },
  ],
};

test("joins points with the index by commit date", () => {
  // Run 4 is not in the index (e.g. excluded since), so is dropped.
  const series = joinSeries(index, [[1, 10, 0.5], [2, 20, 0.25], [3, 30, 0.125], [4, 40, 1]]);
  assert.deepEqual(series.xs, [1, 2, 3].map((d) => Date.parse(`2026-10-0${d}T00:00:00Z`) / 1000));
  assert.deepEqual(series.ys, [10, 20, 30]);
  assert.deepEqual(series.noises, [0.5, 0.25, 0.125]);
  assert.deepEqual(series.runs, [1, 2, 3]);
  assert.deepEqual(series.shas, ["a", "b", "c"].map((c) => c.repeat(40)));
  assert.deepEqual(joinSeries(index, undefined).xs, []);

  // A point with no noise recorded still plots; it just gets no bar.
  assert.deepEqual(joinSeries(index, [[1, 10]]).noises, [null]);
});

test("same-day runs stay in run order", () => {
  // Several runs a day share a date and can even share a commit timestamp;
  // ties break by run number so the series reads oldest-first either way.
  const sameDay = {
    benchmarks: ["Geomean"],
    runs: [
      { run: 2, wasmtime: "b".repeat(40), date: "2026-10-01T12:00:00Z", "fingerprint-change": null },
      { run: 1, wasmtime: "a".repeat(40), date: "2026-10-01T03:00:00Z", "fingerprint-change": null },
      { run: 3, wasmtime: "c".repeat(40), date: "2026-10-01T12:00:00Z", "fingerprint-change": null },
    ],
  };
  const series = joinSeries(sameDay, [[1, 10], [2, 20], [3, 30]]);
  assert.deepEqual(series.runs, [1, 2, 3]);
  assert.deepEqual(series.ys, [10, 20, 30]);
  assert.deepEqual(series.xs, [
    Date.parse("2026-10-01T03:00:00Z") / 1000,
    Date.parse("2026-10-01T12:00:00Z") / 1000,
    Date.parse("2026-10-01T12:00:00Z") / 1000,
  ]);
});

test("series lookup", () => {
  const json = { series: { execution: { "virtual-cycles": [[1, 5]] } } };
  assert.deepEqual(seriesPoints(json, "execution", "virtual-cycles"), [[1, 5]]);
  assert.deepEqual(seriesPoints(json, "compilation", "virtual-cycles"), []);
  assert.deepEqual(seriesPoints(null, "execution", "virtual-cycles"), []);
});

test("slugs map back to benchmarks", () => {
  assert.equal(benchmarkForSlug(index, "bz2-benchmark"), "bz2/benchmark.wasm");
  assert.equal(benchmarkForSlug(index, "Geomean"), "Geomean");
  assert.equal(benchmarkForSlug(index, "nope"), null);
});

test("fetches microbenchmarks by their lossless file name", async () => {
  const fetched = [];
  const data = new Data("d/", async (url) => (fetched.push(url), { ok: true, json: async () => ({}) }));
  for (const name of index.microbenchmarks) await data.microbenchmark(name);
  assert.deepEqual(fetched, ["d/microbenchmarks/call_2Fa_20b.json", "d/microbenchmarks/call_2Fa_5Fb.json"]);
});

test("fetches by slug and caches", async () => {
  const urls = [];
  const fetchFn = async (url) => {
    urls.push(url);
    if (url.endsWith("missing.json")) return { ok: false, status: 404 };
    return { ok: true, json: async () => ({ url }) };
  };
  const data = new Data("data/", fetchFn);
  assert.deepEqual(await data.benchmark("bz2/benchmark.wasm"), { url: "data/benchmarks/bz2-benchmark.json" });
  await data.benchmark("bz2/benchmark.wasm");
  await data.run(3);
  await data.index();
  assert.deepEqual(urls, ["data/benchmarks/bz2-benchmark.json", "data/runs/00003.json", "data/index.json"]);
  await assert.rejects(data.json("missing.json"), /HTTP 404/);
  await assert.rejects(data.json("missing.json"), /HTTP 404/);
  assert.equal(urls.filter((u) => u.endsWith("missing.json")).length, 2);
});
