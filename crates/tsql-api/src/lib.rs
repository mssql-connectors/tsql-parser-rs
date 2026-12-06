use std::error::Error;
use std::fmt::{self, Display, Formatter};

use tsql_model::{
    Batch, Diagnostic, Dialect, Expression, GoSeparator, Identifier, Literal, Name, OrderByItem,
    Script, SelectItem, SelectStatement, Source, Statement, Token,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineError {
    Unsupported(&'static str),
    InvalidInput(String),
}

impl Display for EngineError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(component) => write!(formatter, "unsupported: {component}"),
            Self::InvalidInput(message) => write!(formatter, "invalid input: {message}"),
        }
    }
}

impl Error for EngineError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LexOutput {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseOutput {
    pub script: Script,
    pub diagnostics: Vec<Diagnostic>,
}

pub trait Lexer: Send + Sync {
    fn name(&self) -> &'static str;

    /// Lexes a source with the selected dialect.
    ///
    /// # Errors
    ///
    /// Returns an error when the source cannot be processed or the implementation
    /// is not available.
    fn lex(&self, source: &Source, dialect: &Dialect) -> Result<LexOutput, EngineError>;
}

pub trait Parser: Send + Sync {
    fn name(&self) -> &'static str;

    /// Parses lexed input for a source and dialect.
    ///
    /// # Errors
    ///
    /// Returns an error for infrastructure failure or unsupported parser behavior.
    fn parse(
        &self,
        source: &Source,
        dialect: &Dialect,
        lexed: LexOutput,
    ) -> Result<ParseOutput, EngineError>;
}

pub trait Generator: Send + Sync {
    fn name(&self) -> &'static str;

    /// Generates SQL for a syntax tree and dialect.
    ///
    /// # Errors
    ///
    /// Returns an error when the dialect or syntax is unsupported.
    fn generate(&self, script: &Script, dialect: &Dialect) -> Result<String, EngineError>;
}

pub trait AstVisitor {
    fn visit_script(&mut self, _script: &Script) {}

    fn visit_batch(&mut self, _batch: &Batch) {}

    fn visit_go_separator(&mut self, _separator: &GoSeparator) {}

    fn visit_statement(&mut self, _statement: &Statement) {}

    fn visit_empty_statement(&mut self, _statement: &Statement) {}

    fn visit_error_statement(&mut self, _statement: &Statement) {}

    fn visit_unknown_statement(&mut self, _statement: &Statement) {}

    fn visit_select_statement(&mut self, _statement: &SelectStatement) {}

    fn visit_select_item(&mut self, _item: &SelectItem) {}

    fn visit_order_by_item(&mut self, _item: &OrderByItem) {}

    fn visit_expression(&mut self, _expression: &Expression) {}

    fn visit_literal(&mut self, _literal: &Literal) {}

    fn visit_name(&mut self, _name: &Name) {}

    fn visit_identifier(&mut self, _identifier: &Identifier) {}
}

pub fn walk_script(visitor: &mut dyn AstVisitor, script: &Script) {
    visitor.visit_script(script);
    for batch in &script.batches {
        walk_batch(visitor, batch);
    }
}

fn walk_batch(visitor: &mut dyn AstVisitor, batch: &Batch) {
    visitor.visit_batch(batch);
    for statement in &batch.statements {
        visitor.visit_statement(statement);
        match statement {
            Statement::Empty { .. } => visitor.visit_empty_statement(statement),
            Statement::Error { .. } => visitor.visit_error_statement(statement),
            Statement::Unknown { .. } => visitor.visit_unknown_statement(statement),
            Statement::Select(select) => walk_select_statement(visitor, select),
        }
    }
    if let Some(separator) = &batch.separator {
        visitor.visit_go_separator(separator);
    }
}

fn walk_select_statement(visitor: &mut dyn AstVisitor, statement: &SelectStatement) {
    visitor.visit_select_statement(statement);
    for item in &statement.items {
        visitor.visit_select_item(item);
        walk_expression(visitor, &item.expression);
    }
    if let Some(from) = &statement.from {
        walk_name(visitor, from);
    }
    if let Some(predicate) = &statement.where_clause {
        walk_expression(visitor, predicate);
    }
    for item in &statement.order_by {
        visitor.visit_order_by_item(item);
        walk_expression(visitor, &item.expression);
    }
}

fn walk_name(visitor: &mut dyn AstVisitor, name: &Name) {
    visitor.visit_name(name);
    for part in &name.parts {
        visitor.visit_identifier(part);
    }
}

fn walk_expression(visitor: &mut dyn AstVisitor, expression: &Expression) {
    visitor.visit_expression(expression);
    match expression {
        Expression::Literal(literal) => visitor.visit_literal(literal),
        Expression::Name(name) => walk_name(visitor, name),
        Expression::Unary { operand, .. } => walk_expression(visitor, operand),
        Expression::Binary { left, right, .. } => {
            walk_expression(visitor, left);
            walk_expression(visitor, right);
        }
        Expression::Parenthesized { expression, .. } => {
            walk_expression(visitor, expression);
        }
    }
}

#[cfg(test)]
mod tests {
    use tsql_model::{
        Batch, BinaryOperator, Expression, GoSeparator, Identifier, Literal, LiteralKind, Name,
        OrderByItem, Script, SelectItem, SelectStatement, Span, Statement, UnaryOperator,
    };

    use super::{walk_script, AstVisitor, EngineError};

    #[derive(Default)]
    struct Counter {
        scripts: usize,
        batches: usize,
        separators: usize,
        statements: usize,
        empty_statements: usize,
        error_statements: usize,
        unknown_statements: usize,
        expressions: usize,
        names: usize,
        identifiers: usize,
        selects: usize,
        items: usize,
        order_by: usize,
        literals: usize,
    }

    impl AstVisitor for Counter {
        fn visit_script(&mut self, _script: &Script) {
            self.scripts += 1;
        }

        fn visit_batch(&mut self, _batch: &Batch) {
            self.batches += 1;
        }

        fn visit_go_separator(&mut self, _separator: &GoSeparator) {
            self.separators += 1;
        }

        fn visit_statement(&mut self, _statement: &tsql_model::Statement) {
            self.statements += 1;
        }

        fn visit_empty_statement(&mut self, _statement: &Statement) {
            self.empty_statements += 1;
        }

        fn visit_error_statement(&mut self, _statement: &Statement) {
            self.error_statements += 1;
        }

        fn visit_unknown_statement(&mut self, _statement: &Statement) {
            self.unknown_statements += 1;
        }

        fn visit_select_statement(&mut self, _statement: &SelectStatement) {
            self.selects += 1;
        }

        fn visit_select_item(&mut self, _item: &SelectItem) {
            self.items += 1;
        }

        fn visit_order_by_item(&mut self, _item: &OrderByItem) {
            self.order_by += 1;
        }

        fn visit_expression(&mut self, _expression: &Expression) {
            self.expressions += 1;
        }

        fn visit_name(&mut self, _name: &Name) {
            self.names += 1;
        }

        fn visit_identifier(&mut self, _identifier: &Identifier) {
            self.identifiers += 1;
        }

        fn visit_literal(&mut self, _literal: &Literal) {
            self.literals += 1;
        }
    }

    struct NoopVisitor;

    impl AstVisitor for NoopVisitor {}

    #[test]
    fn visitor_walks_the_root_before_children() {
        let mut counter = Counter::default();
        walk_script(&mut counter, &Script::empty());
        assert_eq!(counter.scripts, 1);
        assert_eq!(counter.batches, 0);
        assert_eq!(counter.separators, 0);
        assert_eq!(counter.statements, 0);
    }

    #[test]
    fn visitor_walks_expression_children_depth_first() {
        let span = Span::new(0, 1).expect("valid span");
        let expression = Expression::Binary {
            left: Box::new(Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "1".to_owned(),
                span,
            })),
            operator: BinaryOperator::Add,
            right: Box::new(Expression::Name(Name {
                parts: vec![Identifier {
                    text: "value".to_owned(),
                    span,
                }],
                span,
            })),
            span,
        };
        let script = Script {
            batches: vec![Batch {
                statements: vec![Statement::Select(SelectStatement {
                    items: vec![SelectItem { expression, span }],
                    from: None,
                    where_clause: None,
                    order_by: Vec::new(),
                    span,
                })],
                separator: None,
                span,
            }],
            span,
        };
        let mut counter = Counter::default();

        walk_script(&mut counter, &script);
        walk_script(&mut NoopVisitor, &script);

        assert_eq!(counter.statements, 1);
        assert_eq!(counter.expressions, 3);
        assert_eq!(counter.names, 1);
        assert_eq!(counter.identifiers, 1);
        assert_eq!(counter.selects, 1);
        assert_eq!(counter.items, 1);
        assert_eq!(counter.literals, 1);
    }

    #[test]
    fn visitor_dispatches_every_expression_and_select_surface() {
        let span = Span::empty(4);
        let literal = || {
            Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "1".to_owned(),
                span,
            })
        };
        let name = || Name {
            parts: vec![Identifier {
                text: "value".to_owned(),
                span,
            }],
            span,
        };
        let select = SelectStatement {
            items: vec![
                SelectItem {
                    expression: Expression::Unary {
                        operator: UnaryOperator::Minus,
                        operand: Box::new(Expression::Parenthesized {
                            expression: Box::new(literal()),
                            span,
                        }),
                        span,
                    },
                    span,
                },
                SelectItem {
                    expression: Expression::Name(name()),
                    span,
                },
            ],
            from: Some(name()),
            where_clause: Some(Expression::Binary {
                left: Box::new(literal()),
                operator: BinaryOperator::Equal,
                right: Box::new(Expression::Name(name())),
                span,
            }),
            order_by: vec![OrderByItem {
                expression: literal(),
                span,
            }],
            span,
        };
        let script = Script {
            batches: vec![Batch {
                statements: vec![
                    Statement::Unknown { span },
                    Statement::Empty { span },
                    Statement::Error {
                        code: "PARSER_ERROR".to_owned(),
                        message: "invalid statement".to_owned(),
                        span,
                    },
                    Statement::Select(select),
                ],
                separator: Some(GoSeparator {
                    repeat_count: Some(2),
                    span,
                }),
                span,
            }],
            span,
        };
        let mut counter = Counter::default();

        walk_script(&mut counter, &script);

        assert_eq!(counter.batches, 1);
        assert_eq!(counter.separators, 1);
        assert_eq!(counter.statements, 4);
        assert_eq!(counter.empty_statements, 1);
        assert_eq!(counter.error_statements, 1);
        assert_eq!(counter.unknown_statements, 1);
        assert_eq!(counter.selects, 1);
        assert_eq!(counter.items, 2);
        assert_eq!(counter.order_by, 1);
        assert_eq!(counter.names, 3);
        assert_eq!(counter.identifiers, 3);
        assert_eq!(counter.literals, 3);
        assert_eq!(counter.expressions, 8);
    }

    #[test]
    fn engine_errors_have_stable_messages() {
        assert_eq!(
            EngineError::Unsupported("generator").to_string(),
            "unsupported: generator"
        );
        assert_eq!(
            EngineError::InvalidInput("bad tokens".to_owned()).to_string(),
            "invalid input: bad tokens"
        );
    }
}
