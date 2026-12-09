use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use tsql_api::EngineError;

use crate::{sha256_hex, snapshot_error, Corpus, ReviewMetadata};

/// Current serialized syntax-inventory schema.
pub const INVENTORY_SCHEMA_VERSION: u32 = 1;

const EXPECTED_FAMILIES: [&str; 11] = [
    "lexical-batch",
    "expressions",
    "select-query",
    "dml-output-merge",
    "ddl-storage-programs",
    "procedural-control-flow",
    "execution-cursors-transactions",
    "security",
    "json-xml-graph",
    "bulk-backup-restore-dbcc",
    "service-broker",
];

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InventoryStatus {
    Covered,
    UnsupportedGap,
    OutOfScope,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Applicability {
    Applicable,
    VersionSpecific,
    PlatformSpecific,
    CompatibilitySpecific,
    NotApplicable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InventoryProfile {
    #[serde(rename = "sql-server-2022")]
    SqlServer2022,
    #[serde(rename = "sql-server-2025")]
    SqlServer2025,
    AzureSql,
    AzureSynapse,
    MicrosoftFabric,
}

impl InventoryProfile {
    const fn report_name(self) -> &'static str {
        match self {
            Self::SqlServer2022 => "SQL Server 2022",
            Self::SqlServer2025 => "SQL Server 2025",
            Self::AzureSql => "Azure SQL",
            Self::AzureSynapse => "Azure Synapse",
            Self::MicrosoftFabric => "Microsoft Fabric",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InventoryTestStatus {
    Passing,
    Untested,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ObservedResult {
    Accepted,
    Recovered,
    Unsupported,
    NotRun,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryReference {
    pub title: String,
    pub url: String,
    pub page_version: String,
    pub applicability: String,
    pub retrieved_at: String,
    pub review: InventoryReview,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryReview {
    pub status: crate::ReviewStatus,
    pub provenance: String,
    pub reviewers: Vec<String>,
}

impl InventoryReview {
    fn validate(&self) -> Result<(), EngineError> {
        if self.status != crate::ReviewStatus::Approved {
            return Err(snapshot_error("inventory provenance is not approved"));
        }
        if self.provenance.trim().is_empty()
            || self.reviewers.is_empty()
            || self
                .reviewers
                .iter()
                .any(|reviewer| reviewer.trim().is_empty())
        {
            return Err(snapshot_error(
                "inventory provenance is missing review evidence",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileAssessment {
    pub profile: InventoryProfile,
    pub applicability: Applicability,
    pub status: InventoryStatus,
    pub rationale: String,
    pub test_status: InventoryTestStatus,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryEvidence {
    pub parser_paths: Vec<String>,
    pub fixture_ids: Vec<String>,
    pub test_ids: Vec<String>,
    pub original_sql: String,
    pub expected_semantics: String,
    pub expected_diagnostic: Option<String>,
    pub observed_result: ObservedResult,
    pub test_status: InventoryTestStatus,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryEntry {
    pub id: String,
    pub family: String,
    pub title: String,
    pub status: InventoryStatus,
    pub rationale: String,
    pub assessments: Vec<ProfileAssessment>,
    pub reference: InventoryReference,
    pub evidence: InventoryEvidence,
    pub gap_issue: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct InventoryBaseline {
    entry_count: usize,
    entries_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct InventoryMetadata {
    schema_version: u32,
    inventory_revision: String,
    generated_at_utc: String,
    source_scope: String,
    entries_file: String,
    baseline: InventoryBaseline,
    review: ReviewMetadata,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Inventory {
    metadata: InventoryMetadata,
    entries: Vec<InventoryEntry>,
    repository_root: PathBuf,
}

impl Inventory {
    /// Returns entries in reviewed inventory order.
    #[must_use]
    pub fn entries(&self) -> &[InventoryEntry] {
        &self.entries
    }

    /// Loads and validates a committed inventory against corpus and test IDs.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed metadata, unreviewed provenance, removed
    /// entries, stale evidence links, or contradictory support claims.
    pub fn load(
        manifest_path: impl AsRef<Path>,
        corpus_manifest_path: impl AsRef<Path>,
        repository_root: impl AsRef<Path>,
    ) -> Result<Self, EngineError> {
        let manifest_path = manifest_path.as_ref();
        let repository_root = repository_root.as_ref();
        let bytes = fs::read(manifest_path)
            .map_err(|error| snapshot_error(format!("read syntax inventory: {error}")))?;
        let metadata: InventoryMetadata = serde_json::from_slice(&bytes)
            .map_err(|error| snapshot_error(format!("malformed syntax inventory: {error}")))?;
        let manifest_root = manifest_path
            .parent()
            .ok_or_else(|| snapshot_error("syntax inventory manifest has no parent"))?;
        let entries_path = safe_child_path(manifest_root, &metadata.entries_file)?;
        let entries: Vec<InventoryEntry> =
            serde_json::from_slice(&fs::read(&entries_path).map_err(|error| {
                snapshot_error(format!("read syntax inventory entries: {error}"))
            })?)
            .map_err(|error| {
                snapshot_error(format!("malformed syntax inventory entries: {error}"))
            })?;
        let corpus = Corpus::load(corpus_manifest_path)?;
        let inventory = Self {
            metadata,
            entries,
            repository_root: repository_root.to_path_buf(),
        };
        inventory.validate(&corpus)?;
        Ok(inventory)
    }

    /// Computes the public report from the validated inventory.
    #[must_use]
    pub fn report(&self) -> InventoryReport {
        let mut by_profile_family: BTreeMap<(InventoryProfile, String), FamilyCount> =
            BTreeMap::new();
        for entry in &self.entries {
            for assessment in &entry.assessments {
                let count = by_profile_family
                    .entry((assessment.profile, entry.family.clone()))
                    .or_default();
                if assessment.applicability != Applicability::NotApplicable {
                    count.inventoried += 1;
                }
                match assessment.status {
                    InventoryStatus::Covered => count.covered += 1,
                    InventoryStatus::UnsupportedGap => count.unsupported += 1,
                    InventoryStatus::OutOfScope => {}
                }
                if assessment.test_status == InventoryTestStatus::Passing
                    && assessment.status != InventoryStatus::OutOfScope
                {
                    count.passing += 1;
                }
                if assessment.test_status == InventoryTestStatus::Untested
                    && assessment.status != InventoryStatus::OutOfScope
                {
                    count.untested += 1;
                }
            }
        }
        InventoryReport {
            revision: self.metadata.inventory_revision.clone(),
            generated_at_utc: self.metadata.generated_at_utc.clone(),
            entry_count: self.entries.len(),
            family_counts: by_profile_family,
        }
    }

    fn validate(&self, corpus: &Corpus) -> Result<(), EngineError> {
        let metadata = &self.metadata;
        if metadata.schema_version != INVENTORY_SCHEMA_VERSION {
            return Err(snapshot_error(format!(
                "unsupported inventory schema version {}",
                metadata.schema_version
            )));
        }
        nonempty("inventory revision", &metadata.inventory_revision)?;
        nonempty("inventory generation time", &metadata.generated_at_utc)?;
        nonempty("inventory source scope", &metadata.source_scope)?;
        metadata.review.validate()?;
        nonempty("inventory entries file", &metadata.entries_file)?;
        if self.entries.is_empty() {
            return Err(snapshot_error("syntax inventory has no entries"));
        }
        let canonical = serde_json::to_vec(&self.entries)
            .map_err(|error| snapshot_error(format!("serialize inventory entries: {error}")))?;
        if metadata.baseline.entry_count != self.entries.len() {
            return Err(snapshot_error(format!(
                "syntax inventory entry count drift: expected {}, found {}",
                metadata.baseline.entry_count,
                self.entries.len()
            )));
        }
        if metadata.baseline.entries_sha256 != sha256_hex(&canonical) {
            return Err(snapshot_error(
                "syntax inventory entries removed or changed",
            ));
        }

        let fixture_ids: BTreeSet<&str> = corpus
            .fixtures()
            .iter()
            .map(|fixture| fixture.manifest.case_id.as_str())
            .collect();
        let mut entry_ids = BTreeSet::new();
        for entry in &self.entries {
            self.validate_entry(entry, &fixture_ids)?;
            if !entry_ids.insert(entry.id.clone()) {
                return Err(snapshot_error(format!(
                    "duplicate syntax inventory entry ID {:?}",
                    entry.id
                )));
            }
        }
        Ok(())
    }

    fn validate_entry(
        &self,
        entry: &InventoryEntry,
        fixture_ids: &BTreeSet<&str>,
    ) -> Result<(), EngineError> {
        nonempty("inventory entry ID", &entry.id)?;
        nonempty("inventory entry title", &entry.title)?;
        nonempty("inventory entry rationale", &entry.rationale)?;
        if !EXPECTED_FAMILIES.contains(&entry.family.as_str()) {
            return Err(snapshot_error(format!(
                "unknown inventory family {:?} for {}",
                entry.family, entry.id
            )));
        }
        if entry.assessments.len() != 5 {
            return Err(snapshot_error(format!(
                "inventory entry {} must assess all five profiles",
                entry.id
            )));
        }
        let mut assessed = BTreeSet::new();
        for assessment in &entry.assessments {
            if !assessed.insert(assessment.profile) {
                return Err(snapshot_error(format!(
                    "duplicate profile assessment for {}",
                    entry.id
                )));
            }
            nonempty("profile rationale", &assessment.rationale)?;
            if assessment.applicability == Applicability::NotApplicable
                && assessment.status != InventoryStatus::OutOfScope
            {
                return Err(snapshot_error(format!(
                    "not-applicable profile cannot be in scope for {}",
                    entry.id
                )));
            }
            if assessment.status == InventoryStatus::OutOfScope
                && assessment.test_status != InventoryTestStatus::Untested
            {
                return Err(snapshot_error(format!(
                    "out-of-scope profile has passing evidence for {}",
                    entry.id
                )));
            }
            if assessment.status != InventoryStatus::OutOfScope
                && assessment.test_status != entry.evidence.test_status
            {
                return Err(snapshot_error(format!(
                    "profile evidence status differs from entry evidence for {}",
                    entry.id
                )));
            }
        }

        Self::validate_reference(entry)?;
        self.validate_evidence(entry, fixture_ids)?;
        Ok(())
    }

    fn validate_reference(entry: &InventoryEntry) -> Result<(), EngineError> {
        let reference = &entry.reference;
        nonempty("reference title", &reference.title)?;
        if !reference.url.starts_with("https://learn.microsoft.com/") {
            return Err(snapshot_error(format!(
                "inventory entry {} does not use Microsoft Learn provenance",
                entry.id
            )));
        }
        nonempty("reference page version", &reference.page_version)?;
        nonempty("reference applicability", &reference.applicability)?;
        nonempty("reference retrieval date", &reference.retrieved_at)?;
        reference.review.validate()
    }

    fn validate_evidence(
        &self,
        entry: &InventoryEntry,
        fixture_ids: &BTreeSet<&str>,
    ) -> Result<(), EngineError> {
        nonempty("original inventory SQL", &entry.evidence.original_sql)?;
        nonempty(
            "inventory expected semantics",
            &entry.evidence.expected_semantics,
        )?;
        if entry.status == InventoryStatus::Covered {
            if entry.evidence.test_status != InventoryTestStatus::Passing {
                return Err(snapshot_error(format!(
                    "covered inventory entry {} is untested",
                    entry.id
                )));
            }
            if entry.evidence.fixture_ids.is_empty() && entry.evidence.test_ids.is_empty() {
                return Err(snapshot_error(format!(
                    "covered inventory entry {} has no test evidence",
                    entry.id
                )));
            }
            if entry.evidence.observed_result == ObservedResult::Unsupported
                || entry.evidence.observed_result == ObservedResult::NotRun
            {
                return Err(snapshot_error(format!(
                    "covered inventory entry {} was not observed as accepted",
                    entry.id
                )));
            }
        } else if entry.status == InventoryStatus::UnsupportedGap {
            let valid_gap_issue = entry
                .gap_issue
                .as_deref()
                .is_some_and(|url| url.starts_with("https://github.com/"));
            if !valid_gap_issue {
                return Err(snapshot_error(format!(
                    "unsupported inventory entry {} has no valid gap issue",
                    entry.id
                )));
            }
            if entry.evidence.observed_result == ObservedResult::Accepted {
                return Err(snapshot_error(format!(
                    "unsupported inventory entry {} is claimed successful",
                    entry.id
                )));
            }
        } else if entry.gap_issue.is_some() {
            return Err(snapshot_error(format!(
                "out-of-scope inventory entry {} cannot link an implementation gap",
                entry.id
            )));
        }

        for parser_path in &entry.evidence.parser_paths {
            let path = self.resolve_repository_path(parser_path)?;
            if !path.is_file() {
                return Err(snapshot_error(format!(
                    "stale parser path {parser_path:?} for {}",
                    entry.id
                )));
            }
        }
        for fixture_id in &entry.evidence.fixture_ids {
            if !fixture_ids.contains(fixture_id.as_str()) {
                return Err(snapshot_error(format!(
                    "stale fixture ID {fixture_id:?} for {}",
                    entry.id
                )));
            }
        }
        for test_id in &entry.evidence.test_ids {
            self.validate_test_id(entry, test_id)?;
        }
        Ok(())
    }

    fn validate_test_id(&self, entry: &InventoryEntry, test_id: &str) -> Result<(), EngineError> {
        let Some((relative, function)) = test_id.rsplit_once("::") else {
            return Err(snapshot_error(format!(
                "invalid test ID {test_id:?} for {}",
                entry.id
            )));
        };
        let path = self.resolve_repository_path(relative)?;
        let source = fs::read_to_string(&path)
            .map_err(|error| snapshot_error(format!("read test ID {test_id:?}: {error}")))?;
        let signature = format!("fn {function}(");
        let is_test = source.match_indices(&signature).any(|(offset, _)| {
            source[..offset]
                .lines()
                .rev()
                .take(6)
                .any(|line| line.trim() == "#[test]")
        });
        if !is_test {
            return Err(snapshot_error(format!(
                "stale test ID {test_id:?} for {}",
                entry.id
            )));
        }
        Ok(())
    }

    fn resolve_repository_path(&self, relative: &str) -> Result<PathBuf, EngineError> {
        let path = Path::new(relative);
        if path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(snapshot_error(format!(
                "unsafe repository-relative path {relative:?}"
            )));
        }
        Ok(self.repository_root.join(path))
    }
}

fn nonempty(label: &str, value: &str) -> Result<(), EngineError> {
    if value.trim().is_empty() {
        return Err(snapshot_error(format!("{label} must not be empty")));
    }
    Ok(())
}

fn safe_child_path(root: &Path, relative: &str) -> Result<PathBuf, EngineError> {
    let path = Path::new(relative);
    if path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(snapshot_error(format!(
            "unsafe inventory-relative path {relative:?}"
        )));
    }
    Ok(root.join(path))
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FamilyCount {
    pub inventoried: usize,
    pub covered: usize,
    pub passing: usize,
    pub unsupported: usize,
    pub untested: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InventoryReport {
    pub revision: String,
    pub generated_at_utc: String,
    pub entry_count: usize,
    pub family_counts: BTreeMap<(InventoryProfile, String), FamilyCount>,
}

impl InventoryReport {
    /// Renders the committed inventory as a human-reviewable Markdown report.
    #[must_use]
    pub fn render(&self) -> String {
        let mut output = format!(
            "# T-SQL syntax fidelity inventory\n\n\
             Revision `{}`; reference retrieval review `{}`; {} independently grounded entries.\n\n\
             Counts are inventory units, not grammar-production or test-case counts. `passing` includes exact \
             accepted/recovered/unsupported outcomes from profile runtime validation; `untested` identifies \
             applicable entries without passing evidence. Committed inventory artifacts are generated with \
             LF line endings and byte-checked by the offline validator.\n\n",
            self.revision, self.generated_at_utc, self.entry_count
        );
        for profile in [
            InventoryProfile::SqlServer2022,
            InventoryProfile::SqlServer2025,
            InventoryProfile::AzureSql,
            InventoryProfile::AzureSynapse,
            InventoryProfile::MicrosoftFabric,
        ] {
            writeln!(&mut output, "## {}\n", profile.report_name())
                .expect("writing to String cannot fail");
            output.push_str(
                "| Family | Inventoried | Covered | Passing | Unsupported | Untested |\n",
            );
            output.push_str("| --- | ---: | ---: | ---: | ---: | ---: |\n");
            for family in EXPECTED_FAMILIES {
                let count = self
                    .family_counts
                    .get(&(profile, family.to_owned()))
                    .copied()
                    .unwrap_or_default();
                writeln!(
                    &mut output,
                    "| `{family}` | {} | {} | {} | {} | {} |",
                    count.inventoried,
                    count.covered,
                    count.passing,
                    count.unsupported,
                    count.untested
                )
                .expect("writing to String cannot fail");
            }
            output.push('\n');
        }
        format!("{}\n", output.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use serde_json::Value;

    use super::{Inventory, InventoryEntry};
    use crate::sha256_hex;

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TempInventory {
        root: PathBuf,
    }

    impl TempInventory {
        fn copy_committed() -> Self {
            let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let root = std::env::temp_dir().join(format!(
                "tsql-inventory-{}-{}",
                std::process::id(),
                NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&root).expect("create inventory temp root");
            for file in ["catalog.json", "entries.json", "manifest.json", "report.md"] {
                fs::copy(repository.join("inventory").join(file), root.join(file))
                    .expect("copy committed inventory file");
            }
            Self { root }
        }

        fn manifest(&self) -> PathBuf {
            self.root.join("manifest.json")
        }

        fn update_entries(&self, update: impl FnOnce(&mut Vec<Value>), rebaseline: bool) {
            let entries_path = self.root.join("entries.json");
            let mut entries: Vec<Value> =
                serde_json::from_slice(&fs::read(&entries_path).expect("read entries"))
                    .expect("parse entries");
            update(&mut entries);
            fs::write(
                &entries_path,
                serde_json::to_string_pretty(&entries).expect("pretty entries"),
            )
            .expect("write entries");
            if rebaseline {
                let typed: Vec<InventoryEntry> =
                    serde_json::from_value(entries.clone().into()).expect("typed entries");
                let canonical = serde_json::to_vec(&typed).expect("serialize typed entries");
                let manifest_path = self.manifest();
                let mut manifest: Value =
                    serde_json::from_slice(&fs::read(&manifest_path).expect("read manifest"))
                        .expect("parse manifest");
                manifest["baseline"]["entry_count"] = entries.len().into();
                manifest["baseline"]["entries_sha256"] = sha256_hex(&canonical).into();
                fs::write(
                    manifest_path,
                    serde_json::to_string_pretty(&manifest).expect("pretty manifest"),
                )
                .expect("write manifest");
            }
        }

        fn load(&self) -> Result<Inventory, tsql_api::EngineError> {
            let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            Inventory::load(
                self.manifest(),
                repository.join("conformance/manifest.json"),
                repository,
            )
        }
    }

    impl Drop for TempInventory {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).expect("remove inventory temp root");
        }
    }

    #[test]
    fn committed_inventory_reports_family_counts() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let inventory = Inventory::load(
            repository.join("inventory/manifest.json"),
            repository.join("conformance/manifest.json"),
            &repository,
        )
        .expect("committed inventory validates");
        let report = inventory.report();

        assert_eq!(report.entry_count, 84);
        let markdown = report.render();
        assert!(markdown.contains("`service-broker`"));
        assert!(markdown.contains("Unsupported"));
        assert!(markdown.contains("Untested"));
        assert!(!markdown.contains('\r'));
    }

    #[test]
    fn baseline_detects_removed_inventory_entries() {
        let temp = TempInventory::copy_committed();
        temp.update_entries(|entries| drop(entries.remove(0)), false);

        let error = temp
            .load()
            .expect_err("removed entry must fail the baseline");
        assert!(
            error.to_string().contains("entry count drift")
                || error.to_string().contains("removed or changed")
        );
    }

    #[test]
    fn stale_fixture_and_test_ids_fail_closed() {
        for (field, stale) in [
            ("fixture_ids", serde_json::json!(["missing-fixture"])),
            (
                "test_ids",
                serde_json::json!(["crates/tsql-engine/tests/query_grammar.rs::removed_test"]),
            ),
        ] {
            let temp = TempInventory::copy_committed();
            temp.update_entries(
                |entries| entries[0]["evidence"][field] = stale.clone(),
                true,
            );
            let error = temp.load().expect_err("stale evidence ID must fail");
            assert!(error.to_string().contains("stale"));
        }
    }

    #[test]
    fn unsupported_inventory_cannot_claim_success() {
        let temp = TempInventory::copy_committed();
        temp.update_entries(
            |entries| {
                let unsupported = entries
                    .iter_mut()
                    .find(|entry| entry["id"] == "dml-current-of")
                    .expect("known unsupported inventory entry");
                unsupported["evidence"]["observed_result"] = "accepted".into();
            },
            true,
        );

        let error = temp
            .load()
            .expect_err("unsupported success contradiction must fail");
        assert!(error.to_string().contains("claimed successful"));
    }

    #[test]
    fn unreviewed_provenance_and_missing_status_fail_closed() {
        let temp = TempInventory::copy_committed();
        temp.update_entries(
            |entries| entries[0]["reference"]["review"]["status"] = "pending".into(),
            true,
        );
        let error = temp.load().expect_err("pending provenance must fail");
        assert!(error.to_string().contains("not approved"));

        let temp = TempInventory::copy_committed();
        let entries_path = temp.root.join("entries.json");
        let mut entries: Vec<Value> =
            serde_json::from_slice(&fs::read(&entries_path).expect("read entries"))
                .expect("parse entries");
        entries[0]
            .as_object_mut()
            .expect("entry object")
            .remove("status");
        fs::write(
            entries_path,
            serde_json::to_string_pretty(&entries).expect("pretty entries"),
        )
        .expect("write entries");
        let error = temp
            .load()
            .expect_err("missing status must fail deserialization");
        assert!(error.to_string().contains("missing field `status`"));
    }

    #[test]
    fn covered_entries_require_passing_evidence() {
        let temp = TempInventory::copy_committed();
        temp.update_entries(
            |entries| {
                entries[0]["evidence"]["fixture_ids"] = serde_json::json!([]);
                entries[0]["evidence"]["test_ids"] = serde_json::json!([]);
            },
            true,
        );
        let error = temp.load().expect_err("covered entry needs evidence");
        assert!(error.to_string().contains("no test evidence"));
    }
}
