use tsql_api::{walk_script, AstVisitor, EngineError, Generator, Lexer, Parser};
use tsql_differential::ExpressionFingerprint;
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    BinaryOperator, Dialect, Expression, SelectStatement, Source, Span, SqlServerVersion,
    Statement, WindowFrameUnit,
};

fn parse(
    sql: &str,
    version: SqlServerVersion,
) -> Result<(tsql_model::Script, Vec<tsql_model::Diagnostic>), EngineError> {
    let source = Source::new("expression-fidelity", "expression.sql", sql);
    let dialect = Dialect::sql_server(version);
    let tokens = TsqlLexer.lex(&source, &dialect)?;
    let parsed = HandwrittenParser.parse(&source, &dialect, tokens)?;
    Ok((parsed.script, parsed.diagnostics))
}

fn select(sql: &str) -> SelectStatement {
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025)
        .expect("SQL Server 2025 expression should parse");
    assert_eq!(diagnostics, [], "unexpected diagnostics for {sql}");
    script
        .batches
        .into_iter()
        .flat_map(|batch| batch.statements)
        .find_map(|statement| match statement {
            Statement::Select(select) => Some(select),
            _ => None,
        })
        .expect("SELECT statement")
}

fn round_trip(sql: &str, version: SqlServerVersion) -> String {
    let dialect = Dialect::sql_server(version);
    let (script, diagnostics) = parse(sql, version).expect("expression should parse");
    assert_eq!(diagnostics, [], "unexpected diagnostics for {sql}");
    let generated = HandwrittenGenerator
        .generate(&script, &dialect)
        .expect("expression should generate");
    let (reparsed, diagnostics) = parse(&generated, version).expect("generated SQL should parse");
    assert_eq!(diagnostics, [], "generated SQL had diagnostics for {sql}");
    assert_eq!(
        HandwrittenGenerator
            .generate(&reparsed, &dialect)
            .expect("reparsed AST should generate"),
        generated
    );
    generated
}

#[test]
fn expr_is_distinct_from_preserves_typed_operands_and_spans() {
    let sql = "SELECT a /* left */ IS /* gap */ NOT /* gap */ DISTINCT /* gap */ FROM b";
    let statement = select(sql);
    let Expression::IsDistinctFrom {
        left,
        not,
        right,
        span,
    } = &statement.items[0].expression
    else {
        panic!("expected typed IS DISTINCT FROM predicate");
    };
    assert!(*not);
    assert!(matches!(left.as_ref(), Expression::Name(_)));
    assert!(matches!(right.as_ref(), Expression::Name(_)));
    assert_eq!(*span, Span::new(7, sql.len()).expect("valid span"));
    assert_eq!(
        round_trip(sql, SqlServerVersion::SqlServer2025),
        "SELECT a IS NOT DISTINCT FROM b"
    );
}

#[test]
fn distinct_and_json_operators_observe_expression_precedence() {
    let statement = select(
        "SELECT payload ->> '$.a' + 1, a IS DISTINCT FROM b = c AND d, NOT a = b, 1 + 2 & 3",
    );
    let Expression::Binary {
        left,
        operator: BinaryOperator::Add,
        ..
    } = &statement.items[0].expression
    else {
        panic!("addition must bind outside JSON extraction");
    };
    assert!(matches!(
        left.as_ref(),
        Expression::Binary {
            operator: BinaryOperator::JsonExtractText,
            ..
        }
    ));
    let Expression::Binary {
        left,
        operator: BinaryOperator::And,
        ..
    } = &statement.items[1].expression
    else {
        panic!("AND must be outer predicate");
    };
    assert!(matches!(
        left.as_ref(),
        Expression::IsDistinctFrom {
            right,
            ..
        } if matches!(right.as_ref(), Expression::Binary {
            operator: BinaryOperator::Equal,
            ..
        })
    ));
    assert!(matches!(
        &statement.items[2].expression,
        Expression::Unary { operand, .. }
            if matches!(operand.as_ref(), Expression::Binary {
                operator: BinaryOperator::Equal,
                ..
            })
    ));
    assert!(matches!(
        &statement.items[3].expression,
        Expression::Binary {
            operator: BinaryOperator::BitwiseAnd,
            left,
            ..
        } if matches!(left.as_ref(), Expression::Binary {
            operator: BinaryOperator::Add,
            ..
        })
    ));
}

#[test]
fn json_text_extraction_is_2025_only_and_round_trips() {
    for operator in ["->", "->>"] {
        let error = parse(
            &format!("SELECT payload {operator} '$.b'"),
            SqlServerVersion::SqlServer2022,
        )
        .expect_err("2022 must reject JSON extraction operators");
        assert!(matches!(
            error,
            EngineError::Unsupported("JSON extraction operator in SQL Server 2022")
        ));
    }

    let generated = round_trip(
        "SELECT (payload /*gap*/ ->> /*gap*/ '$.b')",
        SqlServerVersion::SqlServer2025,
    );
    assert_eq!(generated, "SELECT (payload ->> '$.b')");
}

#[test]
fn regexp_and_vector_functions_are_version_gated_with_typed_arguments() {
    let calls = [
        "REGEXP_LIKE(name, '^A')",
        "REGEXP_LIKE(name, '^A', 'i')",
        "REGEXP_REPLACE(name, 'a')",
        "REGEXP_REPLACE(name, 'a', 'x', 1, 0, 'i')",
        "REGEXP_SUBSTR(name, 'a')",
        "REGEXP_SUBSTR(name, 'a', 1, 1, 'i', 0)",
        "REGEXP_INSTR(name, 'a')",
        "REGEXP_INSTR(name, 'a', 1, 1, 0, 'i', 0)",
        "REGEXP_COUNT(name, 'a')",
        "REGEXP_COUNT(name, 'a', 1, 'i')",
        "VECTOR_DISTANCE('cosine', v1, v2)",
        "VECTOR_NORM(v, 'norm2')",
        "VECTOR_NORMALIZE(v, 'norm2')",
        "VECTORPROPERTY(v, 'Dimensions')",
    ];
    for call in calls {
        let sql = format!("SELECT {call}");
        let statement = select(&sql);
        assert!(
            matches!(
                &statement.items[0].expression,
                Expression::Function(function)
                    if !function.specialized_tokens.is_empty()
                        || !function.arguments.is_empty()
            ),
            "expected typed function call for {call}"
        );
        round_trip(&sql, SqlServerVersion::SqlServer2025);

        let error = parse(&sql, SqlServerVersion::SqlServer2022)
            .expect_err("2022 must reject SQL Server 2025 built-ins");
        assert!(
            matches!(
                error,
                EngineError::Unsupported(
                    "regular-expression function in SQL Server 2022"
                        | "vector function in SQL Server 2022"
                )
            ),
            "unexpected error for {call}: {error}"
        );
    }

    assert_eq!(
        round_trip(
            "SELECT dbo.REGEXP_LIKE(name, '^A')",
            SqlServerVersion::SqlServer2022
        ),
        "SELECT dbo.REGEXP_LIKE(name, '^A')"
    );
}

#[test]
fn regexp_table_functions_retain_typed_from_arguments() {
    let statement = select("SELECT * FROM REGEXP_MATCHES('abc', '(.)')");
    assert!(matches!(
        &statement.from[0],
        tsql_model::FromSource::Function { .. }
    ));
    for sql in [
        "SELECT * FROM REGEXP_MATCHES('abc', '(.)')",
        "SELECT * FROM REGEXP_SPLIT_TO_TABLE('a b', '\\s+')",
    ] {
        round_trip(sql, SqlServerVersion::SqlServer2025);
    }
}

#[test]
fn regexp_and_vector_functions_enforce_call_context() {
    for sql in [
        "SELECT REGEXP_MATCHES('abc', '(.)')",
        "SELECT REGEXP_SPLIT_TO_TABLE('a b', '\\s+')",
        "SELECT * FROM REGEXP_LIKE('abc', 'a')",
        "SELECT * FROM VECTOR_DISTANCE('cosine', v1, v2)",
    ] {
        let (_, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("wrong context should recover");
        assert_ne!(
            diagnostics,
            [],
            "expected call-context diagnostic for {sql}"
        );
    }

    let (mut scalar_script, _) =
        parse("SELECT 1", SqlServerVersion::SqlServer2025).expect("scalar placeholder parses");
    let table = select("SELECT * FROM REGEXP_MATCHES('abc', '(.)')");
    let tsql_model::FromSource::Function {
        function: table_function,
        ..
    } = &table.from[0]
    else {
        panic!("expected table function");
    };
    let Statement::Select(scalar) = &mut scalar_script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    scalar.items[0].expression = Expression::Function(table_function.clone());
    assert!(matches!(
        HandwrittenGenerator.generate(
            &scalar_script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        ),
        Err(EngineError::InvalidInput(message))
            if message.contains("cannot be used as a scalar function")
    ));

    let scalar = select("SELECT REGEXP_LIKE('abc', 'a')");
    let Expression::Function(scalar_function) = &scalar.items[0].expression else {
        panic!("expected scalar function");
    };
    let (mut table_script, _) = parse(
        "SELECT * FROM REGEXP_MATCHES('abc', '(.)')",
        SqlServerVersion::SqlServer2025,
    )
    .expect("table placeholder parses");
    let Statement::Select(table) = &mut table_script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let tsql_model::FromSource::Function { function, .. } = &mut table.from[0] else {
        panic!("expected table source");
    };
    *function = scalar_function.clone();
    assert!(matches!(
        HandwrittenGenerator.generate(
            &table_script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        ),
        Err(EngineError::InvalidInput(message))
            if message.contains("cannot be used as a table-valued function")
    ));
}

#[test]
fn malformed_builtin_argument_contracts_diagnose_without_fabricating_arguments() {
    for (sql, count) in [
        ("SELECT REGEXP_LIKE(name)", 1),
        ("SELECT REGEXP_LIKE(name, 'x', 'i', 1)", 4),
        ("SELECT VECTOR_DISTANCE('cosine', v)", 2),
        ("SELECT VECTOR_NORM(v, 'norm2', 'extra')", 3),
        ("SELECT REGEXP_LIKE(DISTINCT name, 'x')", 2),
        ("SELECT VECTOR_NORM(v, 'norm2') OVER ()", 2),
    ] {
        let (script, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("malformed call should recover");
        assert!(!diagnostics.is_empty(), "expected diagnostic for {sql}");
        let Statement::Select(select) = &script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        let Expression::Function(function) = &select.items[0].expression else {
            panic!("typed function survives recovery for {sql}");
        };
        assert_eq!(function.arguments.len(), count, "{sql}");
    }
}

#[test]
fn malformed_predicates_and_frames_do_not_fabricate_semantic_values() {
    for (sql, is_left_name) in [
        ("SELECT a IS", true),
        ("SELECT a IS NOT", true),
        ("SELECT a IS DISTINCT FROM", true),
        ("SELECT a BETWEEN 1", true),
        ("SELECT a LIKE", true),
        ("SELECT a AT TIME ZONE", true),
    ] {
        let (script, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("malformed expression recovers");
        assert!(!diagnostics.is_empty(), "expected diagnostic for {sql}");
        let Statement::Select(select) = &script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        assert_eq!(
            matches!(select.items[0].expression, Expression::Name(_)),
            is_left_name,
            "malformed value was fabricated for {sql}"
        );
    }

    let (script, diagnostics) = parse(
        "SELECT SUM(x) OVER (ORDER BY y ROWS)",
        SqlServerVersion::SqlServer2025,
    )
    .expect("malformed frame recovers");
    assert_ne!(diagnostics, []);
    let Statement::Select(select) = &script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let Expression::Function(function) = &select.items[0].expression else {
        panic!("expected function");
    };
    assert!(
        function
            .over
            .as_ref()
            .is_some_and(|window| window.rows.is_none()),
        "missing bound must not become CURRENT ROW"
    );

    let (script, diagnostics) = parse(
        "SELECT SUM(x) OVER (ORDER BY y ROWS CURRENT)",
        SqlServerVersion::SqlServer2025,
    )
    .expect("malformed CURRENT bound recovers");
    assert_ne!(diagnostics, []);
    let Statement::Select(select) = &script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let Expression::Function(function) = &select.items[0].expression else {
        panic!("expected function");
    };
    assert!(
        function
            .over
            .as_ref()
            .is_some_and(|window| window.rows.is_none()),
        "CURRENT without ROW must not become CURRENT ROW"
    );
}

#[test]
fn window_groups_and_vector_search_are_explicit_unsupported_forms() {
    let groups = parse(
        "SELECT SUM(x) OVER (ORDER BY y GROUPS 1 PRECEDING)",
        SqlServerVersion::SqlServer2025,
    )
    .expect_err("GROUPS is not a SQL Server frame unit");
    assert!(matches!(
        groups,
        EngineError::Unsupported("GROUPS window frames in SQL Server")
    ));

    let vector_search = parse(
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, SIMILAR_TO = @q, METRIC = 'cosine')",
        SqlServerVersion::SqlServer2025,
    )
    .expect_err("named VECTOR_SEARCH remains explicit until its table grammar is implemented");
    assert!(matches!(
        vector_search,
        EngineError::Unsupported("VECTOR_SEARCH named-argument table-valued function")
    ));
}

#[test]
fn cast_and_type_arguments_generate_with_full_modifiers() {
    let generated = round_trip(
        "SELECT CAST(payload AS XML(CONTENT dbo.Payload)), CAST(v AS VECTOR(3, float16))",
        SqlServerVersion::SqlServer2025,
    );
    assert_eq!(
        generated,
        "SELECT CAST(payload AS XML (CONTENT dbo.Payload)), CAST(v AS VECTOR(3, float16))"
    );
}

#[derive(Default)]
struct ExpressionAudit {
    distinct: usize,
    json_text: usize,
    functions: usize,
}

impl AstVisitor for ExpressionAudit {
    fn visit_expression(&mut self, expression: &Expression) {
        match expression {
            Expression::IsDistinctFrom { .. } => self.distinct += 1,
            Expression::Binary {
                operator: BinaryOperator::JsonExtractText,
                ..
            } => self.json_text += 1,
            Expression::Function(_) => self.functions += 1,
            _ => {}
        }
    }
}

#[test]
fn new_expression_nodes_are_visited_and_fingerprinted() {
    let (script, diagnostics) = parse(
        "SELECT a IS NOT DISTINCT FROM b, payload ->> '$.x', REGEXP_COUNT(name, 'a')",
        SqlServerVersion::SqlServer2025,
    )
    .expect("expression audit parses");
    assert_eq!(diagnostics, []);
    let mut audit = ExpressionAudit::default();
    walk_script(&mut audit, &script);
    assert_eq!(
        (audit.distinct, audit.json_text, audit.functions),
        (1, 1, 1)
    );

    let Statement::Select(select) = &script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    assert!(matches!(
        ExpressionFingerprint::from(&select.items[0].expression),
        ExpressionFingerprint::IsDistinctFrom { not: true, .. }
    ));
    assert!(matches!(
        ExpressionFingerprint::from(&select.items[1].expression),
        ExpressionFingerprint::Binary { operator, .. } if operator == "JsonExtractText"
    ));
}

#[test]
fn generator_rejects_invalid_manual_window_and_function_asts() {
    let mut statement = select("SELECT VECTOR_NORM(v, 'norm2')");
    let windowed = select("SELECT SUM(v) OVER (ROWS 1 PRECEDING)");
    let Expression::Function(function) = &mut statement.items[0].expression else {
        panic!("expected function");
    };
    let Expression::Function(windowed_function) = &windowed.items[0].expression else {
        panic!("expected windowed function");
    };
    function.over = windowed_function.over.clone();
    let script = tsql_model::Script {
        batches: vec![tsql_model::Batch {
            statements: vec![Statement::Select(statement)],
            separator: None,
            span: Span::empty(0),
        }],
        span: Span::empty(0),
    };
    let generated = HandwrittenGenerator
        .generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025),
        )
        .expect_err("invalid function-over AST must fail closed");
    assert!(matches!(generated, EngineError::InvalidInput(_)));

    let mut manually_framed = select("SELECT SUM(v) OVER (ROWS 1 PRECEDING)");
    let Expression::Function(function) = &mut manually_framed.items[0].expression else {
        panic!("expected function");
    };
    function
        .over
        .as_mut()
        .expect("window")
        .rows
        .as_mut()
        .expect("frame")
        .unit = WindowFrameUnit::Groups;
    let script = tsql_model::Script {
        batches: vec![tsql_model::Batch {
            statements: vec![Statement::Select(manually_framed)],
            separator: None,
            span: Span::empty(0),
        }],
        span: Span::empty(0),
    };
    assert!(matches!(
        HandwrittenGenerator.generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        ),
        Err(EngineError::Unsupported(
            "GROUPS window frames in SQL Server"
        ))
    ));
}

#[test]
fn generator_rejects_2025_types_for_2022_ast() {
    for sql in [
        "SELECT CAST('{}' AS JSON)",
        "SELECT CAST('[1]' AS VECTOR(1))",
    ] {
        let (script, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("2025 type parses");
        assert_eq!(diagnostics, []);
        assert!(matches!(
            HandwrittenGenerator.generate(
                &script,
                &Dialect::sql_server(SqlServerVersion::SqlServer2022)
            ),
            Err(EngineError::Unsupported(
                "native JSON or VECTOR data type in SQL Server 2022"
            ))
        ));
    }
}
