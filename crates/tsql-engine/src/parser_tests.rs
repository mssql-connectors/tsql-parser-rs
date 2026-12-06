use tsql_api::{EngineError, LexOutput, ParseOutput, Parser};
use tsql_model::{
    BinaryOperator, Diagnostic, Dialect, Expression, LiteralKind, Source, Span, SqlServerVersion,
    Statement, Token, TokenKind, UnaryOperator,
};

use super::HandwrittenParser;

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
        lexed_tokens.push(Token {
            kind: *kind,
            span: Span::new(start, end).expect("test token span is valid"),
            text: (*text).to_owned(),
            leading_trivia: Vec::new(),
        });
        cursor = end;
    }
    if lexed_tokens
        .last()
        .map_or(true, |token| token.kind != TokenKind::Eof)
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
    let Some(Statement::Select(select)) = output.script.statements.first() else {
        panic!("expected one SELECT statement");
    };
    select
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
        "SELECT -(a + 1), NOT flag AND score >= 10 OR enabled = 1",
        &[
            ("SELECT", TokenKind::Keyword),
            ("-", TokenKind::Operator),
            ("(", TokenKind::Punctuation),
            ("a", TokenKind::Identifier),
            ("+", TokenKind::Operator),
            ("1", TokenKind::Number),
            (")", TokenKind::Punctuation),
            (",", TokenKind::Punctuation),
            ("NOT", TokenKind::Keyword),
            ("flag", TokenKind::Identifier),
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
        &select(&output).items[1].expression,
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
    assert_eq!(
        statement.from.as_ref().map(|name| name.parts.len()),
        Some(2)
    );
    assert!(statement.where_clause.is_some());
    assert_eq!(statement.order_by.len(), 2);
    assert_eq!(
        statement.span.end,
        "SELECT NULL, 'x', dbo.tbl.id FROM dbo.tbl WHERE id = 4 ORDER BY dbo.tbl.id, 1;".len()
    );
}

#[test]
fn parses_binary_literals_without_numeric_conversion() {
    let output = parse("SELECT 0xCAFE", &[
        ("SELECT", TokenKind::Keyword),
        ("0xCAFE", TokenKind::BinaryLiteral),
    ])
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
        ("alias", TokenKind::Identifier),
    ];
    let first = parse("SELECT 1 alias", &tokens).expect("trailing input should recover");
    let second = parse("SELECT 1 alias", &tokens).expect("repeat should be deterministic");

    assert_eq!(first, second);
    assert_eq!(
        diagnostic_codes(&first.diagnostics),
        ["PARSER_UNCONSUMED_INPUT"]
    );
    assert_eq!(
        first.diagnostics[0].span,
        Some(Span::new(9, 14).expect("valid alias span"))
    );
}

#[test]
fn unsupported_statement_returns_an_explicit_error() {
    let error = parse(
        "INSERT 1",
        &[("INSERT", TokenKind::Keyword), ("1", TokenKind::Number)],
    )
    .expect_err("statement outside the milestone must not become an AST node");

    assert_eq!(error, EngineError::Unsupported("statement syntax"));
}

#[test]
fn unsupported_select_modifier_returns_an_explicit_error() {
    let error = parse(
        "SELECT DISTINCT 1",
        &[
            ("SELECT", TokenKind::Keyword),
            ("DISTINCT", TokenKind::Keyword),
            ("1", TokenKind::Number),
        ],
    )
    .expect_err("select modifiers are not in this milestone");

    assert_eq!(error, EngineError::Unsupported("select modifiers"));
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

fn diagnostic_codes(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect()
}
