use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tsql_api::{EngineError, ParseOutput};
use tsql_model::{Dialect, Source};

pub const SNAPSHOT_SCHEMA_VERSION: u32 = 1;
pub const IMPORT_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComparisonCase {
    pub id: String,
    pub source: Source,
    pub dialect: Dialect,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TokenFingerprint {
    pub kind: String,
    pub text: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DiagnosticFingerprint {
    pub severity: String,
    pub code: String,
    pub start: Option<usize>,
    pub end: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct NormalizedObservation {
    pub tokens: Vec<TokenFingerprint>,
    pub statements: Vec<String>,
    pub diagnostics: Vec<DiagnosticFingerprint>,
}

impl NormalizedObservation {
    #[must_use]
    pub fn from_parse(output: &ParseOutput, tokens: Vec<TokenFingerprint>) -> Self {
        Self {
            tokens,
            statements: output
                .script
                .statements
                .iter()
                .map(|statement| format!("{statement:?}"))
                .collect(),
            diagnostics: output
                .diagnostics
                .iter()
                .map(|diagnostic| DiagnosticFingerprint {
                    severity: format!("{:?}", diagnostic.severity),
                    code: diagnostic.code.clone(),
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Pending,
    Approved,
    Rejected,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReviewMetadata {
    pub status: ReviewStatus,
    pub license_review_id: String,
    pub privacy_review_id: String,
    pub reviewers: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SnapshotManifest {
    pub schema_version: u32,
    pub profile_id: String,
    pub profile_version: u32,
    pub case_id: String,
    pub dialect: String,
    pub source_sha256: String,
    pub observation_sha256: String,
    pub corpus_revision: String,
    pub normalizer_revision: String,
    pub generated_at_utc: String,
    pub review: ReviewMetadata,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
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
            || self.manifest.profile_id.is_empty()
            || self.manifest.normalizer_revision.is_empty()
            || self.manifest.corpus_revision.is_empty()
            || self.manifest.generated_at_utc.is_empty()
        {
            return Err(snapshot_error("incomplete profile or provenance metadata"));
        }
        if self.manifest.case_id != case.id {
            return Err(snapshot_error("case ID drift"));
        }
        let dialect = format!("{:?}", case.dialect.sql_server_version);
        if self.manifest.dialect != dialect {
            return Err(snapshot_error("dialect drift"));
        }
        if self.manifest.source_sha256 != sha256_hex(case.source.text.as_bytes()) {
            return Err(snapshot_error("source hash drift"));
        }
        if self.manifest.observation_sha256 != self.observation.sha256()? {
            return Err(snapshot_error("observation hash drift"));
        }

        let review = &self.manifest.review;
        if review.status != ReviewStatus::Approved {
            return Err(snapshot_error("snapshot is not approved"));
        }
        if review.license_review_id.is_empty()
            || review.privacy_review_id.is_empty()
            || review.reviewers.is_empty()
            || review.reviewers.iter().any(String::is_empty)
        {
            return Err(snapshot_error("incomplete license/privacy review"));
        }

        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FixtureImportManifest {
    pub schema_version: u32,
    pub case_id: String,
    pub sql_file: String,
    pub dialect: String,
    pub corpus_profile: String,
    pub corpus_revision: String,
    pub source_sha256: String,
    pub allowlist_entry: String,
    pub generated_at_utc: String,
    pub review: ReviewMetadata,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReviewedSqlFixture {
    pub manifest: FixtureImportManifest,
    pub sql: String,
}

impl ReviewedSqlFixture {
    /// Validates the SQL-only fixture import contract and its approval metadata.
    ///
    /// # Errors
    ///
    /// Returns an error for unapproved data, drift, or missing provenance.
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.manifest.schema_version != IMPORT_SCHEMA_VERSION {
            return Err(snapshot_error("unsupported fixture import schema"));
        }
        if !Path::new(&self.manifest.sql_file)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("sql"))
            || self.manifest.sql_file.contains('\\')
            || self.manifest.sql_file.contains("..")
            || self.manifest.case_id.is_empty()
            || self.manifest.dialect.is_empty()
            || self.manifest.corpus_profile.is_empty()
            || self.manifest.corpus_revision.is_empty()
            || self.manifest.allowlist_entry.is_empty()
            || self.manifest.generated_at_utc.is_empty()
        {
            return Err(snapshot_error("invalid fixture import manifest"));
        }
        if self.manifest.source_sha256 != sha256_hex(self.sql.as_bytes()) {
            return Err(snapshot_error("fixture source hash drift"));
        }

        let review = &self.manifest.review;
        if review.status != ReviewStatus::Approved
            || review.license_review_id.is_empty()
            || review.privacy_review_id.is_empty()
            || review.reviewers.is_empty()
            || review.reviewers.iter().any(String::is_empty)
        {
            return Err(snapshot_error("fixture is not fully reviewed"));
        }

        Ok(())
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

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn snapshot_error(message: impl Into<String>) -> EngineError {
    EngineError::InvalidInput(format!("compatibility snapshot: {}", message.into()))
}

#[cfg(test)]
mod tests {
    use tsql_api::EngineError;
    use tsql_model::{Dialect, Source, SqlServerVersion};

    use super::{
        sha256_hex, ComparisonCase, ComparisonOutcome, DifferentialHarness, FixtureImportManifest,
        FrozenSnapshot, MissingSnapshotStore, NormalizedObservation, ReviewMetadata, ReviewStatus,
        ReviewedSqlFixture, SnapshotManifest, SnapshotStore, Subject, IMPORT_SCHEMA_VERSION,
        SNAPSHOT_SCHEMA_VERSION,
    };

    struct StaticSubject {
        name: &'static str,
        matches: bool,
    }

    impl Subject for StaticSubject {
        fn name(&self) -> &'static str {
            self.name
        }

        fn observe(&self, _case: &ComparisonCase) -> Result<NormalizedObservation, EngineError> {
            Ok(observation(if self.matches {
                "statement"
            } else {
                "other"
            }))
        }
    }

    struct StaticSnapshots(FrozenSnapshot);

    impl SnapshotStore for StaticSnapshots {
        fn load(&self, _case: &ComparisonCase) -> Result<FrozenSnapshot, EngineError> {
            Ok(self.0.clone())
        }
    }

    fn case() -> ComparisonCase {
        ComparisonCase {
            id: "smoke".to_owned(),
            source: Source::new("smoke", "smoke.sql", "SELECT 1;"),
            dialect: Dialect::sql_server(SqlServerVersion::SqlServer2025),
        }
    }

    fn observation(statement: &str) -> NormalizedObservation {
        NormalizedObservation {
            tokens: Vec::new(),
            statements: vec![statement.to_owned()],
            diagnostics: Vec::new(),
        }
    }

    fn review(status: ReviewStatus) -> ReviewMetadata {
        ReviewMetadata {
            status,
            license_review_id: "license-1".to_owned(),
            privacy_review_id: "privacy-1".to_owned(),
            reviewers: vec!["reviewer".to_owned()],
        }
    }

    fn snapshot(case: &ComparisonCase) -> FrozenSnapshot {
        let observation = observation("statement");
        FrozenSnapshot {
            manifest: SnapshotManifest {
                schema_version: SNAPSHOT_SCHEMA_VERSION,
                profile_id: "compatibility-v1".to_owned(),
                profile_version: 1,
                case_id: case.id.clone(),
                dialect: "SqlServer2025".to_owned(),
                source_sha256: sha256_hex(case.source.text.as_bytes()),
                observation_sha256: observation.sha256().expect("hash should serialize"),
                corpus_revision: "corpus-1".to_owned(),
                normalizer_revision: "normalizer-1".to_owned(),
                generated_at_utc: "2026-01-01T00:00:00Z".to_owned(),
                review: review(ReviewStatus::Approved),
            },
            observation,
        }
    }

    #[test]
    fn harness_reports_normalized_matches() {
        let case = case();
        let harness = DifferentialHarness::new(
            StaticSubject {
                name: "subject",
                matches: true,
            },
            StaticSnapshots(snapshot(&case)),
        );
        assert_eq!(
            harness.compare(&case).expect("comparison should run"),
            ComparisonOutcome::Match
        );
    }

    #[test]
    fn harness_preserves_both_sides_of_a_mismatch() {
        let case = case();
        let harness = DifferentialHarness::new(
            StaticSubject {
                name: "subject",
                matches: false,
            },
            StaticSnapshots(snapshot(&case)),
        );
        assert!(matches!(
            harness.compare(&case).expect("comparison should run"),
            ComparisonOutcome::Mismatch { .. }
        ));
    }

    #[test]
    fn snapshot_hash_drift_fails_closed() {
        let case = case();
        let mut snapshot = snapshot(&case);
        snapshot.manifest.source_sha256 = "tampered".to_owned();

        let error = DifferentialHarness::new(
            StaticSubject {
                name: "subject",
                matches: true,
            },
            StaticSnapshots(snapshot),
        )
        .compare(&case)
        .expect_err("source drift must not become a comparison result");

        assert!(error.to_string().contains("source hash drift"));
    }

    #[test]
    fn unapproved_snapshot_fails_closed() {
        let case = case();
        let mut snapshot = snapshot(&case);
        snapshot.manifest.review.status = ReviewStatus::Pending;

        let error = DifferentialHarness::new(
            StaticSubject {
                name: "subject",
                matches: true,
            },
            StaticSnapshots(snapshot),
        )
        .compare(&case)
        .expect_err("unapproved data must not reach comparison");

        assert!(error.to_string().contains("not approved"));
    }

    #[test]
    fn missing_snapshot_returns_an_explicit_error() {
        let error = MissingSnapshotStore
            .load(&case())
            .expect_err("the committed snapshot must be present");
        assert!(error.to_string().contains("missing snapshot"));
    }

    #[test]
    fn reviewed_sql_fixture_contract_accepts_only_approved_inputs() {
        let sql = "SELECT 1;";
        let fixture = ReviewedSqlFixture {
            manifest: FixtureImportManifest {
                schema_version: IMPORT_SCHEMA_VERSION,
                case_id: "fixture-1".to_owned(),
                sql_file: "fixture-1.sql".to_owned(),
                dialect: "SqlServer2025".to_owned(),
                corpus_profile: "select-basics-v1".to_owned(),
                corpus_revision: "corpus-1".to_owned(),
                source_sha256: sha256_hex(sql.as_bytes()),
                allowlist_entry: "corpus-export-1".to_owned(),
                generated_at_utc: "2026-01-01T00:00:00Z".to_owned(),
                review: review(ReviewStatus::Approved),
            },
            sql: sql.to_owned(),
        };

        fixture
            .validate()
            .expect("reviewed SQL fixture should satisfy the import contract");
    }
}
