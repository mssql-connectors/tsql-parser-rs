use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use tsql_differential::sha256_hex;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tsql-parser-cli"))
}

fn text(output: &[u8]) -> String {
    String::from_utf8_lossy(output).into_owned()
}

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

fn copied_corpus() -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "tsql-cli-{}-{}",
        std::process::id(),
        NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    copy_tree(&source, &root);
    root
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create temp directory");
    for entry in fs::read_dir(source).expect("read source directory") {
        let entry = entry.expect("read source entry");
        let target = destination.join(entry.file_name());
        if entry.file_type().expect("entry type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy source file");
        }
    }
}

#[test]
fn default_pipeline_parses_supported_select_expression() {
    let output: Output = cli()
        .args(["parse", "SELECT 0xCAFE + 1;"])
        .output()
        .expect("run CLI");

    assert!(output.status.success());
    assert_eq!(text(&output.stdout), "parsed 1 statement(s)\n");
    assert_eq!(output.stderr.len(), 0);
}

#[test]
fn unsupported_syntax_fails_explicitly() {
    let output = cli()
        .arg("CREATE ASSEMBLY app FROM 'app.dll';")
        .output()
        .expect("run CLI");

    assert!(!output.status.success());
    assert!(
        text(&output.stderr).contains("unsupported: DDL object syntax"),
        "stderr was {}",
        text(&output.stderr)
    );
}

#[test]
fn generator_command_runs_the_complete_supported_pipeline() {
    let output = cli()
        .args(["generate", "SELECT (1 + 2) * 3;"])
        .output()
        .expect("run CLI");

    assert!(output.status.success());
    assert_eq!(text(&output.stdout), "SELECT (1 + 2) * 3;\n");
    assert_eq!(output.stderr.len(), 0);
}

#[test]
fn cli_parses_and_generates_multiple_batches_and_repeated_go() {
    let sql = "SELECT 1;\nGO 2\nSELECT 2";
    let parsed = cli().args(["parse", sql]).output().expect("run parser");
    assert!(parsed.status.success(), "{}", text(&parsed.stderr));
    assert_eq!(text(&parsed.stdout), "parsed 2 statement(s)\n");

    let generated = cli()
        .args(["generate", sql])
        .output()
        .expect("run generator");
    assert!(generated.status.success(), "{}", text(&generated.stderr));
    assert_eq!(text(&generated.stdout), "SELECT 1;\nGO 2\nSELECT 2\n");
}

#[test]
fn cli_reports_invalid_go_repeat_but_keeps_recovering() {
    let output = cli()
        .args(["parse", "SELECT 1\nGO 0\nSELECT 2"])
        .output()
        .expect("run parser");

    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("PARSER_INVALID_GO_REPEAT"));
}

#[test]
fn generator_command_preserves_parse_and_diagnostic_failures() {
    for sql in ["INSERT 1;", "SELECT , 1;"] {
        let output = cli().args(["generate", sql]).output().expect("run CLI");

        assert!(!output.status.success());
        assert_ne!(output.stderr.len(), 0);
    }
}

#[test]
fn corpus_verification_executes_the_concrete_pipeline() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json");
    let output = cli()
        .args(["verify", manifest.to_str().expect("UTF-8 test path")])
        .output()
        .expect("run CLI");

    assert!(
        output.status.success(),
        "stderr was {}",
        text(&output.stderr)
    );
    let stdout = text(&output.stdout);
    assert!(stdout.contains("VALID select-literal"));
    assert!(stdout.contains("VALID procedural-execute-dynamic"));
    assert!(stdout.contains("VALID specialized-graph"));
    assert!(stdout.contains("verified 107 fixture(s)"));
}

#[test]
fn inventory_verification_and_report_use_committed_evidence() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let inventory = repository.join("inventory/manifest.json");
    let corpus = repository.join("conformance/manifest.json");
    let output = cli()
        .args([
            "inventory",
            inventory.to_str().expect("UTF-8 inventory path"),
            corpus.to_str().expect("UTF-8 corpus path"),
        ])
        .output()
        .expect("run inventory verifier");

    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("84 entries"));

    let report = cli()
        .args([
            "inventory-report",
            inventory.to_str().expect("UTF-8 inventory path"),
            corpus.to_str().expect("UTF-8 corpus path"),
        ])
        .output()
        .expect("run inventory reporter");
    assert!(report.status.success(), "{}", text(&report.stderr));
    let stdout = text(&report.stdout);
    assert!(stdout.contains("## SQL Server 2022"));
    assert!(stdout.contains("`service-broker`"));
    assert!(stdout.contains("Unsupported"));
}

#[test]
fn cli_parses_and_generates_specialized_scripts() {
    let sql = "USE sales;\nGO\nBACKUP DATABASE sales TO DISK = 'sales.bak' WITH COMPRESSION;";
    let parsed = cli().args(["parse", sql]).output().expect("run parser");
    assert!(parsed.status.success(), "{}", text(&parsed.stderr));
    assert_eq!(text(&parsed.stdout), "parsed 2 statement(s)\n");

    let generated = cli()
        .args(["generate", sql])
        .output()
        .expect("run generator");
    assert!(generated.status.success(), "{}", text(&generated.stderr));
    assert!(text(&generated.stdout).contains("USE sales"));
    assert!(text(&generated.stdout).contains("BACKUP DATABASE sales"));
}

#[test]
fn malformed_invocation_returns_usage() {
    let output = cli().arg("verify").output().expect("run CLI");

    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("usage:"));

    let unknown_pair = cli()
        .args(["unknown", "SELECT 1"])
        .output()
        .expect("run CLI");
    assert_eq!(unknown_pair.status.code(), Some(2));
    assert!(text(&unknown_pair.stderr).contains("usage:"));
}

#[test]
fn missing_arguments_return_usage_without_parsing() {
    let output = cli().output().expect("run CLI");

    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("usage:"));
}

#[test]
fn parser_diagnostics_and_unavailable_corpus_fail_closed() {
    let malformed = cli().arg("SELECT 'unterminated").output().expect("run CLI");
    assert!(!malformed.status.success());
    assert!(text(&malformed.stderr).contains("LEX_UNTERMINATED_STRING"));

    let missing = cli()
        .args(["verify", "does-not-exist.json"])
        .output()
        .expect("run CLI");
    assert!(!missing.status.success());
    assert!(text(&missing.stderr).contains("corpus verification failed"));
}

#[test]
fn corpus_mismatch_is_reported_with_both_sides() {
    let root = copied_corpus();
    let snapshot_path = root.join("snapshots/select-literal.json");
    let mut snapshot: tsql_differential::FrozenSnapshot =
        serde_json::from_str(&fs::read_to_string(&snapshot_path).expect("read snapshot"))
            .expect("parse snapshot");
    snapshot.observation.ast.batches[0].statements[0] =
        tsql_differential::StatementFingerprint::Unknown { span: None };
    snapshot.manifest.observation_sha256 = snapshot
        .observation
        .sha256()
        .expect("known normalized value serializes");
    let serialized = serde_json::to_string_pretty(&snapshot).expect("serialize snapshot");
    fs::write(&snapshot_path, &serialized).expect("write snapshot");

    let manifest = root.join("manifest.json");
    let output = cli()
        .args(["verify", manifest.to_str().expect("UTF-8 path")])
        .output()
        .expect("run CLI");

    let _ = fs::remove_dir_all(&root);
    assert!(!output.status.success());
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("MISMATCH select-literal"),
        "stderr was {stderr}"
    );
    assert!(stderr.contains("--- expected"));
    assert!(stderr.contains("+++ actual"));
}

#[test]
fn concrete_subject_errors_are_reported_per_fixture() {
    let root = copied_corpus();
    let sql = "CREATE ASSEMBLY app FROM 'app.dll';\n";
    fs::write(root.join("sql/select-literal.sql"), sql).expect("replace SQL");
    let hash = sha256_hex(sql.as_bytes());

    for path in [
        root.join("fixtures/select-literal.json"),
        root.join("snapshots/select-literal.json"),
    ] {
        let mut value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read JSON"))
                .expect("parse JSON");
        let target = if path
            .components()
            .any(|part| part.as_os_str() == "snapshots")
        {
            &mut value["manifest"]["source_sha256"]
        } else {
            &mut value["source_sha256"]
        };
        *target = hash.clone().into();
        fs::write(
            &path,
            serde_json::to_string_pretty(&value).expect("serialize JSON"),
        )
        .expect("write JSON");
    }

    let manifest = root.join("manifest.json");
    let output = cli()
        .args(["verify", manifest.to_str().expect("UTF-8 path")])
        .output()
        .expect("run CLI");
    let _ = fs::remove_dir_all(&root);

    assert!(!output.status.success());
    assert!(
        text(&output.stderr).contains("unsupported: DDL object syntax"),
        "stderr was {}",
        text(&output.stderr)
    );
}

#[test]
fn observe_reports_one_verdict_line_per_dialect() {
    let directory = std::env::temp_dir().join(format!(
        "tsql-observe-{}-{}",
        std::process::id(),
        NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&directory).expect("create temp directory");
    let sql = directory.join("observe.sql");
    let run = |dialect: &str, source: &str| {
        fs::write(&sql, source).expect("write SQL");
        let output = cli()
            .args(["observe", dialect])
            .arg(&sql)
            .output()
            .expect("run CLI");
        assert!(output.status.success());
        text(&output.stdout)
    };

    assert_eq!(
        run("sqlserver-2022", "SELECT 1;"),
        "accepted statements=Select\n"
    );
    let rejected = run("sqlserver-2025", "SELECT FROM;");
    assert!(rejected.starts_with("rejected "), "{rejected}");
    assert!(rejected.contains(" offsets="), "{rejected}");
    assert!(rejected.contains(" statements="), "{rejected}");
    assert_eq!(
        run("sqlserver-2025", "CREATE ASSEMBLY app FROM 'app.dll';"),
        "unsupported\n"
    );

    let bad_dialect = cli()
        .args(["observe", "sqlserver-2019"])
        .arg(&sql)
        .output()
        .expect("run CLI");
    assert_eq!(bad_dialect.status.code(), Some(2));
    let missing = cli()
        .args(["observe", "sqlserver-2022"])
        .arg(directory.join("missing.sql"))
        .output()
        .expect("run CLI");
    assert_eq!(missing.status.code(), Some(1));
    let _ = fs::remove_dir_all(&directory);
}
