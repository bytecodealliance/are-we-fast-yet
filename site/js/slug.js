// Benchmark slugs for file names and URLs. Must match `awfy::slug` and
// `awfy::micro_file_name` in Rust; both are tested against
// `site/tests/slug-cases.json` and `site/tests/micro-file-name-cases.json`.

/** `bz2/benchmark.wasm` becomes `bz2-benchmark`. */
export function slug(benchmark) {
  const name = benchmark.endsWith(".wasm") ? benchmark.slice(0, -5) : benchmark;
  // Iterate by code point, as Rust iterates `char`s.
  return Array.from(name, (c) =>
    /[A-Za-z0-9._-]/.test(c) ? c : c === "/" ? "-" : "_",
  ).join("");
}

/**
 * A microbenchmark's file name under `data/microbenchmarks/`, without
 * `.json`: `call/a b` becomes `call_2Fa_20b`. Bytes of the UTF-8 name in
 * `[A-Za-z0-9.-]` are kept and every other byte becomes `_` and two
 * uppercase hex digits. Lossless, unlike `slug`, so names never collide.
 */
export function microFileName(name) {
  return Array.from(new TextEncoder().encode(name), (b) => {
    const c = String.fromCharCode(b);
    return /[A-Za-z0-9.-]/.test(c) ? c : "_" + b.toString(16).toUpperCase().padStart(2, "0");
  }).join("");
}
