use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use tsql_api::EngineError;
use tsql_model::Source;

use crate::{
    parse_dialect, sha256_hex, snapshot_error, ComparisonCase, ExpectedAcceptance, FrozenSnapshot,
    ReviewMetadata, IMPORT_SCHEMA_VERSION,
};

/// Current serialized corpus-index schema.
pub const CORPUS_SCHEMA_VERSION: u32 = 1;

/// Root inventory for a reviewed corpus directory.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CorpusIndex {
    pub schema_version: u32,
    pub corpus_id: String,
    pub corpus_revision: String,
    pub fixtures: Vec<String>,
}

/// Approved origin classification recorded for each SQL fixture.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceClassification {
    HandAuthored,
    PublicReferenceDerived,
    CompatibilityMinimized,
    ApprovedExternal,
    Adversarial,
}

/// Manifest for one source and frozen observation inside the committed corpus.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureManifest {
    pub schema_version: u32,
    pub case_id: String,
    pub sql_file: String,
    pub snapshot_file: String,
    pub provenance_classification: ProvenanceClassification,
    pub dialect: String,
    pub profile_id: String,
    pub profile_version: u32,
    pub corpus_revision: String,
    pub source_sha256: String,
    pub expected_acceptance: ExpectedAcceptance,
    pub review: ReviewMetadata,
}

/// In-memory fixture after its manifest, source, and snapshot have validated.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoadedFixture {
    pub manifest: FixtureManifest,
    pub sql: String,
    pub snapshot: FrozenSnapshot,
}

impl LoadedFixture {
    /// Converts the validated fixture into a source-preserving comparison case.
    ///
    /// # Errors
    ///
    /// Returns an error if the fixture was constructed without validation.
    pub fn to_comparison_case(&self) -> Result<ComparisonCase, EngineError> {
        Ok(ComparisonCase {
            id: self.manifest.case_id.clone(),
            source: Source::new(
                self.manifest.case_id.clone(),
                self.manifest.sql_file.clone(),
                self.sql.clone(),
            ),
            dialect: parse_dialect(&self.manifest.dialect)?,
        })
    }
}

/// SQL-only import manifest accepted by a reviewed fixture producer.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureImportManifest {
    pub schema_version: u32,
    pub case_id: String,
    pub sql_file: String,
    pub provenance_classification: ProvenanceClassification,
    pub dialect: String,
    pub profile_id: String,
    pub profile_version: u32,
    pub corpus_revision: String,
    pub source_sha256: String,
    pub expected_acceptance: ExpectedAcceptance,
    pub review: ReviewMetadata,
}

/// Generic SQL-only package before approval and contract validation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportPackage {
    pub manifest: FixtureImportManifest,
    pub sql: String,
}

/// SQL-only fixture whose manifest and source passed import validation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReviewedSqlFixture {
    pub manifest: FixtureImportManifest,
    pub sql: String,
}

impl ReviewedSqlFixture {
    /// Validates an SQL-only package supplied by any reviewed import producer.
    ///
    /// # Errors
    ///
    /// Returns an error for unsafe paths, unapproved data, drift, or unsupported
    /// schema/profile values.
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.manifest.schema_version != IMPORT_SCHEMA_VERSION {
            return Err(snapshot_error("unsupported fixture import schema"));
        }
        validate_relative_sql_path(&self.manifest.sql_file)?;
        validate_nonempty("case ID", &self.manifest.case_id)?;
        validate_nonempty("profile ID", &self.manifest.profile_id)?;
        if self.manifest.profile_version == 0 {
            return Err(snapshot_error("fixture profile version must be positive"));
        }
        validate_nonempty("corpus revision", &self.manifest.corpus_revision)?;
        parse_dialect(&self.manifest.dialect)?;
        if self.manifest.source_sha256 != sha256_hex(self.sql.as_bytes()) {
            return Err(snapshot_error("fixture source hash drift"));
        }
        self.manifest.review.validate()
    }

    /// Converts a validated imported fixture into a comparison request.
    ///
    /// # Errors
    ///
    /// Returns an error if the fixture was constructed without validation.
    pub fn into_comparison_case(self) -> Result<ComparisonCase, EngineError> {
        self.validate()?;
        Ok(ComparisonCase {
            id: self.manifest.case_id.clone(),
            source: Source::new(self.manifest.case_id, self.manifest.sql_file, self.sql),
            dialect: parse_dialect(&self.manifest.dialect)?,
        })
    }
}

/// Boundary for reviewed producers that supply public SQL fixture values.
pub trait FixtureImporter: Send + Sync {
    /// Converts a generic, already-reviewed SQL-only package into a fixture.
    ///
    /// # Errors
    ///
    /// Returns an error when the package violates the public contract.
    fn import(&self, package: ImportPackage) -> Result<ReviewedSqlFixture, EngineError>;
}

/// Importer that validates every package before returning it as reviewed data.
pub struct ApprovedFixtureImporter;

impl FixtureImporter for ApprovedFixtureImporter {
    fn import(&self, package: ImportPackage) -> Result<ReviewedSqlFixture, EngineError> {
        let fixture = ReviewedSqlFixture {
            manifest: package.manifest,
            sql: package.sql,
        };
        fixture.validate()?;
        Ok(fixture)
    }
}

/// Stable counts identifying a successfully verified corpus load.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerificationReport {
    pub corpus_id: String,
    pub corpus_revision: String,
    pub fixture_count: usize,
}

impl VerificationReport {
    /// Renders a concise one-line success summary.
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "verified {} fixture(s) from {} revision {}",
            self.fixture_count, self.corpus_id, self.corpus_revision
        )
    }
}

/// Validated, deterministic view of all committed corpus fixtures.
#[derive(Clone, Debug)]
pub struct Corpus {
    index: CorpusIndex,
    fixtures: Vec<LoadedFixture>,
}

impl Corpus {
    /// Loads and validates a deterministic committed corpus index.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed JSON, duplicate cases, unsafe paths,
    /// unsupported schemas, unapproved inputs, or any provenance/hash drift.
    pub fn load(manifest_path: impl AsRef<Path>) -> Result<Self, EngineError> {
        let manifest_path = manifest_path.as_ref();
        let root = manifest_path
            .parent()
            .ok_or_else(|| snapshot_error("corpus manifest has no parent directory"))?;
        let index: CorpusIndex = read_json(manifest_path, "corpus index")?;
        if index.schema_version != CORPUS_SCHEMA_VERSION {
            return Err(snapshot_error(format!(
                "unsupported corpus schema version {}",
                index.schema_version
            )));
        }
        validate_nonempty("corpus ID", &index.corpus_id)?;
        validate_nonempty("corpus revision", &index.corpus_revision)?;

        let mut manifest_paths = index.fixtures.clone();
        manifest_paths.sort();
        if manifest_paths.is_empty() {
            return Err(snapshot_error("corpus contains no fixtures"));
        }
        for path in &manifest_paths {
            validate_relative_path(path, Some("json"))?;
        }
        ensure_exact_inventory(root, "fixtures", "json", &manifest_paths)?;

        let mut fixture_ids = BTreeSet::new();
        let mut source_paths = BTreeSet::new();
        let mut snapshot_paths = BTreeSet::new();
        let mut fixtures = Vec::with_capacity(manifest_paths.len());
        for relative in manifest_paths {
            let manifest: FixtureManifest =
                read_json(&resolve_relative(root, &relative)?, "fixture manifest")?;
            validate_fixture(&manifest, &index.corpus_revision)?;
            if !fixture_ids.insert(manifest.case_id.clone()) {
                return Err(snapshot_error(format!(
                    "duplicate fixture case ID {:?}",
                    manifest.case_id
                )));
            }
            if !source_paths.insert(manifest.sql_file.clone()) {
                return Err(snapshot_error(format!(
                    "duplicate SQL path {:?}",
                    manifest.sql_file
                )));
            }
            if !snapshot_paths.insert(manifest.snapshot_file.clone()) {
                return Err(snapshot_error(format!(
                    "duplicate snapshot path {:?}",
                    manifest.snapshot_file
                )));
            }

            let sql_path = resolve_relative(root, &manifest.sql_file)?;
            let sql = fs::read_to_string(&sql_path).map_err(|error| {
                snapshot_error(format!("read SQL fixture {}: {error}", sql_path.display()))
            })?;
            if manifest.source_sha256 != sha256_hex(sql.as_bytes()) {
                return Err(snapshot_error(format!(
                    "fixture source hash drift for {}",
                    manifest.case_id
                )));
            }
            let snapshot_path = resolve_relative(root, &manifest.snapshot_file)?;
            let snapshot: FrozenSnapshot = read_json(&snapshot_path, "frozen snapshot")?;
            validate_snapshot(&manifest, &snapshot, &sql)?;
            fixtures.push(LoadedFixture {
                manifest,
                sql,
                snapshot,
            });
        }
        fixtures.sort_by(|left, right| left.manifest.case_id.cmp(&right.manifest.case_id));
        ensure_exact_inventory(root, "sql", "sql", &source_paths)?;
        ensure_exact_inventory(root, "snapshots", "json", &snapshot_paths)?;

        Ok(Self { index, fixtures })
    }

    /// Returns fixtures sorted by case ID.
    #[must_use]
    pub fn fixtures(&self) -> &[LoadedFixture] {
        &self.fixtures
    }

    /// Returns identity and count data for the validated corpus inventory.
    #[must_use]
    pub fn verification_report(&self) -> VerificationReport {
        VerificationReport {
            corpus_id: self.index.corpus_id.clone(),
            corpus_revision: self.index.corpus_revision.clone(),
            fixture_count: self.fixtures.len(),
        }
    }
}

fn validate_fixture(manifest: &FixtureManifest, corpus_revision: &str) -> Result<(), EngineError> {
    if manifest.schema_version != IMPORT_SCHEMA_VERSION {
        return Err(snapshot_error(format!(
            "unsupported fixture schema version {}",
            manifest.schema_version
        )));
    }
    validate_nonempty("fixture case ID", &manifest.case_id)?;
    validate_relative_sql_path(&manifest.sql_file)?;
    validate_relative_path(&manifest.snapshot_file, Some("json"))?;
    validate_nonempty("profile ID", &manifest.profile_id)?;
    if manifest.profile_version == 0 {
        return Err(snapshot_error("fixture profile version must be positive"));
    }
    if manifest.corpus_revision != corpus_revision {
        return Err(snapshot_error(format!(
            "corpus revision drift for {}",
            manifest.case_id
        )));
    }
    parse_dialect(&manifest.dialect)?;
    manifest.review.validate()
}

fn validate_snapshot(
    fixture: &FixtureManifest,
    snapshot: &FrozenSnapshot,
    sql: &str,
) -> Result<(), EngineError> {
    let case = ComparisonCase {
        id: fixture.case_id.clone(),
        source: Source::new(fixture.case_id.clone(), fixture.sql_file.clone(), sql),
        dialect: parse_dialect(&fixture.dialect)?,
    };
    if snapshot.manifest.profile_id != fixture.profile_id
        || snapshot.manifest.profile_version != fixture.profile_version
    {
        return Err(snapshot_error(format!(
            "normalization profile drift for {}",
            fixture.case_id
        )));
    }
    if snapshot.manifest.corpus_revision != fixture.corpus_revision {
        return Err(snapshot_error(format!(
            "snapshot corpus revision drift for {}",
            fixture.case_id
        )));
    }
    if snapshot.manifest.expected_acceptance != fixture.expected_acceptance {
        return Err(snapshot_error(format!(
            "expected acceptance drift for {}",
            fixture.case_id
        )));
    }
    if snapshot.manifest.source_sha256 != fixture.source_sha256 {
        return Err(snapshot_error(format!(
            "snapshot source identity drift for {}",
            fixture.case_id
        )));
    }

    snapshot.validate(&case)?;
    Ok(())
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path, label: &str) -> Result<T, EngineError> {
    let bytes = fs::read(path)
        .map_err(|error| snapshot_error(format!("read {label} {}: {error}", path.display())))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| snapshot_error(format!("malformed {label} {}: {error}", path.display())))
}

fn resolve_relative(root: &Path, relative: &str) -> Result<PathBuf, EngineError> {
    validate_relative_path(relative, None)?;
    let canonical_root = fs::canonicalize(root).map_err(|error| {
        snapshot_error(format!("resolve corpus root {}: {error}", root.display()))
    })?;
    let candidate = fs::canonicalize(root.join(relative))
        .map_err(|error| snapshot_error(format!("resolve corpus path {relative:?}: {error}")))?;
    if !candidate.starts_with(&canonical_root) {
        return Err(snapshot_error(format!(
            "corpus path escapes root: {relative:?}"
        )));
    }
    Ok(candidate)
}

fn ensure_exact_inventory<I, S>(
    root: &Path,
    directory: &str,
    extension: &str,
    expected: I,
) -> Result<(), EngineError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let expected: BTreeSet<String> = expected
        .into_iter()
        .map(|value| value.as_ref().to_owned())
        .collect();
    let directory_path = root.join(directory);
    let actual = collect_inventory(root, &directory_path, extension)?;
    if let Some(unlisted) = actual.difference(&expected).next() {
        return Err(snapshot_error(format!("unlisted corpus file {unlisted:?}")));
    }
    if let Some(missing) = expected.difference(&actual).next() {
        return Err(snapshot_error(format!(
            "indexed corpus file is missing {missing:?}"
        )));
    }
    Ok(())
}

fn collect_inventory(
    root: &Path,
    directory: &Path,
    extension: &str,
) -> Result<BTreeSet<String>, EngineError> {
    let entries = fs::read_dir(directory).map_err(|error| {
        snapshot_error(format!(
            "read corpus inventory {}: {error}",
            directory.display()
        ))
    })?;
    let mut files = BTreeSet::new();
    for entry in entries {
        let entry = entry.map_err(|error| {
            snapshot_error(format!(
                "read corpus inventory entry {}: {error}",
                directory.display()
            ))
        })?;
        let file_type = entry.file_type().map_err(|error| {
            snapshot_error(format!(
                "inspect corpus inventory entry {}: {error}",
                entry.path().display()
            ))
        })?;
        if file_type.is_symlink() {
            return Err(snapshot_error(format!(
                "symlinks are not allowed in corpus inventory: {}",
                entry.path().display()
            )));
        }
        if file_type.is_dir() {
            let entry_path = entry.path();
            files.extend(collect_inventory(root, &entry_path, extension)?);
            continue;
        }
        if entry
            .path()
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case(extension))
        {
            let entry_path = entry.path();
            let relative = entry_path.strip_prefix(root).map_err(|error| {
                snapshot_error(format!(
                    "inventory path {} is outside corpus root: {error}",
                    entry_path.display()
                ))
            })?;
            files.insert(relative.to_string_lossy().replace('\\', "/"));
        } else {
            return Err(snapshot_error(format!(
                "unexpected file in {} inventory: {}",
                directory.display(),
                entry.path().display()
            )));
        }
    }
    Ok(files)
}

fn validate_relative_sql_path(value: &str) -> Result<(), EngineError> {
    validate_relative_path(value, Some("sql"))
}

fn validate_relative_path(value: &str, extension: Option<&str>) -> Result<(), EngineError> {
    let path = Path::new(value);
    if value.is_empty()
        || value.contains('\\')
        || value.as_bytes().get(1) == Some(&b':')
        || path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(snapshot_error(format!("unsafe relative path {value:?}")));
    }
    if let Some(expected) = extension {
        let actual = path.extension().and_then(|value| value.to_str());
        if actual.map_or(true, |actual| !actual.eq_ignore_ascii_case(expected)) {
            return Err(snapshot_error(format!(
                "invalid file extension for path {value:?}"
            )));
        }
    }
    Ok(())
}

fn validate_nonempty(label: &str, value: &str) -> Result<(), EngineError> {
    if value.trim().is_empty() {
        return Err(snapshot_error(format!("{label} must not be empty")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{
        collect_inventory, ensure_exact_inventory, resolve_relative, validate_fixture,
        validate_nonempty, validate_relative_path, validate_relative_sql_path, validate_snapshot,
        ApprovedFixtureImporter, Corpus, FixtureImportManifest, FixtureImporter, ImportPackage,
    };

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_dir() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "tsql-corpus-unit-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create temp directory");
        path
    }

    #[test]
    fn path_and_metadata_contracts_cover_unsafe_forms() {
        for path in [
            "",
            "../case.sql",
            "dir\\case.sql",
            "C:case.sql",
            "/case.sql",
        ] {
            assert!(validate_relative_path(path, None).is_err(), "{path:?}");
        }
        assert!(validate_relative_path("dir/case.sql", None).is_ok());
        assert!(validate_relative_sql_path("dir/case.SQL").is_ok());
        assert!(validate_relative_sql_path("dir/case.txt").is_err());
        assert!(validate_relative_sql_path("case").is_err());
        assert!(validate_nonempty("field", "\t ").is_err());
        assert!(validate_nonempty("field", "value").is_ok());
    }

    #[test]
    fn resolution_and_inventory_fail_closed_on_missing_paths() {
        let root = temp_dir();
        fs::create_dir(root.join("sql")).expect("create SQL directory");
        let missing = root.join("missing");

        assert!(resolve_relative(&missing, "fixture.json").is_err());
        assert!(resolve_relative(&root, "../fixture.json").is_err());
        assert!(resolve_relative(&root, "missing.json").is_err());
        assert!(collect_inventory(&root, &missing, "sql").is_err());
        assert!(ensure_exact_inventory(&root, "sql", "sql", ["sql/missing.sql"]).is_err());

        fs::remove_dir_all(root).expect("remove temp directory");
    }

    #[test]
    fn inventory_classifies_recursive_and_unexpected_entries() {
        let root = temp_dir();
        let nested = root.join("sql/nested");
        fs::create_dir_all(&nested).expect("create nested directory");
        fs::write(nested.join("case.SQL"), "SELECT 1;\n").expect("write nested SQL");
        let inventory =
            collect_inventory(&root, &root.join("sql"), "sql").expect("collect nested inventory");
        assert!(inventory.contains("sql/nested/case.SQL"));
        ensure_exact_inventory(&root, "sql", "sql", ["sql/nested/case.SQL"])
            .expect("exact inventory succeeds");

        fs::write(root.join("sql/notes.txt"), "notes").expect("write unexpected entry");
        assert!(collect_inventory(&root, &root.join("sql"), "sql").is_err());
        fs::remove_dir_all(root).expect("remove temp directory");
    }

    #[cfg(unix)]
    #[test]
    fn inventory_rejects_external_symlink_entries() {
        use std::os::unix::fs::symlink;

        let root = temp_dir();
        let sql = root.join("sql");
        fs::create_dir(&sql).expect("create SQL directory");
        fs::write(sql.join("case.sql"), "SELECT 1;\n").expect("write corpus SQL");
        symlink("case.sql", sql.join("linked.sql")).expect("create corpus symlink");

        let error = collect_inventory(&root, &sql, "sql").expect_err("symlinks must fail closed");
        assert!(error.to_string().contains("symlinks are not allowed"));
        fs::remove_dir_all(root).expect("remove temp directory");
    }

    #[test]
    fn filesystem_root_has_no_manifest_parent() {
        let root = Path::new(std::path::MAIN_SEPARATOR_STR);
        assert!(super::Corpus::load(root).is_err());
    }

    #[test]
    fn loaded_and_imported_fixtures_convert_to_comparison_cases() {
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json");
        let corpus = Corpus::load(manifest).expect("committed corpus loads");
        let loaded = &corpus.fixtures()[0];
        let case = loaded
            .to_comparison_case()
            .expect("validated fixture converts");
        assert_eq!(case.id, loaded.manifest.case_id);

        let mut invalid = loaded.clone();
        invalid.manifest.dialect = "unsupported".to_owned();
        assert!(invalid.to_comparison_case().is_err());

        let import_manifest = FixtureImportManifest {
            schema_version: super::IMPORT_SCHEMA_VERSION,
            case_id: loaded.manifest.case_id.clone(),
            sql_file: loaded.manifest.sql_file.clone(),
            provenance_classification: loaded.manifest.provenance_classification,
            dialect: loaded.manifest.dialect.clone(),
            profile_id: loaded.manifest.profile_id.clone(),
            profile_version: loaded.manifest.profile_version,
            corpus_revision: loaded.manifest.corpus_revision.clone(),
            source_sha256: loaded.manifest.source_sha256.clone(),
            expected_acceptance: loaded.manifest.expected_acceptance,
            review: loaded.manifest.review.clone(),
        };
        let imported = ApprovedFixtureImporter
            .import(ImportPackage {
                manifest: import_manifest.clone(),
                sql: loaded.sql.clone(),
            })
            .expect("reviewed package imports");
        for drift in 0..2 {
            let mut invalid = import_manifest.clone();
            match drift {
                0 => invalid.schema_version += 1,
                1 => invalid.source_sha256 = "other".to_owned(),
                _ => unreachable!(),
            }
            assert!(ApprovedFixtureImporter
                .import(ImportPackage {
                    manifest: invalid,
                    sql: loaded.sql.clone(),
                })
                .is_err());
        }
        let mut invalid_imported = imported.clone();
        invalid_imported.manifest.dialect = "other".to_owned();
        assert!(invalid_imported.into_comparison_case().is_err());
        let converted = imported
            .into_comparison_case()
            .expect("imported fixture converts");
        assert_eq!(&*converted.source.text, loaded.sql.as_str());
    }

    #[test]
    fn fixture_and_snapshot_validation_cover_each_identity_gate() {
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json");
        let corpus = Corpus::load(manifest).expect("committed corpus loads");
        let loaded = &corpus.fixtures()[0];
        let revision = loaded.manifest.corpus_revision.as_str();

        for drift in 0..8 {
            let mut fixture = loaded.manifest.clone();
            match drift {
                0 => fixture.schema_version += 1,
                1 => fixture.case_id.clear(),
                2 => fixture.sql_file.clear(),
                3 => fixture.snapshot_file.clear(),
                4 => fixture.profile_id.clear(),
                5 => fixture.profile_version = 0,
                6 => fixture.corpus_revision = "other".to_owned(),
                7 => fixture.dialect = "other".to_owned(),
                _ => unreachable!(),
            }
            assert!(
                validate_fixture(&fixture, revision).is_err(),
                "drift {drift}"
            );
        }

        for drift in 0..6 {
            let mut snapshot = loaded.snapshot.clone();
            let mut fixture = loaded.manifest.clone();
            match drift {
                0 => snapshot.manifest.profile_id = "other".to_owned(),
                1 => snapshot.manifest.corpus_revision = "other".to_owned(),
                2 => {
                    snapshot.manifest.expected_acceptance = match snapshot
                        .manifest
                        .expected_acceptance
                    {
                        super::ExpectedAcceptance::Accepted => super::ExpectedAcceptance::Rejected,
                        _ => super::ExpectedAcceptance::Accepted,
                    };
                }
                3 => snapshot.manifest.source_sha256 = "other".to_owned(),
                4 => snapshot.manifest.profile_version += 1,
                5 => fixture.dialect = "other".to_owned(),
                _ => unreachable!(),
            }
            assert!(
                validate_snapshot(&fixture, &snapshot, &loaded.sql).is_err(),
                "snapshot drift {drift}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn inventory_rejects_symlink_entries() {
        use std::os::unix::fs::symlink;

        let root = temp_dir();
        fs::create_dir(root.join("sql")).expect("create SQL directory");
        fs::write(root.join("target.sql"), "SELECT 1;\n").expect("write target");
        symlink(root.join("target.sql"), root.join("sql/link.sql")).expect("create symlink");
        assert!(collect_inventory(&root, &root.join("sql"), "sql").is_err());
        fs::remove_dir_all(root).expect("remove temp directory");
    }
}
