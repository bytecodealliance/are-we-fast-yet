//! Benchmark slugs, for site file names and URLs. `site/js/slug.js` must
//! match; `site/tests/slug-cases.json` and
//! `site/tests/micro-file-name-cases.json` hold cases both test.

/// `bz2/benchmark.wasm` becomes `bz2-benchmark`: drop `.wasm`, turn `/` into
/// `-`, and any other character outside `[A-Za-z0-9._-]` into `_`.
///
/// Slugs are not reversible. The site maps them back by looking them up in
/// `index.json`'s benchmark list, and `awfy site` rejects collisions.
pub fn slug(benchmark: &str) -> String {
    let name = benchmark.strip_suffix(".wasm").unwrap_or(benchmark);
    name.chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '.' | '_' | '-' => c,
            '/' => '-',
            _ => '_',
        })
        .collect()
}

/// A microbenchmark's file name under the site's `data/microbenchmarks/`,
/// without `.json`. Bytes in `[A-Za-z0-9.-]` are kept and every other byte
/// becomes `_` and two uppercase hex digits.
///
/// Unlike [`slug`], this is lossless, because microbenchmark names come from
/// the wasmtime repo and could theoretically collide otherwise.
pub fn micro_file_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b == b'.' || b == b'-' {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("_{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases `site/js/slug.js`'s `microFileName` is also tested against.
    #[test]
    fn shared_micro_file_name_cases() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../site/tests/micro-file-name-cases.json");
        let cases: Vec<(String, String)> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(cases.len() > 3);
        for (name, want) in cases {
            assert_eq!(micro_file_name(&name), want, "{name}");
        }
    }

    /// Names that `slug` would merge get files of their own.
    #[test]
    fn micro_file_names_are_distinct() {
        let names = ["call/a b", "call/a_b", "call/a:b", "call-a_b"];
        let files: std::collections::BTreeSet<_> =
            names.iter().map(|n| micro_file_name(n)).collect();
        assert_eq!(files.len(), names.len());
    }

    /// The cases `site/js/slug.js` is also tested against.
    #[test]
    fn shared_cases() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../site/tests/slug-cases.json");
        let cases: Vec<(String, String)> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(cases.len() > 3);
        for (benchmark, want) in cases {
            assert_eq!(slug(&benchmark), want, "{benchmark}");
        }
    }

    /// Every benchmark in Sightglass gets its own slug, made only of
    /// characters that need no escaping in a URL or a file name.
    #[test]
    fn real_benchmarks_round_trip() {
        let benchmarks =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sightglass/benchmarks");
        let mut wasms =
            crate::run::parse_suite(&benchmarks.join("all.suite"), &benchmarks).unwrap();
        wasms.push("Geomean".into());
        let mut seen = std::collections::BTreeMap::new();
        for wasm in &wasms {
            let wasm = wasm.to_str().unwrap();
            let s = slug(wasm);
            assert!(
                s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            );
            if let Some(other) = seen.insert(s.clone(), wasm) {
                assert_eq!(other, wasm, "slug {s} collides");
            }
        }
        assert!(seen.len() > 20);
    }
}
