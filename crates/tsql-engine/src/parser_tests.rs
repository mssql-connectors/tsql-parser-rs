use tsql_api::{walk_script, AstVisitor, EngineError, LexOutput, Lexer, ParseOutput, Parser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    BinaryOperator, Diagnostic, Dialect, Expression, LiteralKind, Source, Span, SqlServerVersion,
    Statement, Token, TokenKind, Trivia, TriviaKind, UnaryOperator,
};

use super::{HandwrittenParser, ParserState};

#[test]
fn transaction_recovery_guards_zero_progress_at_boundary_and_eof() {
    for sql in ["SELECT 1", ""] {
        let source = Source::new("recovery", "recovery.sql", sql);
        let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
        let lexed = TsqlLexer.lex(&source, &dialect).unwrap();
        let mut state = ParserState::new(
            &source,
            SqlServerVersion::SqlServer2025,
            lexed.tokens,
            lexed.diagnostics,
        );
        let result = state.recover_transaction(0, 0);
        assert!(matches!(result, Statement::Error { .. }));
        assert_eq!(state.position, usize::from(!sql.is_empty()));
    }
}

#[test]
fn nested_function_context_validation_is_linear_during_parsing() {
    for depth in [8, 16, 32] {
        let sql = format!("SELECT {}1{}", "ABS(".repeat(depth), ")".repeat(depth));
        assert_single_validation_boundary(&sql);
    }

    let source = Source::new(
        "nested-table-function-count",
        "query.sql",
        "SELECT * FROM OPENJSON(ABS(ABS(1))) AS j",
    );
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let lexed = TsqlLexer
        .lex(&source, &dialect)
        .expect("nested table function lexes");
    super::validation::reset_context_validation_visits();
    let parsed = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect("nested table function parses");
    assert_eq!(parsed.diagnostics, []);
    assert_eq!(super::validation::context_validation_visits(), 4);
}

#[test]
fn composite_child_context_validation_matches_ast_node_count() {
    for depth in [8, 16, 32] {
        let casts = format!(
            "SELECT {}1{}",
            "CAST(".repeat(depth),
            " AS int)".repeat(depth)
        );
        assert_single_validation_boundary(&casts);

        let converts = format!(
            "SELECT {}1{}",
            "CONVERT(int, ".repeat(depth),
            ")".repeat(depth)
        );
        assert_single_validation_boundary(&converts);

        let mut searched_case = String::from("1");
        for _ in 0..depth {
            searched_case = format!("CASE WHEN 1 = 1 THEN {searched_case} ELSE 0 END");
        }
        assert_single_validation_boundary(&format!("SELECT {searched_case}"));

        let mixed = format!(
            "SELECT IIF(a = b, CAST(CASE WHEN c IS NOT DISTINCT FROM d THEN {} ELSE 0 END AS int), CONVERT(int, {}))",
            nested_abs("x", depth),
            nested_abs("y", depth)
        );
        assert_single_validation_boundary(&mixed);
    }
}

#[test]
fn postfix_window_and_type_children_use_the_enclosing_validation_boundary() {
    for depth in [8, 16, 32] {
        let postfix = format!(
            "SELECT {} COLLATE Latin1_General_CI_AS AT TIME ZONE 'UTC'",
            nested_abs("stamp", depth)
        );
        assert_single_validation_boundary(&postfix);

        let window = format!(
            "SELECT SUM(value) OVER (PARTITION BY {} ORDER BY {} ROWS {} PRECEDING)",
            nested_abs("kind", depth),
            nested_abs("order_key", depth),
            nested_abs("offset_value", depth)
        );
        assert_single_validation_boundary(&window);

        let type_list = format!(
            "SELECT CAST(1 AS decimal({}, {}))",
            nested_abs("precision_value", depth),
            nested_abs("scale_value", depth)
        );
        assert_single_validation_boundary(&type_list);
    }
}

#[derive(Default)]
struct ExpressionNodeCounter(usize);

impl AstVisitor for ExpressionNodeCounter {
    fn visit_expression(&mut self, _expression: &Expression) {
        self.0 += 1;
    }
}

fn nested_abs(expression: &str, depth: usize) -> String {
    format!("{}{expression}{}", "ABS(".repeat(depth), ")".repeat(depth))
}

fn assert_single_validation_boundary(sql: &str) {
    let source = Source::new("expression-validation-count", "query.sql", sql);
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("query lexes");
    super::validation::reset_context_validation_visits();
    let parsed = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect("query parses");
    assert_eq!(parsed.diagnostics, [], "{sql}");
    let mut counter = ExpressionNodeCounter::default();
    walk_script(&mut counter, &parsed.script);
    assert_eq!(
        super::validation::context_validation_visits(),
        counter.0,
        "validation visits for {sql}"
    );
}

fn parse(sql: &str, tokens: &[(&str, TokenKind)]) -> Result<ParseOutput, EngineError> {
    let source = Source::new("parser-test", "query.sql", sql);
    let mut cursor = 0;
    let mut lexed_tokens = Vec::new();
    for (text, kind) in tokens {
        let relative = source.text[cursor..]
            .find(text)
            .unwrap_or_else(|| panic!("token `{text}` must occur in source"));
        let start = cursor + relative;
        let end = start + text.len();
        let leading_trivia = if start > cursor {
            vec![Trivia {
                kind: TriviaKind::Whitespace,
                span: Span::new(cursor, start).expect("trivia span is valid"),
                text: source.text[cursor..start].to_owned(),
            }]
        } else {
            Vec::new()
        };
        lexed_tokens.push(Token {
            kind: *kind,
            span: Span::new(start, end).expect("test token span is valid"),
            text: (*text).to_owned(),
            leading_trivia,
        });
        cursor = end;
    }
    if lexed_tokens
        .last()
        .is_none_or(|token| token.kind != TokenKind::Eof)
    {
        lexed_tokens.push(Token {
            kind: TokenKind::Eof,
            span: Span::empty(source.text.len()),
            text: String::new(),
            leading_trivia: Vec::new(),
        });
    }

    HandwrittenParser.parse(
        &source,
        &Dialect::sql_server(SqlServerVersion::SqlServer2025),
        LexOutput {
            tokens: lexed_tokens,
            diagnostics: Vec::new(),
        },
    )
}

fn select(output: &ParseOutput) -> &tsql_model::SelectStatement {
    let Some(Statement::Select(select)) = output
        .script
        .batches
        .first()
        .and_then(|batch| batch.statements.first())
    else {
        panic!("expected one SELECT statement");
    };
    select
}

fn parse_text(sql: &str) -> ParseOutput {
    parse_text_result(sql).expect("supported framing should parse")
}

fn parse_text_result(sql: &str) -> Result<ParseOutput, EngineError> {
    let source = Source::new("framing-test", "query.sql", sql);
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let lexed = tsql_lexer::TsqlLexer
        .lex(&source, &dialect)
        .expect("UTF-8 source should lex");
    HandwrittenParser.parse(&source, &dialect, lexed)
}

#[test]
fn parses_precedence_and_left_associativity() {
    let output = parse(
        "SELECT 10 - 3 - 2, 1 + 2 * 3",
        &[
            ("SELECT", TokenKind::Keyword),
            ("10", TokenKind::Number),
            ("-", TokenKind::Operator),
            ("3", TokenKind::Number),
            ("-", TokenKind::Operator),
            ("2", TokenKind::Number),
            (",", TokenKind::Punctuation),
            ("1", TokenKind::Number),
            ("+", TokenKind::Operator),
            ("2", TokenKind::Number),
            ("*", TokenKind::Operator),
            ("3", TokenKind::Number),
        ],
    )
    .expect("expression syntax should parse");

    assert_eq!(output.diagnostics, []);
    let first = &select(&output).items[0].expression;
    let Expression::Binary {
        left,
        operator: BinaryOperator::Subtract,
        right,
        ..
    } = first
    else {
        panic!("expected outer subtraction");
    };
    assert!(matches!(
        left.as_ref(),
        Expression::Binary {
            operator: BinaryOperator::Subtract,
            ..
        }
    ));
    assert!(matches!(
        right.as_ref(),
        Expression::Literal(tsql_model::Literal {
            text,
            ..
        }) if text == "2"
    ));

    let second = &select(&output).items[1].expression;
    assert!(matches!(
        second,
        Expression::Binary {
            operator: BinaryOperator::Add,
            right,
            ..
        } if matches!(
            right.as_ref(),
            Expression::Binary {
                operator: BinaryOperator::Multiply,
                ..
            }
        )
    ));
}

#[test]
fn parses_unary_parenthesized_and_logical_expressions() {
    let output = parse(
        "SELECT -(a + 1) WHERE NOT flag = 1 AND score >= 10 OR enabled = 1",
        &[
            ("SELECT", TokenKind::Keyword),
            ("-", TokenKind::Operator),
            ("(", TokenKind::Punctuation),
            ("a", TokenKind::Identifier),
            ("+", TokenKind::Operator),
            ("1", TokenKind::Number),
            (")", TokenKind::Punctuation),
            ("WHERE", TokenKind::Keyword),
            ("NOT", TokenKind::Keyword),
            ("flag", TokenKind::Identifier),
            ("=", TokenKind::Operator),
            ("1", TokenKind::Number),
            ("AND", TokenKind::Keyword),
            ("score", TokenKind::Identifier),
            (">=", TokenKind::Operator),
            ("10", TokenKind::Number),
            ("OR", TokenKind::Keyword),
            ("enabled", TokenKind::Identifier),
            ("=", TokenKind::Operator),
            ("1", TokenKind::Number),
        ],
    )
    .expect("logical expression syntax should parse");

    assert_eq!(output.diagnostics, []);
    assert!(matches!(
        &select(&output).items[0].expression,
        Expression::Unary {
            operator: UnaryOperator::Minus,
            operand,
            ..
        } if matches!(operand.as_ref(), Expression::Parenthesized { .. })
    ));
    assert!(matches!(
        select(&output).where_clause.as_ref().expect("WHERE predicate"),
        Expression::Binary {
            operator: BinaryOperator::Or,
            left,
            ..
        } if matches!(
            left.as_ref(),
            Expression::Binary {
                operator: BinaryOperator::And,
                ..
            }
        )
    ));
}

#[test]
fn subquery_nesting_is_bounded_with_an_explicit_error() {
    let nested =
        |depth: usize| format!("SELECT {}1{}", "(SELECT ".repeat(depth), ")".repeat(depth));
    let output = parse_text(&nested(super::MAX_SUBQUERY_NESTING));
    assert_eq!(output.diagnostics, []);
    assert!(matches!(
        parse_text_result(&nested(super::MAX_SUBQUERY_NESTING + 1)),
        Err(EngineError::InvalidInput(message))
            if message.starts_with("subquery nesting limit exceeded (maximum depth 1024) at byte ")
    ));
}

#[test]
fn recursive_expression_nesting_is_bounded_only_by_the_resource_ceiling() {
    for depth in [
        super::MAX_EXPRESSION_NESTING - 1,
        super::MAX_EXPRESSION_NESTING,
    ] {
        let sql = format!("SELECT {}1{}", "(".repeat(depth), ")".repeat(depth));
        let output = parse_text(&sql);
        assert_eq!(output.diagnostics, [], "{depth}");
        let expression = &select(&output).items[0].expression;
        assert_eq!(
            expression.span(),
            Span::new(7, sql.len()).expect("valid expression span")
        );

        let mut nested = expression;
        let mut actual_depth = 0;
        while let Expression::Parenthesized { expression, .. } = nested {
            actual_depth += 1;
            nested = expression;
        }
        assert_eq!(actual_depth, depth);
    }

    for sql in [
        format!(
            "SELECT {}1{}",
            "(".repeat(super::MAX_EXPRESSION_NESTING + 1),
            ")".repeat(super::MAX_EXPRESSION_NESTING + 1)
        ),
        format!(
            "SELECT {}1 +",
            "(".repeat(super::MAX_EXPRESSION_NESTING * 2)
        ),
    ] {
        let first = parse_text_result(&sql);
        let second = parse_text_result(&sql);
        assert_eq!(first, second);
        assert!(
            matches!(
                first,
                Err(EngineError::InvalidInput(message))
                    if message.starts_with("expression nesting limit exceeded")
            ),
            "{}",
            &sql[..32]
        );
    }
}

#[test]
fn case_nesting_is_not_limited_to_sql_server_level_ten() {
    // SQL Server rejects level 11 (error 125) but ScriptDom accepts it.
    for depth in [10, 11, 64] {
        let sql = format!(
            "SELECT {}1{}",
            "CASE WHEN 1 = 1 THEN ".repeat(depth),
            " END".repeat(depth)
        );
        assert_eq!(parse_text(&sql).diagnostics, [], "{depth}");
    }
}

#[test]
fn parses_literals_names_and_select_clauses() {
    let output = parse(
        "SELECT NULL, 'x', dbo.tbl.id FROM dbo.tbl WHERE id = 4 ORDER BY dbo.tbl.id, 1;",
        &[
            ("SELECT", TokenKind::Keyword),
            ("NULL", TokenKind::Keyword),
            (",", TokenKind::Punctuation),
            ("'x'", TokenKind::StringLiteral),
            (",", TokenKind::Punctuation),
            ("dbo", TokenKind::Identifier),
            (".", TokenKind::Punctuation),
            ("tbl", TokenKind::Identifier),
            (".", TokenKind::Punctuation),
            ("id", TokenKind::Identifier),
            ("FROM", TokenKind::Keyword),
            ("dbo", TokenKind::Identifier),
            (".", TokenKind::Punctuation),
            ("tbl", TokenKind::Identifier),
            ("WHERE", TokenKind::Keyword),
            ("id", TokenKind::Identifier),
            ("=", TokenKind::Operator),
            ("4", TokenKind::Number),
            ("ORDER", TokenKind::Keyword),
            ("BY", TokenKind::Keyword),
            ("dbo", TokenKind::Identifier),
            (".", TokenKind::Punctuation),
            ("tbl", TokenKind::Identifier),
            (".", TokenKind::Punctuation),
            ("id", TokenKind::Identifier),
            (",", TokenKind::Punctuation),
            ("1", TokenKind::Number),
            (";", TokenKind::Punctuation),
        ],
    )
    .expect("SELECT syntax should parse");

    assert_eq!(output.diagnostics, []);
    let statement = select(&output);
    assert_eq!(statement.items.len(), 3);
    assert!(matches!(
        &statement.items[0].expression,
        Expression::Literal(literal) if literal.kind == LiteralKind::Null
    ));
    assert!(matches!(
        &statement.items[1].expression,
        Expression::Literal(literal) if literal.kind == LiteralKind::String
    ));
    let Expression::Name(name) = &statement.items[2].expression else {
        panic!("expected multipart name");
    };
    assert_eq!(name.parts.len(), 3);
    assert!(matches!(
        statement.from.as_slice(),
        [tsql_model::FromSource::Named { name, .. }] if name.parts.len() == 2
    ));
    assert!(statement.where_clause.is_some());
    assert_eq!(statement.order_by.len(), 2);
    assert_eq!(
        statement.span.end,
        "SELECT NULL, 'x', dbo.tbl.id FROM dbo.tbl WHERE id = 4 ORDER BY dbo.tbl.id, 1".len()
    );
    assert!(matches!(
        output.script.batches[0].statements.last(),
        Some(Statement::Empty { span }) if span.start == statement.span.end && span.end == span.start + 1
    ));
}

#[test]
fn parses_binary_literals_without_numeric_conversion() {
    let output = parse(
        "SELECT 0xCAFE",
        &[
            ("SELECT", TokenKind::Keyword),
            ("0xCAFE", TokenKind::BinaryLiteral),
        ],
    )
    .expect("binary literal syntax should parse");

    assert!(matches!(
        &select(&output).items[0].expression,
        Expression::Literal(literal)
            if literal.kind == LiteralKind::Binary && literal.text == "0xCAFE"
    ));
}

#[test]
fn preserves_exact_node_spans() {
    let output = parse(
        "SELECT (a + 1)",
        &[
            ("SELECT", TokenKind::Keyword),
            ("(", TokenKind::Punctuation),
            ("a", TokenKind::Identifier),
            ("+", TokenKind::Operator),
            ("1", TokenKind::Number),
            (")", TokenKind::Punctuation),
        ],
    )
    .expect("parenthesized expression should parse");
    let expression = &select(&output).items[0].expression;

    assert_eq!(
        expression.span(),
        Span::new(7, 14).expect("valid test span")
    );
}

#[test]
fn reports_expected_expression_after_operator() {
    let output = parse(
        "SELECT 1 +",
        &[
            ("SELECT", TokenKind::Keyword),
            ("1", TokenKind::Number),
            ("+", TokenKind::Operator),
        ],
    )
    .expect("missing operand should recover");

    assert_eq!(
        diagnostic_codes(&output.diagnostics),
        ["PARSER_EXPECTED_EXPRESSION"]
    );
    assert_eq!(
        output.diagnostics[0].span,
        Some(Span::empty("SELECT 1 +".len()))
    );
    assert_eq!(select(&output).items.len(), 1);
}

#[test]
fn reports_missing_close_parenthesis_and_keeps_inner_expression() {
    let output = parse(
        "SELECT (1;",
        &[
            ("SELECT", TokenKind::Keyword),
            ("(", TokenKind::Punctuation),
            ("1", TokenKind::Number),
            (";", TokenKind::Punctuation),
        ],
    )
    .expect("missing parenthesis should recover");

    assert_eq!(
        diagnostic_codes(&output.diagnostics),
        ["PARSER_EXPECTED_TOKEN"]
    );
    assert!(output.diagnostics[0].message.contains(')'));
    assert!(matches!(
        select(&output).items[0].expression,
        Expression::Literal(_)
    ));
}

#[test]
fn reports_missing_order_by_keyword() {
    let output = parse(
        "SELECT 1 ORDER id",
        &[
            ("SELECT", TokenKind::Keyword),
            ("1", TokenKind::Number),
            ("ORDER", TokenKind::Keyword),
            ("id", TokenKind::Identifier),
        ],
    )
    .expect("missing BY should recover");

    assert_eq!(
        diagnostic_codes(&output.diagnostics),
        ["PARSER_EXPECTED_TOKEN"]
    );
    assert_eq!(select(&output).order_by.len(), 1);
}

#[test]
fn reports_unconsumed_input_deterministically() {
    let tokens = [
        ("SELECT", TokenKind::Keyword),
        ("1", TokenKind::Number),
        ("2", TokenKind::Number),
    ];
    let first = parse("SELECT 1 2", &tokens).expect("trailing input should recover");
    let second = parse("SELECT 1 2", &tokens).expect("repeat should be deterministic");

    assert_eq!(first, second);
    assert_eq!(
        diagnostic_codes(&first.diagnostics),
        ["PARSER_RECOVERED_ERROR"]
    );
    assert_eq!(
        first.diagnostics[0].span,
        Some(Span::new(9, 10).expect("valid trailing span"))
    );
}

#[test]
fn unsupported_statement_returns_an_explicit_error() {
    let error = parse(
        "CREATE t",
        &[("CREATE", TokenKind::Keyword), ("t", TokenKind::Identifier)],
    )
    .expect_err("statement outside the milestone must not become an AST node");

    assert_eq!(error, EngineError::Unsupported("DDL object syntax"));
}

#[test]
fn select_modifier_is_represented_in_the_ast() {
    let output = parse(
        "SELECT DISTINCT 1",
        &[
            ("SELECT", TokenKind::Keyword),
            ("DISTINCT", TokenKind::Keyword),
            ("1", TokenKind::Number),
        ],
    )
    .expect("select modifier is supported");

    assert!(matches!(
        select(&output).modifier,
        Some(tsql_model::SelectModifier::Distinct)
    ));
}

#[test]
fn parses_every_supported_unary_and_binary_operator() {
    let binary = [
        ("OR", BinaryOperator::Or),
        ("AND", BinaryOperator::And),
        ("=", BinaryOperator::Equal),
        ("!=", BinaryOperator::NotEqual),
        ("<>", BinaryOperator::NotEqual),
        ("<", BinaryOperator::Less),
        ("<=", BinaryOperator::LessOrEqual),
        (">", BinaryOperator::Greater),
        (">=", BinaryOperator::GreaterOrEqual),
        ("+", BinaryOperator::Add),
        ("-", BinaryOperator::Subtract),
        ("*", BinaryOperator::Multiply),
        ("/", BinaryOperator::Divide),
        ("%", BinaryOperator::Modulo),
    ];
    for (text, expected) in binary {
        let kind = if matches!(text, "OR" | "AND") {
            TokenKind::Keyword
        } else {
            TokenKind::Operator
        };
        let output = parse(
            &format!("SELECT 1 {text} 2"),
            &[
                ("SELECT", TokenKind::Keyword),
                ("1", TokenKind::Number),
                (text, kind),
                ("2", TokenKind::Number),
            ],
        )
        .expect("operator should parse");
        assert!(matches!(
            &select(&output).items[0].expression,
            Expression::Binary { operator, .. } if *operator == expected
        ));
    }

    let unary = [
        ("+", UnaryOperator::Plus),
        ("-", UnaryOperator::Minus),
        ("~", UnaryOperator::BitwiseNot),
        ("NOT", UnaryOperator::Not),
    ];
    for (text, expected) in unary {
        let kind = if text == "NOT" {
            TokenKind::Keyword
        } else {
            TokenKind::Operator
        };
        let output = parse(
            &format!("SELECT {text} 1"),
            &[
                ("SELECT", TokenKind::Keyword),
                (text, kind),
                ("1", TokenKind::Number),
            ],
        )
        .expect("unary operator should parse");
        assert!(matches!(
            &select(&output).items[0].expression,
            Expression::Unary { operator, .. } if *operator == expected
        ));
    }
}

#[test]
fn select_modifiers_share_one_ast_contract() {
    for modifier in ["ALL", "DISTINCT"] {
        let output = parse(
            &format!("SELECT {modifier} 1"),
            &[
                ("SELECT", TokenKind::Keyword),
                (modifier, TokenKind::Keyword),
                ("1", TokenKind::Number),
            ],
        )
        .expect("modifier should be represented");
        assert_ne!(output.script.batches, []);
    }
}

#[test]
fn parser_recovers_missing_clauses_and_names_without_fabricating_nodes() {
    let cases = [
        ("SELECT", "PARSER_EXPECTED_EXPRESSION"),
        ("SELECT FROM", "PARSER_EXPECTED_TOKEN"),
        ("SELECT 1 WHERE", "PARSER_EXPECTED_EXPRESSION"),
        ("SELECT a.", "PARSER_EXPECTED_TOKEN"),
        ("SELECT , 1", "PARSER_RECOVERED_ERROR"),
    ];

    for (sql, expected_code) in cases {
        let tokens: &[(&str, TokenKind)] = match sql {
            "SELECT" => &[("SELECT", TokenKind::Keyword)],
            "SELECT FROM" => &[("SELECT", TokenKind::Keyword), ("FROM", TokenKind::Keyword)],
            "SELECT 1 WHERE" => &[
                ("SELECT", TokenKind::Keyword),
                ("1", TokenKind::Number),
                ("WHERE", TokenKind::Keyword),
            ],
            "SELECT a." => &[
                ("SELECT", TokenKind::Keyword),
                ("a", TokenKind::Identifier),
                (".", TokenKind::Punctuation),
            ],
            "SELECT , 1" => &[
                ("SELECT", TokenKind::Keyword),
                (",", TokenKind::Punctuation),
                ("1", TokenKind::Number),
            ],
            _ => unreachable!(),
        };
        let output = parse(sql, tokens).expect("recovery should return diagnostics");
        assert!(
            output
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == expected_code),
            "missing {expected_code} for {sql}: {:?}",
            output.diagnostics
        );
        let statement_count: usize = output
            .script
            .batches
            .iter()
            .map(|batch| batch.statements.len())
            .sum();
        assert!(statement_count <= 2);
    }
}

#[test]
fn wildcards_and_unknown_operators_follow_distinct_contracts() {
    let wildcard = parse(
        "SELECT *",
        &[("SELECT", TokenKind::Keyword), ("*", TokenKind::Operator)],
    )
    .expect("wildcard is supported");
    assert!(matches!(
        select(&wildcard).items[0].expression,
        Expression::Wildcard { .. }
    ));

    let output = parse(
        "SELECT 1 ? 2",
        &[
            ("SELECT", TokenKind::Keyword),
            ("1", TokenKind::Number),
            ("?", TokenKind::Operator),
            ("2", TokenKind::Number),
        ],
    )
    .expect("unknown operator should recover");
    assert!(output
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_RECOVERED_ERROR"));
}

#[test]
fn recovers_from_missing_operands_in_nested_expressions() {
    for (sql, tokens) in [
        (
            "SELECT ()",
            &[
                ("SELECT", TokenKind::Keyword),
                ("(", TokenKind::Punctuation),
                (")", TokenKind::Punctuation),
            ][..],
        ),
        (
            "SELECT 1 +",
            &[
                ("SELECT", TokenKind::Keyword),
                ("1", TokenKind::Number),
                ("+", TokenKind::Operator),
            ][..],
        ),
        (
            "SELECT +",
            &[("SELECT", TokenKind::Keyword), ("+", TokenKind::Operator)][..],
        ),
        (
            "SELECT 1 ORDER BY",
            &[
                ("SELECT", TokenKind::Keyword),
                ("1", TokenKind::Number),
                ("ORDER", TokenKind::Keyword),
                ("BY", TokenKind::Keyword),
            ][..],
        ),
    ] {
        let output = parse(sql, tokens).expect("missing operand should recover");
        assert!(!output.diagnostics.is_empty(), "no diagnostic for {sql}");
    }
}

#[test]
fn recovery_stops_at_each_clause_and_punctuation_boundary() {
    for separator in [",", ";", "FROM", "WHERE", "ORDER", ")"] {
        let sql = format!("SELECT bad bad {separator}");
        let separator_kind = match separator {
            "," | ";" | ")" => TokenKind::Punctuation,
            _ => TokenKind::Keyword,
        };
        let output = parse(
            &sql,
            &[
                ("SELECT", TokenKind::Keyword),
                ("bad", TokenKind::Unknown),
                ("bad", TokenKind::Unknown),
                (separator, separator_kind),
            ],
        )
        .expect("recovery boundary should not panic");
        assert!(matches!(
            output.script.batches[0].statements.as_slice(),
            statements if statements.iter().any(|statement| matches!(statement, Statement::Select(_)))
        ));
    }
}

#[test]
fn rejects_tokens_that_do_not_match_the_source() {
    let source = Source::new("invalid", "query.sql", "SELECT x");
    let tokens = vec![
        Token {
            kind: TokenKind::Keyword,
            span: Span::new(0, 6).expect("valid span"),
            text: "SEL".to_owned(),
            leading_trivia: Vec::new(),
        },
        Token {
            kind: TokenKind::Eof,
            span: Span::empty(source.text.len()),
            text: String::new(),
            leading_trivia: Vec::new(),
        },
    ];

    let error = HandwrittenParser
        .parse(
            &source,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            LexOutput {
                tokens,
                diagnostics: Vec::new(),
            },
        )
        .expect_err("mismatched token must fail closed");

    assert!(error.to_string().contains("does not match its source span"));
}

#[test]
fn rejects_lex_output_without_an_eof_token() {
    let source = Source::new("invalid", "query.sql", "SELECT 1");
    let error = HandwrittenParser
        .parse(
            &source,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            LexOutput {
                tokens: vec![Token {
                    kind: TokenKind::Keyword,
                    span: Span::new(0, 6).expect("valid span"),
                    text: "SELECT".to_owned(),
                    leading_trivia: Vec::new(),
                }],
                diagnostics: Vec::new(),
            },
        )
        .expect_err("a token stream without EOF must fail closed");

    assert_eq!(
        error,
        EngineError::InvalidInput("lex output must end with an EOF token".to_owned())
    );
}

#[test]
fn rejects_gaps_and_tampered_trivia_in_injected_token_streams() {
    for leading_trivia in [
        Vec::new(),
        vec![Trivia {
            kind: TriviaKind::Whitespace,
            span: Span::new(6, 7).expect("valid trivia span"),
            text: "X".to_owned(),
        }],
    ] {
        let source = Source::new("invalid", "query.sql", "SELECT 1");
        let error = HandwrittenParser
            .parse(
                &source,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
                LexOutput {
                    tokens: vec![
                        Token {
                            kind: TokenKind::Keyword,
                            span: Span::new(0, 6).expect("valid SELECT span"),
                            text: "SELECT".to_owned(),
                            leading_trivia: Vec::new(),
                        },
                        Token {
                            kind: TokenKind::Number,
                            span: Span::new(7, 8).expect("valid number span"),
                            text: "1".to_owned(),
                            leading_trivia,
                        },
                        Token {
                            kind: TokenKind::Eof,
                            span: Span::empty(source.text.len()),
                            text: String::new(),
                            leading_trivia: Vec::new(),
                        },
                    ],
                    diagnostics: Vec::new(),
                },
            )
            .expect_err("non-contiguous token or trivia must fail closed");

        assert!(matches!(error, EngineError::InvalidInput(_)));
    }
}

#[test]
fn accepts_an_empty_stream_and_rejects_empty_nonempty_source_tokens() {
    let empty = parse("", &[]).expect("empty source is a valid empty script");
    assert_eq!(empty.script.batches.len(), 0);
    assert_eq!(empty.script.span, Span::empty(0));

    let source = Source::new("invalid", "query.sql", "SELECT");
    let error = HandwrittenParser
        .parse(
            &source,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            LexOutput {
                tokens: Vec::new(),
                diagnostics: Vec::new(),
            },
        )
        .expect_err("nonempty source cannot have an empty token stream");
    assert_eq!(
        error,
        EngineError::InvalidInput("lex output has no EOF token".to_owned())
    );
}

#[test]
fn rejects_eof_before_the_final_token_and_invalid_spans() {
    let source = Source::new("invalid", "query.sql", "é");
    for tokens in [
        vec![
            Token {
                kind: TokenKind::Eof,
                span: Span::empty(source.text.len()),
                text: String::new(),
                leading_trivia: Vec::new(),
            },
            Token {
                kind: TokenKind::Identifier,
                span: Span::new(0, 2).expect("range"),
                text: "é".to_owned(),
                leading_trivia: Vec::new(),
            },
        ],
        vec![Token {
            kind: TokenKind::Eof,
            span: Span::empty(1),
            text: String::new(),
            leading_trivia: Vec::new(),
        }],
        vec![Token {
            kind: TokenKind::Eof,
            span: Span::new(0, 3).expect("syntactic range"),
            text: String::new(),
            leading_trivia: Vec::new(),
        }],
    ] {
        let error = HandwrittenParser
            .parse(
                &source,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
                LexOutput {
                    tokens,
                    diagnostics: Vec::new(),
                },
            )
            .expect_err("invalid token stream must fail");
        assert!(matches!(error, EngineError::InvalidInput(_)));
    }
}

#[test]
fn validates_token_kinds_even_when_source_slices_are_exact() {
    let empty_source = Source::new("invalid", "query.sql", "");
    let error = HandwrittenParser
        .parse(
            &empty_source,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            LexOutput {
                tokens: vec![
                    Token {
                        kind: TokenKind::Identifier,
                        span: Span::empty(0),
                        text: String::new(),
                        leading_trivia: Vec::new(),
                    },
                    Token {
                        kind: TokenKind::Eof,
                        span: Span::empty(0),
                        text: String::new(),
                        leading_trivia: Vec::new(),
                    },
                ],
                diagnostics: Vec::new(),
            },
        )
        .expect_err("empty non-EOF token must fail");
    assert!(error.to_string().contains("does not match its source span"));

    let nonempty_source = Source::new("invalid", "query.sql", "x");
    let error = HandwrittenParser
        .parse(
            &nonempty_source,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            LexOutput {
                tokens: vec![Token {
                    kind: TokenKind::Eof,
                    span: Span::new(0, 1).expect("range"),
                    text: "x".to_owned(),
                    leading_trivia: Vec::new(),
                }],
                diagnostics: Vec::new(),
            },
        )
        .expect_err("nonempty EOF token must fail");
    assert!(error.to_string().contains("does not match its source span"));
}

#[test]
fn parser_state_fallbacks_are_progress_safe() {
    let source = Source::new("state", "query.sql", "");
    let mut state = ParserState::new(
        &source,
        SqlServerVersion::SqlServer2025,
        Vec::new(),
        Vec::new(),
    );
    assert_eq!(state.current().kind, TokenKind::Eof);
    assert_eq!(state.previous_span(), Span::empty(0));
    assert_eq!(state.advance().kind, TokenKind::Eof);
    assert_eq!(state.position, 0);
}

#[test]
fn recovery_synchronization_guarantees_progress_at_a_boundary() {
    let source = Source::new("state", "query.sql", ";");
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let lexed = tsql_lexer::TsqlLexer
        .lex(&source, &dialect)
        .expect("semicolon should lex");
    let mut state = ParserState::new(
        &source,
        SqlServerVersion::SqlServer2025,
        lexed.tokens,
        Vec::new(),
    );

    state.synchronize_statement();

    assert_eq!(state.position, 1);
    assert_eq!(state.diagnostics[0].code, "PARSER_UNCONSUMED_INPUT");

    let empty = Source::new("state", "query.sql", "");
    let mut empty_state = ParserState::new(
        &empty,
        SqlServerVersion::SqlServer2025,
        Vec::new(),
        Vec::new(),
    );
    let recovered = empty_state
        .parse_statement()
        .expect("EOF statement recovery remains explicit");
    assert!(matches!(recovered, Statement::Error { .. }));
    assert_eq!(empty_state.position, 0);
}

#[test]
fn parses_multiple_batches_repeated_go_and_statement_boundaries() {
    let sql = "SELECT 1;\r\nGO 2\r\nselect 2\r\ngo\r\nSELECT 3;";
    let output = parse_text(sql);

    assert_eq!(output.diagnostics, []);
    assert_eq!(output.script.batches.len(), 3);
    assert_eq!(
        output.script.batches[0]
            .separator
            .as_ref()
            .and_then(|separator| separator.repeat_count),
        Some(2)
    );
    assert!(output.script.batches[1].separator.is_some());
    assert_eq!(
        output.script.batches[1]
            .separator
            .as_ref()
            .and_then(|separator| separator.repeat_count),
        None
    );
    assert_eq!(output.script.batches[2].separator, None);
    assert_eq!(
        output
            .script
            .batches
            .iter()
            .map(|batch| batch.statements.len())
            .collect::<Vec<_>>(),
        [2, 1, 2]
    );
    assert_eq!(
        output.script.span,
        Span::new(0, sql.len()).expect("script span")
    );
}

#[test]
fn go_is_only_a_boundary_on_its_own_line() {
    for sql in [
        "SELECT 'GO';",
        "SELECT [GO];",
        "SELECT GO;",
        "SELECT 1 /* GO */;",
        "SELECT 1 -- GO\n;",
    ] {
        let output = parse_text(sql);
        assert_eq!(output.script.batches.len(), 1, "{sql}");
        assert!(
            output.script.batches[0].separator.is_none(),
            "inline GO became a separator in {sql}"
        );
    }

    let identifier = parse_text("SELECT 1\nGO_identifier;");
    assert_eq!(identifier.script.batches.len(), 1);
    assert_eq!(identifier.diagnostics, []);
    assert!(matches!(
        select(&identifier).items[0].alias,
        Some(ref alias) if alias.name.text == "GO_identifier"
    ));
}

#[test]
fn handles_comments_and_trivia_without_reclassifying_go() {
    let sql = "/* leading GO */\nSELECT 'GO'; -- trailing GO\n\tgO 3 -- repeat\nSELECT 2;";
    let output = parse_text(sql);

    assert_eq!(output.script.batches.len(), 2);
    assert_eq!(
        output.script.batches[0]
            .separator
            .as_ref()
            .and_then(|separator| separator.repeat_count),
        Some(3)
    );
    assert_eq!(output.diagnostics, []);

    for newline in ["\n", "\r", "\r\n"] {
        let sql = format!("SELECT 1{newline}GO 2 /* repeat */{newline}SELECT 2");
        let output = parse_text(&sql);
        assert_eq!(output.script.batches.len(), 2, "newline {newline:?}");
        assert_eq!(output.diagnostics.len(), 0, "newline {newline:?}");
    }

    let nested = parse_text("SELECT 1\nGO /* outer /* inner */ done */\nSELECT 2");
    assert_eq!(nested.diagnostics, []);
}

#[test]
fn go_framing_has_independent_utf8_byte_spans() {
    let sql = "SELECT 'éGO';\r\nGO 4294967295 -- 注\r\nSELECT 2";
    let output = parse_text(sql);
    assert_eq!(output.diagnostics, []);
    assert_eq!(output.script.span, Span::new(0, 46).unwrap());
    assert_eq!(output.script.batches.len(), 2);
    let first = &output.script.batches[0];
    let separator = first.separator.as_ref().unwrap();
    assert_eq!(separator.repeat_count, Some(u32::MAX));
    assert_eq!(separator.span, Span::new(16, 29).unwrap());
    assert_eq!(first.span, Span::new(0, 29).unwrap());
    assert_eq!(output.script.batches[1].span, Span::new(29, 46).unwrap());
    assert!(matches!(first.statements[0], Statement::Select(_)));
    assert!(matches!(first.statements[1], Statement::Empty { .. }));
    assert!(matches!(
        output.script.batches[1].statements[0],
        Statement::Select(_)
    ));
}

#[test]
fn go_repeat_boundaries_recover_at_each_newline() {
    for newline in ["\r", "\n", "\r\n"] {
        for repeat in ["0", "-1", "+1", "1.5", "4294967296", "2 3"] {
            let sql = format!("GO {repeat}{newline}SELECT 2");
            let output = parse_text(&sql);
            assert_eq!(output.script.batches.len(), 2, "{sql:?}");
            assert_eq!(output.diagnostics.len(), 1, "{sql:?}");
            assert_eq!(output.diagnostics[0].code, "PARSER_INVALID_GO_REPEAT");
            assert_eq!(output.diagnostics[0].span, Span::new(2, 3 + repeat.len()));
            assert_eq!(
                output.script.batches[0]
                    .separator
                    .as_ref()
                    .unwrap()
                    .repeat_count,
                None
            );
            assert!(matches!(
                output.script.batches[1].statements.as_slice(),
                [Statement::Select(_)]
            ));
        }
    }

    for sql in ["GO", "GO 1", "GO 4294967295"] {
        let output = parse_text(sql);
        assert_eq!(output.diagnostics, [], "{sql}");
        assert_eq!(output.script.batches.len(), 1, "{sql}");
        assert!(output.script.batches[0].separator.is_some(), "{sql}");
    }
    let output = parse_text("GO -- comment");
    assert_eq!(output.diagnostics, []);
    assert_eq!(output.script.batches.len(), 2);
    assert_eq!(output.script.batches[1].statements, []);
}

#[test]
fn diagnoses_missing_and_invalid_go_repeat_counts() {
    let cases = [
        ("GO 0\nSELECT 1;", "PARSER_INVALID_GO_REPEAT"),
        ("GO -1\nSELECT 1;", "PARSER_INVALID_GO_REPEAT"),
        ("GO 1.5\nSELECT 1;", "PARSER_INVALID_GO_REPEAT"),
        (
            "GO 999999999999999999999999\nSELECT 1;",
            "PARSER_INVALID_GO_REPEAT",
        ),
        ("GO +\nSELECT 1;", "PARSER_INVALID_GO_REPEAT"),
        ("GO /* comment */ 2\nSELECT 1;", "PARSER_INVALID_GO_REPEAT"),
        (
            "GO 2 /* comment */ SELECT 1\nSELECT 2;",
            "PARSER_INVALID_GO_REPEAT",
        ),
        ("GO /* unterminated\nSELECT 1;", "PARSER_INVALID_GO_REPEAT"),
    ];

    for (sql, code) in cases {
        let output = parse_text(sql);
        assert_eq!(output.script.batches.len(), 2, "{sql}");
        assert_eq!(
            output.script.batches[0]
                .separator
                .as_ref()
                .and_then(|separator| separator.repeat_count),
            None,
            "{sql}"
        );
        assert!(
            output
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "{sql}: {:?}",
            output.diagnostics
        );
    }
}

#[test]
fn recovers_into_semicolon_and_go_delimited_statements() {
    let output = parse_text("SELECT , 1; SELECT 2\nGO\nSELECT (;\nSELECT 4;");
    let statement_kinds: Vec<_> = output
        .script
        .batches
        .iter()
        .flat_map(|batch| batch.statements.iter())
        .map(|statement| match statement {
            Statement::Select(_) => "select",
            Statement::Insert(_) => "insert",
            Statement::Update(_) => "update",
            Statement::Delete(_) => "delete",
            Statement::Merge(_) => "merge",
            Statement::Empty { .. } => "empty",
            Statement::Error { .. } => "error",
            Statement::Unknown { .. } => "unknown",
            _ => "procedural",
        })
        .collect();

    assert_eq!(
        statement_kinds,
        ["select", "error", "empty", "select", "select", "empty", "select", "empty"]
    );
    assert!(output
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_EXPECTED_EXPRESSION"));
    assert!(output
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_EXPECTED_TOKEN"));
}

#[test]
fn malformed_inputs_terminate_without_panics() {
    for sql in [
        "",
        "SELECT",
        "SELECT ;",
        "SELECT (",
        "SELECT 'unterminated",
        "/* unterminated",
        "GO 0",
        "SELECT 1\nGO\n",
        "\0",
        "SELECT 1;;;;",
    ] {
        let _ = parse_text(sql);
    }
}

fn diagnostic_codes(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect()
}
