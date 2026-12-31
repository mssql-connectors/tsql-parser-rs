//! Bounded deterministic mutation and throughput support for the public T-SQL
//! pipeline.
//!
//! `tsql-fuzz` is intended for maintained release validation, not as a general
//! arbitrary-input fuzzing framework. [`run_fuzz`] starts from built-in T-SQL
//! seeds, applies a seeded local PRNG, enforces iteration/input/runtime bounds,
//! and checks token reconstruction, normalization, parser recovery, semantic
//! generation/reparse, and generator idempotence through public interfaces.
//! A captured panic or invariant failure is persisted to the requested
//! reproduction directory before an error is returned.
//!
//! The executable wraps this library with CLI arguments documented by
//! `tsql-fuzz --help`; release drivers should prefer the bounded smoke command
//! in the workspace README.

#![warn(missing_docs)]

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::str;
use std::time::{Duration, Instant};

use serde_json::Value;
use tsql_differential::{NormalizedObservation, TokenFingerprint};
use tsql_parser::{
    DiagnosticSeverity, Dialect, EngineError, HandwrittenParser, Lexer, Parser, Source,
    SqlServerVersion, TsqlLexer, TsqlParser,
};

const SEEDS: &[&str] = &[
    "SELECT 1;",
    "SELECT id, name FROM dbo.t WHERE enabled = 1 ORDER BY id;",
    "WITH q AS (SELECT id FROM dbo.t) SELECT * FROM q;",
    "INSERT INTO dbo.t(id, note) VALUES (1, 'x'), (2, NULL);",
    "UPDATE dbo.t SET note = 'updated' WHERE id = 1;",
    "DELETE FROM dbo.t WHERE id NOT IN (SELECT id FROM archive.t);",
    "DECLARE @id int = 1; IF @id > 0 BEGIN PRINT 'ok'; END;",
    "BEGIN CONVERSATION TIMER (@h) TIMEOUT = @seconds; SELECT 1;",
    "IF 1 = 1 BEGIN CONVERSATION TIMER (@h) TIMEOUT = CASE WHEN 1 = 1 THEN (SELECT 1) ELSE 2 END ELSE SELECT 3;",
    "EXECUTE dbo.proc @id = 1, @result OUTPUT;",
    "CREATE TABLE dbo.t(id int NOT NULL PRIMARY KEY, payload json NULL);",
    "BULK INSERT dbo.t FROM 'input.csv' WITH (FORMAT = 'CSV', FIRSTROW = 2);",
    "SELECT p.$node_id FROM dbo.Person AS p;",
    "SELECT * FROM OPENJSON(@doc) WITH (id int '$.id', note nvarchar(20));",
    include_str!("../../../fuzz/seeds/deeply-nested-parentheses.sql"),
];

const INSERTIONS: &[&str] = &[
    " ",
    "\t",
    "\r\n",
    "/* fuzz */",
    "-- fuzz\n",
    "SELECT",
    "FROM",
    "WHERE",
    "NULL",
    "GO",
    ";",
    ",",
    "(",
    ")",
    "[odd name]",
    "'unterminated",
    "@value",
    "1",
    "/*",
    "*/",
    "\u{FFFD}",
    "\u{03bb}",
    "\u{0000}",
];

/// Deterministic resource bounds and random seed for one fuzz run.
#[derive(Clone, Copy, Debug)]
pub struct FuzzConfig {
    /// Seed controlling every input mutation in this run.
    pub seed: u64,
    /// Maximum number of completed cases, unless runtime expires first.
    pub iterations: usize,
    /// Maximum byte length after each mutation.
    pub max_input_bytes: usize,
    /// Soft in-process wall-clock limit checked before each case.
    pub max_runtime: Duration,
}

/// Completed work and elapsed time for a successful bounded fuzz run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FuzzSummary {
    /// Seed supplied in the configuration.
    pub seed: u64,
    /// Number of cases completed before success or the runtime bound.
    pub iterations: usize,
    /// Number of individual mutations applied across completed cases.
    pub mutations: usize,
    /// Total elapsed wall-clock milliseconds.
    pub elapsed_ms: u128,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Prng(u64);

impl Prng {
    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn bounded(&mut self, upper: usize) -> usize {
        debug_assert!(upper > 0);
        let upper = u64::try_from(upper).expect("usize always fits in u64");
        usize::try_from(self.next() % upper).expect("remainder fits in the original usize")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CaseFailure {
    stage: String,
    message: String,
}

/// Runs deterministic bounded mutation fuzzing and persists minimized failures.
///
/// The run ends after the configured iteration count or runtime bound. A hard
/// external timeout should wrap release jobs as a second safety layer because
/// `max_runtime` is checked between cases.
///
/// # Errors
///
/// Returns an error after a panic or semantic invariant failure has been
/// captured. The error identifies the reproduction artifact.
pub fn run_fuzz(config: FuzzConfig, reproduction_dir: &Path) -> Result<FuzzSummary, String> {
    fs::create_dir_all(reproduction_dir).map_err(|error| {
        format!(
            "create reproduction directory {}: {error}",
            reproduction_dir.display()
        )
    })?;
    let current_input = reproduction_dir.join("current-input.sql");
    let started = Instant::now();
    let mut random = Prng(config.seed);
    let mut mutations = 0;
    let mut completed = 0;

    for iteration in 0..config.iterations {
        if started.elapsed() >= config.max_runtime {
            break;
        }
        let mut input = SEEDS[random.bounded(SEEDS.len())].to_owned();
        let mutation_count = 1 + random.bounded(7);
        for _ in 0..mutation_count {
            input = mutate(&input, &mut random, config.max_input_bytes);
        }
        mutations += mutation_count;
        fs::write(&current_input, input.as_bytes())
            .map_err(|error| format!("write current input {}: {error}", current_input.display()))?;

        if let Err(failure) = capture_case(input.as_bytes()) {
            let minimized = minimize(input.as_bytes(), &failure);
            return Err(persist_failure(
                reproduction_dir,
                config.seed,
                iteration,
                &failure,
                &minimized,
            )?);
        }
        completed += 1;
    }
    let _ = fs::remove_file(current_input);

    Ok(FuzzSummary {
        seed: config.seed,
        iterations: completed,
        mutations,
        elapsed_ms: started.elapsed().as_millis(),
    })
}

/// Runs the SQL Server 2025 parser repeatedly for one UTF-8 benchmark fixture.
///
/// Parsing continues until both the requested iteration count and minimum
/// runtime have been reached. The returned JSON reports requested/completed
/// iterations, statement count, elapsed seconds, and statements per second.
///
/// # Errors
///
/// Returns an error when the fixture is not valid T-SQL UTF-8 or violates a
/// parser round-trip invariant.
pub fn benchmark(
    input: &[u8],
    iterations: usize,
    minimum_runtime: Duration,
) -> Result<String, String> {
    let sql = str::from_utf8(input).map_err(|error| format!("invalid UTF-8 fixture: {error}"))?;
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let parser = TsqlParser::default();
    let source = Source::new("benchmark", "benchmark.sql", sql);
    let started = Instant::now();
    let mut statements = 0;

    let mut completed = 0;
    while completed < iterations || started.elapsed() < minimum_runtime {
        let output = parser
            .parse(&source, &dialect)
            .map_err(|error| format!("benchmark parse: {error}"))?;
        statements += output
            .script
            .batches
            .iter()
            .flat_map(|batch| &batch.statements)
            .filter(|statement| !matches!(statement, tsql_parser::Statement::Empty { .. }))
            .count();
        std::hint::black_box(output);
        completed += 1;
    }

    let elapsed = started.elapsed();
    let statements_f64 = f64::from(
        u32::try_from(statements)
            .map_err(|_| "benchmark statement count exceeds 32-bit report capacity".to_owned())?,
    );
    let statements_per_second = if elapsed.is_zero() {
        0.0
    } else {
        statements_f64 / elapsed.as_secs_f64()
    };
    serde_json::to_string(&serde_json::json!({
        "requested_iterations": iterations,
        "iterations": completed,
        "statements": statements,
        "elapsed_seconds": elapsed.as_secs_f64(),
        "statements_per_second": statements_per_second
    }))
    .map_err(|error| format!("serialize benchmark report: {error}"))
}

fn capture_case(input: &[u8]) -> Result<(), CaseFailure> {
    catch_unwind(AssertUnwindSafe(|| check_case(input))).unwrap_or_else(|_| {
        Err(CaseFailure {
            stage: "panic".to_owned(),
            message: "pipeline panicked".to_owned(),
        })
    })
}

#[allow(clippy::too_many_lines)]
fn check_case(input: &[u8]) -> Result<(), CaseFailure> {
    let sql = str::from_utf8(input).map_err(|error| CaseFailure {
        stage: "utf8".to_owned(),
        message: format!("invalid input safely rejected: {error}"),
    })?;
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let source = Source::new("fuzz", "fuzz.sql", sql);
    let parser = TsqlParser::default();

    let first_lex = TsqlLexer
        .lex(&source, &dialect)
        .map_err(|error| CaseFailure {
            stage: "lexer".to_owned(),
            message: error.to_string(),
        })?;
    let preserved = first_lex
        .tokens
        .iter()
        .fold(String::new(), |mut all, token| {
            for trivia in &token.leading_trivia {
                all.push_str(&trivia.text);
            }
            all.push_str(&token.text);
            all
        });
    if preserved != sql {
        return Err(CaseFailure {
            stage: "trivia".to_owned(),
            message: "token and trivia reconstruction differs from source".to_owned(),
        });
    }

    let normalized_tokens = first_lex
        .tokens
        .iter()
        .map(TokenFingerprint::from)
        .collect();
    let parsed = HandwrittenParser.parse(&source, &dialect, first_lex.clone());
    let parsed = match parsed {
        Ok(output) => output,
        Err(EngineError::Unsupported(_)) => return Ok(()),
        Err(EngineError::InvalidInput(message))
            if message.starts_with("expression nesting limit exceeded") =>
        {
            return Ok(());
        }
        Err(error) => {
            return Err(CaseFailure {
                stage: "parser".to_owned(),
                message: error.to_string(),
            });
        }
    };
    let first_normalized = NormalizedObservation::from_parse(&parsed, normalized_tokens);
    let repeat = parser
        .parse(&source, &dialect)
        .map_err(|error| CaseFailure {
            stage: "normalizer-repeat".to_owned(),
            message: error.to_string(),
        })?;
    let repeat_lex = TsqlLexer
        .lex(&source, &dialect)
        .map_err(|error| CaseFailure {
            stage: "normalizer-repeat-lexer".to_owned(),
            message: error.to_string(),
        })?;
    let repeat_tokens = repeat_lex
        .tokens
        .iter()
        .map(TokenFingerprint::from)
        .collect();
    if first_normalized != NormalizedObservation::from_parse(&repeat, repeat_tokens) {
        return Err(CaseFailure {
            stage: "normalizer".to_owned(),
            message: "repeated normalization changed".to_owned(),
        });
    }

    if parsed
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    {
        return Ok(());
    }
    let generated = parser
        .generate(&parsed.script, &dialect)
        .map_err(|error| CaseFailure {
            stage: "generator".to_owned(),
            message: format!("valid parse could not generate: {error}"),
        })?;
    let generated_source = Source::new("fuzz-generated", "generated.sql", generated.as_str());
    let reparsed = parser
        .parse(&generated_source, &dialect)
        .map_err(|error| CaseFailure {
            stage: "semantic-round-trip".to_owned(),
            message: format!("generated SQL did not parse: {error}"),
        })?;
    if !reparsed.diagnostics.is_empty() {
        return Err(CaseFailure {
            stage: "semantic-round-trip".to_owned(),
            message: "generated SQL acquired diagnostics".to_owned(),
        });
    }
    let original_ast = semantic_ast(first_normalized.ast);
    let relexed = TsqlLexer
        .lex(&generated_source, &dialect)
        .map_err(|error| CaseFailure {
            stage: "semantic-round-trip-lexer".to_owned(),
            message: error.to_string(),
        })?;
    let reparsed_observation = NormalizedObservation::from_parse(
        &reparsed,
        relexed.tokens.iter().map(TokenFingerprint::from).collect(),
    );
    let reparsed_ast = semantic_ast(reparsed_observation.ast);
    if original_ast != reparsed_ast {
        return Err(CaseFailure {
            stage: "semantic-round-trip".to_owned(),
            message: format!("generated SQL changed AST semantics: expected {original_ast}, actual {reparsed_ast}"),
        });
    }
    let regenerated = parser
        .generate(&reparsed.script, &dialect)
        .map_err(|error| CaseFailure {
            stage: "generator-stability".to_owned(),
            message: error.to_string(),
        })?;
    if regenerated != generated {
        return Err(CaseFailure {
            stage: "generator-stability".to_owned(),
            message: format!(
                "generator output is not idempotent: first {generated:?}, second {regenerated:?}"
            ),
        });
    }
    Ok(())
}

fn mutate(source: &str, random: &mut Prng, max_bytes: usize) -> String {
    let chars: Vec<char> = source.chars().collect();
    let operation = random.bounded(5);
    let mut output = match operation {
        0 => {
            let index = if chars.is_empty() {
                0
            } else {
                random.bounded(chars.len() + 1)
            };
            let mut value: String = chars[..index].iter().collect();
            value.push_str(INSERTIONS[random.bounded(INSERTIONS.len())]);
            value.extend(&chars[index..]);
            value
        }
        1 if !chars.is_empty() => {
            let index = random.bounded(chars.len());
            let mut value: String = chars[..index].iter().collect();
            value.extend(&chars[index + 1..]);
            value
        }
        2 if !chars.is_empty() => {
            let index = random.bounded(chars.len());
            let end = (index + 1 + random.bounded(8)).min(chars.len());
            let mut value: String = chars[..index].iter().collect();
            value.extend(&chars[end..]);
            value
        }
        3 => {
            let mut value = INSERTIONS[random.bounded(INSERTIONS.len())].to_owned();
            value.push_str(source);
            value
        }
        _ => {
            let mut value = source.to_owned();
            value.push(' ');
            value.push_str(INSERTIONS[random.bounded(INSERTIONS.len())]);
            value
        }
    };
    if output.len() > max_bytes {
        let mut boundary = max_bytes;
        while boundary > 0 && !output.is_char_boundary(boundary) {
            boundary -= 1;
        }
        output.truncate(boundary);
    }
    output
}

fn strip_spans(value: Value) -> Value {
    match value {
        Value::Array(values) => Value::Array(values.into_iter().map(strip_spans).collect()),
        Value::Object(values) => Value::Object(
            values
                .into_iter()
                .filter(|(key, _)| !matches!(key.as_str(), "span" | "start" | "end"))
                .map(|(key, value)| (key, strip_spans(value)))
                .collect(),
        ),
        scalar => scalar,
    }
}

fn semantic_ast(ast: tsql_differential::AstFingerprint) -> Value {
    remove_empty_statements(strip_spans(serde_json::to_value(ast).expect("AST JSON")))
}

fn remove_empty_statements(value: Value) -> Value {
    let Value::Object(values) = value else {
        return match value {
            Value::Array(values) => {
                Value::Array(values.into_iter().map(remove_empty_statements).collect())
            }
            scalar => scalar,
        };
    };
    Value::Object(
        values
            .into_iter()
            .map(|(key, value)| {
                let value = if key == "statements" {
                    let Value::Array(statements) = value else {
                        return (key, remove_empty_statements(value));
                    };
                    Value::Array(
                        statements
                            .into_iter()
                            .filter(|statement| {
                                statement.as_object().and_then(|object| object.get("kind"))
                                    != Some(&Value::String("empty".to_owned()))
                            })
                            .map(remove_empty_statements)
                            .collect(),
                    )
                } else if key == "batches" {
                    let Value::Array(mut batches) = remove_empty_statements(value) else {
                        unreachable!("batches normalize as an array");
                    };
                    batches.retain(|batch| {
                        batch
                            .as_object()
                            .and_then(|object| object.get("statements"))
                            .and_then(Value::as_array)
                            .is_some_and(|statements| !statements.is_empty())
                    });
                    Value::Array(batches)
                } else {
                    remove_empty_statements(value)
                };
                (key, value)
            })
            .collect(),
    )
}

fn minimize(input: &[u8], failure: &CaseFailure) -> Vec<u8> {
    let mut best = input.to_vec();
    while let Ok(text) = str::from_utf8(&best) {
        let chars: Vec<char> = text.chars().collect();
        if chars.len() < 2 {
            break;
        }
        let width = chars.len() / 2;
        let mut changed = false;
        for start in 0..chars.len() {
            let end = (start + width).min(chars.len());
            let candidate: String = chars[..start].iter().chain(chars[end..].iter()).collect();
            if capture_case(candidate.as_bytes())
                .as_ref()
                .err()
                .is_some_and(|candidate| candidate.stage == failure.stage)
            {
                best = candidate.into_bytes();
                changed = true;
                break;
            }
        }
        if !changed {
            for index in 0..chars.len() {
                let candidate: String = chars[..index]
                    .iter()
                    .chain(chars[index + 1..].iter())
                    .collect();
                if capture_case(candidate.as_bytes())
                    .as_ref()
                    .err()
                    .is_some_and(|candidate| candidate.stage == failure.stage)
                {
                    best = candidate.into_bytes();
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    best
}

fn persist_failure(
    dir: &Path,
    seed: u64,
    iteration: usize,
    failure: &CaseFailure,
    minimized: &[u8],
) -> Result<String, String> {
    fs::create_dir_all(dir)
        .map_err(|error| format!("create reproduction directory {}: {error}", dir.display()))?;
    let stem = format!("seed-{seed:016x}-case-{iteration:08}");
    let input_path = dir.join(format!("{stem}.sql"));
    fs::write(&input_path, minimized)
        .map_err(|error| format!("write reproduction {}: {error}", input_path.display()))?;
    let report = dir.join(format!("{stem}.json"));
    let value = serde_json::json!({
        "seed": seed,
        "iteration": iteration,
        "stage": failure.stage,
        "message": failure.message,
        "minimized_input": input_path,
        "review_status": "pending"
    });
    fs::write(
        &report,
        serde_json::to_vec_pretty(&value).expect("failure report serializes"),
    )
    .map_err(|error| format!("write failure report {}: {error}", report.display()))?;
    Ok(format!(
        "{} failure at iteration {iteration}; minimized reproduction: {}",
        failure.stage,
        input_path.display()
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use serde_json::Value;
    use tsql_differential::{sha256_hex, Corpus};

    use super::{capture_case, mutate, run_fuzz, FuzzConfig, Prng, SEEDS};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn mutation_is_deterministic_and_preserves_utf8_boundaries() {
        let mut first = Prng(0x5EED);
        let mut second = first;
        let left = mutate(SEEDS[0], &mut first, 64);
        let right = mutate(SEEDS[0], &mut second, 64);
        assert_eq!(left, right);
        assert!(left.len() <= 64);
    }

    #[test]
    fn valid_fixture_reaches_round_trip_invariants() {
        assert_eq!(capture_case(b""), Ok(()));
        assert_eq!(capture_case(b" "), Ok(()));
        assert_eq!(capture_case(b"SELECT 1;"), Ok(()));
        assert_eq!(capture_case(b"WITH q "), Ok(()));
        assert_eq!(
            capture_case("SELECT '\u{03bb}'; /* \u{FFFD} */".as_bytes()),
            Ok(())
        );
        assert_eq!(capture_case(b"BEGIN PRINT'\r\n'END"), Ok(()));
        assert_eq!(capture_case(b"SELECT FROM n AS"), Ok(()));
    }

    #[test]
    fn invalid_utf8_is_captured_as_a_safe_error() {
        let failure = capture_case(&[0xFF, 0xFE]).expect_err("invalid UTF-8 is rejected");
        assert_eq!(failure.stage, "utf8");
    }

    #[test]
    fn deeply_nested_parentheses_are_a_bounded_fuzz_seed() {
        assert_eq!(
            capture_case(include_bytes!(
                "../../../fuzz/seeds/deeply-nested-parentheses.sql"
            )),
            Ok(())
        );
    }

    #[test]
    fn reviewed_minimized_regressions_remain_clean() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/regressions");
        let manifest: Value = serde_json::from_slice(
            &fs::read(root.join("manifest.json")).expect("reviewed regression manifest"),
        )
        .expect("valid reviewed regression manifest");
        assert_eq!(manifest["review"]["status"], "approved");
        let fixtures = manifest["fixtures"]
            .as_array()
            .expect("reviewed regression fixtures");
        for fixture in fixtures {
            let path = fixture["path"].as_str().expect("fixture path");
            let input = fs::read(root.join(path)).expect("reviewed regression input");
            assert_eq!(
                fixture["source_sha256"].as_str().expect("source hash"),
                sha256_hex(&input)
            );
            assert_eq!(
                capture_case(&input),
                Ok(()),
                "{} must remain panic-free and round-trip stable",
                fixture["id"]
            );
        }
    }

    #[test]
    fn deterministic_mutation_smoke_exercises_recovery_and_round_trip_paths() {
        let root = std::env::temp_dir().join(format!(
            "tsql-fuzz-unit-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let summary = run_fuzz(
            FuzzConfig {
                seed: 0x01E9_D78A,
                iterations: 500,
                max_input_bytes: 4096,
                max_runtime: Duration::from_secs(30),
            },
            &root,
        )
        .expect("deterministic mutation smoke remains invariant-safe");
        let _ = fs::remove_dir_all(&root);

        assert_eq!(summary.iterations, 500);
        assert!(summary.mutations >= summary.iterations);
        assert!(summary.elapsed_ms < 30_000);
    }

    #[test]
    fn every_reviewed_fixture_prefix_recovers_without_panicking() {
        let corpus = Corpus::load(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"),
        )
        .expect("committed corpus loads");
        let mut prefix_count = 0;
        for fixture in corpus.fixtures() {
            for (end, _) in fixture.sql.char_indices() {
                assert_eq!(
                    capture_case(&fixture.sql.as_bytes()[..end]),
                    Ok(()),
                    "{} prefix ending at byte {end} must recover",
                    fixture.manifest.case_id
                );
                prefix_count += 1;
            }
            assert_eq!(
                capture_case(fixture.sql.as_bytes()),
                Ok(()),
                "{} must remain invariant-safe",
                fixture.manifest.case_id
            );
            prefix_count += 1;
        }
        assert!(prefix_count > 10_000);
    }

    #[test]
    fn every_reviewed_fixture_deletion_recovers_without_panicking() {
        let corpus = Corpus::load(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"),
        )
        .expect("committed corpus loads");
        let mut mutation_count = 0;
        for fixture in corpus.fixtures() {
            let boundaries: Vec<_> = fixture
                .sql
                .char_indices()
                .map(|(start, _)| start)
                .chain(std::iter::once(fixture.sql.len()))
                .collect();
            for pair in boundaries.windows(2) {
                let mut deleted = fixture.sql.clone();
                deleted.replace_range(pair[0]..pair[1], "");
                assert_eq!(
                    capture_case(deleted.as_bytes()),
                    Ok(()),
                    "{} deletion at bytes {}..{} must recover",
                    fixture.manifest.case_id,
                    pair[0],
                    pair[1]
                );
                mutation_count += 1;
            }
        }
        assert!(mutation_count > 10_000);
    }

    #[test]
    fn reviewed_fixture_token_insertions_recover_without_panicking() {
        let corpus = Corpus::load(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"),
        )
        .expect("committed corpus loads");
        let mut mutation_count = 0;
        for fixture in corpus.fixtures() {
            for boundary in fixture
                .sql
                .char_indices()
                .map(|(start, _)| start)
                .chain(std::iter::once(fixture.sql.len()))
            {
                for inserted in [",", ")", "SELECT ", "(", "FROM ", "NULL ", ";"] {
                    let mut mutated = fixture.sql.clone();
                    mutated.insert_str(boundary, inserted);
                    assert_eq!(
                        capture_case(mutated.as_bytes()),
                        Ok(()),
                        "{} insertion of {inserted:?} at byte {boundary} must recover",
                        fixture.manifest.case_id
                    );
                    mutation_count += 1;
                }
            }
        }
        assert!(mutation_count > 70_000);
    }
}
