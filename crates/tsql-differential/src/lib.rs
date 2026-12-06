mod corpus;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tsql_api::{EngineError, LexOutput, ParseOutput};
use tsql_model::{Dialect, Source, Statement};

pub use corpus::{
    ApprovedFixtureImporter, Corpus, CorpusIndex, FixtureImportManifest, FixtureImporter,
    FixtureManifest, ImportPackage, LoadedFixture, ProvenanceClassification, ReviewedSqlFixture,
    VerificationReport,
};

pub const SNAPSHOT_SCHEMA_VERSION: u32 = 1;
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
    pub statements: Vec<String>,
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
                statements: output
                    .script
                    .statements
                    .iter()
                    .map(|statement| match statement {
                        Statement::Empty { .. } => "empty",
                        Statement::Unknown { .. } => "unknown",
                        Statement::Select(_) => "select",
                    })
                    .map(str::to_owned)
                    .collect(),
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
        Self {
            ast: AstFingerprint {
                statements: vec!["unknown".to_owned()],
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
        let canonical = serde_json::to_vec(self).map_err(|error| {
            EngineError::InvalidInput(format!("snapshot serialization: {error}"))
        })?;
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
                let expected = serde_json::to_string_pretty(expected)
                    .map_err(|error| snapshot_error(format!("expected report: {error}")))?;
                let actual = serde_json::to_string_pretty(actual)
                    .map_err(|error| snapshot_error(format!("actual report: {error}")))?;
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
