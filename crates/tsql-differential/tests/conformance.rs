use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;
use tsql_api::EngineError;
use tsql_differential::{
    ApprovedFixtureImporter, ComparisonCase, ComparisonOutcome, Corpus, DifferentialHarness,
    ExpectedAcceptance, FixtureImportManifest, FixtureImporter, FrozenSnapshot, ImportPackage,
    NormalizedObservation, ProvenanceClassification, ReviewMetadata, ReviewStatus,
    RoundTripSubject, SnapshotStore, Subject,
};
use tsql_model::{Dialect, Source};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

struct TempCorpus {
    root: PathBuf,
}

impl TempCorpus {
    fn copy_committed() -> Self {
        let root = std::env::temp_dir().join(format!(
            "tsql-differential-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
        fs::create_dir_all(&root).expect("temporary corpus root");
        copy_tree(&source, &root);
        Self { root }
    }

    fn manifest(&self) -> PathBuf {
        self.root.join("manifest.json")
    }

    fn fixture(&self, case: &str) -> PathBuf {
        self.root.join("fixtures").join(format!("{case}.json"))
    }

    fn snapshot(&self, case: &str) -> PathBuf {
        self.root.join("snapshots").join(format!("{case}.json"))
    }
}

impl Drop for TempCorpus {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).expect("remove temporary corpus");
    }
}

fn copy_tree(source: &Path, destination: &Path) {
    for entry in fs::read_dir(source).expect("read committed corpus directory") {
        let entry = entry.expect("read corpus entry");
        let target = destination.join(entry.file_name());
        if entry.file_type().expect("read entry type").is_dir() {
            fs::create_dir_all(&target).expect("create destination directory");
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy corpus file");
        }
    }
}

fn update_json(path: &Path, update: impl FnOnce(&mut Value)) {
    let mut value: Value =
        serde_json::from_str(&fs::read_to_string(path).expect("read JSON")).expect("parse JSON");
    update(&mut value);
    fs::write(
        path,
        serde_json::to_string_pretty(&value).expect("serialize JSON"),
    )
    .expect("write JSON");
}

fn expect_error_contains(result: Result<Corpus, EngineError>, needle: &str) {
    let error = result.expect_err("invalid corpus must fail closed");
    assert!(
        error.to_string().contains(needle),
        "expected {needle:?} in {error}"
    );
}

#[test]
fn committed_corpus_loads_in_case_order() {
    let corpus = TempCorpus::copy_committed();
    let loaded = Corpus::load(corpus.manifest()).expect("committed corpus should be valid");
    let case_ids: Vec<&str> = loaded
        .fixtures()
        .iter()
        .map(|fixture| fixture.manifest.case_id.as_str())
        .collect();

    assert_eq!(
        case_ids,
        ["comment-leading", "select-literal", "unterminated-string"]
    );
    assert_eq!(loaded.verification_report().fixture_count, 3);
}

#[test]
fn malformed_corpus_manifest_is_reported() {
    let corpus = TempCorpus::copy_committed();
    fs::write(corpus.manifest(), r#"{"schema_version":"#).expect("write malformed manifest");

    expect_error_contains(Corpus::load(corpus.manifest()), "malformed corpus index");
}

#[test]
fn malformed_fixture_manifest_is_reported() {
    let corpus = TempCorpus::copy_committed();
    fs::write(
        corpus.fixture("select-literal"),
        r#"{"case_id":"select-literal""#,
    )
    .expect("write malformed fixture manifest");

    expect_error_contains(
        Corpus::load(corpus.manifest()),
        "malformed fixture manifest",
    );
}

#[test]
fn unsupported_manifest_schema_is_reported() {
    let corpus = TempCorpus::copy_committed();
    update_json(&corpus.manifest(), |value| {
        value["schema_version"] = 99.into();
    });

    expect_error_contains(Corpus::load(corpus.manifest()), "unsupported corpus schema");
}

#[test]
fn unsupported_snapshot_schema_is_reported() {
    let corpus = TempCorpus::copy_committed();
    update_json(&corpus.snapshot("select-literal"), |value| {
        value["manifest"]["schema_version"] = 99.into();
    });

    expect_error_contains(
        Corpus::load(corpus.manifest()),
        "unsupported schema version",
    );
}

#[test]
fn unlisted_sql_is_reported_as_inventory_drift() {
    let corpus = TempCorpus::copy_committed();
    fs::write(corpus.root.join("sql/unlisted.sql"), "SELECT 2;\n").expect("write unlisted SQL");

    expect_error_contains(Corpus::load(corpus.manifest()), "unlisted corpus file");
}

#[test]
fn sql_checksum_drift_is_reported() {
    let corpus = TempCorpus::copy_committed();
    fs::write(corpus.root.join("sql/select-literal.sql"), "SELECT 2;\n").expect("tamper with SQL");

    expect_error_contains(Corpus::load(corpus.manifest()), "fixture source hash drift");
}

#[test]
fn unapproved_fixture_is_rejected() {
    let corpus = TempCorpus::copy_committed();
    update_json(&corpus.fixture("select-literal"), |value| {
        value["review"]["status"] = "pending".into();
    });

    expect_error_contains(Corpus::load(corpus.manifest()), "input is not approved");
}

#[test]
fn normalization_drift_is_reported() {
    let corpus = TempCorpus::copy_committed();
    update_json(&corpus.snapshot("select-literal"), |value| {
        value["observation"]["ast"]["statements"][0] = "select-with-drift".into();
    });

    expect_error_contains(Corpus::load(corpus.manifest()), "observation hash drift");
}

#[test]
fn snapshot_profile_drift_is_reported() {
    let corpus = TempCorpus::copy_committed();
    update_json(&corpus.snapshot("select-literal"), |value| {
        value["manifest"]["profile_version"] = 2.into();
    });

    expect_error_contains(
        Corpus::load(corpus.manifest()),
        "normalization profile drift",
    );
}

#[test]
fn generic_importer_rejects_unapproved_packages() {
    let package = ImportPackage {
        manifest: FixtureImportManifest {
            schema_version: tsql_differential::IMPORT_SCHEMA_VERSION,
            case_id: "imported".to_owned(),
            sql_file: "imported.sql".to_owned(),
            provenance_classification: ProvenanceClassification::ApprovedExternal,
            dialect: "sqlserver-2025".to_owned(),
            profile_id: "public-neutral-v1".to_owned(),
            profile_version: 1,
            corpus_revision: "reviewed-import-1".to_owned(),
            source_sha256: tsql_differential::sha256_hex(b"SELECT 1;\n"),
            expected_acceptance: ExpectedAcceptance::Accepted,
            review: ReviewMetadata {
                status: ReviewStatus::Pending,
                license_review_id: "license".to_owned(),
                privacy_review_id: "privacy".to_owned(),
                ip_review_id: "ip".to_owned(),
                reviewers: vec!["reviewer".to_owned()],
            },
        },
        sql: "SELECT 1;\n".to_owned(),
    };

    let error = ApprovedFixtureImporter
        .import(package)
        .expect_err("pending external package must not be imported");
    assert!(error.to_string().contains("not approved"));
}

struct LoadedSnapshots(FrozenSnapshot);

impl SnapshotStore for LoadedSnapshots {
    fn load(&self, _case: &ComparisonCase) -> Result<FrozenSnapshot, EngineError> {
        Ok(self.0.clone())
    }
}

struct StaticSubject {
    observation: NormalizedObservation,
}

impl Subject for StaticSubject {
    fn name(&self) -> &'static str {
        "test-subject"
    }

    fn observe(&self, _case: &ComparisonCase) -> Result<NormalizedObservation, EngineError> {
        Ok(self.observation.clone())
    }
}

#[test]
fn comparison_harness_reports_normalized_matches() {
    let fixture =
        Corpus::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"))
            .expect("load committed corpus")
            .fixtures()[1]
            .clone();
    let case = fixture
        .to_comparison_case()
        .expect("validated fixture should convert");
    let outcome = DifferentialHarness::new(
        StaticSubject {
            observation: fixture.snapshot.observation.clone(),
        },
        LoadedSnapshots(fixture.snapshot),
    )
    .compare(&case)
    .expect("valid snapshot should compare");

    assert_eq!(outcome, ComparisonOutcome::Match);
}

#[test]
fn comparison_report_preserves_expected_and_actual_sides() {
    let fixture =
        Corpus::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"))
            .expect("load committed corpus")
            .fixtures()[1]
            .clone();
    let case = fixture
        .to_comparison_case()
        .expect("validated fixture should convert");
    let mut actual = fixture.snapshot.observation.clone();
    actual.ast.statements[0] = "different".to_owned();
    let outcome = DifferentialHarness::new(
        StaticSubject {
            observation: actual,
        },
        LoadedSnapshots(fixture.snapshot),
    )
    .compare(&case)
    .expect("valid snapshot should compare");

    assert!(matches!(outcome, ComparisonOutcome::Mismatch { .. }));
    let report = outcome
        .render(&case)
        .expect("normal observations should render");
    assert!(report.contains("--- expected"));
    assert!(report.contains("+++ actual"));
    assert!(report.contains("\"select\""));
    assert!(report.contains("\"different\""));
}

struct UnsupportedRoundTrip;

impl RoundTripSubject for UnsupportedRoundTrip {
    fn round_trip(
        &self,
        _source: &Source,
        _dialect: &Dialect,
    ) -> Result<tsql_differential::RoundTripObservation, EngineError> {
        Err(EngineError::Unsupported("generator"))
    }
}

#[test]
fn round_trip_contract_fails_explicitly_without_generator() {
    let error = UnsupportedRoundTrip
        .round_trip(
            &Source::new("round-trip", "round-trip.sql", "SELECT 1;"),
            &Dialect::sql_server(tsql_model::SqlServerVersion::SqlServer2025),
        )
        .expect_err("placeholder must not fabricate round-trip success");

    assert_eq!(error, EngineError::Unsupported("generator"));
}
