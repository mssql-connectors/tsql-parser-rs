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
type JsonMutation = fn(&mut Value);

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
#[allow(clippy::too_many_lines)]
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
        [
            "comment-leading",
            "ddl-alter-index-maintenance",
            "ddl-alter-index-maintenance-malformed",
            "ddl-alter-index-set",
            "ddl-alter-index-set-malformed",
            "ddl-malformed-recovery",
            "ddl-object-storage",
            "ddl-programs",
            "ddl-schema-transfer-object",
            "ddl-security-principals",
            "ddl-table-core",
            "ddl-temporal-2025",
            "ddl-triggers",
            "ddl-view-synonym-type",
            "delete-cte-hints",
            "delete-current-of-unsupported",
            "delete-join-output",
            "insert-default-values",
            "insert-exec-source",
            "insert-output",
            "insert-output-into",
            "insert-select",
            "insert-table-variable",
            "insert-top-cte-option",
            "insert-values-malformed",
            "insert-values-multi",
            "insert-values-single",
            "merge-all-actions",
            "merge-derived-source",
            "merge-hint-before-alias",
            "merge-malformed-action",
            "merge-missing-terminator",
            "merge-values-source",
            "openjson-malformed-column-2025",
            "openjson-malformed-empty-with-2022",
            "openjson-rowsets-2022",
            "openjson-rowsets-2025",
            "procedural-batches",
            "procedural-control-flow",
            "procedural-conversation-timer",
            "procedural-conversation-timer-malformed",
            "procedural-cursors",
            "procedural-execute-at",
            "procedural-execute-dynamic",
            "procedural-execute-malformed",
            "procedural-execute-named-default",
            "procedural-execute-output",
            "procedural-execute-parameters",
            "procedural-execute-positional",
            "procedural-execute-return",
            "procedural-insert-exec",
            "procedural-malformed-recovery",
            "procedural-nesting-comments",
            "procedural-transactions",
            "procedural-transactions-forms",
            "procedural-transactions-malformed",
            "procedural-try-catch",
            "procedural-variables",
            "procedural-waitfor-goto",
            "query-cte-sets",
            "query-functions-case-cast",
            "query-joins-apply",
            "query-malformed-recovery",
            "query-offset-for-option",
            "query-operators",
            "query-pivot-unpivot",
            "query-predicates-subqueries",
            "query-projection-tails",
            "query-window-functions",
            "security-permission-classes",
            "security-permission-invalid-class",
            "security-permissions",
            "select-literal",
            "specialized-backup",
            "specialized-bulk-import",
            "specialized-bulk-native",
            "specialized-database-session",
            "specialized-external-objects",
            "specialized-graph",
            "specialized-malformed-recovery",
            "specialized-restore",
            "specialized-system-utility",
            "specialized-truncate-invalid",
            "specialized-types-2025",
            "specialized-use-invalid",
            "specialized-use-truncate",
            "unterminated-string",
            "update-assignments",
            "update-comments-trivia",
            "update-malformed-recovery",
            "vector-search-ai-generate-embeddings",
            "vector-search-approximate-top",
            "vector-search-force-ann-only",
            "vector-search-legacy-top-n",
            "vector-search-malformed-ai-generate-embeddings",
            "vector-search-malformed-metric",
            "vector-search-malformed-missing-argument",
            "vector-search-malformed-negative-top-n",
            "vector-search-malformed-subquery-similar-to",
            "vector-search-malformed-table-hint-after-alias",
            "vector-search-qualified-column",
            "vector-search-similar-to-function",
            "vector-search-similar-to-literal",
            "vector-search-table-empty-name-part",
            "vector-search-table-function",
            "vector-search-table-hint",
            "vector-search-table-variable",
        ]
    );
    assert_eq!(loaded.verification_report().fixture_count, 107);
}

#[test]
fn fixture_review_rejects_whitespace_only_reviewer() {
    let corpus = TempCorpus::copy_committed();
    update_json(&corpus.fixture("select-literal"), |value| {
        value["review"]["reviewers"][0] = "\t ".into();
    });
    expect_error_contains(Corpus::load(corpus.manifest()), "review");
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
        value["observation"]["ast"]["batches"][0]["statements"][0]["items"][0]["expression"]
            ["text"] = "2".into();
    });

    expect_error_contains(Corpus::load(corpus.manifest()), "observation hash drift");
}

#[test]
fn snapshot_profile_drift_is_reported() {
    let corpus = TempCorpus::copy_committed();
    update_json(&corpus.snapshot("select-literal"), |value| {
        value["manifest"]["profile_version"] = 99.into();
    });

    expect_error_contains(
        Corpus::load(corpus.manifest()),
        "normalization profile drift",
    );
}

#[test]
fn generic_importer_rejects_unapproved_packages() {
    let package = approved_package();

    let mut unapproved = package;
    unapproved.manifest.review.status = ReviewStatus::Pending;
    let error = ApprovedFixtureImporter
        .import(unapproved)
        .expect_err("pending external package must not be imported");
    assert!(error.to_string().contains("not approved"));
}

fn approved_package() -> ImportPackage {
    ImportPackage {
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
                status: ReviewStatus::Approved,
                license_review_id: "license".to_owned(),
                privacy_review_id: "privacy".to_owned(),
                ip_review_id: "ip".to_owned(),
                reviewers: vec!["reviewer".to_owned()],
            },
        },
        sql: "SELECT 1;\n".to_owned(),
    }
}

#[test]
fn generic_importer_validates_every_public_import_contract_field() {
    let valid = ApprovedFixtureImporter
        .import(approved_package())
        .expect("approved package should import");
    valid
        .clone()
        .into_comparison_case()
        .expect("validated fixture should convert to a public request");

    for mutation in 0..9 {
        let mut package = approved_package();
        match mutation {
            0 => package.manifest.schema_version = 99,
            1 => package.manifest.sql_file = "../outside.sql".to_owned(),
            2 => package.manifest.case_id.clear(),
            3 => package.manifest.profile_id.clear(),
            4 => package.manifest.profile_version = 0,
            5 => package.manifest.corpus_revision.clear(),
            6 => package.manifest.dialect = "unknown".to_owned(),
            7 => package.manifest.source_sha256 = "wrong".to_owned(),
            8 => package.manifest.review.ip_review_id.clear(),
            _ => unreachable!(),
        }
        assert!(
            ApprovedFixtureImporter.import(package).is_err(),
            "invalid import mutation {mutation} was accepted"
        );
    }
}

#[test]
fn corpus_index_rejects_empty_and_unsafe_metadata() {
    let cases = [
        ("corpus_id", " ".into(), "corpus ID"),
        ("corpus_revision", " ".into(), "corpus revision"),
        ("fixtures", Value::Array(Vec::new()), "corpus contains"),
        (
            "fixtures",
            Value::Array(vec![Value::String("../outside.json".to_owned())]),
            "unsafe relative path",
        ),
    ];
    for (field, replacement, needle) in cases {
        let corpus = TempCorpus::copy_committed();
        update_json(&corpus.manifest(), |value| {
            value[field] = replacement.clone();
        });
        expect_error_contains(Corpus::load(corpus.manifest()), needle);
    }
}

#[test]
fn fixture_manifests_reject_schema_identity_path_and_profile_drift() {
    let mutations: [(JsonMutation, &str); 8] = [
        (|v| v["schema_version"] = 99.into(), "fixture schema"),
        (|v| v["case_id"] = " ".into(), "case ID"),
        (|v| v["sql_file"] = "../outside.sql".into(), "unsafe"),
        (
            |v| v["snapshot_file"] = "snapshots\\select-literal.json".into(),
            "unsafe",
        ),
        (|v| v["profile_id"] = " ".into(), "profile ID"),
        (|v| v["profile_version"] = 0.into(), "positive"),
        (|v| v["corpus_revision"] = "other".into(), "revision drift"),
        (|v| v["dialect"] = "unknown".into(), "dialect"),
    ];
    for (update, needle) in mutations {
        let corpus = TempCorpus::copy_committed();
        update_json(&corpus.fixture("select-literal"), update);
        expect_error_contains(Corpus::load(corpus.manifest()), needle);
    }
}

#[test]
fn corpus_detects_duplicate_case_source_and_snapshot_identities() {
    let mutations: [(JsonMutation, &str); 3] = [
        (
            |v| v["case_id"] = "comment-leading".into(),
            "duplicate fixture case ID",
        ),
        (
            |v| v["sql_file"] = "sql/comment-leading.sql".into(),
            "duplicate SQL path",
        ),
        (
            |v| v["snapshot_file"] = "snapshots/comment-leading.json".into(),
            "duplicate snapshot path",
        ),
    ];
    for (update, needle) in mutations {
        let corpus = TempCorpus::copy_committed();
        update_json(&corpus.fixture("select-literal"), update);
        expect_error_contains(Corpus::load(corpus.manifest()), needle);
    }
}

#[test]
fn snapshot_manifest_rejects_profile_provenance_acceptance_and_identity_drift() {
    let mutations: [(JsonMutation, &str); 5] = [
        (
            |v| v["manifest"]["corpus_revision"] = "other".into(),
            "snapshot corpus revision drift",
        ),
        (
            |v| v["manifest"]["expected_acceptance"] = "rejected".into(),
            "expected acceptance drift",
        ),
        (
            |v| v["manifest"]["source_sha256"] = "wrong".into(),
            "snapshot source identity drift",
        ),
        (
            |v| v["manifest"]["dialect"] = "sqlserver-2022".into(),
            "dialect drift",
        ),
        (
            |v| {
                v["manifest"]["case_id"] = "other".into();
            },
            "case ID drift",
        ),
    ];
    for (update, needle) in mutations {
        let corpus = TempCorpus::copy_committed();
        update_json(&corpus.snapshot("select-literal"), update);
        expect_error_contains(Corpus::load(corpus.manifest()), needle);
    }
}

#[test]
fn corpus_rejects_missing_unexpected_and_non_json_inventory_entries() {
    let missing = TempCorpus::copy_committed();
    fs::remove_file(missing.root.join("sql/select-literal.sql")).expect("remove indexed SQL");
    expect_error_contains(Corpus::load(missing.manifest()), "resolve corpus path");

    let unexpected = TempCorpus::copy_committed();
    fs::write(unexpected.root.join("sql/readme.txt"), "not SQL").expect("write unexpected file");
    expect_error_contains(Corpus::load(unexpected.manifest()), "unexpected file");

    let nested = TempCorpus::copy_committed();
    fs::create_dir(nested.root.join("snapshots/nested")).expect("create nested directory");
    fs::write(nested.root.join("snapshots/nested/unlisted.json"), "{}").expect("write nested file");
    expect_error_contains(Corpus::load(nested.manifest()), "unlisted corpus file");
}

#[test]
fn corpus_read_and_json_failures_are_actionable() {
    let missing = TempCorpus::copy_committed();
    fs::remove_file(missing.manifest()).expect("remove manifest");
    expect_error_contains(Corpus::load(missing.manifest()), "read corpus index");

    let snapshot = TempCorpus::copy_committed();
    fs::write(snapshot.snapshot("select-literal"), "{").expect("write malformed snapshot");
    expect_error_contains(
        Corpus::load(snapshot.manifest()),
        "malformed frozen snapshot",
    );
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
            .fixtures()
            .iter()
            .find(|fixture| fixture.manifest.case_id == "select-literal")
            .expect("select fixture")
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
    let corpus =
        Corpus::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"))
            .expect("load committed corpus");
    let fixture = corpus
        .fixtures()
        .iter()
        .find(|fixture| fixture.manifest.case_id == "select-literal")
        .expect("select fixture")
        .clone();
    let case = fixture
        .to_comparison_case()
        .expect("validated fixture should convert");
    let mut actual = fixture.snapshot.observation.clone();
    actual.ast.batches[0].statements[0] =
        tsql_differential::StatementFingerprint::Unknown { span: None };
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
    assert!(report.contains("\"unknown\""));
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
