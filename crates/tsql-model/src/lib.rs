use std::sync::Arc;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SourceId(Arc<str>);

impl SourceId {
    #[must_use]
    pub fn new(value: impl Into<Arc<str>>) -> Self {
        Self(value.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Source {
    pub id: SourceId,
    pub name: String,
    pub text: Arc<str>,
}

impl Source {
    #[must_use]
    pub fn new(
        id: impl Into<Arc<str>>,
        name: impl Into<String>,
        text: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            id: SourceId::new(id),
            name: name.into(),
            text: text.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Option<Self> {
        if start <= end {
            Some(Self { start, end })
        } else {
            None
        }
    }

    #[must_use]
    pub const fn empty(offset: usize) -> Self {
        Self {
            start: offset,
            end: offset,
        }
    }

    #[must_use]
    pub const fn len(self) -> usize {
        self.end - self.start
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TriviaKind {
    Whitespace,
    Newline,
    LineComment,
    BlockComment,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trivia {
    pub kind: TriviaKind,
    pub span: Span,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TokenKind {
    Eof,
    Identifier,
    Keyword,
    Number,
    BinaryLiteral,
    StringLiteral,
    Operator,
    Punctuation,
    Variable,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    pub text: String,
    pub leading_trivia: Vec<Trivia>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Information,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub message: String,
    pub span: Option<Span>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SqlServerVersion {
    SqlServer2022,
    SqlServer2025,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Dialect {
    pub name: String,
    pub sql_server_version: SqlServerVersion,
}

impl Dialect {
    #[must_use]
    pub fn sql_server(version: SqlServerVersion) -> Self {
        Self {
            name: format!("T-SQL {version:?}"),
            sql_server_version: version,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Script {
    pub batches: Vec<Batch>,
    pub span: Span,
}

impl Script {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            batches: Vec::new(),
            span: Span::empty(0),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Batch {
    pub statements: Vec<Statement>,
    pub separator: Option<GoSeparator>,
    pub span: Span,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoSeparator {
    pub repeat_count: Option<u32>,
    pub span: Span,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Statement {
    Empty {
        span: Span,
    },
    Error {
        code: String,
        message: String,
        span: Span,
    },
    Unknown {
        span: Span,
    },
    Select(SelectStatement),
}

impl Statement {
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Empty { span } | Self::Unknown { span } => *span,
            Self::Error { span, .. } => *span,
            Self::Select(select) => select.span,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiteralKind {
    Number,
    Binary,
    String,
    Null,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Literal {
    pub kind: LiteralKind,
    pub text: String,
    pub span: Span,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Identifier {
    pub text: String,
    pub span: Span,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Name {
    pub parts: Vec<Identifier>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnaryOperator {
    Plus,
    Minus,
    BitwiseNot,
    Not,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BinaryOperator {
    Or,
    And,
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Expression {
    Literal(Literal),
    Name(Name),
    Unary {
        operator: UnaryOperator,
        operand: Box<Self>,
        span: Span,
    },
    Binary {
        left: Box<Self>,
        operator: BinaryOperator,
        right: Box<Self>,
        span: Span,
    },
    Parenthesized {
        expression: Box<Self>,
        span: Span,
    },
}

impl Expression {
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Literal(literal) => literal.span,
            Self::Name(name) => name.span,
            Self::Unary { span, .. }
            | Self::Binary { span, .. }
            | Self::Parenthesized { span, .. } => *span,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectItem {
    pub expression: Expression,
    pub span: Span,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrderByItem {
    pub expression: Expression,
    pub span: Span,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectStatement {
    pub items: Vec<SelectItem>,
    pub from: Option<Name>,
    pub where_clause: Option<Expression>,
    pub order_by: Vec<OrderByItem>,
    pub span: Span,
}

#[cfg(test)]
mod tests {
    use super::{
        Batch, Dialect, Expression, Literal, LiteralKind, Name, Script, SelectItem,
        SelectStatement, Source, SourceId, Span, SqlServerVersion, Statement, UnaryOperator,
    };

    #[test]
    fn span_rejects_reversed_offsets() {
        assert!(Span::new(2, 1).is_none());
        assert_eq!(Span::new(1, 2), Some(Span { start: 1, end: 2 }));
    }

    #[test]
    fn statement_and_expression_report_their_owned_spans() {
        let span = Span::new(2, 7).expect("valid span");
        let expression = Expression::Literal(Literal {
            kind: LiteralKind::Number,
            text: "12345".to_owned(),
            span,
        });

        assert_eq!(expression.span(), span);
        assert_eq!(Statement::Unknown { span }.span(), span);
    }

    #[test]
    fn source_span_and_expression_contracts_preserve_boundaries() {
        let source_id = SourceId::new("fixture-1");
        let source = Source::new(source_id.as_str(), "fixture.sql", "SELECT 1");
        assert_eq!(source.id, source_id);
        assert_eq!(source_id.as_str(), "fixture-1");
        assert_eq!(source.name, "fixture.sql");
        assert_eq!(&*source.text, "SELECT 1");
        assert_eq!(Span::empty(3), Span::new(3, 3).expect("empty range"));
        assert_eq!(Span::new(3, 7).expect("range").len(), 4);
        assert!(!Span::new(3, 7).expect("range").is_empty());
        assert!(Span::empty(3).is_empty());

        let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2022);
        assert_eq!(dialect.name, "T-SQL SqlServer2022");
        assert_eq!(Script::empty().batches.len(), 0);
        let batch = Batch {
            statements: vec![Statement::Empty {
                span: Span::empty(2),
            }],
            separator: None,
            span: Span::empty(2),
        };
        assert_eq!(batch.statements.len(), 1);
        assert_eq!(batch.statements[0].span().end, 2);
    }

    #[test]
    fn all_expression_shapes_and_select_nodes_report_owned_spans() {
        let span = Span::new(2, 9).expect("range");
        let literal = Expression::Literal(Literal {
            kind: LiteralKind::Binary,
            text: "0xCAFE".to_owned(),
            span,
        });
        let name = Expression::Name(Name {
            parts: Vec::new(),
            span,
        });
        let unary = Expression::Unary {
            operator: UnaryOperator::Not,
            operand: Box::new(literal.clone()),
            span,
        };
        let binary = Expression::Binary {
            left: Box::new(literal),
            operator: super::BinaryOperator::And,
            right: Box::new(name),
            span,
        };
        let parenthesized = Expression::Parenthesized {
            expression: Box::new(binary.clone()),
            span,
        };

        for expression in [&unary, &binary, &parenthesized] {
            assert_eq!(expression.span(), span);
        }
        let select = SelectStatement {
            items: vec![SelectItem {
                expression: parenthesized,
                span,
            }],
            from: None,
            where_clause: None,
            order_by: Vec::new(),
            span,
        };
        assert_eq!(Statement::Select(select).span(), span);
        assert_eq!(
            Statement::Error {
                code: "PARSER_ERROR".to_owned(),
                message: "invalid statement".to_owned(),
                span,
            }
            .span(),
            span
        );
    }
}
