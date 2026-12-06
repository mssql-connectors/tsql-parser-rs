use tsql_api::{Generator, Lexer, Parser};
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    Dialect, Expression, FromSource, InValues, SelectStatement, Source, SqlServerVersion, Statement,
};

fn parse(
    sql: &str,
    version: SqlServerVersion,
) -> (tsql_model::Script, Vec<tsql_model::Diagnostic>) {
    let source = Source::new("query-integration", "query.sql", sql);
    let dialect = Dialect::sql_server(version);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("source lexes");
    let parsed = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect("query parses");
    (parsed.script, parsed.diagnostics)
}

fn select(sql: &str) -> SelectStatement {
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, []);
    let Some(Statement::Select(select)) = script
        .batches
        .into_iter()
        .flat_map(|batch| batch.statements)
        .find(|statement| matches!(statement, Statement::Select(_)))
    else {
        panic!("expected SELECT");
    };
    select
}

fn assert_round_trip(sql: &str) {
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, []);
    let generated = HandwrittenGenerator
        .generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025),
        )
        .expect("AST generates");
    let (reparsed, regenerated_diagnostics) = parse(&generated, SqlServerVersion::SqlServer2025);
    assert_eq!(regenerated_diagnostics, []);
    assert_eq!(
        HandwrittenGenerator
            .generate(
                &reparsed,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            )
            .expect("reparsed AST generates"),
        generated
    );
}

#[test]
fn parses_expression_predicate_type_and_subquery_families() {
    let statement = select(
        "SELECT dbo.f(a + 1) AS total, t.*, \
         CASE category WHEN 1 THEN 'one' ELSE 'other' END kind, \
         CAST(price AS decimal(10, 2)), TRY_CONVERT(int, raw_value, 1), \
         a NOT IN (1, 2), b IS NOT NULL, c BETWEEN 1 AND 9, \
         d NOT LIKE 'x%' ESCAPE '!', EXISTS (SELECT 1 FROM u), \
         (SELECT MAX(v) FROM values_table), \
         created_at COLLATE Latin1_General_CI_AS, \
         stamp AT TIME ZONE 'UTC', payload -> '$.name' \
         FROM dbo.t",
    );

    assert_eq!(statement.items.len(), 14);
    assert!(matches!(
        statement.items[0].expression,
        Expression::Function(_)
    ));
    assert!(matches!(
        statement.items[1].expression,
        Expression::Wildcard {
            qualifier: Some(_),
            ..
        }
    ));
    assert!(matches!(
        statement.items[2].expression,
        Expression::Case { .. }
    ));
    assert!(matches!(statement.items[3].expression, Expression::Cast(_)));
    assert!(matches!(
        statement.items[4].expression,
        Expression::Cast(ref cast) if cast.try_cast && cast.convert
    ));
    assert!(matches!(
        statement.items[5].expression,
        Expression::In { not: true, values: InValues::Expressions(ref values), .. }
            if values.len() == 2
    ));
    assert!(matches!(
        statement.items[6].expression,
        Expression::Is { not: true, .. }
    ));
    assert!(matches!(
        statement.items[7].expression,
        Expression::Between { .. }
    ));
    assert!(matches!(
        statement.items[8].expression,
        Expression::Like {
            not: true,
            escape: Some(_),
            ..
        }
    ));
    assert!(matches!(
        statement.items[9].expression,
        Expression::Exists { .. }
    ));
    assert!(matches!(
        statement.items[10].expression,
        Expression::Subquery { .. }
    ));
    assert!(matches!(
        statement.items[11].expression,
        Expression::Collate { .. }
    ));
    assert!(matches!(
        statement.items[12].expression,
        Expression::AtTimeZone { .. }
    ));
    assert!(matches!(
        statement.items[13].expression,
        Expression::Binary { .. }
    ));
}

#[test]
fn parses_window_functions_and_all_query_projection_modifiers() {
    let statement = select(
        "SELECT DISTINCT TOP (10) PERCENT WITH TIES \
         ROW_NUMBER() OVER (PARTITION BY region ORDER BY score DESC \
           ROWS BETWEEN 2 PRECEDING AND CURRENT ROW) AS rn, \
         SUM(ALL amount) OVER (ORDER BY id RANGE UNBOUNDED PRECEDING) total \
         INTO winners FROM dbo.scores",
    );

    assert_eq!(
        statement.modifier,
        Some(tsql_model::SelectModifier::Distinct)
    );
    assert!(statement
        .top
        .as_ref()
        .is_some_and(|top| top.percent && top.with_ties));
    assert_eq!(statement.items.len(), 2);
    let Expression::Function(first) = &statement.items[0].expression else {
        panic!("expected window function");
    };
    let window = first.over.as_ref().expect("OVER clause");
    assert_eq!(window.partition_by.len(), 1);
    assert_eq!(window.order_by.len(), 1);
    assert!(window.rows.is_some());
    assert!(statement.into.is_some());
}

#[test]
fn parses_ctes_table_sources_joins_apply_and_pivot_forms() {
    let statement = select(
        "WITH q(x) AS (SELECT id FROM dbo.input) \
         SELECT q.x FROM q \
         LEFT OUTER JOIN dbo.lookup AS l WITH (NOLOCK, INDEX(1)) ON q.x = l.x \
         CROSS APPLY dbo.expand(q.x) e \
         OUTER APPLY (SELECT 1 AS n) d \
         PIVOT (SUM(q.x) FOR q.x IN ([a], [b])) AS p",
    );

    assert!(statement.with_clause.is_some());
    assert_eq!(statement.from.len(), 1);
    assert!(matches!(
        &statement.from[0],
        FromSource::Pivot {
            source,
            ..
        } if matches!(source.as_ref(), FromSource::Apply { .. })
    ));
    assert!(contains_two_hints(&statement.from[0]));
}

#[test]
fn parses_every_query_tail_clause_and_set_operation() {
    let statement = select(
        "SELECT region, SUM(amount) total FROM dbo.sales \
         WHERE active = 1 GROUP BY region HAVING SUM(amount) > 10 \
         UNION ALL SELECT region, 0 FROM dbo.empty_sales \
         ORDER BY total DESC OFFSET 2 ROWS FETCH NEXT 5 ROWS ONLY \
         FOR JSON PATH ROOT('root') INCLUDE_NULL_VALUES \
         OPTION (MAXDOP 2, HASH JOIN, RECOMPILE)",
    );

    assert_eq!(statement.group_by.len(), 1);
    assert!(statement.having.is_some());
    assert_eq!(statement.set_operands.len(), 1);
    assert_eq!(statement.order_by.len(), 1);
    assert!(statement
        .offset_fetch
        .as_ref()
        .is_some_and(|offset| { offset.fetch.is_some() && !offset.first && offset.fetch_rows }));
    assert_eq!(
        statement
            .for_clause
            .as_ref()
            .map(|for_clause| for_clause.mode),
        Some(tsql_model::ForMode::JsonPath)
    );
    assert_eq!(statement.option.len(), 3);
    assert_eq!(statement.option[0].arguments.len(), 1);
    assert_eq!(
        statement
            .for_clause
            .as_ref()
            .map(|for_clause| for_clause.options.len()),
        Some(2)
    );
}

#[test]
fn query_generates_idempotently_for_both_sql_server_profiles() {
    let sql = "WITH q AS (SELECT id FROM t) SELECT q.id FROM q \
               WHERE q.id IN (SELECT id FROM u) \
               UNION SELECT id FROM v ORDER BY id";
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (script, diagnostics) = parse(sql, version);
        assert_eq!(diagnostics, []);
        let generated = HandwrittenGenerator
            .generate(&script, &Dialect::sql_server(version))
            .expect("generation");
        let (reparsed, diagnostics) = parse(&generated, version);
        assert_eq!(diagnostics, []);
        assert_eq!(
            HandwrittenGenerator
                .generate(&reparsed, &Dialect::sql_server(version))
                .expect("regeneration"),
            generated
        );
    }
}

#[test]
fn malformed_query_forms_recover_with_diagnostics() {
    for sql in [
        "SELECT CASE WHEN a THEN END",
        "SELECT f(1,, 2)",
        "SELECT x IN ()",
        "SELECT * FROM (SELECT 1)",
        "WITH q AS () SELECT * FROM q",
        "SELECT * FROM a JOIN b",
        "SELECT 1 ORDER 1",
        "SELECT 1 OFFSET 2 ROWS FETCH 5 ROWS ONLY",
    ] {
        let (_, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
        assert!(!diagnostics.is_empty(), "expected recovery for {sql}");
    }
}

#[test]
fn all_deep_query_shapes_round_trip() {
    for sql in [
        "SELECT CASE WHEN a > 1 THEN f(a) ELSE NULL END FROM t",
        "SELECT ROW_NUMBER() OVER (ORDER BY a ROWS BETWEEN UNBOUNDED PRECEDING AND 1 FOLLOWING) FROM t",
        "SELECT * FROM t LEFT JOIN u ON t.id = u.id CROSS APPLY dbo.f(t.id) f",
        "SELECT a FROM t PIVOT (SUM(v) FOR k IN ([x], [y])) p",
        "SELECT * FROM t FOR JSON PATH ROOT('root') INCLUDE_NULL_VALUES WITHOUT_ARRAY_WRAPPER",
        "SELECT * FROM t FOR XML PATH('row'), TYPE, ROOT('result'), ELEMENTS XSINIL, BINARY BASE64",
        "SELECT * FROM t WITH (NOLOCK, INDEX(1)) OPTION (MAXDOP 2, HASH JOIN, USE HINT('x'))",
        "SELECT a FROM t UNION ALL SELECT b FROM u INTERSECT SELECT c FROM v",
    ] {
        assert_round_trip(sql);
    }
}

#[test]
fn rejects_mismatched_dialect_profiles_explicitly() {
    let source = Source::new("dialect", "query.sql", "SELECT 1");
    let dialect = Dialect {
        name: "T-SQL Unknown".to_owned(),
        sql_server_version: SqlServerVersion::SqlServer2025,
    };
    let lexed = TsqlLexer
        .lex(&source, &dialect)
        .expect("lexing is value-safe");
    let error = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect_err("profile mismatch must fail closed");
    assert!(error
        .to_string()
        .contains("does not match SQL Server profile"));
    assert!(HandwrittenGenerator
        .generate(&tsql_model::Script::empty(), &dialect)
        .is_err());
}

fn contains_two_hints(source: &FromSource) -> bool {
    match source {
        FromSource::Named { hints, .. } => hints.len() == 2,
        FromSource::Join { left, right, .. } | FromSource::Apply { left, right, .. } => {
            contains_two_hints(left) || contains_two_hints(right)
        }
        FromSource::Pivot { source, .. } => contains_two_hints(source),
        FromSource::Derived { .. } | FromSource::Function { .. } => false,
    }
}
