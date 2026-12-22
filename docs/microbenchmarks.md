# Microbenchmarks

Alongside the Sightglass suite, each run measures Wasmtime's own Criterion
benchmarks. They are tracked separately from the suite, stored in their own
file, shown in their own section on the site, are not part of the Geomean, and
file no regression issues.

This needs Wasmtime's benches to measure themselves under Valgrind, as
described below. Benches which don't properly measure themselves with Valgrind
are ignored.

## How they are measured

Wasmtime's benches need to use the `wasmtime_bench_util` to time themselves.
When run under Valgrind these helpers will produce a callgrind dump of the
timed region. They also print markers to stdout which are used to pair up the
benchmarks with callgrind dumps.

`awfy micro` runs benches previously built with `cargo bench --no-run` (see
[Running locally](#running-locally)). In CI, `benchmark.yml`'s `micro` job
builds them at the commit the shards measure, in the Wasmtime checkout the
engine was built in. Each target is run in
Criterion's `--test` mode, which calls each benchmark's routine exactly once.
Setting the `--iterations` flag or using `config.toml` will aggregate results
over multiple runs.

## Which targets

Every bench target the build produces is run, as named in Cargo's messages, so
a new target in Wasmtime is picked up without a change here.

A target runs all its benchmarks, unless `[microbenchmarks.target-filters]`
in `config.toml` gives it a Criterion filter regex, in which case benchmarks
the filter leaves out never run.

## Data

A run that measured microbenchmarks has `microbenchmarks.csv.gz` beside
`sightglass.csv.gz`, in the same format, and a `[microbenchmarks]` table in
`metadata.toml` with the iterations, any per-target failures, and any
unmeasured benchmarks. Runs from before microbenchmarks, and runs where
building or running them failed, have neither; `awfy lint-data` checks the two
appear together. See [data.md](data.md).

## Failure

A failure to build or run the microbenchmarks never costs the suite's data:
the `micro` job may fail without failing the run, and the run is then recorded
without them, with a warning in the job summary.

## Running locally

```sh
cd path/to/wasmtime
cargo bench --no-run --message-format=json \
  -p wasmtime-cli -p wasmtime-wasi-http --features test-programs-artifacts/release-artifacts \
  > benches.json
cd path/to/are-we-fast-yet
cargo run --release -p awfy -- micro --cargo-messages path/to/wasmtime/benches.json \
  --out /tmp/micro --iterations 1 --targets compile,wasi
```

The benches need the `wasm32-wasip1`, `wasm32-wasip2`, `wasm32-wasip3`, and
`wasm32-unknown-unknown` targets installed, and `valgrind` and `setarch` on
`PATH`. To look at one bench by hand, run it as `awfy micro` does:

```sh
valgrind --tool=callgrind --cache-sim=yes --branch-sim=yes --instr-atstart=no \
  target/release/deps/call-<hash> --bench --test 'sync/no-hook/'
```

and each `callgrind.out.<pid>.<n>` with `Trigger: Client Request:
wasmtime-bench` is the dump announced by the `n`th `wasmtime-bench dump` line,
under the `Testing` line of the benchmark that made it.

