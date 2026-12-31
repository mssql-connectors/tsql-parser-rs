//! Versioned, public-value conformance and differential testing contracts.
//!
//! This crate deliberately depends on stage traits and model values, not on a
//! concrete facade. A [`Subject`] observes a [`ComparisonCase`] as a
//! [`NormalizedObservation`], and [`DifferentialHarness`] compares that result
//! to a reviewed [`FrozenSnapshot`]. Fingerprints retain semantic AST fields,
//! token spelling, trivia, diagnostics, and byte spans while omitting
//! source-specific display identity.
//!
//! Snapshot structures are serialized contracts. Their field changes require a
//! schema/profile revision and reviewed corpus regeneration; changing a
//! spelling, span, diagnostic, or semantic field changes the observation hash.
//! The committed corpus loader additionally enforces paths, provenance,
//! approvals, dialect/profile identity, exact inventory, and SHA-256 drift.
//!
//! A fixture can be loaded and compared independently of private parser state:
//!
//! ```
//! use std::path::Path;
//! use tsql_differential::Corpus;
//!
//! let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json");
//! let corpus = Corpus::load(manifest)?;
//! assert!(!corpus.fixtures().is_empty());
//! assert!(corpus.verification_report().render().contains("fixture"));
//! # Ok::<(), tsql_api::EngineError>(())
//! ```

mod corpus;
mod inventory;
mod openjson;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tsql_api::{EngineError, LexOutput, ParseOutput};
use tsql_model::{
    Assignment, Batch, DeleteStatement, Dialect, DmlTarget, ExecuteSource, Expression, FromSource,
    GoSeparator, Identifier, InValues, InsertSource, InsertStatement, Name, OrderByItem,
    SelectItem, SelectStatement, Source, Span, SpecializedBody, Statement, UpdateStatement,
    VectorSearchTable,
};

pub use corpus::{
    ApprovedFixtureImporter, Corpus, CorpusIndex, FixtureImportManifest, FixtureImporter,
    FixtureManifest, ImportPackage, LoadedFixture, ProvenanceClassification, ReviewedSqlFixture,
    VerificationReport,
};
pub use inventory::{
    Applicability, FamilyCount, Inventory, InventoryEntry, InventoryEvidence, InventoryProfile,
    InventoryReference, InventoryReport, InventoryReview, InventoryStatus, InventoryTestStatus,
    ObservedResult, ProfileAssessment, INVENTORY_SCHEMA_VERSION,
};
pub use openjson::{OpenJsonColumnFingerprint, OpenJsonFingerprint, OpenJsonPathFingerprint};

/// Current serialized normalized-snapshot schema.
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 6;
const PREVIOUS_SNAPSHOT_SCHEMA_VERSION: u32 = 5;
/// Current SQL-only fixture import schema.
pub const IMPORT_SCHEMA_VERSION: u32 = 1;

/// Stable case identity, exact source, and dialect supplied to a subject.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComparisonCase {
    pub id: String,
    pub source: Source,
    pub dialect: Dialect,
}

/// Serializable trivia classification, spelling, and byte span.
/// Canonical AST, token, and diagnostic observation used for a snapshot.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TriviaFingerprint {
    pub kind: String,
    pub text: String,
    pub start: usize,
    pub end: usize,
}

/// Serializable token classification, spelling, span, and leading trivia.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TokenFingerprint {
    pub kind: String,
    pub text: String,
    pub start: usize,
    pub end: usize,
    pub leading_trivia: Vec<TriviaFingerprint>,
}

impl From<&tsql_model::Token> for TokenFingerprint {
    fn from(token: &tsql_model::Token) -> Self {
        Self {
            kind: format!("{:?}", token.kind),
            text: token.text.clone(),
            start: token.span.start,
            end: token.span.end,
            leading_trivia: token
                .leading_trivia
                .iter()
                .map(TriviaFingerprint::from)
                .collect(),
        }
    }
}

impl From<&tsql_model::Trivia> for TriviaFingerprint {
    fn from(trivia: &tsql_model::Trivia) -> Self {
        Self {
            kind: format!("{:?}", trivia.kind),
            text: trivia.text.clone(),
            start: trivia.span.start,
            end: trivia.span.end,
        }
    }
}

/// Serializable semantic representation of a parsed script.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AstFingerprint {
    pub batches: Vec<BatchFingerprint>,
    pub span: SpanFingerprint,
}

/// Serializable semantic representation of one batch.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchFingerprint {
    pub statements: Vec<StatementFingerprint>,
    pub separator: Option<GoSeparatorFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&Batch> for BatchFingerprint {
    fn from(batch: &Batch) -> Self {
        Self {
            statements: batch
                .statements
                .iter()
                .map(StatementFingerprint::from)
                .collect(),
            separator: batch.separator.as_ref().map(GoSeparatorFingerprint::from),
            span: batch.span.into(),
        }
    }
}

/// Serializable `GO` separator repeat count and span.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoSeparatorFingerprint {
    pub repeat_count: Option<u32>,
    pub span: SpanFingerprint,
}

impl From<&GoSeparator> for GoSeparatorFingerprint {
    fn from(separator: &GoSeparator) -> Self {
        Self {
            repeat_count: separator.repeat_count,
            span: separator.span.into(),
        }
    }
}

/// Byte range used in stable serialized fingerprints.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpanFingerprint {
    pub start: usize,
    pub end: usize,
}

impl From<Span> for SpanFingerprint {
    fn from(span: Span) -> Self {
        Self {
            start: span.start,
            end: span.end,
        }
    }
}

/// Identifier spelling and byte span.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IdentifierFingerprint {
    pub text: String,
    pub span: SpanFingerprint,
}

impl From<&Identifier> for IdentifierFingerprint {
    fn from(identifier: &Identifier) -> Self {
        Self {
            text: identifier.text.clone(),
            span: identifier.span.into(),
        }
    }
}

/// Multipart name components and full byte span.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NameFingerprint {
    pub parts: Vec<IdentifierFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&Name> for NameFingerprint {
    fn from(name: &Name) -> Self {
        Self {
            parts: name.parts.iter().map(IdentifierFingerprint::from).collect(),
            span: name.span.into(),
        }
    }
}

/// Alias spelling, explicitness, and span.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AliasFingerprint {
    pub name: IdentifierFingerprint,
    pub explicit: bool,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::Alias> for AliasFingerprint {
    fn from(alias: &tsql_model::Alias) -> Self {
        Self {
            name: (&alias.name).into(),
            explicit: alias.explicit,
            span: alias.span.into(),
        }
    }
}

/// Normalized query-source form.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
pub enum FromSourceFingerprint {
    Named {
        name: NameFingerprint,
        alias: Option<AliasFingerprint>,
        hints: Vec<QueryOptionFingerprint>,
        span: SpanFingerprint,
    },
    Derived {
        query: Box<StatementFingerprint>,
        alias: AliasFingerprint,
        columns: Vec<IdentifierFingerprint>,
        span: SpanFingerprint,
    },
    Function {
        function: FunctionFingerprint,
        alias: Option<AliasFingerprint>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        schema: Vec<String>,
        span: SpanFingerprint,
    },
    Error {
        span: SpanFingerprint,
    },
    VectorSearch {
        table: VectorSearchTableFingerprint,
        source_alias: Option<AliasFingerprint>,
        column: NameFingerprint,
        similar_to: ExpressionFingerprint,
        metric: String,
        top_n: Option<ExpressionFingerprint>,
        #[serde(default, skip_serializing_if = "is_false")]
        force_ann_only: bool,
        alias: Option<AliasFingerprint>,
        span: SpanFingerprint,
    },
    OpenJson(OpenJsonFingerprint),
    Join {
        left: Box<Self>,
        join_type: String,
        right: Box<Self>,
        condition: Option<JoinConditionFingerprint>,
        span: SpanFingerprint,
    },
    Apply {
        left: Box<Self>,
        apply_type: String,
        right: Box<Self>,
        span: SpanFingerprint,
    },
    Pivot {
        source: Box<Self>,
        operator: String,
        aggregate: ExpressionFingerprint,
        value: ExpressionFingerprint,
        columns: Vec<ExpressionFingerprint>,
        alias: Option<AliasFingerprint>,
        span: SpanFingerprint,
    },
    Values {
        rows: Vec<InsertValueRowFingerprint>,
        alias: AliasFingerprint,
        columns: Vec<IdentifierFingerprint>,
        span: SpanFingerprint,
    },
}

/// Normalized `TABLE` argument of a `VECTOR_SEARCH` source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VectorSearchTableFingerprint {
    Named {
        name: NameFingerprint,
        hints: Vec<QueryOptionFingerprint>,
    },
    Variable {
        text: String,
        span: SpanFingerprint,
    },
    Function {
        function: Box<FunctionFingerprint>,
    },
}

impl From<&VectorSearchTable> for VectorSearchTableFingerprint {
    fn from(table: &VectorSearchTable) -> Self {
        match table {
            VectorSearchTable::Named { name, hints } => Self::Named {
                name: name.into(),
                hints: hints.iter().map(QueryOptionFingerprint::from).collect(),
            },
            VectorSearchTable::Variable { text, span } => Self::Variable {
                text: text.clone(),
                span: (*span).into(),
            },
            VectorSearchTable::Function(function) => Self::Function {
                function: Box::new(function.as_ref().into()),
            },
        }
    }
}

/// Normalized join predicate.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
pub enum JoinConditionFingerprint {
    On { expression: ExpressionFingerprint },
    Using { names: Vec<NameFingerprint> },
}

impl From<&FromSource> for FromSourceFingerprint {
    #[allow(clippy::too_many_lines)]
    fn from(source: &FromSource) -> Self {
        match source {
            FromSource::Named {
                name,
                alias,
                hints,
                span,
            } => Self::Named {
                name: name.into(),
                alias: alias.as_ref().map(AliasFingerprint::from),
                hints: hints.iter().map(QueryOptionFingerprint::from).collect(),
                span: (*span).into(),
            },
            FromSource::Derived {
                query,
                alias,
                columns,
                span,
            } => Self::Derived {
                query: Box::new(StatementFingerprint::from(query.as_ref())),
                alias: alias.into(),
                columns: columns.iter().map(IdentifierFingerprint::from).collect(),
                span: (*span).into(),
            },
            FromSource::Function {
                function,
                alias,
                schema,
                span,
            } => Self::Function {
                function: function.into(),
                alias: alias.as_ref().map(AliasFingerprint::from),
                schema: schema.iter().map(debug_without_spans).collect(),
                span: (*span).into(),
            },
            FromSource::Error { span } => Self::Error {
                span: (*span).into(),
            },
            FromSource::VectorSearch {
                table,
                source_alias,
                column,
                similar_to,
                metric,
                top_n,
                force_ann_only,
                alias,
                span,
            } => Self::VectorSearch {
                table: table.into(),
                source_alias: source_alias.as_ref().map(AliasFingerprint::from),
                column: column.into(),
                similar_to: similar_to.into(),
                metric: format!("{metric:?}"),
                top_n: top_n.as_ref().map(ExpressionFingerprint::from),
                force_ann_only: *force_ann_only,
                alias: alias.as_ref().map(AliasFingerprint::from),
                span: (*span).into(),
            },
            FromSource::OpenJson(open_json) => Self::OpenJson(open_json.into()),
            FromSource::Join {
                left,
                join_type,
                right,
                condition,
                span,
            } => Self::Join {
                left: Box::new(left.as_ref().into()),
                join_type: format!("{join_type:?}"),
                right: Box::new(right.as_ref().into()),
                condition: condition.as_ref().map(|condition| match condition {
                    tsql_model::JoinCondition::On(expression) => JoinConditionFingerprint::On {
                        expression: expression.into(),
                    },
                    tsql_model::JoinCondition::Using(names) => JoinConditionFingerprint::Using {
                        names: names.iter().map(NameFingerprint::from).collect(),
                    },
                }),
                span: (*span).into(),
            },
            FromSource::Apply {
                left,
                apply_type,
                right,
                span,
            } => Self::Apply {
                left: Box::new(left.as_ref().into()),
                apply_type: format!("{apply_type:?}"),
                right: Box::new(right.as_ref().into()),
                span: (*span).into(),
            },
            FromSource::Pivot {
                source,
                operator,
                aggregate,
                value,
                columns,
                alias,
                span,
            } => Self::Pivot {
                source: Box::new(source.as_ref().into()),
                operator: format!("{operator:?}"),
                aggregate: aggregate.into(),
                value: value.into(),
                columns: columns.iter().map(ExpressionFingerprint::from).collect(),
                alias: alias.as_ref().map(AliasFingerprint::from),
                span: (*span).into(),
            },
            FromSource::Values {
                rows,
                alias,
                columns,
                span,
            } => Self::Values {
                rows: rows.iter().map(InsertValueRowFingerprint::from).collect(),
                alias: alias.into(),
                columns: columns.iter().map(IdentifierFingerprint::from).collect(),
                span: (*span).into(),
            },
        }
    }
}

/// Normalized expression tree used by snapshots and mismatch reports.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExpressionFingerprint {
    Literal {
        literal_kind: String,
        text: String,
        span: SpanFingerprint,
    },
    Name {
        name: NameFingerprint,
    },
    Unary {
        operator: String,
        operand: Box<Self>,
        span: SpanFingerprint,
    },
    Binary {
        left: Box<Self>,
        operator: String,
        right: Box<Self>,
        span: SpanFingerprint,
    },
    Parenthesized {
        expression: Box<Self>,
        span: SpanFingerprint,
    },
    Variable {
        text: String,
        span: SpanFingerprint,
    },
    Wildcard {
        qualifier: Option<NameFingerprint>,
        span: SpanFingerprint,
    },
    Function {
        function: FunctionFingerprint,
    },
    JsonConstructor {
        values: Vec<ExpressionFingerprint>,
        pairs: Vec<(ExpressionFingerprint, ExpressionFingerprint)>,
        object: bool,
        null_clause: Option<String>,
        returning_json: bool,
        span: SpanFingerprint,
    },
    FullTextPredicate {
        full_text_kind: String,
        target: FullTextTargetFingerprint,
        search: Box<Self>,
        language: Option<Box<Self>>,
        span: SpanFingerprint,
    },
    Case {
        operand: Option<Box<Self>>,
        branches: Vec<CaseWhenFingerprint>,
        else_result: Option<Box<Self>>,
        span: SpanFingerprint,
    },
    Cast {
        cast: CastFingerprint,
    },
    Is {
        expression: Box<Self>,
        not: bool,
        value: Box<Self>,
        span: SpanFingerprint,
    },
    IsDistinctFrom {
        left: Box<Self>,
        not: bool,
        right: Box<Self>,
        span: SpanFingerprint,
    },
    In {
        expression: Box<Self>,
        not: bool,
        values: InValuesFingerprint,
        span: SpanFingerprint,
    },
    Between {
        expression: Box<Self>,
        not: bool,
        lower: Box<Self>,
        upper: Box<Self>,
        span: SpanFingerprint,
    },
    Like {
        expression: Box<Self>,
        not: bool,
        pattern: Box<Self>,
        escape: Option<Box<Self>>,
        span: SpanFingerprint,
    },
    Exists {
        query: Box<StatementFingerprint>,
        not: bool,
        span: SpanFingerprint,
    },
    Collate {
        expression: Box<Self>,
        collation: NameFingerprint,
        span: SpanFingerprint,
    },
    AtTimeZone {
        expression: Box<Self>,
        time_zone: Box<Self>,
        span: SpanFingerprint,
    },
    Subquery {
        query: Box<StatementFingerprint>,
        span: SpanFingerprint,
    },
    Match {
        tokens: Vec<SpecializedTokenFingerprint>,
        span: SpanFingerprint,
    },
}

impl From<&Expression> for ExpressionFingerprint {
    #[allow(clippy::too_many_lines)]
    fn from(expression: &Expression) -> Self {
        match expression {
            Expression::Literal(literal) => Self::Literal {
                literal_kind: format!("{:?}", literal.kind),
                text: literal.text.clone(),
                span: literal.span.into(),
            },
            Expression::Name(name) => Self::Name { name: name.into() },
            Expression::Unary {
                operator,
                operand,
                span,
            } => Self::Unary {
                operator: format!("{operator:?}"),
                operand: Box::new(operand.as_ref().into()),
                span: (*span).into(),
            },
            Expression::Binary {
                left,
                operator,
                right,
                span,
            } => Self::Binary {
                left: Box::new(left.as_ref().into()),
                operator: format!("{operator:?}"),
                right: Box::new(right.as_ref().into()),
                span: (*span).into(),
            },
            Expression::Parenthesized { expression, span } => Self::Parenthesized {
                expression: Box::new(expression.as_ref().into()),
                span: (*span).into(),
            },
            Expression::Variable { text, span } => Self::Variable {
                text: text.clone(),
                span: (*span).into(),
            },
            Expression::Wildcard { qualifier, span } => Self::Wildcard {
                qualifier: qualifier.as_ref().map(NameFingerprint::from),
                span: (*span).into(),
            },
            Expression::Function(function) => Self::Function {
                function: function.into(),
            },
            Expression::JsonConstructor(constructor) => {
                let (values, pairs, object) = match &constructor.values {
                    tsql_model::JsonConstructorValues::Array(values) => {
                        (values.iter().map(Self::from).collect(), Vec::new(), false)
                    }
                    tsql_model::JsonConstructorValues::Object(pairs) => (
                        Vec::new(),
                        pairs
                            .iter()
                            .map(|(key, value)| (Self::from(key), Self::from(value)))
                            .collect(),
                        true,
                    ),
                };
                Self::JsonConstructor {
                    values,
                    pairs,
                    object,
                    null_clause: constructor.null_clause.map(|clause| format!("{clause:?}")),
                    returning_json: constructor.returning_json,
                    span: constructor.span.into(),
                }
            }
            Expression::FullTextPredicate(predicate) => Self::FullTextPredicate {
                full_text_kind: format!("{:?}", predicate.kind),
                target: (&predicate.target).into(),
                search: Box::new(predicate.search.as_ref().into()),
                language: predicate
                    .language
                    .as_deref()
                    .map(|language| Box::new(language.into())),
                span: predicate.span.into(),
            },
            Expression::Case {
                operand,
                branches,
                else_result,
                span,
            } => Self::Case {
                operand: operand
                    .as_deref()
                    .map(|expression| Box::new(expression.into())),
                branches: branches
                    .iter()
                    .map(|branch| CaseWhenFingerprint {
                        condition: (&branch.condition).into(),
                        result: (&branch.result).into(),
                        span: branch.span.into(),
                    })
                    .collect(),
                else_result: else_result
                    .as_deref()
                    .map(|expression| Box::new(expression.into())),
                span: (*span).into(),
            },
            Expression::Cast(cast) => Self::Cast { cast: cast.into() },
            Expression::Is {
                expression,
                not,
                value,
                span,
            } => Self::Is {
                expression: Box::new(expression.as_ref().into()),
                not: *not,
                value: Box::new(value.as_ref().into()),
                span: (*span).into(),
            },
            Expression::IsDistinctFrom {
                left,
                not,
                right,
                span,
            } => Self::IsDistinctFrom {
                left: Box::new(left.as_ref().into()),
                not: *not,
                right: Box::new(right.as_ref().into()),
                span: (*span).into(),
            },
            Expression::In {
                expression,
                not,
                values,
                span,
            } => Self::In {
                expression: Box::new(expression.as_ref().into()),
                not: *not,
                values: values.into(),
                span: (*span).into(),
            },
            Expression::Between {
                expression,
                not,
                lower,
                upper,
                span,
            } => Self::Between {
                expression: Box::new(expression.as_ref().into()),
                not: *not,
                lower: Box::new(lower.as_ref().into()),
                upper: Box::new(upper.as_ref().into()),
                span: (*span).into(),
            },
            Expression::Like {
                expression,
                not,
                pattern,
                escape,
                span,
            } => Self::Like {
                expression: Box::new(expression.as_ref().into()),
                not: *not,
                pattern: Box::new(pattern.as_ref().into()),
                escape: escape
                    .as_deref()
                    .map(|expression| Box::new(expression.into())),
                span: (*span).into(),
            },
            Expression::Exists { query, not, span } => Self::Exists {
                query: Box::new(StatementFingerprint::from(query.as_ref())),
                not: *not,
                span: (*span).into(),
            },
            Expression::Collate {
                expression,
                collation,
                span,
            } => Self::Collate {
                expression: Box::new(expression.as_ref().into()),
                collation: collation.into(),
                span: (*span).into(),
            },
            Expression::AtTimeZone {
                expression,
                time_zone,
                span,
            } => Self::AtTimeZone {
                expression: Box::new(expression.as_ref().into()),
                time_zone: Box::new(time_zone.as_ref().into()),
                span: (*span).into(),
            },
            Expression::Subquery { query, span } => Self::Subquery {
                query: Box::new(StatementFingerprint::from(query.as_ref())),
                span: (*span).into(),
            },
            Expression::Match { tokens, span } => Self::Match {
                tokens: tokens
                    .iter()
                    .map(|token| SpecializedTokenFingerprint {
                        token_kind: format!("{:?}", token.kind),
                        text: token.text.clone(),
                        span: token.span.into(),
                    })
                    .collect(),
                span: (*span).into(),
            },
        }
    }
}

/// Normalized full-text predicate target.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FullTextTargetFingerprint {
    Column {
        column: NameFingerprint,
    },
    Columns {
        columns: Vec<NameFingerprint>,
    },
    Wildcard {
        qualifier: Option<NameFingerprint>,
    },
    Property {
        column: NameFingerprint,
        property: Box<ExpressionFingerprint>,
    },
}

impl From<&tsql_model::FullTextTarget> for FullTextTargetFingerprint {
    fn from(target: &tsql_model::FullTextTarget) -> Self {
        match target {
            tsql_model::FullTextTarget::Column(column) => Self::Column {
                column: column.into(),
            },
            tsql_model::FullTextTarget::Columns(columns) => Self::Columns {
                columns: columns.iter().map(NameFingerprint::from).collect(),
            },
            tsql_model::FullTextTarget::Wildcard(qualifier) => Self::Wildcard {
                qualifier: qualifier.as_ref().map(NameFingerprint::from),
            },
            tsql_model::FullTextTarget::Property { column, property } => Self::Property {
                column: column.into(),
                property: Box::new(property.as_ref().into()),
            },
        }
    }
}

/// Normalized branch in a `CASE` expression.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseWhenFingerprint {
    pub condition: ExpressionFingerprint,
    pub result: ExpressionFingerprint,
    pub span: SpanFingerprint,
}

/// Normalized `CAST` or `CONVERT` expression.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CastFingerprint {
    pub expression: Box<ExpressionFingerprint>,
    pub data_type: DataTypeFingerprint,
    pub try_cast: bool,
    pub style: Option<Box<ExpressionFingerprint>>,
    pub convert: bool,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::CastExpression> for CastFingerprint {
    fn from(cast: &tsql_model::CastExpression) -> Self {
        Self {
            expression: Box::new(cast.expression.as_ref().into()),
            data_type: cast.data_type.as_ref().into(),
            try_cast: cast.try_cast,
            style: cast
                .style
                .as_deref()
                .map(|expression| Box::new(expression.into())),
            convert: cast.convert,
            span: cast.span.into(),
        }
    }
}

/// Normalized SQL data type name, arguments, and modifiers.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DataTypeFingerprint {
    pub name: NameFingerprint,
    pub arguments: Vec<ExpressionFingerprint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<NameFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::DataType> for DataTypeFingerprint {
    fn from(data_type: &tsql_model::DataType) -> Self {
        Self {
            name: (&data_type.name).into(),
            arguments: data_type
                .arguments
                .iter()
                .map(ExpressionFingerprint::from)
                .collect(),
            modifiers: data_type
                .modifiers
                .iter()
                .map(NameFingerprint::from)
                .collect(),
            span: data_type.span.into(),
        }
    }
}

/// Normalized expression list or subquery used by `IN`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InValuesFingerprint {
    Expressions { values: Vec<ExpressionFingerprint> },
    Subquery { query: Box<StatementFingerprint> },
}

impl From<&InValues> for InValuesFingerprint {
    fn from(values: &InValues) -> Self {
        match values {
            InValues::Expressions(values) => Self::Expressions {
                values: values.iter().map(ExpressionFingerprint::from).collect(),
            },
            InValues::Subquery(query) => Self::Subquery {
                query: Box::new(StatementFingerprint::from(query.as_ref())),
            },
        }
    }
}

/// Normalized function name, arguments, modifiers, and window.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionFingerprint {
    pub name: NameFingerprint,
    pub arguments: Vec<ExpressionFingerprint>,
    pub all: bool,
    pub distinct: bool,
    pub over: Option<WindowFingerprint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub specialized_tokens: Vec<SpecializedTokenFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::FunctionCall> for FunctionFingerprint {
    fn from(function: &tsql_model::FunctionCall) -> Self {
        Self {
            name: (&function.name).into(),
            arguments: function
                .arguments
                .iter()
                .map(ExpressionFingerprint::from)
                .collect(),
            all: function.all,
            distinct: function.distinct,
            over: function.over.as_deref().map(WindowFingerprint::from),
            specialized_tokens: function
                .specialized_tokens
                .iter()
                .map(|token| SpecializedTokenFingerprint {
                    token_kind: format!("{:?}", token.kind),
                    text: token.text.clone(),
                    span: token.span.into(),
                })
                .collect(),
            span: function.span.into(),
        }
    }
}

/// Normalized analytic window specification.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindowFingerprint {
    pub partition_by: Vec<ExpressionFingerprint>,
    pub order_by: Vec<OrderByItemFingerprint>,
    pub frame: Option<FrameFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::WindowSpecification> for WindowFingerprint {
    fn from(window: &tsql_model::WindowSpecification) -> Self {
        Self {
            partition_by: window
                .partition_by
                .iter()
                .map(ExpressionFingerprint::from)
                .collect(),
            order_by: window
                .order_by
                .iter()
                .map(OrderByItemFingerprint::from)
                .collect(),
            frame: window.rows.as_ref().map(|frame| FrameFingerprint {
                unit: format!("{:?}", frame.unit),
                start: frame.start.clone().into(),
                end: frame.end.clone().map(Into::into),
                span: frame.span.into(),
            }),
            span: window.span.into(),
        }
    }
}

/// Normalized window-frame unit and endpoints.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FrameFingerprint {
    pub unit: String,
    pub start: FrameBoundFingerprint,
    pub end: Option<FrameBoundFingerprint>,
    pub span: SpanFingerprint,
}

/// Normalized lower or upper window-frame endpoint.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FrameBoundFingerprint {
    Unbounded {
        direction: String,
        span: SpanFingerprint,
    },
    CurrentRow {
        span: SpanFingerprint,
    },
    Offset {
        expression: Box<ExpressionFingerprint>,
        direction: String,
        span: SpanFingerprint,
    },
}

impl From<tsql_model::WindowFrameBound> for FrameBoundFingerprint {
    fn from(bound: tsql_model::WindowFrameBound) -> Self {
        match bound {
            tsql_model::WindowFrameBound::Unbounded { direction, span } => Self::Unbounded {
                direction: format!("{direction:?}"),
                span: span.into(),
            },
            tsql_model::WindowFrameBound::CurrentRow { span } => {
                Self::CurrentRow { span: span.into() }
            }
            tsql_model::WindowFrameBound::Offset {
                expression,
                direction,
                span,
            } => Self::Offset {
                expression: Box::new(expression.as_ref().into()),
                direction: format!("{direction:?}"),
                span: span.into(),
            },
        }
    }
}

/// Normalized SELECT projection item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SelectItemFingerprint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<IdentifierFingerprint>,
    pub expression: ExpressionFingerprint,
    pub alias: Option<AliasFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&SelectItem> for SelectItemFingerprint {
    fn from(item: &SelectItem) -> Self {
        Self {
            assignment: item.assignment.as_ref().map(IdentifierFingerprint::from),
            expression: (&item.expression).into(),
            alias: item.alias.as_ref().map(AliasFingerprint::from),
            span: item.span.into(),
        }
    }
}

/// Normalized ordering expression and direction.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OrderByItemFingerprint {
    pub expression: ExpressionFingerprint,
    pub direction: Option<String>,
    pub span: SpanFingerprint,
}

impl From<&OrderByItem> for OrderByItemFingerprint {
    fn from(item: &OrderByItem) -> Self {
        Self {
            expression: (&item.expression).into(),
            direction: item.direction.map(|direction| format!("{direction:?}")),
            span: item.span.into(),
        }
    }
}

/// Normalized statement form, recovery marker, or specialized command.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
pub enum StatementFingerprint {
    Empty {
        span: SpanFingerprint,
    },
    Unknown {
        span: Option<SpanFingerprint>,
    },
    Error {
        code: String,
        message: String,
        span: SpanFingerprint,
    },
    Select {
        #[serde(default)]
        with_clause: Option<WithFingerprint>,
        #[serde(default)]
        modifier: Option<String>,
        #[serde(default)]
        top: Option<TopFingerprint>,
        items: Vec<SelectItemFingerprint>,
        #[serde(default)]
        into: Option<NameFingerprint>,
        #[serde(default, deserialize_with = "nullable_vec")]
        from: Vec<FromSourceFingerprint>,
        where_clause: Option<ExpressionFingerprint>,
        #[serde(default)]
        group_by: Vec<ExpressionFingerprint>,
        #[serde(default)]
        having: Option<ExpressionFingerprint>,
        #[serde(default)]
        set_operands: Vec<SetOperandFingerprint>,
        order_by: Vec<OrderByItemFingerprint>,
        #[serde(default)]
        offset_fetch: Option<OffsetFetchFingerprint>,
        #[serde(default)]
        for_clause: Option<ForClauseFingerprint>,
        #[serde(default)]
        option: Vec<QueryOptionFingerprint>,
        span: SpanFingerprint,
    },
    Insert {
        #[serde(default)]
        with_clause: Option<WithFingerprint>,
        #[serde(default)]
        top: Option<TopFingerprint>,
        target: NameFingerprint,
        columns: Vec<IdentifierFingerprint>,
        output: Option<OutputClauseFingerprint>,
        source: InsertSourceFingerprint,
        #[serde(default)]
        option: Vec<QueryOptionFingerprint>,
        span: SpanFingerprint,
    },
    Update {
        #[serde(default)]
        with_clause: Option<WithFingerprint>,
        #[serde(default)]
        top: Option<TopFingerprint>,
        target: DmlTargetFingerprint,
        assignments: Vec<AssignmentFingerprint>,
        #[serde(default)]
        output: Option<OutputClauseFingerprint>,
        #[serde(default, deserialize_with = "nullable_vec")]
        from: Vec<FromSourceFingerprint>,
        #[serde(default)]
        where_clause: Option<ExpressionFingerprint>,
        #[serde(default)]
        option: Vec<QueryOptionFingerprint>,
        span: SpanFingerprint,
    },
    Delete {
        #[serde(default)]
        with_clause: Option<WithFingerprint>,
        #[serde(default)]
        top: Option<TopFingerprint>,
        target: DmlTargetFingerprint,
        #[serde(default)]
        output: Option<OutputClauseFingerprint>,
        #[serde(default, deserialize_with = "nullable_vec")]
        from: Vec<FromSourceFingerprint>,
        #[serde(default)]
        where_clause: Option<ExpressionFingerprint>,
        #[serde(default)]
        option: Vec<QueryOptionFingerprint>,
        span: SpanFingerprint,
    },
    Merge {
        #[serde(default)]
        with_clause: Option<WithFingerprint>,
        #[serde(default)]
        top: Option<TopFingerprint>,
        target: DmlTargetFingerprint,
        source: FromSourceFingerprint,
        on: ExpressionFingerprint,
        when_clauses: Vec<MergeWhenClauseFingerprint>,
        #[serde(default)]
        output: Option<OutputClauseFingerprint>,
        #[serde(default)]
        option: Vec<QueryOptionFingerprint>,
        span: SpanFingerprint,
    },
    Declare {
        declarations: Vec<DeclarationFingerprint>,
        span: SpanFingerprint,
    },
    Set {
        target: IdentifierFingerprint,
        operator: String,
        value: ExpressionFingerprint,
        span: SpanFingerprint,
    },
    Print {
        value: ExpressionFingerprint,
        span: SpanFingerprint,
    },
    Return {
        value: Option<Box<ExpressionFingerprint>>,
        span: SpanFingerprint,
    },
    Block {
        statements: Vec<Self>,
        span: SpanFingerprint,
    },
    If {
        condition: ExpressionFingerprint,
        then_branch: Box<Self>,
        else_branch: Option<Box<Self>>,
        span: SpanFingerprint,
    },
    While {
        condition: ExpressionFingerprint,
        body: Box<Self>,
        span: SpanFingerprint,
    },
    Break {
        span: SpanFingerprint,
    },
    Continue {
        span: SpanFingerprint,
    },
    TryCatch {
        try_block: BlockFingerprint,
        catch_block: BlockFingerprint,
        span: SpanFingerprint,
    },
    Throw {
        error_number: Option<ExpressionFingerprint>,
        message: Option<ExpressionFingerprint>,
        state: Option<ExpressionFingerprint>,
        span: SpanFingerprint,
    },
    Raiserror {
        message: ExpressionFingerprint,
        severity: ExpressionFingerprint,
        state: ExpressionFingerprint,
        arguments: Vec<ExpressionFingerprint>,
        options: Vec<IdentifierFingerprint>,
        span: SpanFingerprint,
    },
    Transaction {
        action: String,
        name: Option<IdentifierFingerprint>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        distributed: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mark: Option<TransactionMarkFingerprint>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delayed_durability: Option<String>,
        span: SpanFingerprint,
    },
    WaitFor {
        wait_for_kind: String,
        value: ExpressionFingerprint,
        span: SpanFingerprint,
    },
    BeginConversationTimer {
        handle: ExpressionFingerprint,
        timeout: ExpressionFingerprint,
        span: SpanFingerprint,
    },
    Goto {
        label: IdentifierFingerprint,
        span: SpanFingerprint,
    },
    Label {
        label: IdentifierFingerprint,
        span: SpanFingerprint,
    },
    Execute {
        execute: ExecuteSourceFingerprint,
        return_status: Option<IdentifierFingerprint>,
        span: SpanFingerprint,
    },
    Cursor {
        cursor: CursorFingerprint,
        span: SpanFingerprint,
    },
    Ddl {
        action: String,
        object: String,
        object_span: SpanFingerprint,
        additional_names: Vec<NameFingerprint>,
        if_exists: bool,
        span: SpanFingerprint,
    },
    Permission {
        action: String,
        permissions: Vec<PermissionFingerprint>,
        target: Option<PermissionTargetFingerprint>,
        principals: Vec<NameFingerprint>,
        grant_option: bool,
        cascade: bool,
        as_principal: Option<NameFingerprint>,
        span: SpanFingerprint,
    },
    Specialized {
        specialized_kind: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tokens: Vec<SpecializedTokenFingerprint>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<SpecializedCommandFingerprint>,
        span: SpanFingerprint,
    },
}

/// Normalized transaction log mark.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TransactionMarkFingerprint {
    pub description: Option<ExpressionFingerprint>,
    pub span: SpanFingerprint,
}

/// Normalized typed representation of a grammar-aware specialized command.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SpecializedCommandFingerprint {
    /// Database selected by a `USE` statement.
    Use { database: IdentifierFingerprint },
    /// Qualified table targeted by `TRUNCATE TABLE`.
    TruncateTable {
        table: NameFingerprint,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        partitions: Vec<PartitionRangeFingerprint>,
    },
}

/// Normalized partition number or range of `TRUNCATE TABLE ... WITH (PARTITIONS ...)`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PartitionRangeFingerprint {
    pub from: ExpressionFingerprint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<ExpressionFingerprint>,
    pub span: SpanFingerprint,
}

/// Normalized token retained in a specialized statement.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpecializedTokenFingerprint {
    pub token_kind: String,
    pub text: String,
    pub span: SpanFingerprint,
}

/// Normalized permission and optional column scope.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionFingerprint {
    pub name: IdentifierFingerprint,
    pub columns: Vec<IdentifierFingerprint>,
    pub span: SpanFingerprint,
}

/// Normalized permission target class and name.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionTargetFingerprint {
    pub class: Option<IdentifierFingerprint>,
    pub name: NameFingerprint,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<IdentifierFingerprint>,
    pub span: SpanFingerprint,
}

/// Normalized variable or cursor declaration.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeclarationFingerprint {
    Variable {
        name: IdentifierFingerprint,
        data_type: Option<DataTypeFingerprint>,
        value: Option<Box<ExpressionFingerprint>>,
        cursor: bool,
        span: SpanFingerprint,
    },
    Cursor {
        name: IdentifierFingerprint,
        cursor_type: Option<String>,
        options: Vec<String>,
        query: Option<Box<StatementFingerprint>>,
        span: SpanFingerprint,
    },
}

/// Normalized procedural block.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BlockFingerprint {
    pub statements: Vec<StatementFingerprint>,
    pub span: SpanFingerprint,
}

/// Normalized cursor lifecycle or fetch operation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CursorFingerprint {
    Action {
        action: String,
        global: bool,
        name: IdentifierFingerprint,
    },
    Fetch {
        direction: String,
        offset: Option<Box<ExpressionFingerprint>>,
        global: bool,
        name: IdentifierFingerprint,
        into: Vec<IdentifierFingerprint>,
    },
}

fn nullable_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<Vec<T>>::deserialize(deserializer).map(Option::unwrap_or_default)
}

impl From<&Statement> for StatementFingerprint {
    #[allow(clippy::too_many_lines)]
    fn from(statement: &Statement) -> Self {
        match statement {
            Statement::Empty { span } => Self::Empty {
                span: (*span).into(),
            },
            Statement::Unknown { span } => Self::Unknown {
                span: Some((*span).into()),
            },
            Statement::Error {
                code,
                message,
                span,
            } => Self::Error {
                code: code.clone(),
                message: message.clone(),
                span: (*span).into(),
            },
            Statement::Select(statement) => Self::from(statement),
            Statement::Insert(statement) => Self::from(statement),
            Statement::Update(statement) => Self::from(statement),
            Statement::Delete(statement) => Self::from(statement),
            Statement::Merge(statement) => Self::from(statement),
            Statement::Declare(statement) => Self::Declare {
                declarations: statement
                    .declarations
                    .iter()
                    .map(DeclarationFingerprint::from)
                    .collect(),
                span: statement.span.into(),
            },
            Statement::Set(statement) => Self::Set {
                target: (&statement.target).into(),
                operator: format!("{:?}", statement.operator),
                value: (&statement.value).into(),
                span: statement.span.into(),
            },
            Statement::Print(statement) => Self::Print {
                value: (&statement.value).into(),
                span: statement.span.into(),
            },
            Statement::Return(statement) => Self::Return {
                value: statement
                    .value
                    .as_ref()
                    .map(|expression| Box::new(expression.into())),
                span: statement.span.into(),
            },
            Statement::Block(statement) => Self::Block {
                statements: statement
                    .statements
                    .iter()
                    .map(StatementFingerprint::from)
                    .collect(),
                span: statement.span.into(),
            },
            Statement::If(statement) => Self::If {
                condition: (&statement.condition).into(),
                then_branch: Box::new((&*statement.then_branch).into()),
                else_branch: statement
                    .else_branch
                    .as_deref()
                    .map(|branch| Box::new(branch.into())),
                span: statement.span.into(),
            },
            Statement::While(statement) => Self::While {
                condition: (&statement.condition).into(),
                body: Box::new((&*statement.body).into()),
                span: statement.span.into(),
            },
            Statement::Break { span } => Self::Break {
                span: (*span).into(),
            },
            Statement::Continue { span } => Self::Continue {
                span: (*span).into(),
            },
            Statement::TryCatch(statement) => Self::TryCatch {
                try_block: (&statement.try_block).into(),
                catch_block: (&statement.catch_block).into(),
                span: statement.span.into(),
            },
            Statement::Throw(statement) => Self::Throw {
                error_number: statement
                    .error_number
                    .as_ref()
                    .map(ExpressionFingerprint::from),
                message: statement.message.as_ref().map(ExpressionFingerprint::from),
                state: statement.state.as_ref().map(ExpressionFingerprint::from),
                span: statement.span.into(),
            },
            Statement::Raiserror(statement) => Self::Raiserror {
                message: (&statement.message).into(),
                severity: (&statement.severity).into(),
                state: (&statement.state).into(),
                arguments: statement
                    .arguments
                    .iter()
                    .map(ExpressionFingerprint::from)
                    .collect(),
                options: statement
                    .options
                    .iter()
                    .map(IdentifierFingerprint::from)
                    .collect(),
                span: statement.span.into(),
            },
            Statement::Transaction(statement) => Self::Transaction {
                action: format!("{:?}", statement.action),
                name: statement.name.as_ref().map(IdentifierFingerprint::from),
                distributed: statement.distributed.then_some(true),
                mark: statement
                    .mark
                    .as_ref()
                    .map(|mark| TransactionMarkFingerprint {
                        description: mark.description.as_ref().map(ExpressionFingerprint::from),
                        span: mark.span.into(),
                    }),
                delayed_durability: statement.delayed_durability.map(|mode| format!("{mode:?}")),
                span: statement.span.into(),
            },
            Statement::WaitFor(statement) => Self::WaitFor {
                wait_for_kind: format!("{:?}", statement.kind),
                value: (&statement.value).into(),
                span: statement.span.into(),
            },
            Statement::BeginConversationTimer(statement) => Self::BeginConversationTimer {
                handle: (&statement.handle).into(),
                timeout: (&statement.timeout).into(),
                span: statement.span.into(),
            },
            Statement::Goto(statement) => Self::Goto {
                label: (&statement.label).into(),
                span: statement.span.into(),
            },
            Statement::Label(statement) => Self::Label {
                label: (&statement.label).into(),
                span: statement.span.into(),
            },
            Statement::Execute(statement) => Self::Execute {
                execute: (&statement.source).into(),
                return_status: statement
                    .return_status
                    .as_ref()
                    .map(IdentifierFingerprint::from),
                span: statement.span.into(),
            },
            Statement::Cursor(statement) => Self::Cursor {
                cursor: statement.into(),
                span: statement.span().into(),
            },
            Statement::Ddl(statement) => Self::Ddl {
                action: format!("{:?}", statement.action),
                object: debug_without_spans(&statement.object),
                object_span: statement.object.span().into(),
                additional_names: statement
                    .additional_names
                    .iter()
                    .map(NameFingerprint::from)
                    .collect(),
                if_exists: statement.if_exists,
                span: statement.span.into(),
            },
            Statement::Permission(statement) => Self::Permission {
                action: format!("{:?}", statement.action),
                permissions: statement
                    .permissions
                    .iter()
                    .map(|permission| PermissionFingerprint {
                        name: (&permission.name).into(),
                        columns: permission
                            .columns
                            .iter()
                            .map(IdentifierFingerprint::from)
                            .collect(),
                        span: permission.span.into(),
                    })
                    .collect(),
                target: statement
                    .target
                    .as_ref()
                    .map(|target| PermissionTargetFingerprint {
                        class: target.class.as_ref().map(IdentifierFingerprint::from),
                        name: (&target.name).into(),
                        columns: target
                            .columns
                            .iter()
                            .map(IdentifierFingerprint::from)
                            .collect(),
                        span: target.span.into(),
                    }),
                principals: statement
                    .principals
                    .iter()
                    .map(NameFingerprint::from)
                    .collect(),
                grant_option: statement.grant_option,
                cascade: statement.cascade,
                as_principal: statement.as_principal.as_ref().map(NameFingerprint::from),
                span: statement.span.into(),
            },
            Statement::Specialized(statement) => {
                let (tokens, command) = match &statement.body {
                    SpecializedBody::Tokens { tokens, .. } => (
                        tokens
                            .iter()
                            .map(|token| SpecializedTokenFingerprint {
                                token_kind: format!("{:?}", token.kind),
                                text: token.text.clone(),
                                span: token.span.into(),
                            })
                            .collect(),
                        None,
                    ),
                    SpecializedBody::Use { database } => (
                        Vec::new(),
                        Some(SpecializedCommandFingerprint::Use {
                            database: database.into(),
                        }),
                    ),
                    SpecializedBody::TruncateTable { table, partitions } => (
                        Vec::new(),
                        Some(SpecializedCommandFingerprint::TruncateTable {
                            table: table.into(),
                            partitions: partitions
                                .iter()
                                .map(|range| PartitionRangeFingerprint {
                                    from: (&range.from).into(),
                                    to: range.to.as_ref().map(Into::into),
                                    span: range.span.into(),
                                })
                                .collect(),
                        }),
                    ),
                };
                Self::Specialized {
                    specialized_kind: format!("{:?}", statement.kind()),
                    tokens,
                    command,
                    span: statement.span.into(),
                }
            }
        }
    }
}

fn debug_without_spans(value: &impl std::fmt::Debug) -> String {
    let mut output = format!("{value:?}");
    output = output.replace("modifiers: [], ", "");
    while let Some(start) = output.find("span: Span {") {
        let close = output[start..]
            .find('}')
            .expect("model span Debug output is structurally balanced");
        output.replace_range(start..=start + close, "");
    }
    output
}

impl From<&tsql_model::Declaration> for DeclarationFingerprint {
    fn from(declaration: &tsql_model::Declaration) -> Self {
        match declaration {
            tsql_model::Declaration::Variable {
                name,
                data_type,
                value,
                cursor,
                span,
            } => Self::Variable {
                name: name.into(),
                data_type: data_type.as_ref().map(DataTypeFingerprint::from),
                value: value
                    .as_deref()
                    .map(|expression| Box::new(expression.into())),
                cursor: *cursor,
                span: (*span).into(),
            },
            tsql_model::Declaration::Cursor {
                name,
                cursor_type,
                options,
                query,
                span,
            } => Self::Cursor {
                name: name.into(),
                cursor_type: cursor_type.map(|kind| format!("{kind:?}")),
                options: options.iter().map(|option| format!("{option:?}")).collect(),
                query: query
                    .as_deref()
                    .map(|query| Box::new(StatementFingerprint::from(query))),
                span: (*span).into(),
            },
        }
    }
}

impl From<&tsql_model::BlockStatement> for BlockFingerprint {
    fn from(block: &tsql_model::BlockStatement) -> Self {
        Self {
            statements: block
                .statements
                .iter()
                .map(StatementFingerprint::from)
                .collect(),
            span: block.span.into(),
        }
    }
}

impl From<&tsql_model::CursorStatement> for CursorFingerprint {
    fn from(statement: &tsql_model::CursorStatement) -> Self {
        match statement {
            tsql_model::CursorStatement::Action {
                action,
                global,
                name,
                ..
            } => Self::Action {
                action: format!("{action:?}"),
                global: *global,
                name: name.into(),
            },
            tsql_model::CursorStatement::Fetch {
                direction,
                offset,
                global,
                name,
                into,
                ..
            } => Self::Fetch {
                direction: format!("{direction:?}"),
                offset: offset
                    .as_deref()
                    .map(|expression| Box::new(expression.into())),
                global: *global,
                name: name.into(),
                into: into.iter().map(IdentifierFingerprint::from).collect(),
            },
        }
    }
}

impl From<&SelectStatement> for StatementFingerprint {
    fn from(statement: &SelectStatement) -> Self {
        Self::Select {
            with_clause: statement.with_clause.as_ref().map(WithFingerprint::from),
            modifier: statement.modifier.map(|modifier| format!("{modifier:?}")),
            top: statement.top.as_ref().map(TopFingerprint::from),
            items: statement
                .items
                .iter()
                .map(SelectItemFingerprint::from)
                .collect(),
            into: statement.into.as_ref().map(NameFingerprint::from),
            from: statement
                .from
                .iter()
                .map(FromSourceFingerprint::from)
                .collect(),
            where_clause: statement
                .where_clause
                .as_ref()
                .map(ExpressionFingerprint::from),
            group_by: statement
                .group_by
                .iter()
                .map(ExpressionFingerprint::from)
                .collect(),
            having: statement.having.as_ref().map(ExpressionFingerprint::from),
            set_operands: statement
                .set_operands
                .iter()
                .map(SetOperandFingerprint::from)
                .collect(),
            order_by: statement
                .order_by
                .iter()
                .map(OrderByItemFingerprint::from)
                .collect(),
            offset_fetch: statement
                .offset_fetch
                .as_ref()
                .map(OffsetFetchFingerprint::from),
            for_clause: statement
                .for_clause
                .as_ref()
                .map(ForClauseFingerprint::from),
            option: statement
                .option
                .iter()
                .map(QueryOptionFingerprint::from)
                .collect(),
            span: statement.span.into(),
        }
    }
}

impl From<&InsertStatement> for StatementFingerprint {
    fn from(statement: &InsertStatement) -> Self {
        Self::Insert {
            with_clause: statement.with_clause.as_ref().map(WithFingerprint::from),
            top: statement.top.as_ref().map(TopFingerprint::from),
            target: (&statement.target).into(),
            columns: statement
                .columns
                .iter()
                .map(IdentifierFingerprint::from)
                .collect(),
            output: statement.output.as_ref().map(OutputClauseFingerprint::from),
            source: (&statement.source).into(),
            option: statement
                .option
                .iter()
                .map(QueryOptionFingerprint::from)
                .collect(),
            span: statement.span.into(),
        }
    }
}

impl From<&UpdateStatement> for StatementFingerprint {
    fn from(statement: &UpdateStatement) -> Self {
        Self::Update {
            with_clause: statement.with_clause.as_ref().map(WithFingerprint::from),
            top: statement.top.as_ref().map(TopFingerprint::from),
            target: (&statement.target).into(),
            assignments: statement
                .assignments
                .iter()
                .map(AssignmentFingerprint::from)
                .collect(),
            output: statement.output.as_ref().map(OutputClauseFingerprint::from),
            from: statement
                .from
                .iter()
                .map(FromSourceFingerprint::from)
                .collect(),
            where_clause: statement
                .where_clause
                .as_ref()
                .map(ExpressionFingerprint::from),
            option: statement
                .option
                .iter()
                .map(QueryOptionFingerprint::from)
                .collect(),
            span: statement.span.into(),
        }
    }
}

impl From<&DeleteStatement> for StatementFingerprint {
    fn from(statement: &DeleteStatement) -> Self {
        Self::Delete {
            with_clause: statement.with_clause.as_ref().map(WithFingerprint::from),
            top: statement.top.as_ref().map(TopFingerprint::from),
            target: (&statement.target).into(),
            output: statement.output.as_ref().map(OutputClauseFingerprint::from),
            from: statement
                .from
                .iter()
                .map(FromSourceFingerprint::from)
                .collect(),
            where_clause: statement
                .where_clause
                .as_ref()
                .map(ExpressionFingerprint::from),
            option: statement
                .option
                .iter()
                .map(QueryOptionFingerprint::from)
                .collect(),
            span: statement.span.into(),
        }
    }
}

impl From<&tsql_model::MergeStatement> for StatementFingerprint {
    fn from(statement: &tsql_model::MergeStatement) -> Self {
        Self::Merge {
            with_clause: statement.with_clause.as_ref().map(WithFingerprint::from),
            top: statement.top.as_ref().map(TopFingerprint::from),
            target: (&statement.target).into(),
            source: (&statement.source).into(),
            on: (&statement.on).into(),
            when_clauses: statement
                .when_clauses
                .iter()
                .map(MergeWhenClauseFingerprint::from)
                .collect(),
            output: statement.output.as_ref().map(OutputClauseFingerprint::from),
            option: statement
                .option
                .iter()
                .map(QueryOptionFingerprint::from)
                .collect(),
            span: statement.span.into(),
        }
    }
}

/// Normalized `MERGE WHEN` clause.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MergeWhenClauseFingerprint {
    pub match_type: String,
    pub condition: Option<ExpressionFingerprint>,
    pub action: MergeActionFingerprint,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::MergeWhenClause> for MergeWhenClauseFingerprint {
    fn from(clause: &tsql_model::MergeWhenClause) -> Self {
        Self {
            match_type: format!("{:?}", clause.match_type),
            condition: clause.condition.as_ref().map(ExpressionFingerprint::from),
            action: (&clause.action).into(),
            span: clause.span.into(),
        }
    }
}

/// Normalized `MERGE` update, insert, or delete action.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MergeActionFingerprint {
    Update {
        assignments: Vec<AssignmentFingerprint>,
        span: SpanFingerprint,
    },
    Insert {
        columns: Vec<IdentifierFingerprint>,
        values: Vec<ExpressionFingerprint>,
        span: SpanFingerprint,
    },
    Delete {
        span: SpanFingerprint,
    },
}

impl From<&tsql_model::MergeAction> for MergeActionFingerprint {
    fn from(action: &tsql_model::MergeAction) -> Self {
        match action {
            tsql_model::MergeAction::Update { assignments, span } => Self::Update {
                assignments: assignments
                    .iter()
                    .map(AssignmentFingerprint::from)
                    .collect(),
                span: (*span).into(),
            },
            tsql_model::MergeAction::Insert {
                columns,
                values,
                span,
            } => Self::Insert {
                columns: columns.iter().map(IdentifierFingerprint::from).collect(),
                values: values.iter().map(ExpressionFingerprint::from).collect(),
                span: (*span).into(),
            },
            tsql_model::MergeAction::Delete { span } => Self::Delete {
                span: (*span).into(),
            },
        }
    }
}

/// Normalized DML target name, alias, and hints.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DmlTargetFingerprint {
    pub name: NameFingerprint,
    pub alias: Option<AliasFingerprint>,
    pub hints: Vec<QueryOptionFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&DmlTarget> for DmlTargetFingerprint {
    fn from(target: &DmlTarget) -> Self {
        Self {
            name: (&target.name).into(),
            alias: target.alias.as_ref().map(AliasFingerprint::from),
            hints: target
                .hints
                .iter()
                .map(QueryOptionFingerprint::from)
                .collect(),
            span: target.span.into(),
        }
    }
}

/// Normalized compound assignment.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AssignmentFingerprint {
    pub target: NameFingerprint,
    pub operator: String,
    pub value: ExpressionFingerprint,
    pub span: SpanFingerprint,
}

impl From<&Assignment> for AssignmentFingerprint {
    fn from(assignment: &Assignment) -> Self {
        Self {
            target: (&assignment.target).into(),
            operator: format!("{:?}", assignment.operator),
            value: (&assignment.value).into(),
            span: assignment.span.into(),
        }
    }
}

/// Normalized generic query option.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QueryOptionFingerprint {
    pub words: Vec<IdentifierFingerprint>,
    pub arguments: Vec<ExpressionFingerprint>,
    pub parenthesized: bool,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::QueryOption> for QueryOptionFingerprint {
    fn from(option: &tsql_model::QueryOption) -> Self {
        Self {
            words: option
                .words
                .iter()
                .map(IdentifierFingerprint::from)
                .collect(),
            arguments: option
                .arguments
                .iter()
                .map(ExpressionFingerprint::from)
                .collect(),
            parenthesized: option.parenthesized,
            span: option.span.into(),
        }
    }
}

/// Normalized `FOR JSON`/`FOR XML` clause.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ForClauseFingerprint {
    pub mode: String,
    pub options: Vec<QueryOptionFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::ForClause> for ForClauseFingerprint {
    fn from(for_clause: &tsql_model::ForClause) -> Self {
        Self {
            mode: format!("{:?}", for_clause.mode),
            options: for_clause
                .options
                .iter()
                .map(QueryOptionFingerprint::from)
                .collect(),
            span: for_clause.span.into(),
        }
    }
}

/// Normalized DML output projection and target.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OutputClauseFingerprint {
    pub items: Vec<SelectItemFingerprint>,
    pub into: Option<OutputTargetFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::OutputClause> for OutputClauseFingerprint {
    fn from(clause: &tsql_model::OutputClause) -> Self {
        Self {
            items: clause
                .items
                .iter()
                .map(SelectItemFingerprint::from)
                .collect(),
            into: clause.into.as_ref().map(OutputTargetFingerprint::from),
            span: clause.span.into(),
        }
    }
}

/// Normalized destination for DML output.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OutputTargetFingerprint {
    pub name: NameFingerprint,
    pub columns: Vec<IdentifierFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::OutputTarget> for OutputTargetFingerprint {
    fn from(target: &tsql_model::OutputTarget) -> Self {
        Self {
            name: (&target.name).into(),
            columns: target
                .columns
                .iter()
                .map(IdentifierFingerprint::from)
                .collect(),
            span: target.span.into(),
        }
    }
}

/// Normalized VALUES, default, SELECT, or EXECUTE insert source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
pub enum InsertSourceFingerprint {
    Values {
        rows: Vec<InsertValueRowFingerprint>,
        span: SpanFingerprint,
    },
    DefaultValues {
        span: SpanFingerprint,
    },
    Select {
        query: Box<StatementFingerprint>,
    },
    Execute {
        execute: ExecuteSourceFingerprint,
    },
}

impl From<&InsertSource> for InsertSourceFingerprint {
    fn from(source: &InsertSource) -> Self {
        match source {
            InsertSource::Values { rows, span } => Self::Values {
                rows: rows.iter().map(InsertValueRowFingerprint::from).collect(),
                span: (*span).into(),
            },
            InsertSource::DefaultValues { span } => Self::DefaultValues {
                span: (*span).into(),
            },
            InsertSource::Select(select) => Self::Select {
                query: Box::new(StatementFingerprint::from(select.as_ref())),
            },
            InsertSource::Execute(execute) => Self::Execute {
                execute: execute.into(),
            },
        }
    }
}

/// Normalized row in an insert VALUES source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InsertValueRowFingerprint {
    pub values: Vec<ExpressionFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::InsertValueRow> for InsertValueRowFingerprint {
    fn from(row: &tsql_model::InsertValueRow) -> Self {
        Self {
            values: row.values.iter().map(ExpressionFingerprint::from).collect(),
            span: row.span.into(),
        }
    }
}

/// Normalized stored-procedure or dynamic EXECUTE source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecuteSourceFingerprint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub procedure: Option<NameFingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<ExpressionFingerprint>,
    pub arguments: Vec<ExecuteArgumentFingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_server: Option<NameFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&ExecuteSource> for ExecuteSourceFingerprint {
    fn from(execute: &ExecuteSource) -> Self {
        Self {
            procedure: match &execute.target {
                tsql_model::ExecuteTarget::Procedure(name) => Some(name.into()),
                tsql_model::ExecuteTarget::Dynamic(_) => None,
            },
            dynamic: match &execute.target {
                tsql_model::ExecuteTarget::Procedure(_) => None,
                tsql_model::ExecuteTarget::Dynamic(expression) => Some(expression.into()),
            },
            arguments: execute
                .arguments
                .iter()
                .map(ExecuteArgumentFingerprint::from)
                .collect(),
            at_server: execute.at_server.as_ref().map(NameFingerprint::from),
            span: execute.span.into(),
        }
    }
}

/// Normalized positional or named EXECUTE argument.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecuteArgumentFingerprint {
    pub parameter: Option<IdentifierFingerprint>,
    pub value: ExpressionFingerprint,
    pub output: bool,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::ExecuteArgument> for ExecuteArgumentFingerprint {
    fn from(argument: &tsql_model::ExecuteArgument) -> Self {
        Self {
            parameter: argument.parameter.as_ref().map(IdentifierFingerprint::from),
            value: (&argument.value).into(),
            output: argument.output,
            span: argument.span.into(),
        }
    }
}

/// Normalized common-table-expression list.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WithFingerprint {
    pub ctes: Vec<CteFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::WithClause> for WithFingerprint {
    fn from(with: &tsql_model::WithClause) -> Self {
        Self {
            ctes: with.ctes.iter().map(CteFingerprint::from).collect(),
            span: with.span.into(),
        }
    }
}

/// Normalized common table expression.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CteFingerprint {
    pub name: IdentifierFingerprint,
    pub columns: Vec<IdentifierFingerprint>,
    pub query: Box<StatementFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::CommonTableExpression> for CteFingerprint {
    fn from(cte: &tsql_model::CommonTableExpression) -> Self {
        Self {
            name: (&cte.name).into(),
            columns: cte
                .columns
                .iter()
                .map(IdentifierFingerprint::from)
                .collect(),
            query: Box::new(StatementFingerprint::from(cte.query.as_ref())),
            span: cte.span.into(),
        }
    }
}

/// Normalized `TOP` expression and modifiers.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TopFingerprint {
    pub expression: ExpressionFingerprint,
    pub percent: bool,
    pub with_ties: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub approximate: bool,
    pub span: SpanFingerprint,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(value: &bool) -> bool {
    !value
}

impl From<&tsql_model::TopClause> for TopFingerprint {
    fn from(top: &tsql_model::TopClause) -> Self {
        Self {
            expression: (&top.expression).into(),
            percent: top.percent,
            with_ties: top.with_ties,
            approximate: top.approximate,
            span: top.span.into(),
        }
    }
}

/// Normalized set-operation operand.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SetOperandFingerprint {
    pub operator: String,
    pub query: Box<StatementFingerprint>,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::SetOperand> for SetOperandFingerprint {
    fn from(operand: &tsql_model::SetOperand) -> Self {
        Self {
            operator: format!("{:?}", operand.operator),
            query: Box::new(StatementFingerprint::from(operand.query.as_ref())),
            span: operand.span.into(),
        }
    }
}

/// Normalized pagination clause.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OffsetFetchFingerprint {
    pub offset: ExpressionFingerprint,
    pub fetch: Option<ExpressionFingerprint>,
    pub first: bool,
    pub fetch_rows: bool,
    pub span: SpanFingerprint,
}

impl From<&tsql_model::OffsetFetch> for OffsetFetchFingerprint {
    fn from(offset: &tsql_model::OffsetFetch) -> Self {
        Self {
            offset: (&offset.offset).into(),
            fetch: offset.fetch.as_ref().map(ExpressionFingerprint::from),
            first: offset.first,
            fetch_rows: offset.fetch_rows,
            span: offset.span.into(),
        }
    }
}

/// Normalized diagnostic ordering fields; the human message is intentionally
/// excluded from frozen hashes.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticFingerprint {
    pub severity: String,
    pub code: String,
    pub start: Option<usize>,
    pub end: Option<usize>,
}

/// Canonical AST, token, and diagnostic observation used for a snapshot.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedObservation {
    pub ast: AstFingerprint,
    pub tokens: Vec<TokenFingerprint>,
    pub diagnostics: Vec<DiagnosticFingerprint>,
}

impl NormalizedObservation {
    /// Builds an observation from a parser result and its exact input tokens.
    #[must_use]
    pub fn from_parse(output: &ParseOutput, tokens: Vec<TokenFingerprint>) -> Self {
        Self {
            ast: AstFingerprint {
                batches: output
                    .script
                    .batches
                    .iter()
                    .map(BatchFingerprint::from)
                    .collect(),
                span: output.script.span.into(),
            },
            tokens,
            diagnostics: output
                .diagnostics
                .iter()
                .map(|diagnostic| DiagnosticFingerprint {
                    severity: format!("{:?}", diagnostic.severity),
                    code: normalize_diagnostic_code(&diagnostic.code),
                    start: diagnostic.span.map(|span| span.start),
                    end: diagnostic.span.map(|span| span.end),
                })
                .collect(),
        }
    }

    /// Builds an observation for a lexical failure without inventing a parsed
    /// AST.
    #[must_use]
    pub fn from_lexical_failure(lexed: &LexOutput) -> Self {
        let source_len = lexed.tokens.last().map_or(0, |token| token.span.end);
        let source_span = Span {
            start: 0,
            end: source_len,
        };
        Self {
            ast: AstFingerprint {
                batches: vec![BatchFingerprint {
                    statements: vec![StatementFingerprint::Unknown { span: None }],
                    separator: None,
                    span: source_span.into(),
                }],
                span: source_span.into(),
            },
            tokens: lexed.tokens.iter().map(TokenFingerprint::from).collect(),
            diagnostics: lexed
                .diagnostics
                .iter()
                .map(|diagnostic| DiagnosticFingerprint {
                    severity: format!("{:?}", diagnostic.severity),
                    code: normalize_diagnostic_code(&diagnostic.code),
                    start: diagnostic.span.map(|span| span.start),
                    end: diagnostic.span.map(|span| span.end),
                })
                .collect(),
        }
    }

    /// Computes the canonical SHA-256 used by snapshot manifests.
    ///
    /// # Errors
    ///
    /// Returns an error if the observation cannot be serialized.
    pub fn sha256(&self) -> Result<String, EngineError> {
        let canonical = serialize_canonical(self)?;
        Ok(sha256_hex(&canonical))
    }
}

/// Human review state of a fixture or snapshot.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Pending,
    Approved,
    Rejected,
}

/// Required license, privacy, IP, and reviewer approvals for conformance data.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewMetadata {
    pub status: ReviewStatus,
    pub license_review_id: String,
    pub privacy_review_id: String,
    pub ip_review_id: String,
    pub reviewers: Vec<String>,
}

impl ReviewMetadata {
    pub(crate) fn validate(&self) -> Result<(), EngineError> {
        if self.status != ReviewStatus::Approved {
            return Err(snapshot_error("input is not approved"));
        }
        if self.license_review_id.trim().is_empty()
            || self.privacy_review_id.trim().is_empty()
            || self.ip_review_id.trim().is_empty()
            || self.reviewers.is_empty()
            || self
                .reviewers
                .iter()
                .any(|reviewer| reviewer.trim().is_empty())
        {
            return Err(snapshot_error("incomplete license/privacy/IP review"));
        }
        Ok(())
    }
}

/// Expected result category for a reviewed conformance case.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedAcceptance {
    Accepted,
    Rejected,
    Unsupported,
}

/// Versioned snapshot identity, hashes, profile, acceptance, and review data.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotManifest {
    pub schema_version: u32,
    pub profile_id: String,
    pub profile_version: u32,
    pub case_id: String,
    pub dialect: String,
    pub expected_acceptance: ExpectedAcceptance,
    pub source_sha256: String,
    pub observation_sha256: String,
    pub corpus_revision: String,
    pub normalizer_revision: String,
    pub generated_at_utc: String,
    pub review: ReviewMetadata,
}

/// Frozen reviewed manifest and normalized observation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenSnapshot {
    pub manifest: SnapshotManifest,
    pub observation: NormalizedObservation,
}

impl FrozenSnapshot {
    /// Validates review state, provenance, version support, and content hashes.
    ///
    /// # Errors
    ///
    /// Returns an error for drift or an unsupported/unapproved snapshot.
    pub fn validate(&self, case: &ComparisonCase) -> Result<(), EngineError> {
        if !matches!(
            self.manifest.schema_version,
            PREVIOUS_SNAPSHOT_SCHEMA_VERSION | SNAPSHOT_SCHEMA_VERSION
        ) {
            return Err(snapshot_error(format!(
                "unsupported schema version {}",
                self.manifest.schema_version
            )));
        }
        if self.manifest.profile_version == 0
            || self.manifest.profile_id.trim().is_empty()
            || self.manifest.normalizer_revision.trim().is_empty()
            || self.manifest.corpus_revision.trim().is_empty()
            || self.manifest.generated_at_utc.trim().is_empty()
        {
            return Err(snapshot_error("incomplete profile or provenance metadata"));
        }
        if self.manifest.case_id != case.id {
            return Err(snapshot_error("case ID drift"));
        }
        let dialect = dialect_id(&case.dialect);
        if self.manifest.dialect != dialect {
            return Err(snapshot_error("dialect drift"));
        }
        if self.manifest.source_sha256 != sha256_hex(case.source.text.as_bytes()) {
            return Err(snapshot_error("source hash drift"));
        }
        if self.manifest.observation_sha256 != self.observation.sha256()? {
            return Err(snapshot_error("observation hash drift"));
        }
        self.manifest.review.validate()
    }
}

/// Parser-like boundary that produces a normalized observation.
pub trait Subject: Send + Sync {
    /// Returns a stable subject label used in mismatch reports.
    fn name(&self) -> &'static str;

    /// Produces a normalized observation for one comparison case.
    ///
    /// # Errors
    ///
    /// Returns an error when the subject cannot run.
    fn observe(&self, case: &ComparisonCase) -> Result<NormalizedObservation, EngineError>;
}

/// Boundary for retrieving a frozen snapshot by comparison case.
pub trait SnapshotStore: Send + Sync {
    /// Loads one snapshot from the committed public compatibility dataset.
    ///
    /// # Errors
    ///
    /// Returns an error when the snapshot is absent, unreadable, or malformed.
    fn load(&self, case: &ComparisonCase) -> Result<FrozenSnapshot, EngineError>;
}

/// Exact match or a structured mismatch between expected and actual values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ComparisonOutcome {
    Match,
    Mismatch {
        subject: String,
        expected: NormalizedObservation,
        actual: NormalizedObservation,
    },
}

impl ComparisonOutcome {
    /// Renders a deterministic human-readable comparison report.
    ///
    /// # Errors
    ///
    /// Returns an error if a normalized side cannot be serialized.
    pub fn render(&self, case: &ComparisonCase) -> Result<String, EngineError> {
        match self {
            Self::Match => Ok(format!("MATCH {} ({})", case.id, dialect_id(&case.dialect))),
            Self::Mismatch {
                subject,
                expected,
                actual,
            } => {
                let expected = serialize_pretty(expected, "expected report")?;
                let actual = serialize_pretty(actual, "actual report")?;
                Ok(format!(
                    "MISMATCH {} ({subject})\n--- expected\n{expected}\n+++ actual\n{actual}",
                    case.id
                ))
            }
        }
    }
}

/// Subject/store composition used to compare public observations.
pub struct DifferentialHarness<S, R> {
    subject: S,
    snapshots: R,
}

impl<S: Subject, R: SnapshotStore> DifferentialHarness<S, R> {
    /// Creates a comparison harness that owns both boundaries.
    #[must_use]
    pub const fn new(subject: S, snapshots: R) -> Self {
        Self { subject, snapshots }
    }

    /// Compares a subject observation with one validated frozen snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error from the subject or snapshot loader, including any
    /// provenance, review, version, or hash drift.
    pub fn compare(&self, case: &ComparisonCase) -> Result<ComparisonOutcome, EngineError> {
        let snapshot = self.snapshots.load(case)?;
        snapshot.validate(case)?;
        let actual = self.subject.observe(case)?;

        if actual == snapshot.observation {
            Ok(ComparisonOutcome::Match)
        } else {
            Ok(ComparisonOutcome::Mismatch {
                subject: self.subject.name().to_owned(),
                expected: snapshot.observation,
                actual,
            })
        }
    }
}

/// Snapshot store that always reports a missing snapshot explicitly.
pub struct MissingSnapshotStore;

impl SnapshotStore for MissingSnapshotStore {
    fn load(&self, case: &ComparisonCase) -> Result<FrozenSnapshot, EngineError> {
        Err(snapshot_error(format!("missing snapshot for {}", case.id)))
    }
}

/// Subject extension for parse/generate/reparse invariants.
pub trait RoundTripSubject: Send + Sync {
    /// Produces a generated form and verifies structural and formatting stability.
    ///
    /// # Errors
    ///
    /// Returns an unsupported or infrastructure error when generation is absent.
    fn round_trip(
        &self,
        source: &Source,
        dialect: &Dialect,
    ) -> Result<RoundTripObservation, EngineError>;
}

/// Evidence from one parse/generate/reparse check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoundTripObservation {
    pub normalized_ast_equal: bool,
    pub diagnostics_equal: bool,
    pub format_idempotent: bool,
    pub generated_sql: String,
}

/// Computes a lowercase SHA-256 digest of arbitrary bytes.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push(char::from(HEX[usize::from(byte >> 4)]));
        hex.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    hex
}

pub(crate) fn dialect_id(dialect: &Dialect) -> &'static str {
    match dialect.sql_server_version {
        tsql_model::SqlServerVersion::SqlServer2022 => "sqlserver-2022",
        tsql_model::SqlServerVersion::SqlServer2025 => "sqlserver-2025",
    }
}

pub(crate) fn snapshot_error(message: impl Into<String>) -> EngineError {
    EngineError::InvalidInput(format!("compatibility snapshot: {}", message.into()))
}

pub(crate) fn parse_dialect(value: &str) -> Result<Dialect, EngineError> {
    match value {
        "sqlserver-2022" => Ok(Dialect::sql_server(
            tsql_model::SqlServerVersion::SqlServer2022,
        )),
        "sqlserver-2025" => Ok(Dialect::sql_server(
            tsql_model::SqlServerVersion::SqlServer2025,
        )),
        _ => Err(snapshot_error(format!("unsupported dialect {value:?}"))),
    }
}

fn normalize_diagnostic_code(code: &str) -> String {
    code.strip_prefix("TSQL_").unwrap_or(code).to_owned()
}

fn serialize_canonical(value: &impl Serialize) -> Result<Vec<u8>, EngineError> {
    serde_json::to_vec(value)
        .map_err(|error| EngineError::InvalidInput(format!("snapshot serialization: {error}")))
}

fn serialize_pretty(value: &impl Serialize, label: &str) -> Result<String, EngineError> {
    serde_json::to_string_pretty(value).map_err(|error| snapshot_error(format!("{label}: {error}")))
}

#[cfg(test)]
mod tests {
    use serde::ser::Error as _;
    use tsql_api::{EngineError, LexOutput, ParseOutput};
    use tsql_model::{
        Batch, BinaryOperator, Diagnostic, DiagnosticSeverity, Dialect, Expression, FromSource,
        GoSeparator, Identifier, InsertSource, InsertStatement, InsertValueRow, Literal,
        LiteralKind, Name, OrderByItem, Script, SelectItem, SelectStatement, Source, Span,
        SqlServerVersion, Statement, Token, TokenKind, Trivia, TriviaKind, UnaryOperator,
    };

    use super::{
        debug_without_spans, dialect_id, normalize_diagnostic_code, parse_dialect, sha256_hex,
        AstFingerprint, BatchFingerprint, ComparisonCase, ComparisonOutcome, DiagnosticFingerprint,
        DifferentialHarness, FrozenSnapshot, MissingSnapshotStore, NormalizedObservation,
        ReviewMetadata, ReviewStatus, SnapshotManifest, SnapshotStore, StatementFingerprint,
        Subject, TokenFingerprint, SNAPSHOT_SCHEMA_VERSION,
    };

    #[test]
    fn sha256_hex_matches_known_vectors() {
        for (input, expected) in [
            (
                "",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                "abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
        ] {
            assert_eq!(sha256_hex(input.as_bytes()), expected);
        }
    }

    #[test]
    fn sha256_hex_preserves_leading_zero_bytes_and_nibbles() {
        assert_eq!(
            sha256_hex(b"c4"),
            "0012a3fa000c5dc26ee658c3c58e12cecd58d6455cec3d5621f0c787675b38aa"
        );
    }

    fn dialect(version: SqlServerVersion) -> Dialect {
        Dialect::sql_server(version)
    }

    struct FailingSerialization;

    impl serde::Serialize for FailingSerialization {
        fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
        where
            S: serde::Serializer,
        {
            Err(S::Error::custom("intentional serialization failure"))
        }
    }

    struct SpanDebug;

    impl std::fmt::Debug for SpanDebug {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("value: span: Span { start: 1 } tail")
        }
    }

    #[test]
    fn span_debug_normalizer_handles_absent_and_present_markers() {
        assert_eq!(debug_without_spans(&"plain"), "\"plain\"");
        assert_eq!(debug_without_spans(&SpanDebug), "value:  tail");
    }

    fn case() -> ComparisonCase {
        ComparisonCase {
            id: "coverage-case".to_owned(),
            source: Source::new("coverage-case", "coverage.sql", "SELECT 1;"),
            dialect: dialect(SqlServerVersion::SqlServer2025),
        }
    }

    fn review() -> ReviewMetadata {
        ReviewMetadata {
            status: ReviewStatus::Approved,
            license_review_id: "license".to_owned(),
            privacy_review_id: "privacy".to_owned(),
            ip_review_id: "ip".to_owned(),
            reviewers: vec!["reviewer".to_owned()],
        }
    }

    fn observation() -> NormalizedObservation {
        NormalizedObservation {
            ast: AstFingerprint {
                batches: vec![BatchFingerprint {
                    statements: vec![StatementFingerprint::Select {
                        with_clause: None,
                        modifier: None,
                        top: None,
                        items: Vec::new(),
                        into: None,
                        from: Vec::new(),
                        where_clause: None,
                        group_by: Vec::new(),
                        having: None,
                        set_operands: Vec::new(),
                        order_by: Vec::new(),
                        offset_fetch: None,
                        for_clause: None,
                        option: Vec::new(),
                        span: Span::empty(0).into(),
                    }],
                    separator: None,
                    span: Span::empty(0).into(),
                }],
                span: Span::empty(0).into(),
            },
            tokens: vec![TokenFingerprint {
                kind: "Keyword".to_owned(),
                text: "SELECT".to_owned(),
                start: 0,
                end: 6,
                leading_trivia: Vec::new(),
            }],
            diagnostics: Vec::new(),
        }
    }

    fn snapshot(case: &ComparisonCase) -> FrozenSnapshot {
        let observation = observation();
        FrozenSnapshot {
            manifest: SnapshotManifest {
                schema_version: SNAPSHOT_SCHEMA_VERSION,
                profile_id: "profile".to_owned(),
                profile_version: 1,
                case_id: case.id.clone(),
                dialect: dialect_id(&case.dialect).to_owned(),
                expected_acceptance: super::ExpectedAcceptance::Accepted,
                source_sha256: sha256_hex(case.source.text.as_bytes()),
                observation_sha256: observation.sha256().expect("known JSON serializes"),
                corpus_revision: "corpus".to_owned(),
                normalizer_revision: "normalizer".to_owned(),
                generated_at_utc: "2026-01-01T00:00:00Z".to_owned(),
                review: review(),
            },
            observation,
        }
    }

    struct StaticSubject(NormalizedObservation);

    impl Subject for StaticSubject {
        fn name(&self) -> &'static str {
            "static"
        }

        fn observe(&self, _case: &ComparisonCase) -> Result<NormalizedObservation, EngineError> {
            Ok(self.0.clone())
        }
    }

    struct StaticSnapshots(FrozenSnapshot);

    impl SnapshotStore for StaticSnapshots {
        fn load(&self, _case: &ComparisonCase) -> Result<FrozenSnapshot, EngineError> {
            Ok(self.0.clone())
        }
    }

    struct FailingSubject;

    impl Subject for FailingSubject {
        fn name(&self) -> &'static str {
            "failing"
        }

        fn observe(&self, _case: &ComparisonCase) -> Result<NormalizedObservation, EngineError> {
            Err(EngineError::InvalidInput("subject failed".to_owned()))
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn normalizes_ast_token_trivia_and_diagnostics() {
        let span = Span::new(0, 1).expect("range");
        let output = ParseOutput {
            script: Script {
                batches: vec![Batch {
                    statements: vec![
                        Statement::Empty { span },
                        Statement::Unknown { span },
                        Statement::Select(SelectStatement {
                            with_clause: None,
                            modifier: None,
                            top: None,
                            items: Vec::new(),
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
                        }),
                        Statement::Insert(InsertStatement {
                            with_clause: None,
                            top: None,
                            target: Name {
                                parts: vec![Identifier {
                                    text: "t".to_owned(),
                                    span,
                                }],
                                span,
                            },
                            columns: Vec::new(),
                            output: None,
                            source: InsertSource::Values {
                                rows: vec![InsertValueRow {
                                    values: vec![Expression::Literal(Literal {
                                        kind: LiteralKind::Number,
                                        text: "1".to_owned(),
                                        span,
                                    })],
                                    span,
                                }],
                                span,
                            },
                            option: Vec::new(),
                            span,
                        }),
                    ],
                    separator: None,
                    span,
                }],
                span,
            },
            diagnostics: vec![
                Diagnostic {
                    severity: DiagnosticSeverity::Warning,
                    code: "TSQL_WARN_DEMO".to_owned(),
                    message: "warning".to_owned(),
                    span: None,
                },
                Diagnostic {
                    severity: DiagnosticSeverity::Error,
                    code: "OTHER".to_owned(),
                    message: "error".to_owned(),
                    span: Some(span),
                },
            ],
        };
        let tokens = vec![TokenFingerprint {
            kind: "Identifier".to_owned(),
            text: "demo".to_owned(),
            start: 0,
            end: 4,
            leading_trivia: Vec::new(),
        }];

        let normalized = NormalizedObservation::from_parse(&output, tokens);
        assert!(matches!(
            normalized.ast.batches[0].statements.as_slice(),
            [
                StatementFingerprint::Empty { .. },
                StatementFingerprint::Unknown { .. },
                StatementFingerprint::Select { .. },
                StatementFingerprint::Insert { .. }
            ]
        ));
        assert_eq!(
            normalized.diagnostics,
            [
                DiagnosticFingerprint {
                    severity: "Warning".to_owned(),
                    code: "WARN_DEMO".to_owned(),
                    start: None,
                    end: None,
                },
                DiagnosticFingerprint {
                    severity: "Error".to_owned(),
                    code: "OTHER".to_owned(),
                    start: Some(0),
                    end: Some(1),
                }
            ]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn fingerprints_every_public_batch_statement_and_expression_shape() {
        let span = Span::new(3, 8).expect("range");
        let literal = || {
            Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "1".to_owned(),
                span,
            })
        };
        let name = || Name {
            parts: vec![Identifier {
                text: "dbo.value".to_owned(),
                span,
            }],
            span,
        };
        let expression = Expression::Parenthesized {
            expression: Box::new(Expression::Binary {
                left: Box::new(Expression::Unary {
                    operator: UnaryOperator::Minus,
                    operand: Box::new(literal()),
                    span,
                }),
                operator: BinaryOperator::Add,
                right: Box::new(Expression::Name(name())),
                span,
            }),
            span,
        };
        let output = ParseOutput {
            script: Script {
                batches: vec![Batch {
                    statements: vec![
                        Statement::Error {
                            code: "PARSER_RECOVERED".to_owned(),
                            message: "recovered".to_owned(),
                            span,
                        },
                        Statement::Select(SelectStatement {
                            items: vec![SelectItem {
                                assignment: None,
                                expression: expression.clone(),
                                alias: None,
                                span,
                            }],
                            with_clause: None,
                            modifier: None,
                            top: None,
                            into: None,
                            from: vec![FromSource::Named {
                                name: name(),
                                alias: None,
                                hints: Vec::new(),
                                span,
                            }],
                            where_clause: Some(expression),
                            group_by: Vec::new(),
                            having: None,
                            order_by: vec![OrderByItem {
                                expression: literal(),
                                direction: None,
                                span,
                            }],
                            offset_fetch: None,
                            for_clause: None,
                            option: Vec::new(),
                            set_operands: Vec::new(),
                            span,
                        }),
                        Statement::Insert(InsertStatement {
                            with_clause: None,
                            top: None,
                            target: name(),
                            columns: Vec::new(),
                            output: None,
                            source: InsertSource::Values {
                                rows: vec![InsertValueRow {
                                    values: vec![literal()],
                                    span,
                                }],
                                span,
                            },
                            option: Vec::new(),
                            span,
                        }),
                    ],
                    separator: Some(GoSeparator {
                        repeat_count: Some(2),
                        span,
                    }),
                    span,
                }],
                span,
            },
            diagnostics: Vec::new(),
        };

        let normalized = NormalizedObservation::from_parse(&output, Vec::new());
        let has_one_order_item = |statements: &[StatementFingerprint]| {
            matches!(
                statements,
                [
                    StatementFingerprint::Error { .. },
                    StatementFingerprint::Select {
                        from,
                        where_clause: Some(_),
                        order_by,
                        ..
                    },
                    StatementFingerprint::Insert { .. }
                ] if from.len() == 1 && order_by.len() == 1
            )
        };
        assert!(has_one_order_item(&normalized.ast.batches[0].statements));
        assert_eq!(
            normalized.ast.batches[0]
                .separator
                .as_ref()
                .and_then(|separator| separator.repeat_count),
            Some(2)
        );
        let mut no_order = normalized.clone();
        let StatementFingerprint::Select { order_by, .. } =
            &mut no_order.ast.batches[0].statements[1]
        else {
            panic!("expected select fingerprint");
        };
        order_by.clear();
        assert!(!has_one_order_item(&no_order.ast.batches[0].statements));
    }

    #[test]
    fn lexical_failure_normalization_preserves_every_byte_and_span() {
        let token = Token {
            kind: TokenKind::Unknown,
            span: Span::new(1, 4).expect("range"),
            text: "'x'".to_owned(),
            leading_trivia: vec![Trivia {
                kind: TriviaKind::Whitespace,
                span: Span::new(0, 1).expect("range"),
                text: " ".to_owned(),
            }],
        };
        let lexed = LexOutput {
            tokens: vec![token],
            diagnostics: vec![Diagnostic {
                severity: DiagnosticSeverity::Error,
                code: "TSQL_LEX_BAD".to_owned(),
                message: "bad".to_owned(),
                span: Some(Span::new(1, 4).expect("range")),
            }],
        };

        let normalized = NormalizedObservation::from_lexical_failure(&lexed);
        assert!(matches!(
            normalized.ast.batches[0].statements.as_slice(),
            [StatementFingerprint::Unknown { span: None }]
        ));
        assert_eq!(normalized.tokens[0].kind, "Unknown");
        assert_eq!(normalized.tokens[0].leading_trivia[0].kind, "Whitespace");
        assert_eq!(normalized.diagnostics[0].code, "LEX_BAD");

        let empty = NormalizedObservation::from_lexical_failure(&LexOutput {
            tokens: Vec::new(),
            diagnostics: Vec::new(),
        });
        assert_eq!(empty.ast.batches[0].span, Span::empty(0).into());
    }

    #[test]
    fn review_validation_covers_each_missing_approval_field() {
        let mut pending = review();
        pending.status = ReviewStatus::Pending;
        assert!(pending
            .validate()
            .unwrap_err()
            .to_string()
            .contains("approved"));

        for field in 0..5 {
            let mut incomplete = review();
            match field {
                0 => incomplete.license_review_id.clear(),
                1 => incomplete.privacy_review_id.clear(),
                2 => incomplete.ip_review_id.clear(),
                3 => incomplete.reviewers.clear(),
                4 => incomplete.reviewers[0].clear(),
                _ => unreachable!(),
            }
            assert!(incomplete
                .validate()
                .expect_err("review is incomplete")
                .to_string()
                .contains("review"));
        }
    }

    #[test]
    fn snapshot_validation_rejects_every_identity_drift() {
        let case = case();
        for drift in 0..11 {
            let mut invalid = snapshot(&case);
            match drift {
                0 => invalid.manifest.schema_version += 1,
                1 => invalid.manifest.profile_version = 0,
                2 => invalid.manifest.profile_id.clear(),
                3 => invalid.manifest.normalizer_revision.clear(),
                4 => invalid.manifest.corpus_revision.clear(),
                5 => invalid.manifest.generated_at_utc.clear(),
                6 => invalid.manifest.case_id = "other".to_owned(),
                7 => invalid.manifest.dialect = "sqlserver-2022".to_owned(),
                8 => invalid.manifest.source_sha256 = "wrong".to_owned(),
                9 => {
                    invalid.observation.ast.batches[0].statements[0] =
                        StatementFingerprint::Unknown { span: None };
                }
                10 => invalid.manifest.review.status = ReviewStatus::Rejected,
                _ => unreachable!(),
            }
            assert!(invalid.validate(&case).is_err(), "drift {drift} accepted");
        }
        snapshot(&case)
            .validate(&case)
            .expect("unchanged reviewed snapshot is valid");
    }

    #[test]
    fn comparison_and_rendering_cover_match_mismatch_and_missing_snapshot() {
        let case = case();
        let expected = snapshot(&case);
        let harness = DifferentialHarness::new(
            StaticSubject(expected.observation.clone()),
            StaticSnapshots(expected.clone()),
        );
        assert_eq!(
            harness.compare(&case).expect("match"),
            ComparisonOutcome::Match
        );
        assert!(ComparisonOutcome::Match
            .render(&case)
            .expect("render match")
            .starts_with("MATCH "));

        let mut actual = expected.observation.clone();
        actual.ast.batches[0].statements[0] = StatementFingerprint::Unknown { span: None };
        let mismatch =
            DifferentialHarness::new(StaticSubject(actual), StaticSnapshots(expected.clone()))
                .compare(&case)
                .expect("mismatch result");
        assert!(matches!(mismatch, ComparisonOutcome::Mismatch { .. }));
        assert!(mismatch
            .render(&case)
            .expect("render mismatch")
            .contains("MISMATCH coverage-case (static)"));

        let error = DifferentialHarness::new(FailingSubject, StaticSnapshots(expected))
            .compare(&case)
            .expect_err("subject error must propagate");
        assert!(error.to_string().contains("subject failed"));

        let error = DifferentialHarness::new(StaticSubject(observation()), MissingSnapshotStore)
            .compare(&case)
            .expect_err("missing snapshot must fail");
        assert!(error.to_string().contains("missing snapshot"));
        assert!(FailingSubject.name().contains("failing"));
    }

    #[test]
    fn dialect_and_diagnostic_helpers_cover_supported_and_unsupported_values() {
        assert_eq!(
            parse_dialect("sqlserver-2022").expect("supported"),
            dialect(SqlServerVersion::SqlServer2022)
        );
        assert!(parse_dialect("unknown").is_err());
        assert_eq!(
            normalize_diagnostic_code("TSQL_PARSER_EXPECTED"),
            "PARSER_EXPECTED"
        );
        assert_eq!(normalize_diagnostic_code("CUSTOM"), "CUSTOM");
        assert_eq!(
            dialect_id(&dialect(SqlServerVersion::SqlServer2022)),
            "sqlserver-2022"
        );
        assert!(super::serialize_canonical(&FailingSerialization).is_err());
        assert!(super::serialize_pretty(&FailingSerialization, "test report").is_err());
    }
}
