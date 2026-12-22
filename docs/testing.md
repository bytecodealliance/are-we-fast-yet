# Testing

Workflows are hard to test, so they stay thin and the logic lives in `awfy`
and the site's JS.

* **Rust:** unit, snapshot, and integration tests against the fixtures in
  `crates/awfy/tests/fixtures/`. `AWFY_UPDATE_SNAPSHOTS=1 cargo test` rewrites
  snapshots. `awfy run` is tested with a fake `sightglass-cli`.
* **Smoke test:** `ci.yml` runs `awfy run` and `awfy record` on one cheap
  benchmark under real Valgrind with the real `config.toml` flags. This catches
  Sightglass output changes and runners that lack a pinned ISA flag.
* **Site:** `node --test` for pure modules and Playwright against the fixture
  site.
* **Microbenchmarks:** `awfy micro` is tested with a fake valgrind. CI does
  not build Wasmtime's benches, which would take longer than the rest of CI;
  a dry run covers them for real.
* **Workflows:** dispatch `benchmark.yml` from a branch with `dry-run` and a
  one-benchmark `suite`, then inspect the artifacts. The `micro` job always
  runs every bench target. Dispatch `bisect.yml` with `dry-run` and a recorded
  run that regressed, and inspect its job summary and issue artifact.
