//! `awfy micro`: run Wasmtime's own Criterion microbenchmarks (its `benches/`
//! directory) under callgrind. See `docs/microbenchmarks.md`.
//!
//! Each (bench target, iteration index) unit is one process. The target's
//! executable is run in Criterion's `--test` mode, which calls each benchmark's
//! routine exactly once. This is all run under callgrind with instrumentation
//! off at start. The benches are responsible for measuring themselves using the
//! `wasmtime_bench_util` crate. Under Valgrind, the custom timer will start
//! callgrind's instrumentation and zero its counts, and dump them with a label
//! [`DUMP_LABEL`] when it stops. After each dump it prints a [`MARKER`] line on
//! stdout and this will follow Criterion's `Testing <id>` output at the start
//! of each benchmark, so the markers after a benchmark's `Testing` line can be
//! used to match callgrind dumps with benchmarks. A benchmark with exactly one
//! dump is measured by that dump; one with none or with several, is left
//! unmeasured, and the rest of its target is still recorded.

use crate::config::Config;
use crate::metadata;
use crate::process::{Command, ProcessRunner, Runner};
use anyhow::{Context, Result, bail, ensure};
use sightglass_data::{Engine, Measurement, Phase};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

/// What `awfy micro` writes beside its CSVs for `awfy record`: the iterations
/// and per-target failures, as `metadata::Microbenchmarks`.
pub const SUMMARY: &str = "micro-summary.toml";

/// Copied from Sightglass's cache model. That's a good reasonable default, but
/// it's fine to go out of sync because we won't be directly comparing these
/// results with Sightglass results.
const CACHE_MODEL_I1: &str = "65536,8,64";
const CACHE_MODEL_D1: &str = "65536,8,64";
const CACHE_MODEL_LL: &str = "8388608,16,64";

/// The label of the dumps Wasmtime's benches make at the end of each timed
/// region. Callgrind writes it as `desc: Trigger: Client Request:
/// wasmtime-bench`.
///
/// This must match `wasmtime_bench_util::DUMP_LABEL`.
pub const DUMP_LABEL: &str = "wasmtime-bench";

/// The start of the line Wasmtime's benches print on stdout after each
/// [`DUMP_LABEL`] dump, followed by its number from 1:
///
/// This must match `wasmtime_bench_util::MARKER`.
pub const MARKER: &str = "wasmtime-bench dump ";

/// Options for the `awfy micro` command.
#[derive(clap::Args)]
pub struct Options {
    /// Output of `cargo bench --no-run --message-format=json` in the Wasmtime
    /// checkout. Used to get the executable path for each benchmark.
    #[arg(long)]
    cargo_messages: PathBuf,
    /// Scratch directory for per-unit CSVs. The directory must be empty or missing.
    #[arg(long)]
    out: PathBuf,
    /// Bench targets to run instead of every one built, comma separated.
    #[arg(long, value_delimiter = ',')]
    targets: Option<Vec<String>>,
    /// Iterations per target instead of `config.toml`'s.
    #[arg(long)]
    iterations: Option<u32>,
    /// Units to run at once. Defaults to the available parallelism.
    #[arg(long)]
    jobs: Option<usize>,
}

/// A bench target's executable, from Cargo's messages.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    name: String,
    executable: PathBuf,
    /// The package root, which `cargo bench` runs benches from and which they
    /// read their inputs relative to.
    cwd: PathBuf,
    /// Criterion's filter regex. Empty runs all benchmarks in the target.
    filter: String,
}

/// Run `awfy micro` with the given options.
pub fn run(root: &Path, options: Options) -> Result<()> {
    let config = Config::load(root)?;
    let summary = run_with(&config, &options, &ProcessRunner)?;
    let path = options.out.join(SUMMARY);
    std::fs::write(&path, toml::to_string(&summary)?)
        .with_context(|| format!("writing {}", path.display()))?;
    if !summary.failures.is_empty() {
        log::warn!("{} microbenchmark target(s) failed", summary.failures.len());
    }
    if !summary.unmeasured.is_empty() {
        log::warn!(
            "{} microbenchmark(s) were not measured",
            summary.unmeasured.len()
        );
    }
    Ok(())
}

/// Run every unit, writing their CSVs into `options.out`, and return the
/// summary. Errors only on setup problems or if every unit failed.
fn run_with(
    config: &Config,
    options: &Options,
    runner: &dyn Runner,
) -> Result<metadata::Microbenchmarks> {
    let Some(micro) = &config.microbenchmarks else {
        bail!("config.toml has no [microbenchmarks] section");
    };
    let iterations = options.iterations.unwrap_or(micro.iterations);
    ensure!(iterations > 0, "iterations must be at least 1");
    let jobs = match options.jobs {
        Some(jobs) => jobs,
        None => std::thread::available_parallelism()?.get(),
    };
    ensure!(jobs > 0, "--jobs must be at least 1");

    let messages = std::fs::read_to_string(&options.cargo_messages)
        .with_context(|| format!("reading {}", options.cargo_messages.display()))?;
    let available = parse_cargo_messages(&messages)?;
    ensure!(
        !available.is_empty(),
        "no bench targets in {}",
        options.cargo_messages.display()
    );
    for name in micro.target_filters.keys() {
        if !available.contains_key(name) {
            log::warn!(
                "[microbenchmarks.target-filters] has a filter for `{name}`, which was not built"
            );
        }
    }
    // All the benchmark targets to be run.
    let selected: Vec<&Target> = match &options.targets {
        Some(names) => names
            .iter()
            .map(|name| {
                available.get(name).with_context(|| {
                    let built: Vec<&str> = available.keys().map(String::as_str).collect();
                    format!(
                        "no bench target `{name}` in {}; built: {}",
                        options.cargo_messages.display(),
                        built.join(", ")
                    )
                })
            })
            .collect::<Result<_>>()?,
        None => available.values().collect(),
    };
    // By name, so a target named twice in `--targets` still runs once.
    let targets: BTreeMap<String, Target> = selected
        .into_iter()
        .map(|target| {
            let filter = micro.target_filters.get(&target.name).cloned();
            let target = Target {
                filter: filter.unwrap_or_default(),
                ..target.clone()
            };
            (target.name.clone(), target)
        })
        .collect();

    std::fs::create_dir_all(&options.out)
        .with_context(|| format!("creating {}", options.out.display()))?;
    let out = options.out.canonicalize()?;
    if std::fs::read_dir(&out)?.next().is_some() {
        bail!("{} is not empty", out.display());
    }

    // Iteration-major, so the targets' first iterations all start together
    // and a slow target is not left to run alone at the end.
    let units: Vec<(&Target, u32)> = (0..iterations)
        .flat_map(|i| targets.values().map(move |t| (t, i)))
        .collect();
    let total = units.len();
    log::info!(
        "running {total} microbenchmark units ({} targets x {} iterations), {jobs} at a time",
        targets.len(),
        iterations
    );

    let queue = Mutex::new(units.into_iter().collect::<VecDeque<_>>());
    let failed: Mutex<Vec<(String, u32, String)>> = Mutex::new(Vec::new());
    let unmeasured: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
    let start = Instant::now();
    let worker = || -> Result<()> {
        loop {
            let Some((target, iteration)) = queue.lock().unwrap().pop_front() else {
                return Ok(());
            };
            let name = format!("{} iteration {iteration}", target.name);
            log::info!("started {name}");
            let unit_start = Instant::now();
            let csv = out.join(format!("{}.{iteration:03}.csv", target.name));
            match run_unit(runner, target, &csv) {
                Ok(unit) => {
                    log::info!(
                        "finished {name}: {} benchmarks measured, {} not, in {}",
                        unit.measured,
                        unit.unmeasured.len(),
                        crate::run::format_duration(unit_start.elapsed())
                    );
                    let mut all = unmeasured.lock().unwrap();
                    for (benchmark, reason) in unit.unmeasured {
                        log::warn!("{benchmark} not measured: {reason}");
                        // Every iteration says the same, so the first will do.
                        all.entry(benchmark).or_insert(reason);
                    }
                }
                Err(e) => {
                    log::error!("{name} failed: {e:#}");
                    failed.lock().unwrap().push((
                        target.name.clone(),
                        iteration,
                        crate::run::short_reason(&e),
                    ));
                }
            }
        }
    };
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..jobs.min(total)).map(|_| s.spawn(worker)).collect();
        workers
            .into_iter()
            .try_for_each(|w| w.join().expect("worker panicked"))
    })?;

    let mut failed = failed.into_inner().unwrap();
    if failed.len() == total {
        bail!("all {total} microbenchmark units failed");
    }
    failed.sort();
    let mut failures: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (target, iteration, reason) in failed {
        failures
            .entry(target)
            .or_default()
            .push(format!("iteration {iteration}: {reason}"));
    }
    let failures: BTreeMap<String, String> = failures
        .into_iter()
        .map(|(t, reasons)| (t, reasons.join("; ")))
        .collect();
    let summary = metadata::Microbenchmarks {
        iterations,
        failures,
        unmeasured: unmeasured.into_inner().unwrap(),
    };
    log::info!(
        "finished {total} microbenchmark units in {}",
        crate::run::format_duration(start.elapsed())
    );
    Ok(summary)
}

/// Every bench target with an executable in `cargo bench --no-run
/// --message-format=json` output, by name.
fn parse_cargo_messages(messages: &str) -> Result<BTreeMap<String, Target>> {
    #[derive(serde::Deserialize)]
    struct Message {
        reason: String,
        target: Option<MessageTarget>,
        executable: Option<PathBuf>,
        manifest_path: Option<PathBuf>,
    }
    #[derive(serde::Deserialize)]
    struct MessageTarget {
        name: String,
        kind: Vec<String>,
    }
    let mut targets = BTreeMap::new();
    // Cargo interleaves other JSON, and build scripts can print anything.
    for line in messages.lines().filter(|l| l.starts_with('{')) {
        let Ok(message) = serde_json::from_str::<Message>(line) else {
            continue;
        };
        let (Some(target), Some(executable), Some(manifest)) =
            (message.target, message.executable, message.manifest_path)
        else {
            continue;
        };
        if message.reason != "compiler-artifact" || !target.kind.iter().any(|k| k == "bench") {
            continue;
        }
        let target = Target {
            name: target.name,
            executable,
            cwd: manifest
                .parent()
                .context("manifest path has no parent")?
                .to_path_buf(),
            filter: String::new(),
        };
        // A unit's files are named for its target, so two of the same name,
        // from different packages, would overwrite each other's.
        match targets.entry(target.name.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(target);
            }
            Entry::Occupied(entry) => bail!(
                "two bench targets named `{}`: {} and {}",
                target.name,
                entry.get().executable.display(),
                target.executable.display()
            ),
        }
    }
    Ok(targets)
}

/// The command for one unit, writing callgrind's dumps into `dumps`.
fn command(target: &Target, dumps: &Path) -> Command {
    let mut args: Vec<OsString> = vec![std::env::consts::ARCH.into(), "-R".into()];
    args.extend(
        [
            "valgrind",
            "--tool=callgrind",
            "--cache-sim=yes",
            "--branch-sim=yes",
        ]
        .map(OsString::from),
    );
    args.push(format!("--I1={CACHE_MODEL_I1}").into());
    args.push(format!("--D1={CACHE_MODEL_D1}").into());
    args.push(format!("--LL={CACHE_MODEL_LL}").into());
    // The benches turn instrumentation on when they start timing.
    args.push("--instr-atstart=no".into());
    args.push(
        format!(
            "--callgrind-out-file={}",
            dumps.join("callgrind.out.%p").display()
        )
        .into(),
    );
    args.push(target.executable.clone().into());
    // What `cargo bench -- --test` passes: run each benchmark once.
    args.push("--bench".into());
    args.push("--test".into());
    if !target.filter.is_empty() {
        args.push(target.filter.clone().into());
    }
    Command {
        program: "setarch".into(),
        args,
        cwd: target.cwd.clone(),
        // As Sightglass does, so nothing sizes itself to the runner's cores.
        env: vec![("RAYON_NUM_THREADS".into(), "1".into())],
    }
}

/// Run one unit and write its CSV. Returns how many benchmarks it recorded.
/// What one unit measured.
#[derive(Debug)]
struct Unit {
    /// How many benchmarks it measured.
    measured: usize,
    /// Each benchmark it ran but could not measure, by name, to why.
    unmeasured: Vec<(String, String)>,
}

/// Run one unit and write its CSV.
///
/// Fails if the process fails, or if its markers and dumps disagree, since
/// then no pairing can be trusted. A benchmark without exactly one dump is
/// only left unmeasured.
fn run_unit(runner: &dyn Runner, target: &Target, csv: &Path) -> Result<Unit> {
    let dumps = tempfile::tempdir()?;
    let exit = runner.run(&command(target, dumps.path()))?;
    if !exit.success() {
        let tail: Vec<&str> = exit.stderr.lines().rev().take(20).collect();
        for line in tail.iter().rev() {
            log::error!("  | {line}");
        }
        match tail.iter().find(|l| !l.trim().is_empty()) {
            Some(last) => bail!("{}: {}", exit.status_message(), last.trim()),
            None => bail!("{}", exit.status_message()),
        }
    }
    let benchmarks = benchmark_dumps(&exit.stdout)?;
    ensure!(!benchmarks.is_empty(), "no benchmarks ran");
    let dumps = read_dumps(dumps.path())?;
    let markers: usize = benchmarks.iter().map(|b| b.dumps).sum();
    ensure!(
        markers == dumps.len(),
        "{} `{MARKER}<n>` lines but {} `{DUMP_LABEL}` callgrind dumps",
        markers,
        dumps.len()
    );
    // A bench from before Wasmtime's benches measured themselves runs fine
    // under callgrind but never dumps.
    ensure!(
        !dumps.is_empty(),
        "no `{DUMP_LABEL}` callgrind dumps; do these benches time with \
         `wasmtime_bench_util`?"
    );

    let mut measurements = Vec::new();
    let mut unmeasured = Vec::new();
    let mut dumps = dumps.iter();
    for benchmark in &benchmarks {
        let name = format!("{}/{}", target.name, benchmark.id);
        let mine: Vec<&Dump> = dumps.by_ref().take(benchmark.dumps).collect();
        let dump = match mine[..] {
            [dump] => dump,
            [] => {
                unmeasured.push((
                    name,
                    format!(
                        "no {DUMP_LABEL} dump; does it time with \
                         wasmtime_bench_util::Timer?"
                    ),
                ));
                continue;
            }
            _ => {
                unmeasured.push((
                    name,
                    format!(
                        "{} {DUMP_LABEL} dumps; it should time one region",
                        mine.len()
                    ),
                ));
                continue;
            }
        };
        let mut add = |event: &str, count: u64| {
            measurements.push(Measurement {
                arch: std::env::consts::ARCH.into(),
                engine: Engine {
                    name: "wasmtime".into(),
                    flags: None,
                },
                wasm: name.clone().into(),
                phase: Phase::Execution,
                event: event.to_string().into(),
                count,
            })
        };
        add(crate::regressions::VIRTUAL_CYCLES, dump.virtual_cycles());
        for (event, count) in &dump.counts {
            add(event, *count);
        }
    }
    let measured = benchmarks.len() - unmeasured.len();
    ensure!(
        measured > 0,
        "none of the {} benchmarks was measured; do these benches time with \
         `wasmtime_bench_util`?",
        benchmarks.len()
    );
    let file = std::fs::File::create(csv).with_context(|| format!("creating {}", csv.display()))?;
    crate::runs::write_csv(&measurements, std::io::BufWriter::new(file))?;
    Ok(Unit {
        measured,
        unmeasured,
    })
}

/// A benchmark Criterion's `--test` mode ran.
#[derive(Debug, PartialEq, Eq)]
struct BenchmarkDumps<'a> {
    /// Its ID, from its `Testing <id>` line.
    id: &'a str,
    /// How many [`MARKER`] lines followed that, before the next benchmark's.
    dumps: usize,
}

/// The benchmarks Criterion's `--test` mode printed, in order, with how many
/// dumps each announced.
///
/// The markers are numbered in the order of the dumps, so a number out of
/// sequence means the output cannot be read, and is an error. Markers before
/// the first benchmark are an error too: their dumps belong to no benchmark.
fn benchmark_dumps(stdout: &str) -> Result<Vec<BenchmarkDumps<'_>>> {
    let mut benchmarks: Vec<BenchmarkDumps<'_>> = Vec::new();
    let mut next = 1u32;
    for line in stdout.lines() {
        if let Some(id) = line.strip_prefix("Testing ") {
            benchmarks.push(BenchmarkDumps { id, dumps: 0 });
        } else if let Some(n) = line.strip_prefix(MARKER) {
            let n: u32 = n
                .parse()
                .with_context(|| format!("bad marker line `{line}`"))?;
            ensure!(n == next, "marker {n} where {next} was expected");
            next += 1;
            let Some(benchmark) = benchmarks.last_mut() else {
                bail!("marker {n} before any benchmark");
            };
            benchmark.dumps += 1;
        }
    }
    Ok(benchmarks)
}

/// The benches' [`DUMP_LABEL`] dumps in `dir`, in the order they were taken.
///
/// Leaves out the dump each process makes at termination, which counts what
/// ran after the last timed region. Some benches fork a child that never runs
/// a benchmark and so dumps only at termination; the benchmarks must all have
/// run in one process.
fn read_dumps(dir: &Path) -> Result<Vec<Dump>> {
    let mut dumps = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let dump = parse_dump(&text).with_context(|| format!("parsing {}", path.display()))?;
        if dump.label.as_deref() == Some(DUMP_LABEL) {
            dumps.push(dump);
        }
    }
    let mut pids: Vec<u32> = dumps.iter().map(|d| d.pid).collect();
    pids.sort_unstable();
    pids.dedup();
    ensure!(
        pids.len() <= 1,
        "benchmarks ran in {} processes",
        pids.len()
    );
    dumps.sort_by_key(|d| d.part);
    Ok(dumps)
}

/// Callgrind's event names and what Sightglass calls them.
///
/// Must be kept in sync with `EVENT_MAPPINGS` in Sightglass:
/// crates/recorder/src/measure/callgrind.rs
const EVENTS: &[(&str, &str)] = &[
    ("Ir", "instructions-retired"),
    ("Dr", "data-reads"),
    ("Dw", "data-writes"),
    ("I1mr", "l1-icache-misses"),
    ("D1mr", "l1-dcache-read-misses"),
    ("D1mw", "l1-dcache-write-misses"),
    ("ILmr", "ll-icache-misses"),
    ("DLmr", "ll-dcache-read-misses"),
    ("DLmw", "ll-dcache-write-misses"),
    ("Bc", "conditional-branches"),
    ("Bcm", "conditional-branch-misses"),
    ("Bi", "indirect-branches"),
    ("Bim", "indirect-branch-misses"),
];

/// One callgrind dump's totals.
#[derive(Debug, PartialEq)]
struct Dump {
    /// The process that wrote it.
    pid: u32,
    /// The dump's sequence number within its process.
    part: u32,
    /// The label of a dump the program asked for, from `desc: Trigger:
    /// Client Request: <label>`. `None` for the dump at termination.
    label: Option<String>,
    /// Sightglass event name to count, in [`EVENTS`] order.
    counts: Vec<(&'static str, u64)>,
}

impl Dump {
    /// Sightglass's virtual cycles: instructions plus weighted cache misses and
    /// branch mispredicts. Taken from `ParsedCallgrindDump::virtual_cycles` in
    /// `sightglass/crates/recorder/src/measure/callgrind.rs`, but not required
    /// to remain in sync.
    fn virtual_cycles(&self) -> u64 {
        let count = |name: &str| {
            self.counts
                .iter()
                .find(|(n, _)| *n == name)
                .map_or(0, |(_, c)| *c)
        };
        count("instructions-retired")
            + 10 * (count("l1-icache-misses")
                + count("l1-dcache-read-misses")
                + count("l1-dcache-write-misses"))
            + 300
                * (count("ll-icache-misses")
                    + count("ll-dcache-read-misses")
                    + count("ll-dcache-write-misses"))
            + 15 * (count("conditional-branch-misses") + count("indirect-branch-misses"))
    }
}

/// Parse a callgrind dump's header and totals.
///
/// The counts are `totals:`, the sum of the dump's cost lines, which is what
/// the benches' `CALLGRIND_ZERO_STATS` resets. Not `summary:`, which also
/// keeps the cost of any thread that ran and exited since the last dump,
/// zeroed or not. `summary:` only for a dump without `totals:`.
fn parse_dump(text: &str) -> Result<Dump> {
    let mut events = None;
    let mut summary = None;
    let mut totals = None;
    let mut part = None;
    let mut pid = None;
    let mut label = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("events: ") {
            events = Some(rest.split_whitespace().collect::<Vec<_>>());
        } else if let Some(rest) = line.strip_prefix("summary: ") {
            summary = Some(parse_counts(rest)?);
        } else if let Some(rest) = line.strip_prefix("totals: ") {
            totals = Some(parse_counts(rest)?);
        } else if let Some(rest) = line.strip_prefix("part: ") {
            part = Some(rest.trim().parse().context("bad part")?);
        } else if let Some(rest) = line.strip_prefix("pid: ") {
            pid = Some(rest.trim().parse().context("bad pid")?);
        } else if let Some(rest) = line.strip_prefix("desc: Trigger: Client Request: ") {
            label = Some(rest.trim().to_string());
        }
    }
    let events = events.context("no `events:` line")?;
    let mut totals = totals
        .or(summary)
        .context("no `totals:` or `summary:` line")?;
    // Callgrind leaves out trailing zero counts, so a dump that collected
    // nothing reads `totals: 0`.
    ensure!(
        totals.len() <= events.len(),
        "{} events but {} counts",
        events.len(),
        totals.len()
    );
    totals.resize(events.len(), 0);
    let mut counts = Vec::new();
    for &(raw, name) in EVENTS {
        let i = events
            .iter()
            .position(|e| *e == raw)
            .with_context(|| format!("no `{raw}` event; is the cache and branch simulation on?"))?;
        counts.push((name, totals[i]));
    }
    Ok(Dump {
        pid: pid.context("no `pid:` line")?,
        // A process that dumps only at exit writes no `part:`.
        part: part.unwrap_or(0),
        label,
        counts,
    })
}

fn parse_counts(counts: &str) -> Result<Vec<u64>> {
    counts
        .split_whitespace()
        .map(|c| c.parse::<u64>().with_context(|| format!("bad count `{c}`")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Microbenchmarks;
    use crate::process::{Exit, exit_code};

    const MESSAGES: &str = r#"{"reason":"compiler-artifact","package_id":"x","manifest_path":"/w/Cargo.toml","target":{"kind":["bench"],"crate_types":["bin"],"name":"call","src_path":"/w/benches/call.rs"},"executable":"/w/target/release/deps/call-abc"}
{"reason":"compiler-artifact","manifest_path":"/w/crates/x/Cargo.toml","target":{"kind":["lib"],"name":"x"},"executable":null}
not json from a build script
{"reason":"compiler-artifact","manifest_path":"/w/Cargo.toml","target":{"kind":["bench"],"name":"trap"},"executable":"/w/target/release/deps/trap-def"}
{"reason":"build-finished","success":true}
"#;

    #[test]
    fn cargo_messages() {
        let target = |name: &str, executable: &str| {
            let target = Target {
                name: name.into(),
                executable: executable.into(),
                cwd: "/w".into(),
                filter: String::new(),
            };
            (name.to_string(), target)
        };
        assert_eq!(
            parse_cargo_messages(MESSAGES).unwrap(),
            BTreeMap::from([
                target("call", "/w/target/release/deps/call-abc"),
                target("trap", "/w/target/release/deps/trap-def"),
            ])
        );
    }

    /// Sightglass's own fixture, so the parse and the cost model are checked
    /// against the numbers its test expects.
    #[test]
    fn parses_sightglass_fixture() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../sightglass/test/fixtures/callgrind.client-request.out");
        let dump = parse_dump(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(dump.part, 1);
        assert_eq!(dump.label.as_deref(), Some("execution"));
        assert_eq!(dump.counts[0], ("instructions-retired", 790139));
        assert_eq!(dump.counts[12], ("indirect-branch-misses", 1));
        // 790139 + 10 * (17 + 0 + 8) + 300 * (17 + 0 + 8) + 15 * (8 + 1).
        assert_eq!(dump.virtual_cycles(), 798024);

        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../sightglass/test/fixtures/callgrind.program-termination.out");
        let dump = parse_dump(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(dump.label, None);
    }

    #[test]
    fn trailing_zero_counts_are_left_out() {
        let dump = parse_dump(
            &dump_text(2, "Program termination", 0)
                .replace("summary: 0 1 1 1 1 1 0 0 0 4 2 1 0", "summary: 0"),
        )
        .unwrap();
        assert_eq!(dump.label, None);
        assert!(dump.counts.iter().all(|(_, c)| *c == 0), "{dump:?}");
        assert!(parse_dump("events: Ir\nsummary: 1 2\n").is_err());
    }

    #[test]
    fn benchmarks_in_two_processes_are_an_error() {
        let dir = tempfile::tempdir().unwrap();
        for pid in [7, 8] {
            std::fs::write(
                dir.path().join(format!("callgrind.out.{pid}.1")),
                dump_text(1, LABELED, 5).replace("pid: 7", &format!("pid: {pid}")),
            )
            .unwrap();
        }
        let err = read_dumps(dir.path()).unwrap_err();
        assert!(err.to_string().contains("in 2 processes"), "{err}");
    }

    /// A thread that ran and exited before the zero is still in `summary:`.
    #[test]
    fn counts_are_totals_not_summary() {
        let text = dump_text(1, LABELED, 5).replace(
            "summary: 5 1 1 1 1 1 0 0 0 4 2 1 0\n",
            "summary: 12000005 1 1 1 1 1 0 0 0 4 2 1 0\n",
        ) + "fn=(1) work\n16 5\ntotals: 5 1 1 1 1 1 0 0 0 4 2 1 0\n";
        assert_eq!(
            parse_dump(&text).unwrap().counts[0],
            ("instructions-retired", 5)
        );
        // Without `totals:`, `summary:`.
        assert_eq!(
            parse_dump(&dump_text(1, LABELED, 7)).unwrap().counts[0],
            ("instructions-retired", 7)
        );
    }

    #[test]
    fn rejects_dumps_without_simulation() {
        let err = parse_dump("events: Ir\npart: 1\nsummary: 5\n").unwrap_err();
        assert!(format!("{err:#}").contains("no `Dr` event"), "{err:#}");
    }

    /// The trigger of a dump a bench makes.
    const LABELED: &str = "Client Request: wasmtime-bench";

    pub(crate) fn dump_text(part: u32, trigger: &str, ir: u64) -> String {
        format!(
            "version: 1\ncreator: callgrind-3.22.0\npid: 7\npart: {part}\n\
             desc: Trigger: {trigger}\n\
             events: Ir Dr Dw I1mr D1mr D1mw ILmr DLmr DLmw Bc Bcm Bi Bim\n\
             summary: {ir} 1 1 1 1 1 0 0 0 4 2 1 0\n"
        )
    }

    /// Prints `Testing` lines for `ids` and writes one labeled dump per id,
    /// announced by a marker, plus one with another label, and the ones at
    /// exit. Fails for targets named in `fail`.
    struct FakeValgrind {
        ids: Vec<&'static str>,
        fail: Vec<(&'static str, u32)>,
        calls: Mutex<Vec<Command>>,
        /// Ids that time nothing, so make no dump.
        untimed: Vec<&'static str>,
        /// Ids that time two regions, so make two dumps.
        twice: Vec<&'static str>,
        /// Leave out the last labeled dump's file, but not its marker.
        lose_a_dump: bool,
    }

    impl FakeValgrind {
        fn new(ids: &[&'static str]) -> Self {
            Self {
                ids: ids.to_vec(),
                fail: vec![],
                calls: Mutex::new(vec![]),
                untimed: vec![],
                twice: vec![],
                lose_a_dump: false,
            }
        }
    }

    /// The bench executable in a command: the argument after valgrind's.
    fn executable(command: &Command) -> &OsString {
        let i = command
            .args
            .iter()
            .position(|a| a.to_str().unwrap().starts_with("--callgrind-out-file="))
            .unwrap();
        &command.args[i + 1]
    }

    impl Runner for FakeValgrind {
        fn run(&self, command: &Command) -> Result<Exit> {
            // Which iteration this is: how many times this target ran before.
            // The tests run one unit at a time, so this is deterministic.
            let exe = executable(command);
            let iteration = {
                let mut calls = self.calls.lock().unwrap();
                let n = calls.iter().filter(|c| executable(c) == exe).count();
                calls.push(command.clone());
                n as u32
            };
            let arg = |prefix: &str| {
                command
                    .args
                    .iter()
                    .find_map(|a| a.to_str().unwrap().strip_prefix(prefix).map(str::to_string))
                    .unwrap()
            };
            let out_file = PathBuf::from(arg("--callgrind-out-file="));
            let dir = out_file.parent().unwrap();
            let target = Path::new(exe).file_name().unwrap().to_str().unwrap();
            if self.fail.contains(&(target, iteration)) {
                return Ok(Exit {
                    status: exit_code(101),
                    stdout: String::new(),
                    stderr: "thread 'main' panicked\nboom\n".into(),
                });
            }
            let mut stdout = String::new();
            // Callgrind numbers every dump, and the benches only their own.
            let mut n = 0;
            for (i, id) in self.ids.iter().enumerate() {
                stdout.push_str(&format!("Testing {id}\n"));
                let dumps = match () {
                    _ if self.untimed.contains(id) => 0,
                    _ if self.twice.contains(id) => 2,
                    _ => 1,
                };
                for _ in 0..dumps {
                    n += 1;
                    let ir = 100 * (i as u64 + 1) + u64::from(iteration);
                    std::fs::write(
                        dir.join(format!("callgrind.out.7.{n}")),
                        dump_text(n, LABELED, ir),
                    )
                    .unwrap();
                    stdout.push_str(&format!("{MARKER}{n}\n"));
                }
                stdout.push_str("Success\n");
            }
            if self.lose_a_dump {
                std::fs::remove_file(dir.join(format!("callgrind.out.7.{n}"))).unwrap();
            }
            // Something else in the process asked for a dump.
            std::fs::write(
                dir.join(format!("callgrind.out.7.{}", n + 1)),
                dump_text(n + 1, "Client Request: other", 999),
            )
            .unwrap();
            std::fs::write(
                dir.join(format!("callgrind.out.7.{}", n + 2)),
                dump_text(n + 2, "Program termination", 0),
            )
            .unwrap();
            // A forked child, which runs no benchmarks.
            std::fs::write(
                dir.join("callgrind.out.8"),
                dump_text(1, "Program termination", 0).replace("pid: 7", "pid: 8"),
            )
            .unwrap();
            Ok(Exit {
                status: exit_code(0),
                stdout,
                stderr: String::new(),
            })
        }
    }

    fn setup() -> (tempfile::TempDir, Config, Options) {
        let tmp = tempfile::tempdir().unwrap();
        let messages = tmp.path().join("messages.json");
        std::fs::write(
            &messages,
            MESSAGES
                .replace("/w/target/release/deps/call-abc", "/w/call")
                .replace("/w/target/release/deps/trap-def", "/w/trap"),
        )
        .unwrap();
        let mut config: Config = toml::from_str(
            &std::fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config.toml"),
            )
            .unwrap(),
        )
        .unwrap();
        config.microbenchmarks = Some(Microbenchmarks {
            iterations: 2,
            // `call` is not listed, and still runs, unfiltered.
            target_filters: [("trap".to_string(), "^(group|other)".to_string())].into(),
        });
        let options = Options {
            cargo_messages: messages,
            out: tmp.path().join("out"),
            targets: None,
            iterations: None,
            jobs: Some(1),
        };
        (tmp, config, options)
    }

    fn read(path: &Path) -> Vec<Measurement<'static>> {
        crate::runs::read_csv(std::fs::File::open(path).unwrap()).unwrap()
    }

    #[test]
    fn command_line() {
        let mut target = Target {
            name: "call".into(),
            executable: "/w/call".into(),
            cwd: "/w".into(),
            filter: String::new(),
        };
        let c = command(&target, Path::new("/d"));
        assert_eq!(c.program, PathBuf::from("setarch"));
        assert_eq!(c.cwd, PathBuf::from("/w"));
        let args: Vec<&str> = c.args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                std::env::consts::ARCH,
                "-R",
                "valgrind",
                "--tool=callgrind",
                "--cache-sim=yes",
                "--branch-sim=yes",
                "--I1=65536,8,64",
                "--D1=65536,8,64",
                "--LL=8388608,16,64",
                "--instr-atstart=no",
                "--callgrind-out-file=/d/callgrind.out.%p",
                "/w/call",
                "--bench",
                "--test",
            ]
        );
        assert_eq!(c.env, [("RAYON_NUM_THREADS".to_string(), "1".to_string())]);

        // A filter goes last, as Criterion's positional argument.
        target.filter = "^sequential/default/".into();
        let c = command(&target, Path::new("/d"));
        assert_eq!(c.args.last().unwrap(), "^sequential/default/");
    }

    #[test]
    fn runs_every_unit() {
        let (_tmp, config, options) = setup();
        let fake = FakeValgrind::new(&["group/nop", "multi/threads", "other"]);
        let summary = run_with(&config, &options, &fake).unwrap();
        assert!(summary.failures.is_empty());
        assert!(summary.unmeasured.is_empty());
        assert_eq!(fake.calls.lock().unwrap().len(), 4);

        let call = read(&options.out.join("call.001.csv"));
        let names: Vec<&str> = call.iter().map(|m| m.wasm.as_ref()).collect();
        // Fourteen events per benchmark, virtual cycles first.
        assert_eq!(names.len(), 3 * 14);
        assert_eq!(names[0], "call/group/nop");
        assert_eq!(names[14], "call/multi/threads");
        assert_eq!(call[0].event, "virtual-cycles");
        assert_eq!(call[1].event, "instructions-retired");
        // Iteration 1's counts, paired with the right benchmark.
        assert_eq!(call[1].count, 101);
        assert_eq!(call[15].count, 201);
        assert_eq!(call[0].phase, Phase::Execution);
        assert_eq!(call[0].engine.name, "wasmtime");
        // 101 + 10 * 3 + 15 * 2.
        assert_eq!(call[0].count, 161);

        // Every built target runs, and only `trap`, configured with a
        // filter, is passed one.
        let calls = fake.calls.lock().unwrap();
        let filters: Vec<&OsString> = calls.iter().map(|c| c.args.last().unwrap()).collect();
        assert_eq!(
            filters,
            ["--test", "^(group|other)", "--test", "^(group|other)"]
        );

        assert_eq!(summary.iterations, 2);
    }

    #[test]
    fn collects_failures() {
        let (_tmp, config, options) = setup();
        let mut fake = FakeValgrind::new(&["a"]);
        fake.fail = vec![("trap", 1)];
        let failures = run_with(&config, &options, &fake).unwrap().failures;
        assert_eq!(
            failures,
            [(
                "trap".to_string(),
                "iteration 1: exit status: 101: boom".to_string()
            )]
            .into()
        );
        assert!(!options.out.join("trap.001.csv").exists());
        assert!(options.out.join("trap.000.csv").exists());
    }

    /// A benchmark that does not time with the helper, or times two
    /// regions, is left out, and the ones after it keep their own dumps.
    #[test]
    fn benchmarks_without_one_dump_are_unmeasured() {
        let (_tmp, config, mut options) = setup();
        options.targets = Some(vec!["call".into()]);
        let mut fake = FakeValgrind::new(&["a", "untimed", "b", "twice", "c"]);
        fake.untimed = vec!["untimed"];
        fake.twice = vec!["twice"];
        let summary = run_with(&config, &options, &fake).unwrap();
        assert!(summary.failures.is_empty());
        let unmeasured: Vec<(&str, &str)> = summary
            .unmeasured
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            unmeasured,
            [
                (
                    "call/twice",
                    "2 wasmtime-bench dumps; it should time one region"
                ),
                (
                    "call/untimed",
                    "no wasmtime-bench dump; does it time with \
                     wasmtime_bench_util::Timer?"
                ),
            ]
        );

        let call = read(&options.out.join("call.001.csv"));
        let counts: Vec<(&str, u64)> = call
            .iter()
            .filter(|m| m.event == "instructions-retired")
            .map(|m| (m.wasm.as_ref(), m.count))
            .collect();
        // Each with the dump made while it ran: the fake's counts are 100
        // times the benchmark's position, plus the iteration.
        assert_eq!(counts, [("call/a", 101), ("call/b", 301), ("call/c", 501)]);
    }

    /// Markers and dumps that disagree mean no pairing can be trusted.
    #[test]
    fn mismatched_markers_fail_the_unit() {
        let (_tmp, config, mut options) = setup();
        options.targets = Some(vec!["call".into()]);
        let mut fake = FakeValgrind::new(&["a", "b"]);
        fake.lose_a_dump = true;
        let err = run_with(&config, &options, &fake).unwrap_err();
        assert!(
            err.to_string()
                .contains("all 2 microbenchmark units failed"),
            "{err}"
        );
    }

    #[test]
    fn markers_are_counted_per_benchmark() {
        let stdout = "Testing a\nwasmtime-bench dump 1\nSuccess\n\
                      Testing b\nSuccess\n\
                      Testing c\nwasmtime-bench dump 2\nwasmtime-bench dump 3\nSuccess\n";
        let dumps = |b: &[BenchmarkDumps<'_>]| -> Vec<(String, usize)> {
            b.iter().map(|b| (b.id.to_string(), b.dumps)).collect()
        };
        assert_eq!(
            dumps(&benchmark_dumps(stdout).unwrap()),
            [("a".into(), 1), ("b".into(), 0), ("c".into(), 2)]
        );
        let err = |stdout| format!("{:#}", benchmark_dumps(stdout).unwrap_err());
        assert!(
            err("Testing a\nwasmtime-bench dump 2\n").contains("marker 2 where 1 was expected")
        );
        assert!(err("wasmtime-bench dump 1\nTesting a\n").contains("before any benchmark"));
        assert!(err("Testing a\nwasmtime-bench dump x\n").contains("bad marker line"));
    }

    /// Benches from before Wasmtime's benches measured themselves run, but
    /// make no labeled dumps.
    #[test]
    fn benches_without_dumps_fail_the_unit() {
        struct Unlabeled;
        impl Runner for Unlabeled {
            fn run(&self, command: &Command) -> Result<Exit> {
                let out = command
                    .args
                    .iter()
                    .find_map(|a| a.to_str().unwrap().strip_prefix("--callgrind-out-file="))
                    .unwrap();
                let dir = Path::new(out).parent().unwrap();
                std::fs::write(
                    dir.join("callgrind.out.7"),
                    dump_text(1, "Program termination", 0),
                )
                .unwrap();
                Ok(Exit {
                    status: exit_code(0),
                    stdout: "Testing a/b\nSuccess\n".into(),
                    stderr: String::new(),
                })
            }
        }
        let dumps = tempfile::tempdir().unwrap();
        let target = Target {
            name: "call".into(),
            executable: "/w/call".into(),
            cwd: "/w".into(),
            filter: String::new(),
        };
        let err = run_unit(&Unlabeled, &target, &dumps.path().join("x.csv")).unwrap_err();
        assert!(
            err.to_string()
                .contains("no `wasmtime-bench` callgrind dumps"),
            "{err}"
        );
    }

    #[test]
    fn overrides() {
        let (_tmp, config, mut options) = setup();
        options.targets = Some(vec!["trap".into()]);
        options.iterations = Some(3);
        let fake = FakeValgrind::new(&["a"]);
        run_with(&config, &options, &fake).unwrap();
        let calls = fake.calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        // Still filtered as configured.
        assert_eq!(calls[0].args.last().unwrap(), "^(group|other)");
        assert!(options.out.join("trap.002.csv").exists());
        assert!(!options.out.join("call.000.csv").exists());
    }

    /// A target named twice in `--targets` runs once, rather than its units
    /// writing the same files twice.
    #[test]
    fn repeated_target_runs_once() {
        let (_tmp, config, mut options) = setup();
        options.targets = Some(vec!["call".into(), "call".into()]);
        let fake = FakeValgrind::new(&["a"]);
        run_with(&config, &options, &fake).unwrap();
        assert_eq!(fake.calls.lock().unwrap().len(), 2);
    }

    #[test]
    fn unknown_target() {
        let (_tmp, config, mut options) = setup();
        options.targets = Some(vec!["nope".into()]);
        let err = run_with(&config, &options, &FakeValgrind::new(&["a"])).unwrap_err();
        assert!(err.to_string().contains("no bench target `nope`"), "{err}");
        assert!(err.to_string().contains("built: call, trap"), "{err}");
    }

    #[test]
    fn duplicate_target_names() {
        let messages = format!(
            "{MESSAGES}{}",
            MESSAGES.lines().next().unwrap().replace("/w/", "/v/")
        );
        let err = parse_cargo_messages(&messages).unwrap_err();
        assert_eq!(
            err.to_string(),
            "two bench targets named `call`: /w/target/release/deps/call-abc \
             and /v/target/release/deps/call-abc"
        );
    }

    /// A filter for a target that was not built does not stop the rest.
    #[test]
    fn filter_for_unbuilt_target() {
        let (_tmp, mut config, options) = setup();
        let micro = config.microbenchmarks.as_mut().unwrap();
        micro.target_filters.insert("gone".into(), "^x".into());
        let fake = FakeValgrind::new(&["a"]);
        run_with(&config, &options, &fake).unwrap();
        assert_eq!(fake.calls.lock().unwrap().len(), 4);
    }

    #[test]
    fn needs_config() {
        let (_tmp, mut config, options) = setup();
        config.microbenchmarks = None;
        assert!(run_with(&config, &options, &FakeValgrind::new(&["a"])).is_err());
    }
}
