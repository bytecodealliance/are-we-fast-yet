//! `config.toml`: run configuration. See `docs/architecture.md`.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sightglass_data::Phase;
use std::path::Path;

/// The struct for the top-level `config.toml` file.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Config {
    /// Benchmarking config options.
    pub benchmark: Benchmark,
    /// Statistical regression config options.
    pub regressions: Regressions,
    /// Options for bisecting a detected regression.
    pub bisect: Bisect,
    /// Generated site config options.
    pub site: Site,
    /// Wasmtime's Criterion microbenchmarks. Absent means they are not run.
    #[serde(default)]
    pub microbenchmarks: Option<Microbenchmarks>,
}

/// Config options for Wasmtime's Criterion microbenchmarks. See
/// `docs/microbenchmarks.md`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Microbenchmarks {
    /// Callgrind iterations per target. Each is its own work unit.
    pub iterations: u32,
    /// Bench targets to the Criterion filter regex that picks their benchmarks.
    /// If a key is not present then no filter will be applied (so all
    /// benchmarks will run).
    pub target_filters: std::collections::BTreeMap<String, String>,
}

/// Benchmarking config options.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Benchmark {
    /// Suite file, relative to `sightglass/`.
    pub suite: String,
    /// Callgrind iterations per benchmark.
    pub iterations: u32,
    /// Passed to `sightglass-cli` as `--engine-flags-common`.
    pub engine_flags: String,
}

/// Statistical regressions config options.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Regressions {
    /// The significance level to test at.
    pub significance_level: f64,
    /// The minimum relative change to be considered significant.
    pub min_relative_change: MinRelativeChange,
    /// `owner/name` of the repository regression issues are filed on.
    issue_repo: String,
    /// Comma-separated labels for regression issues, as `gh issue create
    /// --label` takes them.
    issue_labels: String,
}

/// The minimum relative change to be considered significant, per phase.
///
/// Instantiation's counts are small enough that fixed overheads dominate them,
/// so the same relative change means much less there than in the other two
/// phases.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct MinRelativeChange {
    /// Thresholds for the compilation phase.
    pub compilation: Thresholds,
    /// Thresholds for the instantiation phase.
    pub instantiation: Thresholds,
    /// Thresholds for the execution phase.
    pub execution: Thresholds,
}

/// One phase's thresholds.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Thresholds {
    /// For the suite geomean, which averages each benchmark's noise away and
    /// so justifies a tighter threshold than any one benchmark does.
    pub geomean: f64,
    /// For a single benchmark.
    pub individual: f64,
}

impl MinRelativeChange {
    /// Every phase's thresholds, in `Phase` order.
    pub fn phases(&self) -> [(Phase, &Thresholds); 3] {
        [
            (Phase::Compilation, &self.compilation),
            (Phase::Instantiation, &self.instantiation),
            (Phase::Execution, &self.execution),
        ]
    }

    /// One phase's thresholds.
    pub fn for_phase(&self, phase: Phase) -> &Thresholds {
        match phase {
            Phase::Compilation => &self.compilation,
            Phase::Instantiation => &self.instantiation,
            Phase::Execution => &self.execution,
        }
    }
}

/// Options for bisecting a detected regression. See `docs/regressions.md`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Bisect {
    /// Callgrind iterations per side. Bisect only tells "no change" from the
    /// detected regression, rather than testing significance afresh.
    pub iterations: u32,
    /// The share of the detected change, in log terms, a commit's own change
    /// must reach to be blamed.
    pub blame_share: f64,
    /// How far the commits' changes may sum from the detected change, as a
    /// share of it, and still account for it.
    pub completeness_tolerance: f64,
}

/// Config options for site generation.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Site {
    /// Where the site is deployed, with a trailing `/`.
    pub base_url: String,
    /// `owner/name` of this repository, for links to raw data.
    pub repo: String,
}

impl Config {
    /// Load `<root>/config.toml`.
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join("config.toml");
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }
}

/// The scalar at a dotted key such as `regressions.issue-repo`, as a string.
pub fn get(root: &Path, key: &str) -> Result<String> {
    // Validate the whole file first.
    Config::load(root)?;
    let text = std::fs::read_to_string(root.join("config.toml"))?;
    let mut value = toml::Value::Table(text.parse()?);
    for part in key.split('.') {
        value = match value {
            toml::Value::Table(mut t) => t.remove(part),
            _ => None,
        }
        .with_context(|| format!("unknown config key `{key}`"))?;
    }
    match value {
        toml::Value::String(s) => Ok(s),
        toml::Value::Table(_) | toml::Value::Array(_) => {
            anyhow::bail!("config key `{key}` is not a single value")
        }
        other => Ok(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_keys() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        assert_eq!(
            get(&root, "regressions.issue-repo").unwrap(),
            "bytecodealliance/are-we-fast-yet"
        );
        assert_eq!(
            get(&root, "regressions.issue-labels").unwrap(),
            "performance,awfy"
        );
        assert_eq!(get(&root, "benchmark.iterations").unwrap(), "6");
        assert_eq!(
            get(
                &root,
                "regressions.min-relative-change.execution.individual"
            )
            .unwrap(),
            "0.01"
        );
        assert!(get(&root, "regressions").is_err());
        assert!(get(&root, "regressions.min-relative-change").is_err());
        assert!(get(&root, "regressions.nope").is_err());
    }

    #[test]
    fn loads_repo_config() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let config = Config::load(&root).unwrap();
        assert_eq!(config.benchmark.suite, "benchmarks/default.suite");
        // Line continuations leave one space between flags and no newlines.
        let flags = &config.benchmark.engine_flags;
        assert!(flags.starts_with("-Cparallel-compilation=n --target x86_64-unknown-linux-gnu "));
        assert!(!flags.contains('\n'));
        assert!(!flags.contains("  "));
        assert!(config.site.base_url.ends_with('/'));
    }

    #[test]
    fn rejects_unknown_keys() {
        let text = r#"
            [benchmark]
            suite = "s"
            iterations = 1
            engine-flags = ""
            typo = 1
            [regressions]
            significance-level = 0.01
            issue-repo = "a/b"
            issue-labels = ""
            [regressions.min-relative-change.compilation]
            geomean = 0.002
            individual = 0.01
            [regressions.min-relative-change.instantiation]
            geomean = 0.02
            individual = 0.05
            [regressions.min-relative-change.execution]
            geomean = 0.002
            individual = 0.01
            [bisect]
            iterations = 2
            blame-share = 0.25
            completeness-tolerance = 0.25
            [site]
            base-url = "https://example.com/"
            repo = "a/b"
        "#;
        assert!(toml::from_str::<Config>(text).is_err());
    }

    /// Every phase must be configured: a missing one is a load error rather
    /// than a silent zero.
    #[test]
    fn rejects_missing_phase() {
        let text = r#"
            [benchmark]
            suite = "s"
            iterations = 1
            engine-flags = ""
            [regressions]
            significance-level = 0.01
            issue-repo = "a/b"
            issue-labels = ""
            [regressions.min-relative-change.compilation]
            geomean = 0.002
            individual = 0.01
            [regressions.min-relative-change.execution]
            geomean = 0.002
            individual = 0.01
            [bisect]
            iterations = 2
            blame-share = 0.25
            completeness-tolerance = 0.25
            [site]
            base-url = "https://example.com/"
            repo = "a/b"
        "#;
        assert!(toml::from_str::<Config>(text).is_err());
    }
}
