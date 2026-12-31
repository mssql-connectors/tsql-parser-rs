//! Shared, dependency-free value model for T-SQL pipeline stages.
//!
//! The model uses source bytes as its coordinate system. [`Span`] is a
//! half-open byte range and consumers must ensure offsets are UTF-8 boundaries
//! before slicing [`Source::text`]. Parser spans cover the syntactic node they
//! own; they do not promise a byte-for-byte formatter round trip. Original
//! spelling and whitespace remain in lexer [`Token`] and [`Trivia`] values.
//!
//! AST ownership is `Script -> Batch -> Statement`. A batch owns its statements
//! and optional line-leading `GO` separator, while each public node owns a
//! source span. [`Statement::Error`] is recovery for malformed recognized
//! framing. [`Statement::Unknown`] is a compatibility marker and is not emitted
//! for unsupported syntax by the current parser; unsupported behavior is
//! reported through a stage error.
//!
//! The AST models the frozen `parser-specialized-v1` profile described in the
//! workspace README and support matrix. It is semantic and not a complete SQL
//! Server grammar declaration. SQL Server 2025-only features are selected by
//! [`Dialect::sql_server`]; callers should not infer global version support
//! from the existence of a model variant.

mod expression_impl;
pub mod stack;

use std::sync::Arc;

mod openjson;
pub use openjson::{OpenJsonColumn, OpenJsonSource};

/// Stable identity assigned to one logical source independently of its path or
/// display name.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SourceId(Arc<str>);

impl SourceId {
    /// Creates an interned-style, cheaply cloned source identity.
    #[must_use]
    pub fn new(value: impl Into<Arc<str>>) -> Self {
        Self(value.into())
    }

    /// Returns the underlying identity string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Immutable source text plus the stable identity and display name used by
/// diagnostics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Source {
    /// Stable identity used to correlate stage results.
    pub id: SourceId,
    /// Human-readable path or label; it is not parsed as a filesystem path.
    pub name: String,
    /// Exact UTF-8 source bytes as a shared string.
    pub text: Arc<str>,
}

impl Source {
    /// Creates a source without reading from the filesystem.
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

/// Half-open UTF-8 byte range with inclusive `start` and exclusive `end`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Span {
    /// First source byte owned by the range.
    pub start: usize,
    /// First source byte after the range.
    pub end: usize,
}

impl Span {
    /// Constructs a span, returning `None` when the offsets are reversed.
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Option<Self> {
        if start <= end {
            Some(Self { start, end })
        } else {
            None
        }
    }

    /// Constructs an empty span at `offset`.
    #[must_use]
    pub const fn empty(offset: usize) -> Self {
        Self {
            start: offset,
            end: offset,
        }
    }

    /// Returns the byte length of the span.
    #[must_use]
    pub const fn len(self) -> usize {
        self.end - self.start
    }

    /// Returns whether the span owns no source bytes.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// Lexical category of source trivia retained ahead of a token.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TriviaKind {
    Whitespace,
    Newline,
    LineComment,
    BlockComment,
}

/// A retained whitespace or comment slice preceding a token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trivia {
    pub kind: TriviaKind,
    pub span: Span,
    pub text: String,
}

/// Semantic classification assigned by a lexer to one token.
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

/// Exact lexical token, its byte span, and trivia immediately before it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    pub text: String,
    pub leading_trivia: Vec<Trivia>,
}

/// Severity attached to a lexical or parser diagnostic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Information,
}

/// Ordered machine-readable diagnostic for recoverable or invalid input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub message: String,
    pub span: Option<Span>,
}

/// SQL Server language-version capability selected for parser and generator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SqlServerVersion {
    SqlServer2022,
    SqlServer2025,
}

/// Dialect profile supplied to every parser pipeline stage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Dialect {
    pub name: String,
    pub sql_server_version: SqlServerVersion,
}

impl Dialect {
    /// Creates the canonical SQL Server dialect name for the selected version.
    #[must_use]
    pub fn sql_server(version: SqlServerVersion) -> Self {
        Self {
            name: format!("T-SQL {version:?}"),
            sql_server_version: version,
        }
    }
}

/// Root AST node for zero or more T-SQL batches.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Script {
    pub batches: Vec<Batch>,
    pub span: Span,
}

impl Script {
    /// Creates an empty script whose span is the empty range at offset zero.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            batches: Vec::new(),
            span: Span::empty(0),
        }
    }
}

/// Statements terminated by an optional `GO` batch separator.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Batch {
    pub statements: Vec<Statement>,
    pub separator: Option<GoSeparator>,
    pub span: Span,
}

/// Positive repeat count and source range for a line-leading `GO` separator.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoSeparator {
    pub repeat_count: Option<u32>,
    pub span: Span,
}

/// Supported statement family, explicit framing boundary, or recovery marker.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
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
    Insert(InsertStatement),
    Update(UpdateStatement),
    Delete(DeleteStatement),
    Merge(MergeStatement),
    Declare(DeclareStatement),
    Set(SetStatement),
    Print(PrintStatement),
    Return(ReturnStatement),
    Block(BlockStatement),
    If(IfStatement),
    While(WhileStatement),
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    TryCatch(TryCatchStatement),
    Throw(ThrowStatement),
    Raiserror(RaiserrorStatement),
    Transaction(TransactionStatement),
    BeginConversationTimer(BeginConversationTimerStatement),
    WaitFor(WaitForStatement),
    Goto(GotoStatement),
    Label(LabelStatement),
    Execute(ExecuteStatement),
    Cursor(CursorStatement),
    Ddl(DdlStatement),
    Permission(PermissionStatement),
    Specialized(SpecializedStatement),
}

impl Statement {
    /// Returns the full source span owned by this statement variant.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::Empty { span }
            | Self::Error { span, .. }
            | Self::Unknown { span }
            | Self::Break { span }
            | Self::Continue { span } => *span,
            Self::Select(select) => select.span,
            Self::Insert(insert) => insert.span,
            Self::Update(update) => update.span,
            Self::Delete(delete) => delete.span,
            Self::Merge(merge) => merge.span,
            Self::Declare(statement) => statement.span,
            Self::Set(statement) => statement.span,
            Self::Print(statement) => statement.span,
            Self::Return(statement) => statement.span,
            Self::Block(statement) => statement.span,
            Self::If(statement) => statement.span,
            Self::While(statement) => statement.span,
            Self::TryCatch(statement) => statement.span,
            Self::Throw(statement) => statement.span,
            Self::Raiserror(statement) => statement.span,
            Self::Transaction(statement) => statement.span,
            Self::BeginConversationTimer(statement) => statement.span,
            Self::WaitFor(statement) => statement.span,
            Self::Goto(statement) => statement.span,
            Self::Label(statement) => statement.span,
            Self::Execute(statement) => statement.span,
            Self::Cursor(statement) => statement.span(),
            Self::Ddl(statement) => statement.span,
            Self::Permission(statement) => statement.span,
            Self::Specialized(statement) => statement.span,
        }
    }
}

/// Category of a scalar literal represented by exact source text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiteralKind {
    Number,
    Binary,
    String,
    Null,
    Default,
}

/// Scalar literal with preserved spelling.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Literal {
    pub kind: LiteralKind,
    pub text: String,
    pub span: Span,
}

/// One identifier token, including its original delimiters and spelling.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Identifier {
    pub text: String,
    pub span: Span,
}

/// Multipart dotted name in source order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Name {
    pub parts: Vec<Identifier>,
    pub span: Span,
}

/// Unary expression operator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnaryOperator {
    Plus,
    Minus,
    BitwiseNot,
    Not,
}

/// Binary expression operator in the supported expression grammar.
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
    BitwiseAnd,
    BitwiseOr,
    BitwiseXor,
    NotLess,
    NotGreater,
}

/// Explicit or implicit output alias.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Alias {
    pub name: Identifier,
    pub explicit: bool,
    pub span: Span,
}

/// Function invocation and optional window specification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FunctionCall {
    pub name: Name,
    pub arguments: Vec<Expression>,
    pub all: bool,
    pub distinct: bool,
    pub over: Option<Box<WindowSpecification>>,
    pub specialized_tokens: Box<Vec<SpecializedToken>>,
    pub span: Span,
}

/// Explicit null behavior in a JSON constructor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JsonNullClause {
    NullOnNull,
    AbsentOnNull,
}

/// Values of a JSON array or expression-valued key/value pairs of an object.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JsonConstructorValues {
    Array(Vec<Expression>),
    Object(Vec<(Expression, Expression)>),
}

/// Typed JSON constructor. An omitted null clause retains its function default.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JsonConstructor {
    pub values: JsonConstructorValues,
    pub null_clause: Option<JsonNullClause>,
    pub returning_json: bool,
    pub span: Span,
}

/// One `WHEN` branch in a searched or simple `CASE`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaseWhen {
    pub condition: Expression,
    pub result: Expression,
    pub span: Span,
}

/// `CAST` or `CONVERT` expression, retaining style and `TRY` semantics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CastExpression {
    pub expression: Box<Expression>,
    pub data_type: Box<DataType>,
    pub try_cast: bool,
    pub style: Option<Box<Expression>>,
    pub convert: bool,
    pub span: Span,
}

/// SQL data type name, arguments, and supported modifiers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DataType {
    pub name: Name,
    pub arguments: Vec<Expression>,
    pub modifiers: Box<Vec<Name>>,
    pub span: Span,
}

/// Full-text predicate family.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FullTextPredicateKind {
    Contains,
    FreeText,
}

/// Full-text indexed column target selected by a full-text predicate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FullTextTarget {
    Column(Name),
    Columns(Vec<Name>),
    Wildcard(Option<Name>),
    Property {
        column: Name,
        property: Box<Expression>,
    },
}

/// Typed `CONTAINS` or `FREETEXT` search predicate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FullTextPredicate {
    pub kind: FullTextPredicateKind,
    pub target: FullTextTarget,
    pub search: Box<Expression>,
    pub language: Option<Box<Expression>>,
    pub span: Span,
}

/// Analytic window partitioning, ordering, and optional frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WindowSpecification {
    pub partition_by: Vec<Expression>,
    pub order_by: Vec<OrderByItem>,
    pub rows: Option<WindowFrame>,
    pub span: Span,
}

/// Unit selected for a window frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowFrameUnit {
    Rows,
    Range,
    Groups,
}

/// Direction used by bounded and unbounded frame endpoints.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowFrameDirection {
    Preceding,
    Following,
}

/// Lower or upper boundary of a window frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WindowFrameBound {
    Unbounded {
        direction: WindowFrameDirection,
        span: Span,
    },
    CurrentRow {
        span: Span,
    },
    Offset {
        expression: Box<Expression>,
        direction: WindowFrameDirection,
        span: Span,
    },
}

impl WindowFrameBound {
    /// Returns the source span for this boundary form.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Unbounded { span, .. }
            | Self::CurrentRow { span }
            | Self::Offset { span, .. } => *span,
        }
    }
}

/// Complete window-frame clause.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WindowFrame {
    pub unit: WindowFrameUnit,
    pub start: WindowFrameBound,
    pub end: Option<WindowFrameBound>,
    pub span: Span,
}

/// Supported scalar, predicate, query, and specialized expression form.
///
/// `Clone`, `PartialEq` and `Drop` are implemented by hand so that expression
/// trees of any depth the parser accepts can be copied, compared and dropped on
/// a default thread stack; see [`stack`].
#[derive(Debug)]
pub enum Expression {
    Literal(Literal),
    Name(Name),
    Variable {
        text: String,
        span: Span,
    },
    Wildcard {
        qualifier: Option<Name>,
        span: Span,
    },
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
    Function(FunctionCall),
    JsonConstructor(JsonConstructor),
    FullTextPredicate(FullTextPredicate),
    Case {
        operand: Option<Box<Self>>,
        branches: Vec<CaseWhen>,
        else_result: Option<Box<Self>>,
        span: Span,
    },
    Cast(CastExpression),
    Is {
        expression: Box<Self>,
        not: bool,
        value: Box<Self>,
        span: Span,
    },
    IsDistinctFrom {
        left: Box<Self>,
        not: bool,
        right: Box<Self>,
        span: Span,
    },
    In {
        expression: Box<Self>,
        not: bool,
        values: InValues,
        span: Span,
    },
    Between {
        expression: Box<Self>,
        not: bool,
        lower: Box<Self>,
        upper: Box<Self>,
        span: Span,
    },
    Like {
        expression: Box<Self>,
        not: bool,
        pattern: Box<Self>,
        escape: Option<Box<Self>>,
        span: Span,
    },
    Exists {
        query: Box<SelectStatement>,
        not: bool,
        span: Span,
    },
    Collate {
        expression: Box<Self>,
        collation: Name,
        span: Span,
    },
    AtTimeZone {
        expression: Box<Self>,
        time_zone: Box<Self>,
        span: Span,
    },
    Subquery {
        query: Box<SelectStatement>,
        span: Span,
    },
    Match {
        tokens: Box<Vec<SpecializedToken>>,
        span: Span,
    },
}

/// Ordered expression list or query used by an `IN` predicate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InValues {
    Expressions(Vec<Expression>),
    Subquery(Box<SelectStatement>),
}

impl Expression {
    /// Returns the source span owned by this expression variant.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Literal(literal) => literal.span,
            Self::Name(name) => name.span,
            Self::Variable { span, .. }
            | Self::Wildcard { span, .. }
            | Self::Unary { span, .. }
            | Self::Binary { span, .. }
            | Self::Parenthesized { span, .. }
            | Self::Case { span, .. }
            | Self::Is { span, .. }
            | Self::IsDistinctFrom { span, .. }
            | Self::In { span, .. }
            | Self::Between { span, .. }
            | Self::Like { span, .. }
            | Self::Exists { span, .. }
            | Self::Collate { span, .. }
            | Self::AtTimeZone { span, .. }
            | Self::Subquery { span, .. }
            | Self::Match { span, .. } => *span,
            Self::Function(function) => function.span,
            Self::JsonConstructor(constructor) => constructor.span,
            Self::FullTextPredicate(predicate) => predicate.span,
            Self::Cast(cast) => cast.span,
        }
    }
}

/// Projection item with optional assignment and alias.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectItem {
    pub assignment: Option<Identifier>,
    pub expression: Expression,
    pub alias: Option<Alias>,
    pub span: Span,
}

/// `DECLARE` statement containing one or more declarations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeclareStatement {
    pub declarations: Vec<Declaration>,
    pub span: Span,
}

/// Variable or cursor declaration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Declaration {
    Variable {
        name: Identifier,
        data_type: Option<DataType>,
        value: Option<Box<Expression>>,
        cursor: bool,
        span: Span,
    },
    Cursor {
        name: Identifier,
        cursor_type: Option<CursorType>,
        options: Vec<CursorOption>,
        query: Option<Box<SelectStatement>>,
        span: Span,
    },
}

impl Declaration {
    /// Returns the source span of the declaration variant.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Variable { span, .. } | Self::Cursor { span, .. } => *span,
        }
    }
}

/// Variable assignment statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SetStatement {
    pub target: Identifier,
    pub operator: AssignmentOperator,
    pub value: Expression,
    pub span: Span,
}

/// `PRINT` statement with its evaluated expression.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintStatement {
    pub value: Expression,
    pub span: Span,
}

/// `RETURN` statement with an optional scalar status expression.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReturnStatement {
    pub value: Option<Expression>,
    pub span: Span,
}

/// `BEGIN`/`END` statement container preserving nested statement order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockStatement {
    pub statements: Vec<Statement>,
    pub span: Span,
}

/// Conditional statement with required then and optional else branch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IfStatement {
    pub condition: Expression,
    pub then_branch: Box<Statement>,
    pub else_branch: Option<Box<Statement>>,
    pub span: Span,
}

/// Repeated statement with a controlling expression.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WhileStatement {
    pub condition: Expression,
    pub body: Box<Statement>,
    pub span: Span,
}

/// Paired `TRY` and `CATCH` blocks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TryCatchStatement {
    pub try_block: BlockStatement,
    pub catch_block: BlockStatement,
    pub span: Span,
}

/// T-SQL `THROW` statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThrowStatement {
    pub error_number: Option<Expression>,
    pub message: Option<Expression>,
    pub state: Option<Expression>,
    pub span: Span,
}

/// T-SQL `RAISERROR` statement and optional message arguments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RaiserrorStatement {
    pub message: Expression,
    pub severity: Expression,
    pub state: Expression,
    pub arguments: Vec<Expression>,
    pub options: Vec<Identifier>,
    pub span: Span,
}

/// Supported transaction operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransactionAction {
    Begin,
    Commit,
    Rollback,
    Save,
}

/// Transaction statement with optional transaction name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionStatement {
    pub action: TransactionAction,
    pub name: Option<Identifier>,
    pub distributed: bool,
    pub mark: Option<TransactionMark>,
    /// `COMMIT ... WITH (DELAYED_DURABILITY = ON | OFF)`.
    pub delayed_durability: Option<DelayedDurability>,
    pub span: Span,
}

/// `DELAYED_DURABILITY` setting on `COMMIT`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DelayedDurability {
    Off,
    On,
}

/// A transaction log mark and its optional string-literal or variable description.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionMark {
    pub description: Option<Expression>,
    pub span: Span,
}

/// Service Broker timer with explicit conversation handle and timeout operands.
///
/// Both operands are scalar expressions, as in `ScriptDom`; types, ranges, and
/// context restrictions (such as column references) are not validated.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BeginConversationTimerStatement {
    pub handle: Expression,
    pub timeout: Expression,
    pub span: Span,
}

/// Delay or clock-time mode selected by `WAITFOR`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitForKind {
    Delay,
    Time,
}

/// `WAITFOR DELAY` or `WAITFOR TIME` statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WaitForStatement {
    pub kind: WaitForKind,
    pub value: Expression,
    pub span: Span,
}

/// Branch to a named label.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GotoStatement {
    pub label: Identifier,
    pub span: Span,
}

/// Label declaration used as a `GOTO` target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LabelStatement {
    pub label: Identifier,
    pub span: Span,
}

/// Standalone procedure or dynamic execution statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecuteStatement {
    pub source: ExecuteSource,
    pub return_status: Option<Identifier>,
    pub span: Span,
}

/// DDL operation attached to an object definition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DdlAction {
    Create,
    Alter,
    Drop,
}

/// Supported `CREATE`, `ALTER`, or `DROP` statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DdlStatement {
    pub action: DdlAction,
    pub object: DdlObject,
    pub additional_names: Vec<Name>,
    pub if_exists: bool,
    pub span: Span,
}

/// Typed DDL object definition.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum DdlObject {
    Schema(SchemaDefinition),
    Table(TableDefinition),
    Index(IndexDefinition),
    View(ViewDefinition),
    Synonym(SynonymDefinition),
    Sequence(SequenceDefinition),
    Program(ProgramDefinition),
    Trigger(TriggerDefinition),
    Type(TypeDefinition),
    Principal(PrincipalDefinition),
}

impl DdlObject {
    /// Returns the object definition's source span.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Schema(value) => value.span,
            Self::Table(value) => value.span,
            Self::Index(value) => value.span,
            Self::View(value) => value.span,
            Self::Synonym(value) => value.span,
            Self::Sequence(value) => value.span,
            Self::Program(value) => value.span,
            Self::Trigger(value) => value.span,
            Self::Type(value) => value.span,
            Self::Principal(value) => value.span,
        }
    }
}

/// Schema definition, authorization, or transfer specification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaDefinition {
    pub name: Name,
    pub authorization: Option<Name>,
    pub transfer: Option<SchemaTransfer>,
    pub span: Span,
}

/// `ALTER SCHEMA ... TRANSFER` target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaTransfer {
    pub class: Option<Identifier>,
    pub target: Name,
    pub span: Span,
}

/// Table definition and subsequent `ALTER TABLE` operations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableDefinition {
    pub name: Name,
    pub elements: Vec<TableElement>,
    pub operations: Vec<TableOperation>,
    pub options: Vec<DdlOption>,
    pub span: Span,
}

/// Column, constraint, or temporal period within a table definition.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum TableElement {
    Column(ColumnDefinition),
    Constraint(TableConstraint),
    Period(PeriodDefinition),
}

impl TableElement {
    /// Returns the contained table element's source span.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Column(value) => value.span,
            Self::Constraint(value) => value.span,
            Self::Period(value) => value.span,
        }
    }
}

/// Table column, computed expression, data type, and attached constraints.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ColumnDefinition {
    pub name: Identifier,
    pub data_type: Option<DataType>,
    pub computed: Option<Box<Expression>>,
    pub nullability: Option<Nullability>,
    pub identity: Option<IdentityDefinition>,
    pub collation: Option<Name>,
    pub constraints: Vec<TableConstraint>,
    pub options: Vec<DdlOption>,
    pub span: Span,
}

/// Explicit column nullability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Nullability {
    Null,
    NotNull,
}

/// Optional identity seed and increment expressions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdentityDefinition {
    pub seed: Option<Expression>,
    pub increment: Option<Expression>,
    pub span: Span,
}

/// Temporal period and its start/end columns.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeriodDefinition {
    pub name: Identifier,
    pub start: Identifier,
    pub end: Identifier,
    pub span: Span,
}

/// Supported `ALTER TABLE` operation.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum TableOperation {
    Add(Vec<TableElement>),
    AlterColumn(ColumnDefinition),
    DropColumn {
        columns: Vec<Name>,
        span: Span,
    },
    DropConstraint {
        constraints: Vec<Name>,
        span: Span,
    },
    AddConstraint(TableConstraint),
    WithCheck {
        constraint: Option<Name>,
        check: bool,
        span: Span,
    },
}

impl TableOperation {
    /// Returns the operation's best source span.
    ///
    /// An empty `Add` operation has no owned source and reports an empty span
    /// at offset zero; parsers normally do not construct that shape.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::Add(elements) => elements
                .first()
                .map_or_else(|| Span::empty(0), TableElement::span),
            Self::AlterColumn(value) => value.span,
            Self::DropColumn { span, .. }
            | Self::DropConstraint { span, .. }
            | Self::WithCheck { span, .. } => *span,
            Self::AddConstraint(value) => value.span,
        }
    }
}

/// Named or inline table constraint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableConstraint {
    pub name: Option<Identifier>,
    pub kind: TableConstraintKind,
    pub span: Span,
}

/// Supported primary, unique, foreign, check, default, and graph constraints.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TableConstraintKind {
    PrimaryKey {
        clustered: Option<bool>,
        columns: Vec<IndexColumn>,
        options: Vec<DdlOption>,
    },
    Unique {
        clustered: Option<bool>,
        columns: Vec<IndexColumn>,
        options: Vec<DdlOption>,
    },
    ForeignKey {
        columns: Vec<Identifier>,
        referenced_table: Name,
        referenced_columns: Vec<Identifier>,
        options: Vec<DdlOption>,
    },
    Check {
        expression: Expression,
        not_for_replication: bool,
    },
    Default {
        expression: Expression,
        column: Option<Identifier>,
    },
    Connection {
        from: Name,
        to: Name,
    },
}

/// Index definition or maintenance operation.
///
/// For an `ALTER INDEX` operation, `options` start with the optional
/// `PARTITION = ...` clause (see [`IndexPartitionScope`]); the rest follow
/// [`IndexOptionKind`]: each
/// option has its name as the first word, an optional `MINUTE`/`MINUTES` unit
/// as the second word, and an `ON`/`OFF`/level name or decimal number in
/// `value`. `nested` holds `SUPPRESS_MESSAGES`, `WAIT_AT_LOW_PRIORITY`
/// (itself holding `MAX_DURATION` and `ABORT_AFTER_WAIT`), or the
/// `ON PARTITIONS` ranges: one option per range whose `value` is the first
/// bound and whose single nested option, if any, carries the `TO` bound.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IndexDefinition {
    pub name: Identifier,
    pub table: Option<Name>,
    pub unique: bool,
    pub clustered: Option<bool>,
    pub columns: Vec<IndexColumn>,
    pub include: Vec<Identifier>,
    pub predicate: Option<Expression>,
    pub options: Vec<DdlOption>,
    pub drop_columns: Vec<Identifier>,
    pub operation: Option<IndexOperation>,
    pub span: Span,
}

/// Supported index maintenance action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IndexOperation {
    Rebuild,
    Reorganize,
    Disable,
    Resume,
    Pause,
    Abort,
    /// Set index options without rebuilding the index.
    Set,
}

impl IndexOperation {
    /// Returns whether the operation takes a `PARTITION = ...` clause.
    #[must_use]
    pub fn takes_partition(self) -> bool {
        matches!(self, Self::Rebuild | Self::Reorganize | Self::Resume)
    }

    /// Returns whether the operation takes a `WITH (...)` or `SET (...)` option list.
    #[must_use]
    pub fn takes_options(self) -> bool {
        !matches!(self, Self::Disable | Self::Pause | Self::Abort)
    }
}

/// Indexed expression or column with optional sort direction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IndexColumn {
    pub expression: Expression,
    pub direction: Option<SortDirection>,
    pub span: Span,
}

/// View definition and optional query body.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ViewDefinition {
    pub name: Name,
    pub columns: Vec<Identifier>,
    pub options: Vec<DdlOption>,
    pub query: Option<Box<SelectStatement>>,
    pub span: Span,
}

/// Synonym definition and optional target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SynonymDefinition {
    pub name: Name,
    pub target: Option<Name>,
    pub span: Span,
}

/// Sequence definition and option list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SequenceDefinition {
    pub name: Name,
    pub data_type: Option<DataType>,
    pub options: Vec<DdlOption>,
    pub span: Span,
}

/// Supported stored-program kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProgramKind {
    Procedure,
    Function,
}

/// Procedure or function parameters, return contract, body, and options.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgramDefinition {
    pub kind: ProgramKind,
    pub name: Name,
    pub parameters: Vec<ProcedureParameter>,
    pub returns: Option<ProgramReturn>,
    pub options: Vec<DdlOption>,
    pub body: Vec<Statement>,
    pub span: Span,
}

/// Stored procedure/function parameter declaration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcedureParameter {
    pub name: Identifier,
    pub data_type: DataType,
    pub default: Option<Expression>,
    pub output: bool,
    pub readonly: bool,
    pub span: Span,
}

/// Scalar or table-valued program return contract.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProgramReturn {
    Scalar(DataType),
    Table(Vec<TableElement>),
}

impl ProgramReturn {
    /// Returns the first owned source span, if one is available.
    #[must_use]
    pub fn span(&self) -> Option<Span> {
        match self {
            Self::Scalar(value) => Some(value.span),
            Self::Table(elements) => match elements.first() {
                Some(TableElement::Column(value)) => Some(value.span),
                Some(TableElement::Constraint(value)) => Some(value.span),
                Some(TableElement::Period(value)) => Some(value.span),
                None => None,
            },
        }
    }
}

/// Database, server, or object trigger definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TriggerDefinition {
    pub name: Name,
    pub target: Option<Name>,
    pub events: Vec<Identifier>,
    pub database_scope: bool,
    pub server_scope: bool,
    pub options: Vec<DdlOption>,
    pub body: Vec<Statement>,
    pub span: Span,
}

/// Alias or table-valued user-defined type definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TypeDefinition {
    pub name: Name,
    pub data_type: Option<DataType>,
    pub from_alias: bool,
    pub table: Vec<TableElement>,
    pub options: Vec<DdlOption>,
    pub span: Span,
}

/// Security principal category.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrincipalKind {
    Role,
    ApplicationRole,
    User,
    Login,
    Certificate,
    SymmetricKey,
    AsymmetricKey,
}

/// Role, user, login, certificate, or key definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrincipalDefinition {
    pub kind: PrincipalKind,
    pub name: Name,
    pub options: Vec<DdlOption>,
    pub span: Span,
}

/// Generic DDL option preserving words, values, nesting, and punctuation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DdlOption {
    pub words: Vec<Identifier>,
    pub value: Option<Expression>,
    pub enabled: Option<bool>,
    pub preceded_by_comma: bool,
    pub parenthesized: bool,
    pub nested: Vec<DdlOption>,
    pub span: Span,
}

/// Whether an `ALTER INDEX` operation has a `PARTITION = ...` clause.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IndexPartitionScope {
    /// No `PARTITION` clause.
    Absent,
    /// `PARTITION = ALL`.
    All,
    /// `PARTITION = <expression>`.
    Single,
}

impl IndexPartitionScope {
    /// Reads the scope from the leading `PARTITION` option of an operation's options.
    ///
    /// The `PARTITION = ...` clause is stored as the first, unparenthesized
    /// option with the single word `PARTITION`; its value is `ALL` or an expression.
    #[must_use]
    pub fn of_options(options: &[DdlOption]) -> Self {
        match options.first() {
            Some(option) if Self::is_partition_option(option) => match &option.value {
                Some(Expression::Name(name))
                    if name.parts.len() == 1 && name.parts[0].text.eq_ignore_ascii_case("ALL") =>
                {
                    Self::All
                }
                _ => Self::Single,
            },
            _ => Self::Absent,
        }
    }

    /// Returns whether `option` is the `PARTITION = ...` clause.
    #[must_use]
    pub fn is_partition_option(option: &DdlOption) -> bool {
        !option.parenthesized
            && option.words.len() == 1
            && option.words[0].text.eq_ignore_ascii_case("PARTITION")
    }
}

/// Value shape of an `ALTER INDEX` operation option.
///
/// [`IndexOptionKind::lookup`] is the single list of options each operation
/// accepts, shared by the parser and generator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IndexOptionKind {
    /// A name whose value is `ON` or `OFF`.
    Switch,
    /// `IGNORE_DUP_KEY`: `ON` with an optional `(SUPPRESS_MESSAGES = ON|OFF)`, or `OFF`.
    IgnoreDupKey,
    /// `COMPRESSION_DELAY`: a decimal number with an optional `MINUTE`/`MINUTES`.
    CompressionDelay,
    /// `FILLFACTOR`: an integer from 1 to 100.
    FillFactor,
    /// `MAXDOP`: an integer from 0 to 32767.
    MaxDop,
    /// `MAX_DURATION`: a non-negative integer with an optional `MINUTES`.
    MaxDuration,
    /// `ONLINE`: `ON` with an optional `(WAIT_AT_LOW_PRIORITY (...))`, or `OFF`.
    Online,
    /// `DATA_COMPRESSION`: a compression level with optional `ON PARTITIONS (...)`.
    DataCompression,
    /// `XML_COMPRESSION`: `ON` or `OFF` with optional `ON PARTITIONS (...)`.
    XmlCompression,
    /// `WAIT_AT_LOW_PRIORITY (MAX_DURATION = n [MINUTES], ABORT_AFTER_WAIT = ...)`.
    WaitAtLowPriority,
}

impl IndexOptionKind {
    /// Largest `FILLFACTOR` value.
    pub const MAX_FILL_FACTOR: u32 = 100;
    /// Largest `MAXDOP` value.
    pub const MAX_MAXDOP: u32 = 32767;
    /// Largest integer option value other than `FILLFACTOR` and `MAXDOP`.
    pub const MAX_INTEGER: u32 = 2_147_483_647;

    /// Classifies an option name case-insensitively for an operation and its
    /// `PARTITION` clause; `None` means the option is not valid there.
    #[must_use]
    pub fn lookup(
        operation: IndexOperation,
        partition: IndexPartitionScope,
        name: &str,
    ) -> Option<Self> {
        let is = |word: &str| name.eq_ignore_ascii_case(word);
        let any = |words: &[&str]| words.iter().any(|word| is(word));
        match operation {
            IndexOperation::Set => {
                if is("COMPRESSION_DELAY") {
                    Some(Self::CompressionDelay)
                } else if is("IGNORE_DUP_KEY") {
                    Some(Self::IgnoreDupKey)
                } else if any(&[
                    "ALLOW_ROW_LOCKS",
                    "ALLOW_PAGE_LOCKS",
                    "OPTIMIZE_FOR_SEQUENTIAL_KEY",
                    "STATISTICS_NORECOMPUTE",
                ]) {
                    Some(Self::Switch)
                } else {
                    None
                }
            }
            IndexOperation::Rebuild => {
                let single = partition == IndexPartitionScope::Single;
                if any(&["SORT_IN_TEMPDB", "RESUMABLE"]) {
                    Some(Self::Switch)
                } else if is("ONLINE") {
                    Some(Self::Online)
                } else if is("MAXDOP") {
                    Some(Self::MaxDop)
                } else if is("MAX_DURATION") {
                    Some(Self::MaxDuration)
                } else if is("DATA_COMPRESSION") {
                    Some(Self::DataCompression)
                } else if is("XML_COMPRESSION") {
                    Some(Self::XmlCompression)
                } else if single {
                    None
                } else if any(&[
                    "PAD_INDEX",
                    "STATISTICS_NORECOMPUTE",
                    "STATISTICS_INCREMENTAL",
                    "ALLOW_ROW_LOCKS",
                    "ALLOW_PAGE_LOCKS",
                    "COMPRESS_ALL_ROW_GROUPS",
                ]) {
                    Some(Self::Switch)
                } else if is("IGNORE_DUP_KEY") {
                    Some(Self::IgnoreDupKey)
                } else if is("FILLFACTOR") {
                    Some(Self::FillFactor)
                } else if is("WAIT_AT_LOW_PRIORITY") {
                    Some(Self::WaitAtLowPriority)
                } else {
                    None
                }
            }
            IndexOperation::Reorganize => {
                any(&["LOB_COMPACTION", "COMPRESS_ALL_ROW_GROUPS"]).then_some(Self::Switch)
            }
            IndexOperation::Resume => {
                if is("MAXDOP") {
                    Some(Self::MaxDop)
                } else if is("MAX_DURATION") {
                    Some(Self::MaxDuration)
                } else if is("WAIT_AT_LOW_PRIORITY") {
                    Some(Self::WaitAtLowPriority)
                } else {
                    None
                }
            }
            IndexOperation::Disable | IndexOperation::Pause | IndexOperation::Abort => None,
        }
    }

    /// Returns whether `word` is a unit word allowed after this numeric option.
    #[must_use]
    pub fn is_unit_word(self, word: &str) -> bool {
        match self {
            Self::CompressionDelay => {
                word.eq_ignore_ascii_case("MINUTE") || word.eq_ignore_ascii_case("MINUTES")
            }
            Self::MaxDuration => word.eq_ignore_ascii_case("MINUTES"),
            _ => false,
        }
    }
}

/// Permission operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionAction {
    Grant,
    Deny,
    Revoke,
}

/// `GRANT`, `DENY`, or `REVOKE` statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionStatement {
    pub action: PermissionAction,
    pub permissions: Vec<Permission>,
    pub target: Option<PermissionTarget>,
    pub principals: Vec<Name>,
    pub grant_option: bool,
    pub cascade: bool,
    pub as_principal: Option<Name>,
    pub span: Span,
}

/// Permission name and optional column scope.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Permission {
    pub name: Identifier,
    pub columns: Vec<Identifier>,
    pub span: Span,
}

/// Securable class and multipart target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionTarget {
    pub class: Option<Identifier>,
    pub name: Name,
    /// Column list written after the target name, as in `ON OBJECT::t(c1, c2)`.
    pub columns: Vec<Identifier>,
    pub span: Span,
}

/// Family of supported specialized utility statement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpecializedKind {
    Bulk,
    BackupRestore,
    Database,
    ExternalObject,
    Session,
    System,
    Utility,
}

/// Typed utility statement; the body is either opaque tokens or a typed command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpecializedStatement {
    pub body: SpecializedBody,
    pub span: Span,
}

impl SpecializedStatement {
    /// Family of the statement; typed commands imply their own family.
    #[must_use]
    pub fn kind(&self) -> SpecializedKind {
        match &self.body {
            SpecializedBody::Tokens { kind, .. } => *kind,
            SpecializedBody::Use { .. } => SpecializedKind::Database,
            SpecializedBody::TruncateTable { .. } => SpecializedKind::Utility,
        }
    }
}

/// Mutually exclusive payload of a specialized statement, so a typed command
/// can never also carry opaque tokens or a conflicting family.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SpecializedBody {
    /// Statement family without a dedicated grammar, retained as opaque tokens.
    Tokens {
        kind: SpecializedKind,
        tokens: Vec<SpecializedToken>,
    },
    /// `USE database`: switches the current database context.
    Use { database: Identifier },
    /// `TRUNCATE TABLE name [WITH (PARTITIONS (range, ...))]`.
    TruncateTable {
        table: Name,
        partitions: Vec<PartitionRange>,
    },
}

/// One partition number or `from TO to` range in `TRUNCATE TABLE ... WITH (PARTITIONS ...)`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PartitionRange {
    pub from: Expression,
    pub to: Option<Expression>,
    pub span: Span,
}

/// Lexical category within a specialized utility statement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpecializedTokenKind {
    Word,
    Literal,
    Variable,
    Operator,
    Punctuation,
}

/// Exact token retained inside a specialized utility statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpecializedToken {
    pub kind: SpecializedTokenKind,
    pub text: String,
    pub span: Span,
}

/// Ascending or descending ordering mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// Expression and optional direction in an ordering list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrderByItem {
    pub expression: Expression,
    pub direction: Option<SortDirection>,
    pub span: Span,
}

/// Common table expression list attached to a statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithClause {
    pub ctes: Vec<CommonTableExpression>,
    pub span: Span,
}

/// Named CTE, optional projected columns, and SELECT body.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommonTableExpression {
    pub name: Identifier,
    pub columns: Vec<Identifier>,
    pub query: Box<SelectStatement>,
    pub span: Span,
}

/// `ALL` or `DISTINCT` projection modifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectModifier {
    All,
    Distinct,
}

/// `TOP` expression and row-selection modifiers, including approximate search.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TopClause {
    pub expression: Expression,
    pub percent: bool,
    pub with_ties: bool,
    /// Marks SQL Server 2025 approximate-nearest-neighbor `TOP` syntax.
    pub approximate: bool,
    pub span: Span,
}

/// Supported `INSERT` target, source, output, and option clauses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InsertStatement {
    pub with_clause: Option<WithClause>,
    pub top: Option<TopClause>,
    pub target: Name,
    pub columns: Vec<Identifier>,
    pub output: Option<OutputClause>,
    pub source: InsertSource,
    pub option: Vec<QueryOption>,
    pub span: Span,
}

/// Supported `UPDATE` target, assignments, joins, filters, and output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateStatement {
    pub with_clause: Option<WithClause>,
    pub top: Option<TopClause>,
    pub target: DmlTarget,
    pub assignments: Vec<Assignment>,
    pub output: Option<OutputClause>,
    pub from: Vec<FromSource>,
    pub where_clause: Option<Expression>,
    pub option: Vec<QueryOption>,
    pub span: Span,
}

/// Supported `DELETE` target, sources, filter, and output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeleteStatement {
    pub with_clause: Option<WithClause>,
    pub top: Option<TopClause>,
    pub target: DmlTarget,
    pub output: Option<OutputClause>,
    pub from: Vec<FromSource>,
    pub where_clause: Option<Expression>,
    pub option: Vec<QueryOption>,
    pub span: Span,
}

/// Supported `MERGE` target, source, match clauses, output, and options.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub struct MergeStatement {
    pub with_clause: Option<WithClause>,
    pub top: Option<TopClause>,
    pub target: DmlTarget,
    pub source: FromSource,
    pub on: Expression,
    pub when_clauses: Vec<MergeWhenClause>,
    pub output: Option<OutputClause>,
    pub option: Vec<QueryOption>,
    pub span: Span,
}

/// One `WHEN` branch of a `MERGE`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeWhenClause {
    pub match_type: MergeMatchType,
    pub condition: Option<Expression>,
    pub action: MergeAction,
    pub span: Span,
}

/// Target/source matching category for a `MERGE WHEN` clause.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MergeMatchType {
    Matched,
    NotMatchedByTarget,
    NotMatchedBySource,
}

/// Supported `MERGE` update, insert, or delete action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeAction {
    Update {
        assignments: Vec<Assignment>,
        span: Span,
    },
    Insert {
        columns: Vec<Identifier>,
        values: Vec<Expression>,
        span: Span,
    },
    Delete {
        span: Span,
    },
}

impl MergeAction {
    /// Returns the source span owned by this action.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Update { span, .. } | Self::Insert { span, .. } | Self::Delete { span } => *span,
        }
    }
}

/// DML target name, alias, and table hints.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DmlTarget {
    pub name: Name,
    pub alias: Option<Alias>,
    pub hints: Vec<QueryOption>,
    pub span: Span,
}

/// Update or SET target and compound assignment operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Assignment {
    pub target: Name,
    pub operator: AssignmentOperator,
    pub value: Expression,
    pub span: Span,
}

/// Simple or compound assignment operator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssignmentOperator {
    Set,
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    BitwiseAnd,
    BitwiseOr,
    BitwiseXor,
}

/// `OUTPUT` projection and optional `INTO` target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputClause {
    pub items: Vec<SelectItem>,
    pub into: Option<OutputTarget>,
    pub span: Span,
}

/// Table and optional columns receiving DML output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputTarget {
    pub name: Name,
    pub columns: Vec<Identifier>,
    pub span: Span,
}

/// Row, default, SELECT, or EXECUTE source of an `INSERT`.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum InsertSource {
    Values {
        rows: Vec<InsertValueRow>,
        span: Span,
    },
    DefaultValues {
        span: Span,
    },
    Select(Box<SelectStatement>),
    Execute(ExecuteSource),
}

impl InsertSource {
    /// Returns the source span of this insert source.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Values { span, .. } | Self::DefaultValues { span } => *span,
            Self::Select(select) => select.span,
            Self::Execute(execute) => execute.span,
        }
    }
}

/// Parenthesized list of values in an insert source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InsertValueRow {
    pub values: Vec<Expression>,
    pub span: Span,
}

/// Stored procedure or dynamic execution target with arguments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecuteSource {
    pub target: ExecuteTarget,
    pub arguments: Vec<ExecuteArgument>,
    pub at_server: Option<Name>,
    pub span: Span,
}

/// Named procedure or dynamic string/variable execution target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecuteTarget {
    Procedure(Name),
    Dynamic(Expression),
}

impl ExecuteTarget {
    /// Returns the source span of this execution target.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Procedure(name) => name.span,
            Self::Dynamic(expression) => expression.span(),
        }
    }
}

/// Positional or named EXECUTE argument, optionally marked `OUTPUT`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecuteArgument {
    pub parameter: Option<Identifier>,
    pub value: Expression,
    pub output: bool,
    pub span: Span,
}

/// Cursor declaration scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CursorType {
    Local,
    Global,
}

/// Supported cursor declaration or scrolling option.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CursorOption {
    ForwardOnly,
    Scroll,
    Static,
    Keyset,
    Dynamic,
    FastForward,
    ReadOnly,
    ScrollLocks,
    Optimistic,
    TypeWarning,
}

/// Cursor lifecycle action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CursorAction {
    Open,
    Close,
    Deallocate,
}

/// Direction and positioning mode for cursor fetch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FetchDirection {
    Next,
    Prior,
    First,
    Last,
    Absolute,
    Relative,
}

/// Cursor lifecycle or fetch statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CursorStatement {
    Action {
        action: CursorAction,
        global: bool,
        name: Identifier,
        span: Span,
    },
    Fetch {
        direction: FetchDirection,
        offset: Option<Box<Expression>>,
        global: bool,
        name: Identifier,
        into: Vec<Identifier>,
        span: Span,
    },
}

impl CursorStatement {
    /// Returns the source span of this cursor operation.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Action { span, .. } | Self::Fetch { span, .. } => *span,
        }
    }
}

/// Named, derived, function, vector-search, join, APPLY, PIVOT, or VALUES
/// query source, with an explicit recovery marker for malformed sources.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum FromSource {
    Named {
        name: Name,
        alias: Option<Alias>,
        hints: Vec<QueryOption>,
        span: Span,
    },
    Derived {
        query: Box<SelectStatement>,
        alias: Alias,
        columns: Vec<Identifier>,
        span: Span,
    },
    Function {
        function: FunctionCall,
        alias: Option<Alias>,
        schema: Vec<ColumnDefinition>,
        span: Span,
    },
    Error {
        span: Span,
    },
    VectorSearch {
        table: VectorSearchTable,
        source_alias: Option<Alias>,
        column: Name,
        similar_to: Expression,
        metric: VectorSearchMetric,
        top_n: Option<Expression>,
        /// `WITH (FORCE_ANN_ONLY)` between the argument list and the alias.
        force_ann_only: bool,
        alias: Option<Alias>,
        span: Span,
    },
    /// A typed SQL Server `OPENJSON` rowset source.
    OpenJson(OpenJsonSource),
    Join {
        left: Box<Self>,
        join_type: JoinType,
        right: Box<Self>,
        condition: Option<JoinCondition>,
        span: Span,
    },
    Apply {
        left: Box<Self>,
        apply_type: ApplyType,
        right: Box<Self>,
        span: Span,
    },
    Pivot {
        source: Box<Self>,
        operator: PivotOperator,
        aggregate: Expression,
        value: Expression,
        columns: Vec<Expression>,
        alias: Option<Alias>,
        span: Span,
    },
    Values {
        rows: Vec<InsertValueRow>,
        alias: Alias,
        columns: Vec<Identifier>,
        span: Span,
    },
}

impl FromSource {
    /// Returns the source span owned by this query source.
    #[must_use]
    pub const fn span(&self) -> Span {
        match self {
            Self::Named { span, .. }
            | Self::Derived { span, .. }
            | Self::Function { span, .. }
            | Self::Error { span }
            | Self::VectorSearch { span, .. }
            | Self::Join { span, .. }
            | Self::Apply { span, .. }
            | Self::Pivot { span, .. }
            | Self::Values { span, .. } => *span,
            Self::OpenJson(source) => source.span,
        }
    }
}

/// `TABLE` argument of a `VECTOR_SEARCH` table source.
///
/// A named table keeps its one-to-four-part name, in which interior or leading
/// parts may be empty (`db..items`), plus optional table hints written before the
/// alias. A variable or table-valued function takes no hints.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VectorSearchTable {
    Named { name: Name, hints: Vec<QueryOption> },
    Variable { text: String, span: Span },
    Function(Box<FunctionCall>),
}

/// Distance metric selected by a `VECTOR_SEARCH` table source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VectorSearchMetric {
    Cosine,
    Dot,
    Euclidean,
}

/// Supported relational join kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JoinType {
    Inner,
    Left,
    Right,
    Full,
    Cross,
}

/// `CROSS` or `OUTER APPLY` mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApplyType {
    Cross,
    Outer,
}

/// Join predicate represented as `ON` or `USING`.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum JoinCondition {
    On(Expression),
    Using(Vec<Name>),
}

/// `PIVOT` or `UNPIVOT` source operator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PivotOperator {
    Pivot,
    Unpivot,
}

/// Supported query set-combination operator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetOperator {
    Union,
    UnionAll,
    Intersect,
    Except,
}

/// Set-combination operator and right-hand SELECT query.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SetOperand {
    pub operator: SetOperator,
    pub query: Box<SelectStatement>,
    pub span: Span,
}

/// `OFFSET` and optional `FETCH` pagination clause.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OffsetFetch {
    pub offset: Expression,
    pub fetch: Option<Expression>,
    pub first: bool,
    pub fetch_rows: bool,
    pub span: Span,
}

/// JSON or XML row-rendering mode selected by `FOR`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ForMode {
    JsonAuto,
    JsonPath,
    XmlRaw,
    XmlAuto,
    XmlPath,
    XmlExplicit,
}

/// Generic query option with keyword, argument, and parenthesis syntax.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueryOption {
    pub words: Vec<Identifier>,
    pub arguments: Vec<Expression>,
    pub parenthesized: bool,
    pub span: Span,
}

/// `FOR JSON`/`FOR XML` output clause.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForClause {
    pub mode: ForMode,
    pub options: Vec<QueryOption>,
    pub span: Span,
}

/// Semantic SELECT AST, including CTE, query source, set, tail, and output
/// clauses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectStatement {
    pub with_clause: Option<WithClause>,
    pub modifier: Option<SelectModifier>,
    pub top: Option<TopClause>,
    pub items: Vec<SelectItem>,
    pub into: Option<Name>,
    pub from: Vec<FromSource>,
    pub where_clause: Option<Expression>,
    pub group_by: Vec<Expression>,
    pub having: Option<Expression>,
    pub order_by: Vec<OrderByItem>,
    pub offset_fetch: Option<OffsetFetch>,
    pub for_clause: Option<ForClause>,
    pub option: Vec<QueryOption>,
    pub set_operands: Vec<SetOperand>,
    pub span: Span,
}

#[cfg(test)]
mod tests {
    use super::{
        Batch, DataType, Dialect, Expression, InsertSource, InsertStatement, Literal, LiteralKind,
        Name, ProgramReturn, Script, SelectItem, SelectStatement, Source, SourceId, Span,
        SqlServerVersion, Statement, TableOperation, UnaryOperator,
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
                assignment: None,
                expression: parenthesized,
                alias: None,
                span,
            }],
            with_clause: None,
            modifier: None,
            top: None,
            into: None,
            from: Vec::new(),
            where_clause: None,
            group_by: Vec::new(),
            having: None,
            order_by: Vec::new(),
            offset_fetch: None,
            for_clause: None,
            option: Vec::new(),
            set_operands: Vec::new(),
            span,
        };
        assert_eq!(Statement::Select(select).span(), span);
        let source = InsertSource::DefaultValues { span };
        assert_eq!(source.span(), span);
        let insert = InsertStatement {
            with_clause: None,
            top: None,
            target: Name {
                parts: Vec::new(),
                span,
            },
            columns: Vec::new(),
            output: None,
            source,
            option: Vec::new(),
            span,
        };
        assert_eq!(Statement::Insert(insert).span(), span);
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

    #[test]
    fn composite_model_spans_remain_well_defined_for_optional_shapes() {
        let span = Span::new(4, 9).expect("valid span");
        let data_type = DataType {
            name: Name {
                parts: Vec::new(),
                span,
            },
            arguments: Vec::new(),
            modifiers: Box::new(Vec::new()),
            span,
        };
        assert_eq!(ProgramReturn::Scalar(data_type).span(), Some(span));
        assert_eq!(ProgramReturn::Table(Vec::new()).span(), None);
        assert_eq!(TableOperation::Add(Vec::new()).span(), Span::empty(0));
        assert_eq!(
            TableOperation::WithCheck {
                constraint: None,
                check: false,
                span,
            }
            .span(),
            span
        );
        assert_eq!(
            TableOperation::DropColumn {
                columns: Vec::new(),
                span,
            }
            .span(),
            span
        );
    }
}
