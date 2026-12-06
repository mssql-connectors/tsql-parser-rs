mod corpus;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tsql_api::{EngineError, LexOutput, ParseOutput};
use tsql_model::{
    Batch, Dialect, Expression, GoSeparator, Identifier, Name, OrderByItem, SelectItem,
    SelectStatement, Source, Span, Statement,
};

pub use corpus::{
    ApprovedFixtureImporter, Corpus, CorpusIndex, FixtureImportManifest, FixtureImporter,
    FixtureManifest, ImportPackage, LoadedFixture, ProvenanceClassification, ReviewedSqlFixture,
    VerificationReport,
};

pub const SNAPSHOT_SCHEMA_VERSION: u32 = 2;
pub const IMPORT_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComparisonCase {
    pub id: String,
    pub source: Source,
    pub dialect: Dialect,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TriviaFingerprint {
    pub kind: String,
    pub text: String,
    pub start: usize,
    pub end: usize,
}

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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AstFingerprint {
    pub batches: Vec<BatchFingerprint>,
    pub span: SpanFingerprint,
}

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
}

impl From<&Expression> for ExpressionFingerprint {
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
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SelectItemFingerprint {
    pub expression: ExpressionFingerprint,
    pub span: SpanFingerprint,
}

impl From<&SelectItem> for SelectItemFingerprint {
    fn from(item: &SelectItem) -> Self {
        Self {
            expression: (&item.expression).into(),
            span: item.span.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OrderByItemFingerprint {
    pub expression: ExpressionFingerprint,
    pub span: SpanFingerprint,
}

impl From<&OrderByItem> for OrderByItemFingerprint {
    fn from(item: &OrderByItem) -> Self {
        Self {
            expression: (&item.expression).into(),
            span: item.span.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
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
        items: Vec<SelectItemFingerprint>,
        from: Option<NameFingerprint>,
        where_clause: Option<ExpressionFingerprint>,
        order_by: Vec<OrderByItemFingerprint>,
        span: SpanFingerprint,
    },
}

impl From<&Statement> for StatementFingerprint {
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
        }
    }
}

impl From<&SelectStatement> for StatementFingerprint {
    fn from(statement: &SelectStatement) -> Self {
        Self::Select {
            items: statement
                .items
                .iter()
                .map(SelectItemFingerprint::from)
                .collect(),
            from: statement.from.as_ref().map(NameFingerprint::from),
            where_clause: statement
                .where_clause
                .as_ref()
                .map(ExpressionFingerprint::from),
            order_by: statement
                .order_by
                .iter()
                .map(OrderByItemFingerprint::from)
                .collect(),
            span: statement.span.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticFingerprint {
    pub severity: String,
    pub code: String,
    pub start: Option<usize>,
    pub end: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedObservation {
    pub ast: AstFingerprint,
    pub tokens: Vec<TokenFingerprint>,
    pub diagnostics: Vec<DiagnosticFingerprint>,
}

impl NormalizedObservation {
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

    #[must_use]
    pub fn from_lexical_failure(lexed: &LexOutput) -> Self {
        let source_len = lexed.tokens.last().map_or(0, |token| token.span.end);
        Self {
            ast: AstFingerprint {
                batches: vec![BatchFingerprint {
                    statements: vec![StatementFingerprint::Unknown { span: None }],
                    separator: None,
                    span: Span::new(0, source_len)
                        .expect("token offsets preserve order")
                        .into(),
                }],
                span: Span::new(0, source_len)
                    .expect("token offsets preserve order")
                    .into(),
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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Pending,
    Approved,
    Rejected,
}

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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedAcceptance {
    Accepted,
    Rejected,
    Unsupported,
}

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
        if self.manifest.schema_version != SNAPSHOT_SCHEMA_VERSION {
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

pub trait Subject: Send + Sync {
    fn name(&self) -> &'static str;

    /// Produces a normalized observation for one comparison case.
    ///
    /// # Errors
    ///
    /// Returns an error when the subject cannot run.
    fn observe(&self, case: &ComparisonCase) -> Result<NormalizedObservation, EngineError>;
}

pub trait SnapshotStore: Send + Sync {
    /// Loads one snapshot from the committed public compatibility dataset.
    ///
    /// # Errors
    ///
    /// Returns an error when the snapshot is absent, unreadable, or malformed.
    fn load(&self, case: &ComparisonCase) -> Result<FrozenSnapshot, EngineError>;
}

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

pub struct DifferentialHarness<S, R> {
    subject: S,
    snapshots: R,
}

impl<S: Subject, R: SnapshotStore> DifferentialHarness<S, R> {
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

pub struct MissingSnapshotStore;

impl SnapshotStore for MissingSnapshotStore {
    fn load(&self, case: &ComparisonCase) -> Result<FrozenSnapshot, EngineError> {
        Err(snapshot_error(format!("missing snapshot for {}", case.id)))
    }
}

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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoundTripObservation {
    pub normalized_ast_equal: bool,
    pub diagnostics_equal: bool,
    pub format_idempotent: bool,
    pub generated_sql: String,
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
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
        Batch, BinaryOperator, Diagnostic, DiagnosticSeverity, Dialect, Expression, GoSeparator,
        Identifier, Literal, LiteralKind, Name, OrderByItem, Script, SelectItem, SelectStatement,
        Source, Span, SqlServerVersion, Statement, Token, TokenKind, Trivia, TriviaKind,
        UnaryOperator,
    };

    use super::{
        dialect_id, normalize_diagnostic_code, parse_dialect, sha256_hex, AstFingerprint,
        BatchFingerprint, ComparisonCase, ComparisonOutcome, DiagnosticFingerprint,
        DifferentialHarness, FrozenSnapshot, MissingSnapshotStore, NormalizedObservation,
        ReviewMetadata, ReviewStatus, SnapshotManifest, SnapshotStore, StatementFingerprint,
        Subject, TokenFingerprint, SNAPSHOT_SCHEMA_VERSION,
    };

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
                        items: Vec::new(),
                        from: None,
                        where_clause: None,
                        order_by: Vec::new(),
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
    fn normalizes_ast_token_trivia_and_diagnostics() {
        let span = Span::new(0, 1).expect("range");
        let output = ParseOutput {
            script: Script {
                batches: vec![Batch {
                    statements: vec![
                        Statement::Empty { span },
                        Statement::Unknown { span },
                        Statement::Select(SelectStatement {
                            items: Vec::new(),
                            from: None,
                            where_clause: None,
                            order_by: Vec::new(),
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
                StatementFingerprint::Select { .. }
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
                                expression: expression.clone(),
                                span,
                            }],
                            from: Some(name()),
                            where_clause: Some(expression),
                            order_by: vec![OrderByItem {
                                expression: literal(),
                                span,
                            }],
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
                        from: Some(_),
                        where_clause: Some(_),
                        order_by,
                        ..
                    }
                ] if order_by.len() == 1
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
