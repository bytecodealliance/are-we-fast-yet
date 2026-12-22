// run.html?run=NNNNN: metadata, raw files, the new Wasmtime commits, and
// the change table.

import { Data } from "./data.js";
import { el, showError, start } from "./page.js";
import { slug } from "./slug.js";
import { parseState } from "./state.js";
import { WASMTIME_REPO, commitLog, formatChange, formatCount, formatNoise, shortSha } from "./transform.js";

start(async () => {
  const data = new Data();
  const index = await data.index();
  const { state } = parseState(location.search, index);
  if (state.run === null) {
    showError("No run given, or it is not a run number. Use run.html?run=NNNNN.");
    return;
  }
  if (!index.runs.some((r) => r.run === state.run)) {
    showError(`Run ${state.run} does not exist or is excluded.`);
    return;
  }
  const page = await data.run(state.run);
  const run = String(page.run).padStart(5, "0");
  document.title = `Run ${run} - Are we fast yet?`;
  document.getElementById("title").textContent = `Run ${run}`;

  const repo = `https://github.com/${index.repo}`;
  const m = page.metadata;
  const link = (href, text) => el("a", { href }, text);
  const previousSha = index.runs.find((r) => r.run === page.previous)?.wasmtime ?? null;
  const rows = [
    ["Wasmtime", link(`${WASMTIME_REPO}/commit/${m.wasmtime.commit}`, el("code", {}, m.wasmtime.commit))],
    ["Commit date", m.wasmtime["commit-date"]],
    ["Started", m.started],
    ["Finished", m.finished],
    ["Previous run", page.previous ? link(`run.html?run=${String(page.previous).padStart(5, "0")}`, String(page.previous).padStart(5, "0")) : "none"],
    ["Environment change", page["fingerprint-change"] ?? "none"],
    ["Sightglass", el("code", {}, `${m.sightglass.commit} ${m.sightglass.suite}`)],
    ["are-we-fast-yet", el("code", {}, m["are-we-fast-yet"].commit)],
    ["Workflow run", m["are-we-fast-yet"]["workflow-run"] ? link(m["are-we-fast-yet"]["workflow-run"], "logs") : "none"],
    ["Valgrind", m.environment.valgrind],
    ["rustc", m.environment.rustc],
    ["Hosts", renderHosts(m.environment.hosts)],
    ["Iterations", String(m.config.iterations)],
    ["Engine flags", el("code", {}, m.config["engine-flags"])],
    [
      "Raw data",
      el(
        "span",
        {},
        link(`${repo}/blob/main/benchmark-data/${run}/metadata.toml`, "metadata.toml"),
        ", ",
        link(`${repo}/raw/main/benchmark-data/${run}/sightglass.csv.gz`, "sightglass.csv.gz"),
        m.microbenchmarks ? ", " : null,
        m.microbenchmarks ? link(`${repo}/raw/main/benchmark-data/${run}/microbenchmarks.csv.gz`, "microbenchmarks.csv.gz") : null,
      ),
    ],
  ];
  const failureList = (failures) =>
    el("ul", {}, failures.map(([w, why]) => el("li", {}, el("code", {}, w), `: ${why}`)));
  const failures = Object.entries(m.failures ?? {});
  if (failures.length) rows.push(["Failed", failureList(failures)]);
  if (m.microbenchmarks) {
    rows.push(["Microbenchmark iterations", String(m.microbenchmarks.iterations)]);
    const microFailures = Object.entries(m.microbenchmarks.failures ?? {});
    if (microFailures.length) rows.push(["Failed microbenchmarks", failureList(microFailures)]);
    const unmeasured = Object.entries(m.microbenchmarks.unmeasured ?? {});
    if (unmeasured.length) rows.push(["Unmeasured microbenchmarks", failureList(unmeasured)]);
  }
  document.getElementById("summary").append(el("dl", {}, rows.flatMap(([k, v]) => [el("dt", {}, k), el("dd", {}, v)])));

  renderCommits(commitLog(m, previousSha));
  renderTable(document.getElementById("changes"), page.changes, {
    href: (c) => `benchmark.html?b=${encodeURIComponent(slug(c.benchmark))}`,
    note: `The Geomean aggregates ${aggregated(page.changes)} and has no samples of its own, so its noise is the standard error of those benchmarks' means \u2014 a different quantity, which shrinks as samples are added.`,
  });
  const micro = page["microbenchmark-changes"] ?? [];
  if (micro.length) {
    const known = new Set(index.microbenchmarks ?? []);
    document.getElementById("microbenchmarks").hidden = false;
    renderTable(document.getElementById("micro-changes"), micro, {
      href: (c) => (known.has(c.benchmark) ? `benchmark.html?${new URLSearchParams({ m: c.benchmark })}` : null),
      note: "Wasmtime's Criterion microbenchmarks, one call of each routine per sample. Not part of the Geomean.",
      showPhase: false,
    });
  }
});

/** One entry per shard: which iterations it measured, and on what. */
function renderHosts(hosts) {
  return el(
    "ul",
    { id: "hosts" },
    hosts.map((h) =>
      el(
        "li",
        {},
        `Iterations ${h.iterations.join(", ")}: ${h.cpu}`,
        el(
          "details",
          {},
          el("summary", {}, "details"),
          el("code", {}, h.uname),
          h["cpu-flags"] ? el("p", {}, "Flags: ", el("code", {}, h["cpu-flags"])) : null,
        ),
      ),
    ),
  );
}

/** The Wasmtime commits new in this run, newest first. */
function renderCommits({ commits, omitted, compare }) {
  const box = document.getElementById("commits");
  const children = [];
  if (compare) {
    children.push(el("p", {}, el("a", { href: compare }, "Compare on GitHub")));
  }
  if (commits.length === 0) {
    children.push(
      el(
        "p",
        { class: "muted" },
        compare ? "No commit list was recorded for this run." : "No previous run to compare with.",
      ),
    );
  } else {
    children.push(
      el(
        "ul",
        { class: "commits" },
        commits.map((c) =>
          el(
            "li",
            {},
            el("a", { href: `${WASMTIME_REPO}/commit/${c.commit}` }, el("code", {}, shortSha(c.commit))),
            " ",
            c.subject,
          ),
        ),
      ),
    );
    if (omitted > 0) {
      children.push(el("p", { class: "muted" }, `... and ${omitted} more; see the comparison on GitHub.`));
    }
  }
  box.replaceChildren(...children);
}

/** How many benchmarks the Geomean rows aggregated, e.g. `29 benchmarks`. */
function aggregated(changes) {
  const counts = new Set(changes.map((c) => c.benchmarks).filter((n) => n));
  if (counts.size === 0) return "the suite's benchmarks";
  // One count per phase, normally the same; say so when they differ rather
  // than picking one, since that means the phases are not comparable.
  const n = [...counts].sort((a, b) => a - b);
  return n.length === 1 ? `${n[0]} benchmarks` : `${n.join("/")} benchmarks, varying by phase`;
}

/**
 * A sortable table of `changes` into `box`. `href(change)` links each
 * benchmark (or null for none), `note` follows the table, and `showPhase`
 * says whether to have a phase column.
 */
function renderTable(box, changes, { href, note, showPhase = true }) {
  let key = "change";
  let descending = true;
  const columns = [
    ["benchmark", "Benchmark", false],
    showPhase ? ["phase", "Phase", false] : null,
    ["median", "Virtual cycles", true],
    ["previous", "Previous", true],
    ["change", "Change", true],
    ["noise", "Noise", true],
  ].filter((c) => c);

  const draw = () => {
    const sorted = [...changes].sort((a, b) => {
      // Geomean always first; nulls always last.
      const g = (b.benchmark === "Geomean") - (a.benchmark === "Geomean");
      if (g) return g;
      const [x, y] = [a[key], b[key]];
      if (x === null) return y === null ? 0 : 1;
      if (y === null) return -1;
      const c = typeof x === "number" ? x - y : String(x).localeCompare(String(y));
      return descending ? -c : c;
    });
    const header = el(
      "tr",
      {},
      columns.map(([k, label, num]) =>
        el(
          "th",
          { class: num ? "num" : "", "aria-sort": k === key ? (descending ? "descending" : "ascending") : null },
          el("button", { onclick: () => ((descending = k === key ? !descending : true), (key = k), draw()) }, label + (k === key ? (descending ? " ↓" : " ↑") : "")),
        ),
      ),
    );
    const body = sorted.map((c) =>
      el(
        "tr",
        {},
        el("td", {}, href(c) ? el("a", { href: href(c) }, c.benchmark) : c.benchmark),
        showPhase ? el("td", {}, c.phase) : null,
        el("td", { class: "num" }, formatCount(c.median)),
        el("td", { class: "num" }, formatCount(c.previous)),
        el("td", { class: `num ${c.change > 0 ? "worse" : c.change < 0 ? "better" : ""}` }, formatChange(c.change)),
        el("td", { class: "num" }, formatNoise(c.noise)),
      ),
    );
    box.replaceChildren(
      el("div", { class: "table-wrap" }, el("table", {}, el("thead", {}, header), el("tbody", {}, body))),
      el(
        "p",
        { class: "muted" },
        "Virtual cycles is the median of this run's samples, and noise how far they spread around it. ",
        note,
      ),
    );
  };
  draw();
}

