use tsql_api::{EngineError, Generator};
use tsql_model::{
    Batch, BinaryOperator, Dialect, Expression, Literal, Name, Script, SelectStatement, Statement,
    UnaryOperator,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct HandwrittenGenerator;

impl Generator for HandwrittenGenerator {
    fn name(&self) -> &'static str {
        "handwritten-generator"
    }

    fn generate(&self, script: &Script, _dialect: &Dialect) -> Result<String, EngineError> {
        if script.batches.is_empty() {
            return Ok(String::new());
        }

        let mut output = String::new();
        for batch in &script.batches {
            let rendered = render_batch(batch)?;
            if !output.is_empty() && !rendered.is_empty() {
                output.push('\n');
            }
            output.push_str(&rendered);
        }
        Ok(output)
    }
}

fn render_batch(batch: &Batch) -> Result<String, EngineError> {
    let mut output = String::new();
    for (index, statement) in batch.statements.iter().enumerate() {
        let rendered = match statement {
            Statement::Select(select) => render_select(select)?,
            Statement::Empty { .. } => ";".to_owned(),
            Statement::Error { .. } => {
                return Err(EngineError::Unsupported("error statement"));
            }
            Statement::Unknown { .. } => {
                return Err(EngineError::Unsupported("unknown statement"));
            }
        };
        if index > 0 && matches!(statement, Statement::Select(_)) {
            output.push('\n');
        }
        output.push_str(&rendered);
    }

    if let Some(separator) = &batch.separator {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str("GO");
        if let Some(count) = separator.repeat_count {
            if count == 0 {
                return Err(EngineError::InvalidInput(
                    "GO repeat count must be positive".to_owned(),
                ));
            }
            output.push(' ');
            output.push_str(&count.to_string());
        }
    }
    Ok(output)
}

fn render_select(statement: &SelectStatement) -> Result<String, EngineError> {
    if statement.items.is_empty() {
        return Err(EngineError::InvalidInput(
            "SELECT requires at least one item".to_owned(),
        ));
    }

    let mut output = String::from("SELECT ");
    for (index, item) in statement.items.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        output.push_str(&render_expression(&item.expression, 0)?);
    }
    if let Some(from) = &statement.from {
        output.push_str(" FROM ");
        output.push_str(&render_name(from)?);
    }
    if let Some(predicate) = &statement.where_clause {
        output.push_str(" WHERE ");
        output.push_str(&render_expression(predicate, 0)?);
    }
    if !statement.order_by.is_empty() {
        output.push_str(" ORDER BY ");
        for (index, item) in statement.order_by.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_expression(&item.expression, 0)?);
        }
    }
    Ok(output)
}

fn render_expression(
    expression: &Expression,
    parent_precedence: u8,
) -> Result<String, EngineError> {
    let (precedence, output) = match expression {
        Expression::Literal(literal) => (100, render_literal(literal)),
        Expression::Name(name) => (100, render_name(name)?),
        Expression::Unary {
            operator, operand, ..
        } => {
            let rendered = render_expression(operand, 60)?;
            (60, format!("{} {rendered}", unary_text(*operator)))
        }
        Expression::Binary {
            left,
            operator,
            right,
            ..
        } => {
            let precedence = binary_precedence(*operator);
            let left_text = render_expression(left, precedence)?;
            let right_text = render_expression(right, precedence.saturating_add(1))?;
            (
                precedence,
                format!("{left_text} {} {right_text}", binary_text(*operator)),
            )
        }
        Expression::Parenthesized { expression, .. } => {
            (100, format!("({})", render_expression(expression, 0)?))
        }
    };

    if precedence < parent_precedence {
        Ok(format!("({output})"))
    } else {
        Ok(output)
    }
}

fn render_literal(literal: &Literal) -> String {
    literal.text.clone()
}

fn render_name(name: &Name) -> Result<String, EngineError> {
    if name.parts.is_empty() {
        return Err(EngineError::InvalidInput(
            "name requires at least one identifier".to_owned(),
        ));
    }
    Ok(name
        .parts
        .iter()
        .map(|part| part.text.as_str())
        .collect::<Vec<_>>()
        .join("."))
}

const fn unary_text(operator: UnaryOperator) -> &'static str {
    match operator {
        UnaryOperator::Plus => "+",
        UnaryOperator::Minus => "-",
        UnaryOperator::BitwiseNot => "~",
        UnaryOperator::Not => "NOT",
    }
}

const fn binary_precedence(operator: BinaryOperator) -> u8 {
    match operator {
        BinaryOperator::Or => 10,
        BinaryOperator::And => 20,
        BinaryOperator::Equal
        | BinaryOperator::NotEqual
        | BinaryOperator::Less
        | BinaryOperator::LessOrEqual
        | BinaryOperator::Greater
        | BinaryOperator::GreaterOrEqual => 30,
        BinaryOperator::Add | BinaryOperator::Subtract => 40,
        BinaryOperator::Multiply | BinaryOperator::Divide | BinaryOperator::Modulo => 50,
    }
}

const fn binary_text(operator: BinaryOperator) -> &'static str {
    match operator {
        BinaryOperator::Or => "OR",
        BinaryOperator::And => "AND",
        BinaryOperator::Equal => "=",
        BinaryOperator::NotEqual => "<>",
        BinaryOperator::Less => "<",
        BinaryOperator::LessOrEqual => "<=",
        BinaryOperator::Greater => ">",
        BinaryOperator::GreaterOrEqual => ">=",
        BinaryOperator::Add => "+",
        BinaryOperator::Subtract => "-",
        BinaryOperator::Multiply => "*",
        BinaryOperator::Divide => "/",
        BinaryOperator::Modulo => "%",
    }
}

#[cfg(test)]
mod tests {
    use tsql_api::Generator;
    use tsql_model::{Dialect, Script, Source, SqlServerVersion};

    use crate::HandwrittenParser;
    use tsql_api::{Lexer, Parser};

    use super::HandwrittenGenerator;
    use tsql_lexer::TsqlLexer;

    fn dialect() -> Dialect {
        Dialect::sql_server(SqlServerVersion::SqlServer2025)
    }

    fn parse(sql: &str) -> Script {
        let source = Source::new("generator-test", "query.sql", sql);
        let lexed = TsqlLexer.lex(&source, &dialect()).expect("lex");
        HandwrittenParser
            .parse(&source, &dialect(), lexed)
            .expect("parse")
            .script
    }

    #[test]
    fn generates_all_current_select_surfaces_deterministically() {
        let script =
            parse("SELECT -(a + 1), 'x', NULL FROM dbo.tbl WHERE enabled = 1 ORDER BY a, 1;");

        let generated = HandwrittenGenerator
            .generate(&script, &dialect())
            .expect("current AST must generate");
        assert_eq!(
            generated,
            "SELECT - (a + 1), 'x', NULL FROM dbo.tbl WHERE enabled = 1 ORDER BY a, 1;"
        );
        assert_eq!(
            HandwrittenGenerator
                .generate(&parse(&generated), &dialect())
                .expect("repeat generation"),
            generated
        );
    }

    #[test]
    fn preserves_expression_grouping_across_generation() {
        let script = parse("SELECT (1 + 2) * 3, a - (b - c), - -1");
        let generated = HandwrittenGenerator
            .generate(&script, &dialect())
            .expect("generate grouped expressions");
        assert_eq!(generated, "SELECT (1 + 2) * 3, a - (b - c), - - 1");
        assert_eq!(
            HandwrittenGenerator
                .generate(&parse(&generated), &dialect())
                .expect("regenerate grouped expressions"),
            generated
        );
    }

    #[test]
    fn generates_multiple_batches_semicolons_and_repeated_go() {
        let script = parse("SELECT 1;\nGO 3\nSELECT 2\nGO\n;");
        let generated = HandwrittenGenerator
            .generate(&script, &dialect())
            .expect("batch AST must generate");

        assert_eq!(generated, "SELECT 1;\nGO 3\nSELECT 2\nGO\n;");
        assert_eq!(
            HandwrittenGenerator
                .generate(&parse(&generated), &dialect())
                .expect("regenerate batches"),
            generated
        );
    }

    #[test]
    fn generation_covers_every_operator_and_clause_dispatch() {
        for expression in [
            "+1", "~1", "NOT 1", "1 OR 2", "1 AND 2", "1 <> 2", "1 < 2", "1 <= 2", "1 > 2",
            "1 >= 2", "1 / 2", "1 % 2",
        ] {
            let script = parse(&format!(
                "SELECT {expression} FROM dbo.tbl WHERE enabled = 1 ORDER BY 1"
            ));
            let generated = HandwrittenGenerator
                .generate(&script, &dialect())
                .expect("operator must generate");
            assert!(generated.starts_with("SELECT "));
        }
    }

    #[test]
    fn generation_handles_empty_batches_and_invalid_repeat_counts_explicitly() {
        let empty = Script {
            batches: vec![tsql_model::Batch {
                statements: Vec::new(),
                separator: Some(tsql_model::GoSeparator {
                    repeat_count: None,
                    span: tsql_model::Span::empty(0),
                }),
                span: tsql_model::Span::empty(0),
            }],
            span: tsql_model::Span::empty(0),
        };
        assert_eq!(
            HandwrittenGenerator
                .generate(&empty, &dialect())
                .expect("empty batch with GO is representable"),
            "GO"
        );

        let invalid = Script {
            batches: vec![tsql_model::Batch {
                statements: Vec::new(),
                separator: Some(tsql_model::GoSeparator {
                    repeat_count: Some(0),
                    span: tsql_model::Span::empty(0),
                }),
                span: tsql_model::Span::empty(0),
            }],
            span: tsql_model::Span::empty(0),
        };
        assert!(HandwrittenGenerator.generate(&invalid, &dialect()).is_err());
    }

    fn invalid_nested_selects(span: tsql_model::Span) -> Vec<tsql_model::SelectStatement> {
        let invalid_name = tsql_model::Name {
            parts: Vec::new(),
            span,
        };
        let invalid_expression = tsql_model::Expression::Name(invalid_name.clone());
        let base_item = || tsql_model::SelectItem {
            expression: tsql_model::Expression::Literal(tsql_model::Literal {
                kind: tsql_model::LiteralKind::Number,
                text: "1".to_owned(),
                span,
            }),
            span,
        };
        vec![
            tsql_model::SelectStatement {
                items: vec![base_item()],
                from: Some(invalid_name.clone()),
                where_clause: None,
                order_by: Vec::new(),
                span,
            },
            tsql_model::SelectStatement {
                items: vec![base_item()],
                from: None,
                where_clause: Some(invalid_expression.clone()),
                order_by: Vec::new(),
                span,
            },
            tsql_model::SelectStatement {
                items: vec![base_item()],
                from: None,
                where_clause: None,
                order_by: vec![tsql_model::OrderByItem {
                    expression: invalid_expression.clone(),
                    span,
                }],
                span,
            },
            tsql_model::SelectStatement {
                items: vec![tsql_model::SelectItem {
                    expression: tsql_model::Expression::Unary {
                        operator: tsql_model::UnaryOperator::Not,
                        operand: Box::new(invalid_expression),
                        span,
                    },
                    span,
                }],
                from: None,
                where_clause: None,
                order_by: Vec::new(),
                span,
            },
            tsql_model::SelectStatement {
                items: vec![tsql_model::SelectItem {
                    expression: tsql_model::Expression::Parenthesized {
                        expression: Box::new(tsql_model::Expression::Name(invalid_name)),
                        span,
                    },
                    span,
                }],
                from: None,
                where_clause: None,
                order_by: Vec::new(),
                span,
            },
        ]
    }

    #[test]
    fn generation_reports_invalid_nested_public_ast_shapes() {
        let span = tsql_model::Span::empty(0);
        for select in invalid_nested_selects(span) {
            let script = Script {
                batches: vec![tsql_model::Batch {
                    statements: vec![tsql_model::Statement::Select(select)],
                    separator: None,
                    span,
                }],
                span,
            };
            assert!(HandwrittenGenerator.generate(&script, &dialect()).is_err());
        }

        let separated = Script {
            batches: vec![
                tsql_model::Batch {
                    statements: Vec::new(),
                    separator: None,
                    span,
                },
                tsql_model::Batch {
                    statements: Vec::new(),
                    separator: Some(tsql_model::GoSeparator {
                        repeat_count: None,
                        span,
                    }),
                    span,
                },
                tsql_model::Batch {
                    statements: Vec::new(),
                    separator: None,
                    span,
                },
            ],
            span,
        };
        assert_eq!(
            HandwrittenGenerator
                .generate(&separated, &dialect())
                .expect("second batch renders GO"),
            "GO"
        );
    }

    #[test]
    fn rejects_unrepresentable_public_ast_shapes() {
        assert_eq!(
            HandwrittenGenerator
                .generate(&Script::empty(), &dialect())
                .expect("empty script is valid"),
            ""
        );
        let source = Source::new("generator-test", "query.sql", "");
        let empty_name = tsql_model::Name {
            parts: Vec::new(),
            span: tsql_model::Span::empty(0),
        };
        let script = Script {
            batches: vec![tsql_model::Batch {
                statements: vec![tsql_model::Statement::Select(tsql_model::SelectStatement {
                    items: vec![tsql_model::SelectItem {
                        expression: tsql_model::Expression::Name(empty_name),
                        span: tsql_model::Span::empty(0),
                    }],
                    from: None,
                    where_clause: None,
                    order_by: Vec::new(),
                    span: tsql_model::Span::empty(source.text.len()),
                })],
                separator: None,
                span: tsql_model::Span::empty(source.text.len()),
            }],
            span: tsql_model::Span::empty(source.text.len()),
        };

        assert!(HandwrittenGenerator
            .generate(
                &Script {
                    batches: vec![tsql_model::Batch {
                        statements: vec![tsql_model::Statement::Select(
                            tsql_model::SelectStatement {
                                items: Vec::new(),
                                from: None,
                                where_clause: None,
                                order_by: Vec::new(),
                                span: tsql_model::Span::empty(0),
                            },
                        )],
                        separator: None,
                        span: tsql_model::Span::empty(0),
                    }],
                    span: tsql_model::Span::empty(0),
                },
                &dialect(),
            )
            .is_err());
        assert!(HandwrittenGenerator.generate(&script, &dialect()).is_err());
        for statement in [
            tsql_model::Statement::Empty {
                span: tsql_model::Span::empty(0),
            },
            tsql_model::Statement::Error {
                code: "PARSER_ERROR".to_owned(),
                message: "invalid".to_owned(),
                span: tsql_model::Span::empty(0),
            },
            tsql_model::Statement::Unknown {
                span: tsql_model::Span::empty(0),
            },
        ] {
            let result = HandwrittenGenerator.generate(
                &Script {
                    batches: vec![tsql_model::Batch {
                        statements: vec![statement],
                        separator: None,
                        span: tsql_model::Span::empty(0),
                    }],
                    span: tsql_model::Span::empty(0),
                },
                &dialect(),
            );
            if matches!(result, Ok(ref output) if output == ";") {
                continue;
            }
            assert!(result.is_err());
        }
        assert!(HandwrittenGenerator
            .generate(
                &Script {
                    batches: vec![tsql_model::Batch {
                        statements: vec![
                            tsql_model::Statement::Unknown {
                                span: tsql_model::Span::empty(0),
                            },
                            tsql_model::Statement::Unknown {
                                span: tsql_model::Span::empty(0),
                            },
                        ],
                        separator: None,
                        span: tsql_model::Span::empty(0),
                    }],
                    span: tsql_model::Span::empty(0),
                },
                &dialect(),
            )
            .is_err());
    }
}
