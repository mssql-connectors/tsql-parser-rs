use tsql_api::{walk_script, AstVisitor, EngineError, Generator, Lexer, Parser};
use tsql_differential::{ExpressionFingerprint, FromSourceFingerprint, TopFingerprint};
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    BinaryOperator, Dialect, Expression, FromSource, LiteralKind, SelectStatement, Source, Span,
    SqlServerVersion, Statement, VectorSearchTable, WindowFrameUnit,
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
fn json_constructors_are_typed_and_round_trip_in_both_profiles() {
    use tsql_model::{JsonConstructorValues, JsonNullClause};

    struct Counter(usize, usize);
    impl AstVisitor for Counter {
        fn visit_json_constructor(&mut self, _: &tsql_model::JsonConstructor) {
            self.0 += 1;
        }
        fn visit_expression(&mut self, _: &Expression) {
            self.1 += 1;
        }
    }

    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for sql in [
            "SELECT JSON_ARRAY()",
            "SELECT JSON_OBJECT()",
            "SELECT JSON_ARRAY(NULL, 1 NULL ON NULL)",
            "SELECT JSON_ARRAY(ABSENT ON NULL)",
            "SELECT JSON_OBJECT(@key: JSON_ARRAY(1, NULL), 'b': 2 ABSENT ON NULL)",
            "SELECT JSON_OBJECT(NULL ON NULL)",
            "SELECT dbo.JSON_ARRAY(1), [JSON_OBJECT](2)",
            "SELECT JSON_ARRAY(returning), JSON_OBJECT(returning: 1), JSON_ARRAY(absent)",
        ] {
            round_trip(sql, version);
        }
        let sql = "SELECT JSON_OBJECT(/* key */ @key: JSON_ARRAY(1, NULL) ABSENT ON NULL)";
        let (script, diagnostics) = parse(sql, version).unwrap();
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let Statement::Select(select) = &script.batches[0].statements[0] else {
            panic!()
        };
        let Expression::JsonConstructor(object) = &select.items[0].expression else {
            panic!()
        };
        assert_eq!(object.span, Span::new(7, sql.len()).unwrap());
        assert_eq!(object.null_clause, Some(JsonNullClause::AbsentOnNull));
        let JsonConstructorValues::Object(pairs) = &object.values else {
            panic!()
        };
        assert_eq!(
            pairs[0].0.span(),
            Span::new(sql.find("@key").unwrap(), sql.find("@key").unwrap() + 4).unwrap()
        );
        let Expression::JsonConstructor(array) = &pairs[0].1 else {
            panic!()
        };
        assert_eq!(array.null_clause, None);
        assert!(matches!(&array.values, JsonConstructorValues::Array(values) if values.len() == 2));
        let fingerprint = ExpressionFingerprint::from(&select.items[0].expression);
        assert!(matches!(
            fingerprint,
            ExpressionFingerprint::JsonConstructor { object: true, .. }
        ));
        let omitted =
            ExpressionFingerprint::from(&self::select("SELECT JSON_ARRAY(1)").items[0].expression);
        let explicit = ExpressionFingerprint::from(
            &self::select("SELECT JSON_ARRAY(1 ABSENT ON NULL)").items[0].expression,
        );
        assert_ne!(omitted, explicit);
        let mut counter = Counter(0, 0);
        walk_script(&mut counter, &script);
        assert_eq!(counter.0, 2);
        assert_eq!(counter.1, 5);
    }
}

#[test]
fn json_constructor_returning_version_gate_and_malformed_recovery() {
    let sql = "SELECT JSON_ARRAY(1 RETURNING JSON)";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2022).unwrap();
    assert!(diagnostics
        .iter()
        .any(|d| d.message.contains("SQL Server 2022")));
    assert!(HandwrittenGenerator
        .generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2022)
        )
        .is_err());
    let (script, diagnostics) = parse(
        "SELECT JSON_OBJECT('a': 1 RETURNING JSON)",
        SqlServerVersion::SqlServer2022,
    )
    .unwrap();
    assert!(diagnostics
        .iter()
        .any(|d| d.message.contains("SQL Server 2022")));
    assert!(HandwrittenGenerator
        .generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2022)
        )
        .is_err());
    round_trip(sql, SqlServerVersion::SqlServer2025);
    round_trip(
        "SELECT JSON_OBJECT('a': 1 NULL ON NULL RETURNING JSON)",
        SqlServerVersion::SqlServer2025,
    );
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for invalid in [
            "SELECT JSON_ARRAY(a = b)",
            "SELECT JSON_OBJECT(a = b: 1)",
            "SELECT JSON_OBJECT('a': a = b)",
        ] {
            let (script, diagnostics) = parse(invalid, version).unwrap();
            assert!(!diagnostics.is_empty(), "{invalid}");
            assert!(
                HandwrittenGenerator
                    .generate(&script, &Dialect::sql_server(version))
                    .is_err(),
                "{invalid}"
            );
        }
        for malformed in [
            "JSON_ARRAY(1,)",
            "JSON_OBJECT('a':)",
            "JSON_OBJECT('a' 1)",
            "JSON_ARRAY(1 ABSENT ON)",
            "JSON_ARRAY(1 NULL ON NULL ABSENT ON NULL)",
            "JSON_ARRAY(1 RETURNING JSON NULL ON NULL)",
            "JSON_ARRAY(1 RETURNING int)",
            "JSON_ARRAY(1 RETURNING JSON RETURNING JSON)",
            "JSON_ARRAY(1, NULL ON NULL)",
            "JSON_ARRAY(DISTINCT 1)",
            "JSON_ARRAYAGG(1 ORDER BY 1)",
            "JSON_OBJECTAGG('a': 1)",
            "JSON_VALUE('x', '$' RETURNING int)",
            "JSON_QUERY('x', '$' WITH ARRAY WRAPPER)",
            "JSON_ARRAY(1",
        ] {
            let sql = format!("SELECT {malformed};\nGO\nSELECT 42;");
            let (script, diagnostics) = parse(&sql, version).unwrap();
            assert!(!diagnostics.is_empty(), "{malformed}");
            assert!(script.batches.iter().any(|batch| batch.statements.iter().any(|statement| matches!(statement, Statement::Select(select) if select.items.iter().any(|item| matches!(&item.expression, Expression::Literal(literal) if literal.text == "42"))))), "{malformed}: {script:?}");
            let sql = format!("SELECT {malformed}; SELECT 42;");
            let (script, diagnostics) = parse(&sql, version).unwrap();
            assert!(!diagnostics.is_empty(), "{malformed}");
            assert!(script.batches.iter().flat_map(|batch| &batch.statements).any(|statement| matches!(statement, Statement::Select(select) if select.items.iter().any(|item| matches!(&item.expression, Expression::Literal(literal) if literal.text == "42")))), "{malformed}: {script:?}");
        }
    }
}

#[test]
fn expr_is_distinct_from_preserves_typed_operands_and_spans() {
    let sql =
        "SELECT 1 FROM t WHERE a /* left */ IS /* gap */ NOT /* gap */ DISTINCT /* gap */ FROM b";
    let statement = select(sql);
    let predicate = statement.where_clause.as_ref().expect("WHERE predicate");
    let Expression::IsDistinctFrom {
        left,
        not,
        right,
        span,
    } = predicate
    else {
        panic!("expected typed IS DISTINCT FROM predicate");
    };
    assert!(*not);
    assert!(matches!(left.as_ref(), Expression::Name(_)));
    assert!(matches!(right.as_ref(), Expression::Name(_)));
    assert_eq!(*span, Span::new(22, sql.len()).expect("valid span"));
    assert_eq!(
        round_trip(sql, SqlServerVersion::SqlServer2025),
        "SELECT 1 FROM t WHERE a IS NOT DISTINCT FROM b"
    );
}

#[test]
fn distinct_predicate_requires_predicate_context() {
    for sql in [
        "SELECT a IS DISTINCT FROM b",
        "SELECT (a IS NOT DISTINCT FROM b)",
        "SELECT f(a IS DISTINCT FROM b)",
    ] {
        let (script, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("predicate context recovers");
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "PARSER_INVALID_EXPRESSION_CONTEXT"
                    && diagnostic.message.contains("predicate expression")
            }),
            "expected typed scalar-context diagnostic for {sql}"
        );
        let Statement::Select(select) = &script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        assert_eq!(select.items.len(), 1);
    }

    for sql in [
        "SELECT 1 WHERE a IS DISTINCT FROM b",
        "SELECT 1 FROM a JOIN b ON a.id IS NOT DISTINCT FROM b.id",
        "SELECT 1 GROUP BY a HAVING a IS DISTINCT FROM b",
        "SELECT CASE WHEN a IS DISTINCT FROM b THEN 1 ELSE 0 END",
    ] {
        round_trip(sql, SqlServerVersion::SqlServer2025);
    }

    let (_, diagnostics) = parse(
        "SELECT 1 WHERE a IS DISTINCT FROM",
        SqlServerVersion::SqlServer2025,
    )
    .expect("malformed predicate recovers");
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_EXPECTED_EXPRESSION"));
}

#[test]
fn owned_composite_children_still_enforce_scalar_and_predicate_contexts() {
    for sql in [
        "SELECT CAST(a = b AS int)",
        "SELECT CONVERT(int, a IS DISTINCT FROM b)",
        "SELECT CASE a = b WHEN 1 THEN 2 ELSE 3 END",
        "SELECT CASE WHEN 1 THEN 2 END",
        "SELECT stamp AT TIME ZONE (a = b)",
        "SELECT SUM(x) OVER (PARTITION BY a = b ORDER BY c = d)",
        "SELECT CAST(1 AS decimal(a = b, 2))",
        "CREATE TABLE dbo.t (x decimal(a = b, 2))",
        "DECLARE @x decimal(a = b)",
        "SELECT IIF(a, 1, 2)",
        "SELECT ABS(a = b)",
    ] {
        let (_, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("owned child recovers");
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "PARSER_INVALID_EXPRESSION_CONTEXT"),
            "expected context diagnostic for {sql}: {diagnostics:?}"
        );
    }
}

#[test]
fn iif_uses_argument_specific_predicate_and_scalar_contexts() {
    assert_eq!(
        round_trip(
            "SELECT IIF(a IS DISTINCT FROM b, 1, 0)",
            SqlServerVersion::SqlServer2025
        ),
        "SELECT IIF(a IS DISTINCT FROM b, 1, 0)"
    );

    for sql in [
        "SELECT IIF(a, 1, 0)",
        "SELECT IIF(a = b, a IS DISTINCT FROM b, 0)",
    ] {
        let (_, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("context error should recover");
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "PARSER_INVALID_EXPRESSION_CONTEXT"),
            "expected argument-context diagnostic for {sql}"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn full_text_functions_are_predicates_not_arbitrary_scalar_conditions() {
    for call in [
        "CONTAINS(body, 'word')",
        "CONTAINS(body, @search)",
        "CONTAINS(body, 'word', LANGUAGE @lcid)",
        "CONTAINS(body, 'word', LANGUAGE 0x409)",
        "CONTAINS((Title, Body), 'word', LANGUAGE 1033)",
        "CONTAINS(dbo.docs.*, 'word')",
        "CONTAINS(PROPERTY(body, 'Title'), 'word')",
        "FREETEXT(body, 'phrase words')",
        "FREETEXT(body, @search)",
        "FREETEXT((Title, Body), 'phrase words', LANGUAGE 'English')",
        "FREETEXT(*, 'phrase words')",
    ] {
        round_trip(
            &format!("SELECT 1 FROM dbo.docs WHERE {call}"),
            SqlServerVersion::SqlServer2025,
        );
        round_trip(
            &format!("SELECT CASE WHEN {call} THEN 1 ELSE 0 END FROM dbo.docs"),
            SqlServerVersion::SqlServer2025,
        );

        let (mut script, diagnostics) = parse(
            &format!("SELECT 1 FROM dbo.docs WHERE {call}"),
            SqlServerVersion::SqlServer2025,
        )
        .expect("full-text predicate parses");
        assert_eq!(diagnostics, []);
        let Statement::Select(select) = &mut script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        select.items[0].expression = select.where_clause.take().expect("predicate");
        assert!(matches!(
            HandwrittenGenerator.generate(
                &script,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025)
            ),
            Err(EngineError::InvalidInput(message))
                if message == "predicate expression is not valid in scalar context"
        ));

        let (_, diagnostics) = parse(&format!("SELECT {call}"), SqlServerVersion::SqlServer2025)
            .expect("scalar full-text slot recovers");
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "PARSER_INVALID_EXPRESSION_CONTEXT"
                && diagnostic.message == "predicate expression is not valid in scalar context"
        }));
    }

    let (_, diagnostics) = parse(
        "SELECT 1 FROM dbo.docs WHERE UPPER(body)",
        SqlServerVersion::SqlServer2025,
    )
    .expect("arbitrary scalar condition recovers");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "PARSER_INVALID_EXPRESSION_CONTEXT"
            && diagnostic.message == "scalar expression is not valid in predicate context"
    }));

    let scalar = select("SELECT UPPER(body)");
    let (mut script, diagnostics) = parse("SELECT 1 WHERE a = b", SqlServerVersion::SqlServer2025)
        .expect("predicate placeholder parses");
    assert_eq!(diagnostics, []);
    let Statement::Select(select_statement) = &mut script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    select_statement.where_clause = Some(scalar.items[0].expression.clone());
    assert!(matches!(
        HandwrittenGenerator.generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        ),
        Err(EngineError::InvalidInput(message))
            if message == "scalar expression is not valid in predicate context"
    ));

    for (sql, expected) in [
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(body)",
            "expected expression",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE FREETEXT()",
            "expected full-text column",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS((Title), 'word')",
            "full-text column list requires at least two columns",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE FREETEXT(PROPERTY(body, 'Title'), 'word')",
            "full-text PROPERTY target is only valid for CONTAINS",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(body, 'word', 1033)",
            "expected LANGUAGE",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE FREETEXT(body, 'word') OVER ()",
            "does not accept an OVER clause",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(body, *)",
            "full-text search text requires a string literal or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(PROPERTY(body, *), 'word')",
            "full-text PROPERTY requires a string literal",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(PROPERTY(body, @property), 'word')",
            "full-text PROPERTY requires a string literal",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE FREETEXT(body, 'a' + 'b')",
            "full-text search text requires a string literal or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE FREETEXT(body, 'word', LANGUAGE 1033 + 1)",
            "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE FREETEXT(body, 'word', LANGUAGE 1033.0)",
            "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(body, 'word', LANGUAGE 1e3)",
            "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(body, 'word', LANGUAGE .5)",
            "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(body, 'word', LANGUAGE +1033)",
            "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(body, 'word', LANGUAGE -1033)",
            "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable",
        ),
    ] {
        let (_, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("malformed full-text recovers");
        let operand_error = matches!(
            expected,
            "full-text PROPERTY requires a string literal"
                | "full-text search text requires a string literal or variable"
                | "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable"
        );
        assert!(
            diagnostics.iter().any(|diagnostic| {
                if operand_error {
                    diagnostic.code == "PARSER_INVALID_FULL_TEXT_OPERAND"
                        && diagnostic.message == expected
                } else {
                    diagnostic.message.contains(expected)
                }
            }),
            "expected `{expected}` for {sql}: {diagnostics:?}"
        );
    }

    let (mut script, diagnostics) = parse(
        "SELECT 1 FROM dbo.docs WHERE CONTAINS(PROPERTY(body, 'Title'), 'word')",
        SqlServerVersion::SqlServer2025,
    )
    .expect("PROPERTY predicate parses");
    assert_eq!(diagnostics, []);
    let Statement::Select(property_select) = &mut script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let Some(Expression::FullTextPredicate(predicate)) = &mut property_select.where_clause else {
        panic!("expected full-text predicate");
    };
    let tsql_model::FullTextTarget::Property { property, .. } = &mut predicate.target else {
        panic!("expected PROPERTY target");
    };
    **property = Expression::Binary {
        left: Box::new(Expression::Name(tsql_model::Name {
            parts: vec![tsql_model::Identifier {
                text: "a".to_owned(),
                span: Span::empty(0),
            }],
            span: Span::empty(0),
        })),
        operator: BinaryOperator::Equal,
        right: Box::new(Expression::Name(tsql_model::Name {
            parts: vec![tsql_model::Identifier {
                text: "b".to_owned(),
                span: Span::empty(0),
            }],
            span: Span::empty(0),
        })),
        span: Span::empty(0),
    };
    assert!(matches!(
        HandwrittenGenerator.generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        ),
        Err(EngineError::InvalidInput(message))
            if message == "full-text PROPERTY requires a string literal"
    ));

    let generic = select("SELECT placeholder(body, 'word')");
    let mut function = generic.items[0]
        .expression
        .clone()
        .take_function()
        .expect("expected generic function");
    function.name.parts[0].text = "CONTAINS".to_owned();
    function.distinct = true;
    let (mut script, diagnostics) = parse("SELECT 1 WHERE a = b", SqlServerVersion::SqlServer2025)
        .expect("predicate placeholder parses");
    assert_eq!(diagnostics, []);
    let Statement::Select(generic_select) = &mut script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    generic_select.where_clause = Some(Expression::Function(function));
    assert!(matches!(
        HandwrittenGenerator.generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        ),
        Err(EngineError::InvalidInput(message))
            if message == "full-text predicates require typed full-text syntax"
    ));
}

#[test]
#[allow(clippy::too_many_lines)]
fn generator_rejects_invalid_manual_full_text_operands() {
    let cases = [
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(body, 'word')",
            FullTextOperandMutation::Search,
            "full-text search text requires a string literal or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE CONTAINS(PROPERTY(body, 'Title'), 'word')",
            FullTextOperandMutation::Property,
            "full-text PROPERTY requires a string literal",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE FREETEXT(body, 'word', LANGUAGE 1033)",
            FullTextOperandMutation::LanguageArithmetic,
            "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE FREETEXT(body, 'word', LANGUAGE 1033)",
            FullTextOperandMutation::LanguageDecimal,
            "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE FREETEXT(body, 'word', LANGUAGE 1033)",
            FullTextOperandMutation::LanguageExponent,
            "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable",
        ),
        (
            "SELECT 1 FROM dbo.docs WHERE FREETEXT(body, 'word', LANGUAGE 1033)",
            FullTextOperandMutation::LanguageLeadingDot,
            "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable",
        ),
    ];

    for (sql, mutation, expected) in cases {
        let (mut script, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("full-text template parses");
        assert_eq!(diagnostics, []);
        let Statement::Select(select) = &mut script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        let Some(Expression::FullTextPredicate(predicate)) = &mut select.where_clause else {
            panic!("expected full-text predicate");
        };
        match mutation {
            FullTextOperandMutation::Search => {
                *predicate.search = Expression::Wildcard {
                    qualifier: None,
                    span: Span::empty(0),
                };
            }
            FullTextOperandMutation::Property => {
                let tsql_model::FullTextTarget::Property { property, .. } = &mut predicate.target
                else {
                    panic!("expected PROPERTY target");
                };
                **property = Expression::Variable {
                    text: "@property".to_owned(),
                    span: Span::empty(0),
                };
            }
            FullTextOperandMutation::LanguageArithmetic => {
                let language = predicate.language.as_mut().expect("LANGUAGE");
                **language = Expression::Binary {
                    left: Box::new(Expression::Literal(tsql_model::Literal {
                        kind: LiteralKind::Number,
                        text: "1033".to_owned(),
                        span: Span::empty(0),
                    })),
                    operator: BinaryOperator::Add,
                    right: Box::new(Expression::Literal(tsql_model::Literal {
                        kind: LiteralKind::Number,
                        text: "1".to_owned(),
                        span: Span::empty(0),
                    })),
                    span: Span::empty(0),
                };
            }
            FullTextOperandMutation::LanguageDecimal
            | FullTextOperandMutation::LanguageExponent
            | FullTextOperandMutation::LanguageLeadingDot => {
                let language = predicate.language.as_mut().expect("LANGUAGE");
                **language = Expression::Literal(tsql_model::Literal {
                    kind: LiteralKind::Number,
                    text: match mutation {
                        FullTextOperandMutation::LanguageDecimal => "1033.0",
                        FullTextOperandMutation::LanguageExponent => "1e3",
                        FullTextOperandMutation::LanguageLeadingDot => ".5",
                        _ => unreachable!("numeric mutation was matched"),
                    }
                    .to_owned(),
                    span: Span::empty(0),
                });
            }
        }
        assert!(matches!(
            HandwrittenGenerator.generate(
                &script,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025)
            ),
            Err(EngineError::InvalidInput(message)) if message == expected
        ));
    }
}

#[derive(Clone, Copy)]
enum FullTextOperandMutation {
    Search,
    Property,
    LanguageArithmetic,
    LanguageDecimal,
    LanguageExponent,
    LanguageLeadingDot,
}

#[test]
fn distinct_and_logical_predicates_observe_expression_precedence() {
    let statement = select("SELECT 1 FROM t WHERE a IS DISTINCT FROM b AND c = d");
    let Expression::Binary {
        left,
        operator: BinaryOperator::And,
        ..
    } = statement.where_clause.as_ref().expect("WHERE predicate")
    else {
        panic!("AND must be outer predicate");
    };
    assert!(matches!(left.as_ref(), Expression::IsDistinctFrom { .. }));

    let negated = select("SELECT 1 WHERE NOT a = b");
    assert!(matches!(
        negated.where_clause.as_ref().expect("WHERE predicate"),
        Expression::Unary { operand, .. }
            if matches!(operand.as_ref(), Expression::Binary {
                operator: BinaryOperator::Equal,
                ..
            })
    ));
    let arithmetic = select("SELECT 1 + 2 & 3");
    assert!(matches!(
        &arithmetic.items[0].expression,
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
fn json_extraction_operators_are_explicitly_outside_the_strict_profile() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for operator in ["->", "->>"] {
            let error = parse(&format!("SELECT payload {operator} '$.b'"), version)
                .expect_err("strict SQL Server profiles reject JSON extraction operators");
            assert!(matches!(
                error,
                EngineError::Unsupported(
                    "JSON extraction operators are not part of the SQL Server profile"
                )
            ));
        }
    }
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
        let predicate = call.starts_with("REGEXP_LIKE");
        let sql = if predicate {
            format!("SELECT 1 WHERE {call}")
        } else {
            format!("SELECT {call}")
        };
        let statement = select(&sql);
        let expression = if predicate {
            statement.where_clause.as_ref().expect("WHERE predicate")
        } else {
            &statement.items[0].expression
        };
        assert!(
            matches!(
                expression,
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
        let generated = round_trip(sql, SqlServerVersion::SqlServer2025);
        let (script, diagnostics) =
            parse(&generated, SqlServerVersion::SqlServer2025).expect("table call parses");
        assert_eq!(diagnostics, []);
        assert!(matches!(
            HandwrittenGenerator.generate(
                &script,
                &Dialect::sql_server(SqlServerVersion::SqlServer2022)
            ),
            Err(EngineError::Unsupported(
                "regular-expression function in SQL Server 2022"
            ))
        ));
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

    let scalar = select("SELECT 1 WHERE REGEXP_LIKE('abc', 'a')");
    let Expression::Function(scalar_function) = scalar.where_clause.as_ref().expect("predicate")
    else {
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
fn table_function_arguments_are_validated_once_at_the_source_root() {
    let (_, diagnostics) = parse(
        "SELECT * FROM OPENJSON(a = b) AS j",
        SqlServerVersion::SqlServer2025,
    )
    .expect("table function predicate argument recovers");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "PARSER_INVALID_EXPRESSION_CONTEXT"
            && diagnostic.message == "predicate expression is not valid in scalar context"
    }));

    let (_, diagnostics) = parse(
        "SELECT * FROM OPENJSON(ABS(ABS(1))) AS j",
        SqlServerVersion::SqlServer2025,
    )
    .expect("nested table argument parses");
    assert_eq!(diagnostics, []);
}

#[test]
fn malformed_builtin_argument_contracts_diagnose_without_fabricating_arguments() {
    for (sql, count, diagnostic) in [
        (
            "SELECT 1 WHERE REGEXP_LIKE(name)",
            1,
            "REGEXP_LIKE requires 2 through 3 arguments; found 1",
        ),
        (
            "SELECT 1 WHERE REGEXP_LIKE(name, 'x', 'i', 1)",
            4,
            "REGEXP_LIKE requires 2 through 3 arguments; found 4",
        ),
        (
            "SELECT 1 WHERE REGEXP_LIKE(DISTINCT name, 'x')",
            2,
            "REGEXP_LIKE does not accept ALL or DISTINCT",
        ),
    ] {
        let (script, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("malformed call should recover");
        assert!(
            diagnostics.iter().any(|candidate| {
                candidate.code == "PARSER_EXPECTED_TOKEN" && candidate.message == diagnostic
            }),
            "expected contract diagnostic `{diagnostic}` for {sql}: {diagnostics:?}"
        );
        assert!(!diagnostics
            .iter()
            .any(|candidate| candidate.code == "PARSER_INVALID_EXPRESSION_CONTEXT"));
        let Statement::Select(select) = &script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        let Expression::Function(function) = select.where_clause.as_ref().expect("predicate")
        else {
            panic!("typed function survives recovery for {sql}");
        };
        assert_eq!(function.arguments.len(), count, "{sql}");
    }

    for (sql, count) in [
        ("SELECT VECTOR_DISTANCE('cosine', v)", 2),
        ("SELECT VECTOR_NORM(v, 'norm2', 'extra')", 3),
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

    let (_, diagnostics) = parse(
        "SELECT VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, SIMILAR_TO = @q, METRIC = 'cosine')",
        SqlServerVersion::SqlServer2025,
    )
    .expect("named VECTOR_SEARCH arguments are not scalar function arguments");
    assert_ne!(diagnostics.len(), 0);
}

#[allow(clippy::too_many_lines)]
#[test]
fn vector_search_supports_legacy_and_approximate_select_syntax() {
    let approximate_sql = "SELECT TOP (10) WITH APPROXIMATE t.id, r.distance \
        FROM VECTOR_SEARCH(TABLE = dbo.sessions AS t, COLUMN = embedding, \
        SIMILAR_TO = @qv, METRIC = 'cosine') AS r ORDER BY r.distance";
    let statement = select(approximate_sql);
    assert!(statement.top.as_ref().is_some_and(|top| top.approximate));
    let FromSource::VectorSearch {
        table,
        source_alias,
        column,
        similar_to,
        metric,
        top_n,
        force_ann_only,
        alias,
        span,
    } = &statement.from[0]
    else {
        panic!("expected typed VECTOR_SEARCH source");
    };
    let VectorSearchTable::Named { name, hints } = table else {
        panic!("expected a named VECTOR_SEARCH table");
    };
    assert_eq!(name.parts.last().unwrap().text, "sessions");
    assert_eq!(hints.len(), 0);
    assert_eq!(
        source_alias.as_ref().map(|alias| alias.name.text.as_str()),
        Some("t")
    );
    assert_eq!(column.parts[0].text, "embedding");
    assert!(!force_ann_only);
    assert!(matches!(similar_to, Expression::Variable { text, .. } if text == "@qv"));
    assert_eq!(*metric, tsql_model::VectorSearchMetric::Cosine);
    assert!(top_n.is_none());
    assert_eq!(alias.as_ref().unwrap().name.text, "r");
    assert_eq!(
        &approximate_sql[span.start..span.end],
        "VECTOR_SEARCH(TABLE = dbo.sessions AS t, COLUMN = embedding, \
         SIMILAR_TO = @qv, METRIC = 'cosine') AS r"
    );
    let generated = round_trip(approximate_sql, SqlServerVersion::SqlServer2025);
    assert_eq!(
        generated,
        "SELECT TOP (10) WITH APPROXIMATE t.id, r.distance FROM \
         VECTOR_SEARCH(TABLE = dbo.sessions AS t, COLUMN = embedding, \
         SIMILAR_TO = @qv, METRIC = 'cosine') AS r ORDER BY r.distance"
    );

    let legacy_sql = "SELECT TOP 10 t.id, r.distance FROM \
        VECTOR_SEARCH(TABLE = dbo.sessions t, COLUMN = embedding, \
        SIMILAR_TO = @qv, METRIC = 'dot', TOP_N = @k) r ORDER BY r.distance";
    let legacy = select(legacy_sql);
    assert!(!legacy.top.as_ref().unwrap().approximate);
    assert!(matches!(
        &legacy.from[0],
        FromSource::VectorSearch {
            metric: tsql_model::VectorSearchMetric::Dot,
            top_n: Some(Expression::Variable { text, .. }),
            ..
        } if text == "@k"
    ));
    assert_eq!(
        round_trip(legacy_sql, SqlServerVersion::SqlServer2025),
        "SELECT TOP (10) t.id, r.distance FROM VECTOR_SEARCH(TABLE = dbo.sessions t, \
         COLUMN = embedding, SIMILAR_TO = @qv, METRIC = 'dot', TOP_N = @k) r \
         ORDER BY r.distance"
    );
    let approximate_with_legacy_parameter = select(
        "SELECT TOP (3) WITH APPROXIMATE r.distance FROM VECTOR_SEARCH(\
         TABLE = dbo.sessions, COLUMN = embedding, SIMILAR_TO = @qv, \
         METRIC = 'cosine', TOP_N = 3) AS r",
    );
    assert!(
        approximate_with_legacy_parameter
            .top
            .as_ref()
            .unwrap()
            .approximate
    );
    assert!(matches!(
        approximate_with_legacy_parameter.from[0],
        FromSource::VectorSearch {
            top_n: Some(Expression::Literal(_)),
            ..
        }
    ));

    let unicode_metric = select(
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.sessions, COLUMN = embedding, \
         SIMILAR_TO = @qv, METRIC = N'CoSiNe') AS r",
    );
    assert!(matches!(
        unicode_metric.from[0],
        FromSource::VectorSearch {
            metric: tsql_model::VectorSearchMetric::Cosine,
            ..
        }
    ));
    assert_eq!(
        round_trip(
            "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.sessions, COLUMN = embedding, \
             SIMILAR_TO = @qv, METRIC = N'CoSiNe') AS r",
            SqlServerVersion::SqlServer2025
        ),
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.sessions, COLUMN = embedding, \
         SIMILAR_TO = @qv, METRIC = 'cosine') AS r"
    );
}

#[test]
fn vector_search_fields_are_reached_by_the_public_visitor() {
    #[derive(Default)]
    struct Audit {
        sources: usize,
        aliases: Vec<String>,
        variables: Vec<String>,
    }

    impl AstVisitor for Audit {
        fn visit_from_source(&mut self, source: &FromSource) {
            if matches!(source, FromSource::VectorSearch { .. }) {
                self.sources += 1;
            }
        }

        fn visit_alias(&mut self, alias: &tsql_model::Alias) {
            self.aliases.push(alias.name.text.clone());
        }

        fn visit_expression(&mut self, expression: &Expression) {
            if let Expression::Variable { text, .. } = expression {
                self.variables.push(text.clone());
            }
        }
    }

    let (script, diagnostics) = parse(
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t AS source, COLUMN = v, \
         SIMILAR_TO = @query, METRIC = 'cosine', TOP_N = @limit) AS result",
        SqlServerVersion::SqlServer2025,
    )
    .expect("visitor input parses");
    assert_eq!(diagnostics, []);
    let mut audit = Audit::default();
    walk_script(&mut audit, &script);
    assert_eq!(audit.sources, 1);
    assert_eq!(audit.aliases, ["source", "result"]);
    assert_eq!(audit.variables, ["@query", "@limit"]);
}

#[test]
fn vector_search_force_ann_only_precedes_the_alias() {
    let statement = select(
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine', TOP_N = 3) WITH (force_ann_only) AS r",
    );
    let FromSource::VectorSearch {
        force_ann_only,
        alias,
        ..
    } = &statement.from[0]
    else {
        panic!("expected typed VECTOR_SEARCH source");
    };
    assert!(force_ann_only);
    assert_eq!(alias.as_ref().unwrap().name.text, "r");
    let generated = round_trip(
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine') WITH (FORCE_ANN_ONLY) AS r",
        SqlServerVersion::SqlServer2025,
    );
    assert!(generated.contains(") WITH (FORCE_ANN_ONLY) AS r"));

    let (_, diagnostics) = parse(
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine') AS r WITH (FORCE_ANN_ONLY)",
        SqlServerVersion::SqlServer2025,
    )
    .expect("misplaced hint recovers");
    assert_ne!(diagnostics.len(), 0);
}

#[test]
fn vector_search_profiles_recovery_aliases_and_fingerprints_are_preserved() {
    let sql = "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.items AS i, COLUMN = v, \
        SIMILAR_TO = @q, METRIC = 'euclidean', TOP_N = 1) AS result";
    let statement = select(sql);
    let FromSource::VectorSearch { span, .. } = &statement.from[0] else {
        panic!("expected vector source");
    };
    assert_eq!(
        &sql[span.start..span.end],
        "VECTOR_SEARCH(TABLE = dbo.items AS i, COLUMN = v, \
        SIMILAR_TO = @q, METRIC = 'euclidean', TOP_N = 1) AS result"
    );
    assert!(matches!(
        FromSourceFingerprint::from(&statement.from[0]),
        FromSourceFingerprint::VectorSearch {
            metric,
            source_alias: Some(_),
            top_n: Some(_),
            alias: Some(_),
            ..
        } if metric == "Euclidean"
    ));
    let top = select("SELECT TOP 2 WITH APPROX t.id FROM t").top.unwrap();
    assert!(top.approximate);
    assert!(TopFingerprint::from(&top).approximate);

    assert!(matches!(
        parse(
            "SELECT TOP (1) WITH APPROXIMATE * FROM VECTOR_SEARCH(\
             TABLE = dbo.t, COLUMN = v, SIMILAR_TO = @q, METRIC = 'cosine')",
            SqlServerVersion::SqlServer2022
        ),
        Ok((_, diagnostics)) if !diagnostics.is_empty()
    ));
    assert!(matches!(
        parse(
            "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
             SIMILAR_TO = @q, METRIC = 'cosine')",
            SqlServerVersion::SqlServer2022
        ),
        Ok((_, diagnostics)) if !diagnostics.is_empty()
    ));
    let (script, diagnostics) = parse(
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, SIMILAR_TO = @q, \
         METRIC = 'bad');\nGO\nSELECT 2",
        SqlServerVersion::SqlServer2025,
    )
    .expect("malformed VECTOR_SEARCH recovers");
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_INVALID_VECTOR_SEARCH_OPERAND"));
    assert!(matches!(
        script.batches[0].statements[0],
        Statement::Error { .. }
    ));
    assert!(script.batches[0].separator.is_some());
    assert!(matches!(
        script.batches[1].statements[0],
        Statement::Select(_)
    ));
    assert!(HandwrittenGenerator
        .generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        )
        .is_err());

    let (incomplete, incomplete_diagnostics) = parse(
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, SIMILAR_TO = @q, \
         METRIC = );\nGO\nSELECT 3",
        SqlServerVersion::SqlServer2025,
    )
    .expect("incomplete VECTOR_SEARCH recovers through the next batch");
    assert!(incomplete_diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_INVALID_VECTOR_SEARCH_OPERAND"));
    assert!(matches!(
        incomplete.batches[0].statements[0],
        Statement::Error { .. }
    ));
    assert!(incomplete.batches[0].separator.is_some());
    assert!(matches!(
        incomplete.batches[1].statements[0],
        Statement::Select(_)
    ));
}

#[test]
fn vector_search_operand_validation_and_table_name_disambiguation() {
    for sql in [
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = (SELECT v FROM q), METRIC = 'cosine')",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @a = @b, METRIC = 'cosine')",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = EXISTS (SELECT 1), METRIC = 'cosine')",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @a IN (1, 2), METRIC = 'cosine')",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @a IS NULL, METRIC = 'cosine')",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = *, METRIC = 'cosine')",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = dbo.t.*, METRIC = 'cosine')",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = (dbo.t.*), METRIC = 'cosine')",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine', TOP_N = -1)",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine', TOP_N = 1 + 2)",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine', TOP_N = 1.5)",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine', TOP_N = a.b.c.d.e)",
        "SELECT * FROM VECTOR_SEARCH(TABLE = a.b.c.d.e, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine')",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine', TOP_N = )",
    ] {
        let (script, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("syntax recovery is returned");
        assert!(diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "PARSER_INVALID_VECTOR_SEARCH_OPERAND"));
        assert!(matches!(
            script.batches[0].statements[0],
            Statement::Error { .. }
        ));
    }

    for sql in [
        "SELECT * FROM VECTOR_SEARCH",
        "SELECT * FROM dbo.VECTOR_SEARCH",
    ] {
        let parsed = select(sql);
        assert!(matches!(parsed.from[0], FromSource::Named { .. }));
    }
}

#[test]
fn vector_search_invalid_similar_to_recovers_through_go() {
    let (script, diagnostics) = parse(
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @a = @b, METRIC = 'cosine');\nGO\nSELECT 3",
        SqlServerVersion::SqlServer2025,
    )
    .expect("invalid scalar context is diagnosed and recovered");
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_INVALID_EXPRESSION_CONTEXT"));
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_INVALID_VECTOR_SEARCH_OPERAND"));
    assert!(matches!(
        script.batches[0].statements[0],
        Statement::Error { .. }
    ));
    assert!(script.batches[0].separator.is_some());
    assert!(matches!(
        script.batches[1].statements[0],
        Statement::Select(_)
    ));
}

fn assert_invalid_vector_search_operand(parameter: &str, operand: &str) {
    let valid_sql = "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine', TOP_N = 1)";
    let (mut manual, diagnostics) =
        parse(valid_sql, SqlServerVersion::SqlServer2025).expect("valid source parses");
    assert_eq!(diagnostics, []);
    let original = if parameter == "SIMILAR_TO" {
        "SIMILAR_TO = @q"
    } else {
        "TOP_N = 1"
    };
    let sql = format!(
        "{};\nGO\nSELECT 3",
        valid_sql.replace(original, &format!("{parameter} = {operand}"))
    );
    let (recovered, diagnostics) = parse(&sql, SqlServerVersion::SqlServer2025)
        .expect("invalid vector operand recovers through GO");
    assert!(
        diagnostics.iter().any(|diagnostic| diagnostic.code
            == "PARSER_INVALID_VECTOR_SEARCH_OPERAND"
            && diagnostic
                .span
                .is_some_and(|span| &sql[span.start..span.end] == operand)),
        "{sql}: {diagnostics:?}"
    );
    assert!(matches!(
        recovered.batches[0].statements[0],
        Statement::Error { .. }
    ));
    assert!(recovered.batches[0].separator.is_some());
    assert_eq!(recovered.batches.len(), 2);
    assert!(matches!(
        recovered.batches[1].statements[0],
        Statement::Select(_)
    ));
    let expression = select(&format!("SELECT {operand}")).items[0]
        .expression
        .clone();
    let Statement::Select(statement) = &mut manual.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let FromSource::VectorSearch {
        similar_to, top_n, ..
    } = &mut statement.from[0]
    else {
        panic!("expected VECTOR_SEARCH");
    };
    if parameter == "SIMILAR_TO" {
        *similar_to = expression;
    } else {
        *top_n = Some(expression);
    }
    assert!(matches!(
        HandwrittenGenerator.generate(
            &manual,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        ),
        Err(EngineError::InvalidInput(_))
    ));
}

#[test]
fn vector_search_rejects_bare_subquery_similar_to() {
    assert_invalid_vector_search_operand("SIMILAR_TO", "(SELECT @q)");
}

#[test]
fn vector_search_rejects_signed_oversized_and_computed_top_n() {
    for operand in [
        "+0",
        "+1",
        "-0",
        "-1",
        "(1)",
        "1 + 2",
        "2147483648",
        "1.5",
        "'1'",
        "NULL",
    ] {
        assert_invalid_vector_search_operand("TOP_N", operand);
    }
}

#[test]
fn vector_search_scalar_similar_to_and_unsigned_top_n_operands_round_trip() {
    for (similar_to, top_n) in [
        ("@q", "1"),
        ("query_vector", "0001"),
        ("q.embedding", "0"),
        ("dbo.queries.embedding", "2147483647"),
        ("db.dbo.queries.embedding", "@k"),
        ("(@q)", "q.k"),
        ("(q.embedding)", "db.dbo.queries.k"),
        ("q.embedding", "@@ROWCOUNT"),
        ("dbo.make_vector(@q)", "00"),
        ("CAST(@q AS VECTOR(3))", "5"),
        ("'[1,2,3]'", "5"),
        ("NULL", "5"),
        ("-1", "5"),
        ("@q + @q", "5"),
        ("((SELECT @q))", "5"),
    ] {
        let sql = format!(
            "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
             SIMILAR_TO = {similar_to}, METRIC = 'cosine', TOP_N = {top_n})"
        );
        round_trip(&sql, SqlServerVersion::SqlServer2025);
    }
    round_trip(
        "SELECT TOP (1) WITH APPROXIMATE * FROM VECTOR_SEARCH(TABLE = dbo.t, \
         COLUMN = v, SIMILAR_TO = q.embedding, METRIC = 'cosine')",
        SqlServerVersion::SqlServer2025,
    );
}

#[test]
fn vector_search_invalid_nested_statement_preserves_containers_and_siblings() {
    #[derive(Default)]
    struct Audit {
        errors: usize,
        values: Vec<String>,
    }
    impl AstVisitor for Audit {
        fn visit_statement(&mut self, statement: &Statement) {
            if matches!(statement, Statement::Error { .. }) {
                self.errors += 1;
            }
        }
        fn visit_expression(&mut self, expression: &Expression) {
            if let Expression::Literal(literal) = expression {
                self.values.push(literal.text.clone());
            }
        }
    }
    for prefix in ["", "IF 1 = 1 ", "WHILE 1 = 1 ", "CREATE PROCEDURE p AS "] {
        let sql = format!(
            "{prefix}BEGIN SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
             SIMILAR_TO = @q, METRIC = 'bad', TOP_N = 1); SELECT 901; END;\nGO\nSELECT 902"
        );
        let (script, diagnostics) =
            parse(&sql, SqlServerVersion::SqlServer2025).expect("nested recovery succeeds");
        assert!(diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "PARSER_INVALID_VECTOR_SEARCH_OPERAND"));
        assert!(!matches!(
            script.batches[0].statements[0],
            Statement::Error { .. }
        ));
        let mut audit = Audit::default();
        walk_script(&mut audit, &script);
        assert_eq!(audit.errors, 1, "{sql}");
        assert!(audit.values.iter().any(|value| value == "901"), "{sql}");
        assert!(audit.values.iter().any(|value| value == "902"), "{sql}");
        assert!(HandwrittenGenerator
            .generate(
                &script,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025)
            )
            .is_err());
    }
    let (script, diagnostics) = parse(
        "IF EXISTS (SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'bad', TOP_N = 1)) BEGIN SELECT 901; END; SELECT 902",
        SqlServerVersion::SqlServer2025,
    )
    .expect("invalid enclosing predicate recovers");
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_INVALID_VECTOR_SEARCH_OPERAND"));
    assert!(matches!(
        script.batches[0].statements[0],
        Statement::Error { .. }
    ));
    assert!(script.batches[0]
        .statements
        .iter()
        .any(|statement| matches!(statement, Statement::Select(_))));
}

#[test]
fn vector_search_nested_queries_round_trip() {
    let inner = "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
        SIMILAR_TO = @q, METRIC = 'cosine') AS v";
    let nested = format!(
        "{}{}{}",
        "SELECT * FROM (".repeat(32),
        inner,
        ") AS q".repeat(32)
    );
    let generated = round_trip(&nested, SqlServerVersion::SqlServer2025);
    assert_eq!(generated.matches("VECTOR_SEARCH(").count(), 1);
}

#[test]
fn vector_search_manual_profile_and_table_name_validation() {
    let inner = "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
        SIMILAR_TO = @q, METRIC = 'cosine') AS v";
    let (typed_script, diagnostics) =
        parse(inner, SqlServerVersion::SqlServer2025).expect("typed source parses");
    assert_eq!(diagnostics, []);
    assert!(matches!(
        HandwrittenGenerator.generate(
            &typed_script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2022)
        ),
        Err(EngineError::Unsupported("VECTOR_SEARCH in SQL Server 2022"))
    ));
    for parts in [
        Vec::new(),
        (0..5)
            .map(|index| tsql_model::Identifier {
                text: format!("part{index}"),
                span: Span::empty(0),
            })
            .collect(),
    ] {
        let mut malformed = typed_script.clone();
        let Statement::Select(select) = &mut malformed.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        let FromSource::VectorSearch { table, .. } = &mut select.from[0] else {
            panic!("expected VECTOR_SEARCH");
        };
        let VectorSearchTable::Named { name, .. } = table else {
            panic!("expected a named VECTOR_SEARCH table");
        };
        name.parts = parts;
        assert!(matches!(
            HandwrittenGenerator.generate(
                &malformed,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025)
            ),
            Err(EngineError::InvalidInput(_))
        ));
    }
}

fn has_diagnostics(sql: &str, version: SqlServerVersion) -> bool {
    parse(sql, version).is_ok_and(|(_, diagnostics)| !diagnostics.is_empty())
}

#[test]
fn vector_search_table_accepts_variables_functions_hints_and_empty_name_parts() {
    let prefix = "SELECT * FROM VECTOR_SEARCH(TABLE = ";
    let suffix = ", COLUMN = v, SIMILAR_TO = @q, METRIC = 'cosine') AS r";
    for table in [
        "@tv",
        "@tv AS t",
        "@@x t",
        "dbo.f(1) AS t",
        "dbo.f()",
        "dbo.items WITH (NOLOCK)",
        "dbo.items WITH (NOLOCK, READUNCOMMITTED) AS t",
        "dbo.items WITH (NOLOCK) t",
        ".items",
        "..items AS t",
        "s..items",
        "...items",
    ] {
        let text = round_trip(
            &format!("{prefix}{table}{suffix}"),
            SqlServerVersion::SqlServer2025,
        );
        assert!(text.contains("VECTOR_SEARCH(TABLE ="), "{text}");
    }
    for table in [
        "dbo.items AS t WITH (NOLOCK)",
        "@tv WITH (NOLOCK)",
        "dbo.f(1) WITH (NOLOCK)",
        "dbo.items WITH (FORCE_ANN_ONLY)",
        "s..",
        "a.b.c.d.e",
        "(SELECT 1) AS t",
    ] {
        let sql = format!("{prefix}{table}{suffix}");
        assert!(
            has_diagnostics(&sql, SqlServerVersion::SqlServer2025),
            "{sql}"
        );
    }
}

#[test]
fn ai_generate_embeddings_requires_use_model_on_2025_and_is_generic_on_2022() {
    let v2025 = SqlServerVersion::SqlServer2025;
    for sql in [
        "SELECT AI_GENERATE_EMBEDDINGS(N'x' USE MODEL m)",
        "SELECT ai_generate_embeddings(c + 1 USE MODEL [my model] PARAMETERS (N'{}')) AS e",
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = AI_GENERATE_EMBEDDINGS(@text USE MODEL m), METRIC = 'dot')",
    ] {
        assert!(round_trip(sql, v2025).contains(" USE MODEL "), "{sql}");
    }
    for sql in [
        "SELECT AI_GENERATE_EMBEDDINGS(N'x')",
        "SELECT AI_GENERATE_EMBEDDINGS(N'x', N'y' USE MODEL m)",
        "SELECT AI_GENERATE_EMBEDDINGS(N'x' USE MODEL dbo.m)",
        "SELECT AI_GENERATE_EMBEDDINGS(N'x' USE MODEL @m)",
        "SELECT AI_GENERATE_EMBEDDINGS(N'x' USE MODEL m PARAMETERS ())",
        "SELECT AI_GENERATE_EMBEDDINGS(N'x' USE MODEL m PARAMETERS (1, 2))",
        "SELECT dbo.AI_GENERATE_EMBEDDINGS(N'x' USE MODEL m)",
        "SELECT AI_GENERATE_EMBEDDINGS(N'x' USE MODEL m) OVER (ORDER BY 1)",
    ] {
        assert!(has_diagnostics(sql, v2025), "{sql}");
    }
    let v2022 = SqlServerVersion::SqlServer2022;
    assert!(!has_diagnostics(
        "SELECT AI_GENERATE_EMBEDDINGS(N'x', 1)",
        v2022
    ));
    assert!(has_diagnostics(
        "SELECT AI_GENERATE_EMBEDDINGS(N'x' USE MODEL m)",
        v2022
    ));
}

#[test]
fn vector_search_manual_ast_rejects_predicate_similar_to() {
    let mut statement = select(
        "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
         SIMILAR_TO = @q, METRIC = 'cosine')",
    );
    let predicate_statement = select("SELECT 1 WHERE @a = @b");
    let predicate = predicate_statement
        .where_clause
        .expect("comparison predicate exists");
    let FromSource::VectorSearch { similar_to, .. } = &mut statement.from[0] else {
        panic!("expected VECTOR_SEARCH");
    };
    *similar_to = predicate;
    let script = tsql_model::Script {
        batches: vec![tsql_model::Batch {
            statements: vec![Statement::Select(statement)],
            separator: None,
            span: Span::empty(0),
        }],
        span: Span::empty(0),
    };
    let error = HandwrittenGenerator
        .generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025),
        )
        .expect_err("predicate SIMILAR_TO must be rejected");
    assert!(matches!(error, EngineError::InvalidInput(_)), "{error:?}");

    for sql in ["SELECT *", "SELECT dbo.t.*", "SELECT (dbo.t.*)"] {
        let wildcard = select(sql).items[0].expression.clone();
        let mut malformed = script.clone();
        let Statement::Select(select) = &mut malformed.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        let FromSource::VectorSearch { similar_to, .. } = &mut select.from[0] else {
            panic!("expected VECTOR_SEARCH");
        };
        *similar_to = wildcard;
        assert!(matches!(
            HandwrittenGenerator.generate(
                &malformed,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025)
            ),
            Err(EngineError::InvalidInput(_))
        ));
    }
}

#[test]
fn vector_search_manual_top_n_validation_is_bounded() {
    let inner = "SELECT * FROM VECTOR_SEARCH(TABLE = dbo.t, COLUMN = v, \
        SIMILAR_TO = @q, METRIC = 'cosine') AS v";
    let mut statement = select(inner);
    let FromSource::VectorSearch {
        table,
        source_alias,
        column,
        similar_to,
        metric,
        alias,
        span,
        ..
    } = statement.from[0].clone()
    else {
        panic!("expected vector source");
    };
    statement.from[0] = FromSource::VectorSearch {
        table,
        source_alias,
        column,
        similar_to,
        metric,
        force_ann_only: false,
        top_n: Some(Expression::Binary {
            left: Box::new(Expression::Literal(tsql_model::Literal {
                kind: LiteralKind::Number,
                text: "1".to_owned(),
                span,
            })),
            operator: BinaryOperator::Add,
            right: Box::new(Expression::Literal(tsql_model::Literal {
                kind: LiteralKind::Number,
                text: "2".to_owned(),
                span,
            })),
            span,
        }),
        alias,
        span,
    };
    let script = tsql_model::Script {
        batches: vec![tsql_model::Batch {
            statements: vec![Statement::Select(statement)],
            separator: None,
            span,
        }],
        span,
    };
    assert!(matches!(
        HandwrittenGenerator.generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        ),
        Err(EngineError::InvalidInput(_))
    ));

    for parts in [
        Vec::new(),
        (0..5)
            .map(|index| tsql_model::Identifier {
                text: format!("part{index}"),
                span,
            })
            .collect(),
    ] {
        let mut malformed = script.clone();
        let Statement::Select(select) = &mut malformed.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        let FromSource::VectorSearch { top_n, .. } = &mut select.from[0] else {
            panic!("expected VECTOR_SEARCH");
        };
        *top_n = Some(Expression::Name(tsql_model::Name { parts, span }));
        assert!(matches!(
            HandwrittenGenerator.generate(
                &malformed,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025)
            ),
            Err(EngineError::InvalidInput(_))
        ));
    }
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
    functions: usize,
}

impl AstVisitor for ExpressionAudit {
    fn visit_expression(&mut self, expression: &Expression) {
        match expression {
            Expression::IsDistinctFrom { .. } => self.distinct += 1,
            Expression::Function(_) => self.functions += 1,
            _ => {}
        }
    }
}

#[test]
fn new_expression_nodes_are_visited_and_fingerprinted() {
    let (script, diagnostics) = parse(
        "SELECT REGEXP_COUNT(name, 'a') FROM t WHERE a IS NOT DISTINCT FROM b",
        SqlServerVersion::SqlServer2025,
    )
    .expect("expression audit parses");
    assert_eq!(diagnostics, []);
    let mut audit = ExpressionAudit::default();
    walk_script(&mut audit, &script);
    assert_eq!((audit.distinct, audit.functions), (1, 1));

    let Statement::Select(select) = &script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    assert!(matches!(
        ExpressionFingerprint::from(select.where_clause.as_ref().expect("WHERE predicate")),
        ExpressionFingerprint::IsDistinctFrom { not: true, .. }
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
fn generator_rejects_predicate_ast_in_scalar_slot() {
    let valid = select("SELECT 1 WHERE a IS DISTINCT FROM b");
    let predicate = valid.where_clause.expect("predicate");
    let (mut script, diagnostics) =
        parse("SELECT 1", SqlServerVersion::SqlServer2025).expect("placeholder parses");
    assert_eq!(diagnostics, []);
    let Statement::Select(select) = &mut script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    select.items[0].expression = predicate;

    assert!(matches!(
        HandwrittenGenerator.generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        ),
        Err(EngineError::InvalidInput(message))
            if message == "predicate expression is not valid in scalar context"
    ));
}

#[test]
fn generator_rejects_manual_table_vector_search_in_all_profiles() {
    let (mut script, diagnostics) = parse(
        "SELECT * FROM REGEXP_MATCHES('abc', '(.)')",
        SqlServerVersion::SqlServer2025,
    )
    .expect("table source template parses");
    assert_eq!(diagnostics, []);
    let Statement::Select(select) = &mut script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let tsql_model::FromSource::Function { function, .. } = &mut select.from[0] else {
        panic!("expected function source");
    };
    function.name.parts[0].text = "VECTOR_SEARCH".to_owned();

    assert!(matches!(
        HandwrittenGenerator.generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2022)
        ),
        Err(EngineError::Unsupported(
            "vector function in SQL Server 2022"
        ))
    ));
    assert!(matches!(
        HandwrittenGenerator.generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025)
        ),
        Err(EngineError::Unsupported(
            "VECTOR_SEARCH named-argument table-valued function"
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
