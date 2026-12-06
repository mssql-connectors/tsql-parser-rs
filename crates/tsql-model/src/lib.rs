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
    pub statements: Vec<Statement>,
    pub span: Span,
}

impl Script {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            statements: Vec::new(),
            span: Span::empty(0),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Statement {
    Empty { span: Span },
    Unknown { span: Span },
    Select(SelectStatement),
}

impl Statement {
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Empty { span } | Self::Unknown { span } => *span,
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
    use super::{Expression, Literal, LiteralKind, Span, Statement};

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
}
