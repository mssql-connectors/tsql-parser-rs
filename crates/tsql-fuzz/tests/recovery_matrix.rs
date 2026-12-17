use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use tsql_differential::Corpus;
use tsql_parser::{EngineError, Source, TsqlParser};

fn assert_pipeline_safe(sql: &str, case: &str) {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let parser = TsqlParser::default();
        let source = Source::new("recovery-matrix", "mutation.sql", sql);
        let dialect =
            tsql_parser::Dialect::sql_server(tsql_parser::SqlServerVersion::SqlServer2025);
        let parsed = match parser.parse(&source, &dialect) {
            Ok(parsed) => parsed,
            Err(EngineError::Unsupported(_)) => return,
            Err(error) => panic!("{case}: unexpected parser failure: {error}"),
        };
        if !parsed.diagnostics.is_empty() {
            return;
        }
        let generated = parser
            .generate(&parsed.script, &dialect)
            .expect("diagnostic-free mutation generates");
        let reparsed = parser
            .parse(
                &Source::new(
                    "recovery-matrix-generated",
                    "generated.sql",
                    generated.clone(),
                ),
                &dialect,
            )
            .expect("generated mutation reparses");
        assert!(
            reparsed.diagnostics.is_empty(),
            "{case}: generated SQL acquired diagnostics: {:?}",
            reparsed.diagnostics
        );
        assert_eq!(
            parser
                .generate(&reparsed.script, &dialect)
                .expect("reparsed mutation regenerates"),
            generated,
            "{case}: generation is not idempotent"
        );
    }));
    assert!(outcome.is_ok(), "{case}: parser pipeline panicked");
}

#[test]
fn reviewed_fixture_prefixes_deletions_and_insertions_recover() {
    let corpus =
        Corpus::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"))
            .expect("committed corpus loads");
    let mut cases = 0;

    for fixture in corpus.fixtures() {
        let boundaries: Vec<_> = fixture
            .sql
            .char_indices()
            .map(|(start, _)| start)
            .chain(std::iter::once(fixture.sql.len()))
            .collect();
        for (index, boundary) in boundaries.iter().enumerate() {
            let prefix = &fixture.sql[..*boundary];
            assert_pipeline_safe(
                prefix,
                &format!("{} prefix ending at {boundary}", fixture.manifest.case_id),
            );
            cases += 1;

            for inserted in [",", ")", "SELECT ", "(", "FROM ", "NULL ", ";"] {
                let mut mutated = fixture.sql.clone();
                mutated.insert_str(*boundary, inserted);
                assert_pipeline_safe(
                    &mutated,
                    &format!(
                        "{} insertion {inserted:?} at {boundary}",
                        fixture.manifest.case_id
                    ),
                );
                cases += 1;
            }

            if index + 1 < boundaries.len() {
                let mut deleted = fixture.sql.clone();
                deleted.replace_range(boundaries[index]..boundaries[index + 1], "");
                assert_pipeline_safe(
                    &deleted,
                    &format!(
                        "{} deletion at {}..{}",
                        fixture.manifest.case_id,
                        boundaries[index],
                        boundaries[index + 1]
                    ),
                );
                cases += 1;
            }
        }
    }

    assert!(cases > 80_000, "only {cases} recovery cases ran");
}
