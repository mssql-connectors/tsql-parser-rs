use tsql_api::{walk_script, AstVisitor, Generator, Lexer, Parser};
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    Dialect, Expression, FromSource, SelectStatement, Source, SqlServerVersion, Statement,
};

#[test]
fn offset_without_order_by_is_diagnosed() {
    let sql = "SELECT 1 OFFSET 2 ROWS";
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (_, diagnostics) = parse(sql, version);
        assert_eq!(diagnostics.len(), 1, "{version:?}: {diagnostics:?}");
        assert_eq!(diagnostics[0].code, "PARSER_EXPECTED_TOKEN");
        assert_eq!(diagnostics[0].span, tsql_model::Span::new(9, 15));
    }
}

#[test]
fn missing_offset_has_no_fabricated_expression() {
    let sql = "SELECT 1 ORDER BY 1 OFFSET ROWS";
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (script, diagnostics) = parse(sql, version);
        let Statement::Select(select) = &script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        assert!(select.offset_fetch.is_none(), "{:?}", select.offset_fetch);
        assert_eq!(diagnostics.len(), 1, "{version:?}: {diagnostics:?}");
        assert_eq!(diagnostics[0].code, "PARSER_EXPECTED_EXPRESSION");
        assert_eq!(diagnostics[0].span, tsql_model::Span::new(27, 31));
    }
}

#[test]
fn query_tail_counts_preserve_ast_and_spans_in_both_profiles() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (sql, first, rows) in [
            (
                "SELECT 1 ORDER BY 1 OFFSET @skip ROW FETCH FIRST (SELECT 2) ROW ONLY",
                true,
                false,
            ),
            (
                "SELECT 1 ORDER BY 1 OFFSET @skip ROWS FETCH NEXT (SELECT 2) ROWS ONLY",
                false,
                true,
            ),
        ] {
            let (script, diagnostics) = parse(sql, version);
            assert_eq!(diagnostics, [], "{version:?}: {sql}");
            let Statement::Select(select) = &script.batches[0].statements[0] else {
                panic!("expected SELECT");
            };
            assert_eq!(select.order_by.len(), 1);
            let tail = select.offset_fetch.as_ref().expect("OFFSET");
            assert!(matches!(&tail.offset, Expression::Variable { text, .. } if text == "@skip"));
            let offset = sql.find("@skip").unwrap();
            assert_eq!(
                tail.offset.span(),
                tsql_model::Span::new(offset, offset + 5).unwrap()
            );
            let fetch = tail.fetch.as_ref().expect("FETCH expression");
            assert!(matches!(fetch, Expression::Subquery { .. }));
            let subquery = sql.find("(SELECT 2)").unwrap();
            assert_eq!(
                fetch.span(),
                tsql_model::Span::new(subquery, subquery + 10).unwrap()
            );
            assert_eq!((tail.first, tail.fetch_rows), (first, rows));
            assert_eq!(
                tail.span,
                tsql_model::Span::new(sql.find("OFFSET").unwrap(), sql.len()).unwrap()
            );
        }
    }
}

#[test]
fn offset_fetch_matches_scriptdom_acceptance() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for sql in [
            "SELECT x FROM t ORDER BY x OFFSET 0 ROWS FETCH NEXT 5 ROWS ONLY",
            "SELECT x FROM t ORDER BY x OFFSET 1 ROW FETCH FIRST 2 ROW ONLY",
            "SELECT x FROM t ORDER BY x OFFSET @n ROWS FETCH NEXT @n + 1 ROWS ONLY",
            "SELECT x FROM t ORDER BY x OFFSET (1 + 2) ROWS FETCH FIRST (SELECT 1) ROWS ONLY",
            "SELECT TOP 1 x FROM t UNION SELECT x FROM t ORDER BY x OFFSET 0 ROWS",
            "SELECT 1 UNION SELECT TOP 1 2 ORDER BY 1 OFFSET 0 ROWS",
            // ScriptDom accepts TOP with OFFSET (SQL Server rejects it with 10741).
            "SELECT TOP 1 x FROM t ORDER BY x OFFSET 0 ROWS",
        ] {
            let (_, diagnostics) = parse(sql, version);
            assert_eq!(diagnostics, [], "{version:?}: {sql}");
        }
        for (sql, offset) in [
            ("SELECT x FROM t ORDER BY x FETCH NEXT 5 ROWS ONLY", 27),
            ("SELECT 1 ORDER BY 1 OFFSET;", 20),
            ("SELECT 1 ORDER BY 1 OFFSET FETCH NEXT 5 ROWS ONLY", 20),
            ("SELECT x FROM t OFFSET 1 ROWS FETCH NEXT 5 ROWS ONLY", 16),
        ] {
            let (_, diagnostics) = parse(sql, version);
            assert!(!diagnostics.is_empty(), "{version:?}: {sql}");
            assert_eq!(
                diagnostics[0].span.unwrap().start,
                offset,
                "{version:?}: {sql}"
            );
        }
    }
}

#[test]
fn query_tail_missing_and_malformed_counts_are_diagnosed() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (sql, token, has_offset) in [
            ("SELECT 1 ORDER BY 1 OFFSET + ROWS", "ROWS", false),
            (
                "SELECT 1 ORDER BY 1 OFFSET 1 ROWS FETCH NEXT ROWS ONLY",
                "ROWS ONLY",
                true,
            ),
            (
                "SELECT 1 ORDER BY 1 OFFSET 1 ROW FETCH FIRST + ROW ONLY",
                "ROW ONLY",
                true,
            ),
            ("SELECT 1 ORDER BY 1 OFFSET 1 + ROWS", "ROWS", true),
        ] {
            let (script, diagnostics) = parse(sql, version);
            let start = sql.find(token).unwrap();
            let end = start + if token.starts_with("ROWS") { 4 } else { 3 };
            assert_eq!(diagnostics.len(), 1, "{version:?}: {sql}: {diagnostics:?}");
            assert_eq!(diagnostics[0].code, "PARSER_EXPECTED_EXPRESSION");
            assert_eq!(diagnostics[0].span, tsql_model::Span::new(start, end));
            let Statement::Select(select) = &script.batches[0].statements[0] else {
                panic!("expected SELECT");
            };
            assert_eq!(select.offset_fetch.is_some(), has_offset);
            if let Some(tail) = &select.offset_fetch {
                assert!(tail.fetch.is_none());
            }
        }
    }
}

#[test]
fn outer_and_nested_query_tails_remain_independent() {
    let sql = "WITH q AS (SELECT TOP (1) 1 AS x), r AS (SELECT x FROM q ORDER BY x OFFSET 0 ROWS) SELECT x FROM (SELECT x FROM r ORDER BY x OFFSET 1 ROW) d UNION ALL SELECT 2 ORDER BY x OFFSET 2 ROWS";
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (script, diagnostics) = parse(sql, version);
        assert_eq!(diagnostics, [], "{version:?}: {diagnostics:?}");
        let Statement::Select(select) = &script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        assert_eq!(select.set_operands.len(), 1);
        assert!(select.set_operands[0].query.offset_fetch.is_none());
        let ctes = &select.with_clause.as_ref().unwrap().ctes;
        assert!(ctes[0].query.top.is_some());
        let cte = &ctes[1].query;
        assert!(cte.offset_fetch.is_some());
        let FromSource::Derived { query, .. } = &select.from[0] else {
            panic!("expected derived query");
        };
        assert!(query.offset_fetch.is_some());
        assert!(select.offset_fetch.is_some());
        for (tail, text) in [
            (cte.offset_fetch.as_ref().unwrap(), "OFFSET 0 ROWS"),
            (query.offset_fetch.as_ref().unwrap(), "OFFSET 1 ROW"),
            (select.offset_fetch.as_ref().unwrap(), "OFFSET 2 ROWS"),
        ] {
            let start = sql.find(text).unwrap();
            assert_eq!(
                tail.span,
                tsql_model::Span::new(start, start + text.len()).unwrap()
            );
        }
    }
}

#[test]
fn malformed_count_preserves_statements_and_go() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let sql = "SELECT 1 ORDER BY 1 OFFSET\nGO\nSELECT 3";
        let (script, diagnostics) = parse(sql, version);
        // ScriptDom reports a missing count at the OFFSET keyword.
        let start = sql.find("OFFSET").unwrap();
        assert_eq!(
            diagnostics
                .iter()
                .map(|d| (&*d.code, d.span))
                .collect::<Vec<_>>(),
            vec![(
                "PARSER_EXPECTED_EXPRESSION",
                tsql_model::Span::new(start, start + 6)
            )]
        );
        assert_eq!(script.batches.len(), 2);
        assert!(script.batches[0].separator.is_some());
        assert!(matches!(
            &script.batches[1].statements[0],
            Statement::Select(_)
        ));

        let sql = "SELECT 1 ORDER BY 1 OFFSET + SELECT 2\nGO\nSELECT 3";
        let (script, diagnostics) = parse(sql, version);
        let start = sql.find("SELECT 2").unwrap();
        assert_eq!(
            diagnostics
                .iter()
                .map(|d| (&*d.code, d.span))
                .collect::<Vec<_>>(),
            vec![
                (
                    "PARSER_EXPECTED_EXPRESSION",
                    tsql_model::Span::new(start, start + 6)
                ),
                (
                    "PARSER_RECOVERED_ERROR",
                    tsql_model::Span::new(start + 7, start + 8)
                ),
            ]
        );
        assert_eq!(script.batches.len(), 2);
        assert!(script.batches[0].separator.is_some());
        assert!(matches!(
            &script.batches[1].statements[0],
            Statement::Select(_)
        ));
    }
}

#[test]
fn malformed_count_preserves_block_boundaries() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (sql, boundary) in [
            (
                "SELECT * FROM (SELECT 1 ORDER BY 1 OFFSET +) d; SELECT 2",
                ")",
            ),
            ("BEGIN SELECT 1 ORDER BY 1 OFFSET + END; SELECT 2", "END"),
            (
                "IF 1 = 1 SELECT 1 ORDER BY 1 OFFSET + ELSE SELECT 2",
                "ELSE",
            ),
        ] {
            let (script, diagnostics) = parse(sql, version);
            let start = sql.find(boundary).unwrap();
            assert_eq!(
                diagnostics
                    .iter()
                    .map(|d| (&*d.code, d.span))
                    .collect::<Vec<_>>(),
                vec![(
                    "PARSER_EXPECTED_EXPRESSION",
                    tsql_model::Span::new(start, start + boundary.len())
                )],
                "{sql}: {diagnostics:?}"
            );
            match &script.batches[0].statements[0] {
                Statement::Select(select) => {
                    assert!(matches!(&select.from[0], FromSource::Derived { .. }));
                }
                Statement::Block(block) => {
                    assert!(matches!(&block.statements[0], Statement::Select(_)));
                }
                Statement::If(statement) => assert!(matches!(
                    statement.else_branch.as_deref(),
                    Some(Statement::Select(_))
                )),
                other => panic!("unexpected statement: {other:?}"),
            }
            if !sql.starts_with("IF") {
                assert!(script.batches[0].statements.iter().any(|statement| matches!(statement, Statement::Select(select) if select.span.start == sql.rfind("SELECT 2").unwrap())));
            }
        }
    }
}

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
    walk_script(&mut NoopVisitor, &parsed.script);
    if parsed.diagnostics.is_empty() {
        HandwrittenGenerator
            .generate(&parsed.script, &dialect)
            .expect("valid query AST generates");
    }
    (parsed.script, parsed.diagnostics)
}

struct NoopVisitor;

impl AstVisitor for NoopVisitor {}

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
         CASE WHEN a NOT IN (1, 2) THEN 1 ELSE 0 END, \
         CASE WHEN b IS NOT NULL THEN 1 ELSE 0 END, \
         CASE WHEN c BETWEEN 1 AND 9 THEN 1 ELSE 0 END, \
         CASE WHEN d NOT LIKE 'x%' ESCAPE '!' THEN 1 ELSE 0 END, \
         CASE WHEN EXISTS (SELECT 1 FROM u) THEN 1 ELSE 0 END, \
         (SELECT MAX(v) FROM values_table), \
         created_at COLLATE Latin1_General_CI_AS, \
         stamp AT TIME ZONE 'UTC', JSON_VALUE(payload, '$.name') \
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
        Expression::Case { .. }
    ));
    assert!(matches!(
        statement.items[6].expression,
        Expression::Case { .. }
    ));
    assert!(matches!(
        statement.items[7].expression,
        Expression::Case { .. }
    ));
    assert!(matches!(
        statement.items[8].expression,
        Expression::Case { .. }
    ));
    assert!(matches!(
        statement.items[9].expression,
        Expression::Case { .. }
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
        Expression::Function(_)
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
        "WITH SELECT 1",
        "WITH q(1) AS (SELECT 1) SELECT 1",
        "WITH q AS SELECT 1",
        "WITH q AS (SELECT 1 SELECT 1",
        "SELECT TOP () 1",
        "SELECT TOP (1 1",
        "SELECT alias =",
        "SELECT 1 AS",
        "SELECT CAST(1 int)",
        "SELECT CAST(1 AS)",
        "SELECT CAST(1 AS decimal(,2))",
        "SELECT CONVERT(, 1)",
        "SELECT CONVERT(int,)",
        "SELECT TRY_CAST( AS int)",
        "SELECT TRY_CONVERT(int, 1,)",
        "SELECT f(1,)",
        "SELECT f(DISTINCT)",
        "SELECT CASE END",
        "SELECT CASE 1 WHEN THEN 2 END",
        "SELECT CASE WHEN 1 THEN END",
        "SELECT CASE WHEN 1 THEN 2 ELSE END",
        "SELECT a NOT (1)",
        "SELECT a IN (SELECT)",
        "SELECT a BETWEEN 1 2",
        "SELECT a LIKE 'x' ESCAPE",
        "SELECT EXISTS SELECT 1",
        "SELECT SUM(x) OVER PARTITION BY y",
        "SELECT SUM(x) OVER (PARTITION y ORDER x)",
        "SELECT SUM(x) OVER (ORDER BY x ROWS BETWEEN 1 NOPE AND CURRENT ROW)",
        "SELECT SUM(x) OVER (ROWS)",
        "SELECT * FROM",
        "SELECT * FROM (SELECT 1 FROM t) ",
        "SELECT * FROM (a",
        "SELECT * FROM a LEFT JOIN b",
        "SELECT * FROM a RIGHT JOIN b USING ()",
        "SELECT * FROM a PIVOT (SUM(v) FOR k IN ()) p",
        "SELECT 1 GROUP a",
        "SELECT 1 HAVING",
        "SELECT 1 OFFSET ROWS",
        "SELECT 1 OFFSET 1 ROWS FETCH NEXT ROWS ONLY",
        "SELECT 1 FOR JSON",
        "SELECT 1 FOR XML",
        "SELECT 1 FOR XML RAW(",
        "SELECT 1 OPTION ()",
        "SELECT 1 OPTION (MAXDOP)",
    ] {
        let (_, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
        assert!(!diagnostics.is_empty(), "expected recovery for {sql}");
    }
}

#[test]
fn all_deep_query_shapes_round_trip() {
    for sql in [
        "SELECT CASE WHEN a > 1 THEN f(a) ELSE NULL END FROM t",
        "SELECT result = f(a), b AS 'quoted alias'",
        "SELECT TRY_CAST(value AS int), f(ALL x), g(DISTINCT y), h() OVER ()",
        "SELECT SUM(x) OVER (ORDER BY y ROWS 1 FOLLOWING), AVG(x) OVER (RANGE UNBOUNDED FOLLOWING)",
        "SELECT +a, -a, ~a, a + b, a - b, a * b, a / b, a % b, a & b, a | b, a ^ b, CASE WHEN NOT (a = b) OR (c = d AND e < f) THEN 1 ELSE 0 END, CASE WHEN a <> b THEN 1 END, CASE WHEN a !< b THEN 1 END, CASE WHEN a !> b THEN 1 END, JSON_VALUE(a, b)",
        "SELECT ROW_NUMBER() OVER (ORDER BY a ROWS BETWEEN UNBOUNDED PRECEDING AND 1 FOLLOWING) FROM t",
        "SELECT * FROM t LEFT JOIN u ON t.id = u.id CROSS APPLY dbo.f(t.id) f",
        "SELECT a FROM t PIVOT (SUM(v) FOR k IN ([x], [y])) p",
        "SELECT * FROM t FOR JSON PATH ROOT('root') INCLUDE_NULL_VALUES WITHOUT_ARRAY_WRAPPER",
        "SELECT * FROM t FOR XML PATH('row'), TYPE, ROOT('result'), ELEMENTS XSINIL, BINARY BASE64",
        "SELECT * FROM t WITH (NOLOCK, INDEX(1)) OPTION (MAXDOP 2, HASH JOIN, USE HINT('x'))",
        "SELECT a FROM t UNION ALL SELECT b FROM u INTERSECT SELECT c FROM v",
        "WITH q(x,y) AS (SELECT a,b FROM t), r AS (SELECT * FROM q) SELECT ALL TOP (5) PERCENT WITH TIES x FROM r, (SELECT id FROM u) d(id) CROSS JOIN dbo.make(r.x) m INNER JOIN v USING (id) ORDER BY x ASC, y DESC OFFSET 1 ROW FETCH FIRST 1 ROW ONLY FOR XML RAW('item'), TYPE",
        "SELECT * FROM a RIGHT JOIN b ON a.id=b.id FULL OUTER JOIN c ON b.id=c.id CROSS JOIN d",
        "SELECT 1 FOR JSON AUTO",
        "SELECT 1 FOR XML AUTO, BINARY BASE64",
        "SELECT 1 FOR XML EXPLICIT, ROOT('r')",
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
        FromSource::Derived { .. }
        | FromSource::Error { .. }
        | FromSource::Function { .. }
        | FromSource::VectorSearch { .. }
        | FromSource::OpenJson(_)
        | FromSource::Values { .. } => false,
    }
}
