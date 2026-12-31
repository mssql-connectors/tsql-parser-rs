//! Command-line facade for one-off parsing, generation, and corpus
//! verification.
//!
//! The binary fixes the dialect to SQL Server 2025:
//!
//! ```text
//! tsql-parser-cli "SELECT 1;"
//! tsql-parser-cli parse "SELECT 1;"
//! tsql-parser-cli generate "SELECT (1 + 2) * 3;"
//! tsql-parser-cli verify conformance/manifest.json
//! tsql-parser-cli observe sqlserver-2022 query.sql
//! ```
//!
//! Parse and generate print operation diagnostics to standard error and exit
//! with status 1 on parser, generator, or verification failure. Invalid command
//! usage prints help and exits with status 2. A successful parse prints the
//! non-empty statement count; generation prints canonical SQL; verification
//! prints each validated fixture followed by a corpus summary. `observe` takes
//! `sqlserver-2022` or `sqlserver-2025` and a SQL file, and prints exactly one
//! line for external validation tooling: `accepted statements=<kinds>`,
//! `rejected <codes> offsets=<starts> statements=<kinds>` with comma-separated
//! diagnostic codes, diagnostic start offsets, and non-empty top-level statement kinds,
//! or `unsupported`. It exits 0 for any
//! parser verdict and 1 for unreadable input.
//!
//! This binary has no library API. Library consumers should use `tsql-parser`,
//! `tsql-differential`, or `tsql-fuzz` directly.

use std::{env, path::Path, process::ExitCode};

use tsql_differential::{
    ComparisonCase, ComparisonOutcome, Corpus, DifferentialHarness, FrozenSnapshot, Inventory,
    InventoryEntry, InventoryProfile, InventoryStatus, InventoryTestStatus, NormalizedObservation,
    ObservedResult, SnapshotStore, Subject,
};
use tsql_parser::{
    Dialect, EngineError, HandwrittenParser, Lexer, Parser, Script, Source, SqlServerVersion,
    TsqlLexer, TsqlParser,
};

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    match arguments.as_slice() {
        [command] if command == "verify" => usage(),
        [command, manifest] if command == "verify" => verify_corpus(manifest),
        [command, manifest, corpus] if command == "inventory" || command == "inventory-report" => {
            verify_inventory(manifest, corpus, command == "inventory-report")
        }
        [command, dialect, path] if command == "observe" => observe_file(dialect, path),
        [sql] => parse_sql(sql),
        [command, sql] if command == "parse" => parse_sql(sql),
        [command, sql] if command == "generate" => generate_sql(sql),
        _ => usage(),
    }
}

fn usage() -> ExitCode {
    eprintln!(
        "usage:\n  tsql-parser-cli <T-SQL>\n  tsql-parser-cli parse <T-SQL>\n  tsql-parser-cli generate <T-SQL>\n  tsql-parser-cli observe <sqlserver-2022|sqlserver-2025> <SQL-FILE>\n  tsql-parser-cli verify <CORPUS-MANIFEST>\n  tsql-parser-cli inventory <INVENTORY-MANIFEST> <CORPUS-MANIFEST>\n  tsql-parser-cli inventory-report <INVENTORY-MANIFEST> <CORPUS-MANIFEST>"
    );
    ExitCode::from(2)
}

fn verify_corpus(manifest: &str) -> ExitCode {
    let corpus = match Corpus::load(manifest) {
        Ok(corpus) => corpus,
        Err(error) => {
            eprintln!("corpus verification failed: {error}");
            return ExitCode::FAILURE;
        }
    };

    for fixture in corpus.fixtures() {
        let case = match fixture.to_comparison_case() {
            Ok(case) => case,
            Err(error) => {
                eprintln!("fixture {} failed: {error}", fixture.manifest.case_id);
                return ExitCode::FAILURE;
            }
        };
        let outcome = match DifferentialHarness::new(
            ConcreteSubject,
            LoadedSnapshotStore(fixture.snapshot.clone()),
        )
        .compare(&case)
        {
            Ok(outcome) => outcome,
            Err(error) => {
                eprintln!("fixture {} failed: {error}", fixture.manifest.case_id);
                return ExitCode::FAILURE;
            }
        };
        match outcome {
            ComparisonOutcome::Match => {
                println!(
                    "VALID {} {} {}",
                    fixture.manifest.case_id, fixture.manifest.dialect, fixture.manifest.profile_id
                );
            }
            outcome @ ComparisonOutcome::Mismatch { .. } => {
                eprintln!(
                    "{}",
                    render_comparison_with(&outcome, &case, ComparisonOutcome::render)
                );
                return ExitCode::FAILURE;
            }
        }
    }

    println!("{}", corpus.verification_report().render());
    ExitCode::SUCCESS
}

fn verify_inventory(manifest: &str, corpus: &str, render_report: bool) -> ExitCode {
    let Some(root) = inventory_repository_root(manifest) else {
        eprintln!("inventory verification failed: could not determine repository root");
        return ExitCode::FAILURE;
    };
    let inventory = match Inventory::load(manifest, corpus, root) {
        Ok(inventory) => inventory,
        Err(error) => {
            eprintln!("inventory verification failed: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = validate_inventory_runtime(&inventory) {
        eprintln!("inventory verification failed: {error}");
        return ExitCode::FAILURE;
    }
    let report = inventory.report();
    if render_report {
        print!("{}", report.render());
    } else {
        println!(
            "verified syntax inventory revision {} with {} entries",
            report.revision, report.entry_count
        );
    }
    ExitCode::SUCCESS
}

fn validate_inventory_runtime(inventory: &Inventory) -> Result<(), EngineError> {
    for entry in inventory.entries() {
        validate_inventory_entry_runtime(entry)?;
    }
    Ok(())
}

fn validate_inventory_entry_runtime(entry: &InventoryEntry) -> Result<(), EngineError> {
    for assessment in &entry.assessments {
        if assessment.status == InventoryStatus::OutOfScope
            || assessment.test_status == InventoryTestStatus::Untested
        {
            continue;
        }
        let version = match assessment.profile {
            InventoryProfile::SqlServer2022 => SqlServerVersion::SqlServer2022,
            InventoryProfile::SqlServer2025 => SqlServerVersion::SqlServer2025,
            InventoryProfile::AzureSql
            | InventoryProfile::AzureSynapse
            | InventoryProfile::MicrosoftFabric => continue,
        };
        let dialect = Dialect::sql_server(version);
        let source = Source::new(
            entry.id.clone(),
            format!("inventory/{}.sql", entry.id),
            entry.evidence.original_sql.clone(),
        );
        let result = TsqlParser::default().parse(&source, &dialect);
        match (entry.evidence.observed_result, result) {
            (ObservedResult::Accepted, Ok(output)) if output.diagnostics.is_empty() => {}
            (ObservedResult::Recovered, Ok(output)) if !output.diagnostics.is_empty() => {}
            (ObservedResult::Unsupported, Err(EngineError::Unsupported(_))) => {}
            (observed, actual) => {
                return Err(EngineError::InvalidInput(format!(
                    "inventory entry {} expected {observed:?} for {:?}, actual {}",
                    entry.id,
                    assessment.profile,
                    match actual {
                        Ok(output) if output.diagnostics.is_empty() => "accepted".to_owned(),
                        Ok(_) => "recovered with diagnostics".to_owned(),
                        Err(error) => error.to_string(),
                    }
                )));
            }
        }
    }
    Ok(())
}

fn inventory_repository_root(manifest: &str) -> Option<std::path::PathBuf> {
    let manifest = Path::new(manifest);
    let mut candidate = if manifest.is_absolute() {
        manifest.parent()?.to_path_buf()
    } else {
        env::current_dir()
            .ok()?
            .join(manifest)
            .parent()?
            .to_path_buf()
    };
    loop {
        if candidate.join("Cargo.toml").is_file()
            && candidate.join("conformance/manifest.json").is_file()
            && candidate.join("inventory").is_dir()
        {
            return Some(candidate);
        }
        if !candidate.pop() {
            return None;
        }
    }
}

fn render_comparison_with(
    outcome: &ComparisonOutcome,
    case: &ComparisonCase,
    render: impl FnOnce(&ComparisonOutcome, &ComparisonCase) -> Result<String, EngineError>,
) -> String {
    render(outcome, case).unwrap_or_else(|error| format!("could not render mismatch: {error}"))
}

fn parse_sql(sql: &str) -> ExitCode {
    let parser = TsqlParser::default();
    let source = Source::new("cli", "stdin", sql);
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);

    match parser.parse(&source, &dialect) {
        Ok(output) if output.diagnostics.is_empty() => {
            let statement_count: usize = output
                .script
                .batches
                .iter()
                .flat_map(|batch| &batch.statements)
                .filter(|statement| !matches!(statement, tsql_parser::Statement::Empty { .. }))
                .count();
            println!("parsed {statement_count} statement(s)");
            ExitCode::SUCCESS
        }

        Ok(output) => {
            for diagnostic in output.diagnostics {
                eprintln!("{}: {}", diagnostic.code, diagnostic.message);
            }
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn observe_file(dialect: &str, path: &str) -> ExitCode {
    let version = match dialect {
        "sqlserver-2022" => SqlServerVersion::SqlServer2022,
        "sqlserver-2025" => SqlServerVersion::SqlServer2025,
        _ => return usage(),
    };
    let sql = match std::fs::read_to_string(path) {
        Ok(sql) => sql,
        Err(error) => {
            eprintln!("cannot read {path}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let source = Source::new("cli", path, sql);
    match TsqlParser::default().parse(&source, &Dialect::sql_server(version)) {
        Ok(output) => {
            let kinds: Vec<String> = output
                .script
                .batches
                .iter()
                .flat_map(|batch| &batch.statements)
                .filter(|statement| !matches!(statement, tsql_parser::Statement::Empty { .. }))
                .map(statement_kind)
                .collect();
            let statements = format!("statements={}", kinds.join(","));
            if output.diagnostics.is_empty() {
                println!("accepted {statements}");
            } else {
                let codes: Vec<&str> = output
                    .diagnostics
                    .iter()
                    .map(|diagnostic| diagnostic.code.as_str())
                    .collect();
                let offsets: Vec<String> = output
                    .diagnostics
                    .iter()
                    .filter_map(|diagnostic| diagnostic.span.map(|span| span.start.to_string()))
                    .collect();
                println!(
                    "rejected {} offsets={} {statements}",
                    codes.join(","),
                    offsets.join(",")
                );
            }
        }
        Err(EngineError::Unsupported(_)) => println!("unsupported"),
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// Top-level statement variant name, such as `Select` or `Error`.
fn statement_kind(statement: &tsql_parser::Statement) -> String {
    format!("{statement:?}")
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect()
}

fn generate_sql(sql: &str) -> ExitCode {
    let parser = TsqlParser::default();
    let source = Source::new("cli", "stdin", sql);
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);

    match parser.parse(&source, &dialect) {
        Ok(output) if output.diagnostics.is_empty() => {
            emit_generated(&parser, &output.script, &dialect)
        }
        Ok(output) => {
            for diagnostic in output.diagnostics {
                eprintln!("{}: {}", diagnostic.code, diagnostic.message);
            }
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn emit_generated(parser: &TsqlParser, script: &Script, dialect: &Dialect) -> ExitCode {
    match parser.generate(script, dialect) {
        Ok(generated) => {
            println!("{generated}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

struct ConcreteSubject;

impl Subject for ConcreteSubject {
    fn name(&self) -> &'static str {
        "concrete-lexer-parser"
    }

    fn observe(&self, case: &ComparisonCase) -> Result<NormalizedObservation, EngineError> {
        observe_with_lexer(&TsqlLexer, case)
    }
}

fn observe_with_lexer(
    lexer_stage: &dyn Lexer,
    case: &ComparisonCase,
) -> Result<NormalizedObservation, EngineError> {
    let lexed = lexer_stage.lex(&case.source, &case.dialect)?;
    if lexed
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == tsql_parser::DiagnosticSeverity::Error)
    {
        return Ok(NormalizedObservation::from_lexical_failure(&lexed));
    }

    let tokens: Vec<_> = lexed
        .tokens
        .iter()
        .map(tsql_differential::TokenFingerprint::from)
        .collect();
    let parsed = HandwrittenParser.parse(&case.source, &case.dialect, lexed)?;
    Ok(NormalizedObservation::from_parse(&parsed, tokens))
}

struct LoadedSnapshotStore(FrozenSnapshot);

impl SnapshotStore for LoadedSnapshotStore {
    fn load(&self, _case: &ComparisonCase) -> Result<FrozenSnapshot, EngineError> {
        Ok(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tsql_differential::{ComparisonCase, Corpus};
    use tsql_parser::{walk_script, AstVisitor, EngineError, LexOutput, Lexer, Source, Statement};

    use super::{
        emit_generated, observe_with_lexer, render_comparison_with,
        validate_inventory_entry_runtime, ComparisonOutcome, Dialect, Script, SqlServerVersion,
        TsqlParser,
    };

    struct FailingLexer;

    impl Lexer for FailingLexer {
        fn name(&self) -> &'static str {
            "failing"
        }

        fn lex(&self, _source: &Source, _dialect: &Dialect) -> Result<LexOutput, EngineError> {
            Err(EngineError::InvalidInput("lexer failed".to_owned()))
        }
    }

    #[derive(Default)]
    struct CorpusVisitor {
        scripts: usize,
        statements: usize,
    }

    impl AstVisitor for CorpusVisitor {
        fn visit_script(&mut self, _script: &Script) {
            self.scripts += 1;
        }

        fn visit_statement(&mut self, statement: &Statement) {
            self.statements += 1;
            let span = statement.span();
            assert!(span.start <= span.end);
        }

        fn visit_ddl_object(&mut self, object: &tsql_parser::DdlObject) {
            let span = object.span();
            assert!(span.start <= span.end);
        }

        fn visit_table_element(&mut self, element: &tsql_parser::TableElement) {
            let span = element.span();
            assert!(span.start <= span.end);
        }

        fn visit_table_operation(&mut self, operation: &tsql_parser::TableOperation) {
            let span = operation.span();
            assert!(span.start <= span.end);
        }
    }

    #[test]
    fn generation_output_covers_success_and_explicit_stage_failure() {
        let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
        assert_eq!(
            emit_generated(&TsqlParser::default(), &Script::empty(), &dialect),
            std::process::ExitCode::SUCCESS
        );
        assert_eq!(
            emit_generated(&TsqlParser::unsupported(), &Script::empty(), &dialect),
            std::process::ExitCode::FAILURE
        );

        let case = ComparisonCase {
            id: "failing-lexer".to_owned(),
            source: Source::new("failing-lexer", "query.sql", "SELECT 1"),
            dialect,
        };
        assert!(observe_with_lexer(&FailingLexer, &case).is_err());
        assert_eq!(FailingLexer.name(), "failing");

        let outcome = ComparisonOutcome::Match;
        let failure = render_comparison_with(&outcome, &case, |_, _| {
            Err(EngineError::InvalidInput("renderer failed".to_owned()))
        });
        assert!(failure.contains("could not render mismatch"));
    }

    #[test]
    fn inventory_runtime_validation_rejects_false_covered_sql() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let inventory = tsql_differential::Inventory::load(
            repository.join("inventory/manifest.json"),
            repository.join("conformance/manifest.json"),
            &repository,
        )
        .expect("committed inventory loads");
        let mut false_claim = inventory.entries()[0].clone();
        false_claim.evidence.original_sql =
            "CREATE ASSEMBLY false_claim FROM 'app.dll';".to_owned();

        let error =
            validate_inventory_entry_runtime(&false_claim).expect_err("false claim must fail");
        assert!(error.to_string().contains("expected Accepted"));
    }

    #[test]
    fn committed_corpus_exercises_public_visitors_and_generation() {
        let corpus = Corpus::load(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"),
        )
        .expect("committed corpus loads");
        let parser = TsqlParser::default();
        let mut visitor = CorpusVisitor::default();
        let mut generated_count = 0;

        for fixture in corpus.fixtures() {
            let case = fixture
                .to_comparison_case()
                .expect("validated fixture becomes a comparison case");
            let parsed = parser
                .parse(&case.source, &case.dialect)
                .expect("committed syntax either parses or recovers with diagnostics");
            walk_script(&mut visitor, &parsed.script);

            if parsed.diagnostics.is_empty() {
                let generated = parser
                    .generate(&parsed.script, &case.dialect)
                    .expect("diagnostic-free committed AST generates");
                let reparsed = parser
                    .parse(
                        &Source::new(
                            format!("{}-generated", case.id),
                            format!("{}.generated.sql", case.id),
                            generated.clone(),
                        ),
                        &case.dialect,
                    )
                    .expect("generated committed SQL reparses");
                assert!(
                    reparsed.diagnostics.is_empty(),
                    "generated corpus case {} recovered: {:?}",
                    case.id,
                    reparsed.diagnostics
                );
                assert_eq!(
                    parser
                        .generate(&reparsed.script, &case.dialect)
                        .expect("regenerated committed AST"),
                    generated,
                    "generation is not idempotent for {}",
                    case.id
                );
                generated_count += 1;
            }
        }

        assert_eq!(visitor.scripts, corpus.fixtures().len());
        assert!(visitor.statements >= corpus.fixtures().len());
        assert!(
            generated_count >= 50,
            "only {generated_count} fixtures generated"
        );
    }
}
